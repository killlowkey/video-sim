//! Initial GB28181 device profile. Use gb28181-rs for SIP/SDP, Digest, and
//! MPEG-PS, with an app-owned UDP socket to pin signaling and media peers.

use std::env;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gb28181_rs::charset::decode_wire_body;
use gb28181_rs::client::parse_401_challenge;
use gb28181_rs::ps::mux_h264_to_ps;
use gb28181_rs::sip::{
    DigestAuthParams, SdpSession, SipMessage, SipMethod, SipStatusCode, build_digest_auth,
    build_invite_response, build_register_request, random_branch, random_tag,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sim_media::{FRAME_PERIOD, RTP_TICKS_PER_FRAME, RtpPacketizer, sample};
use sim_sdk::{
    DeviceInstance, DeviceSpec, DriverDescriptor, DriverError, ProtocolDriver, RuntimeSnapshot,
    async_trait,
};
use tokio::net::UdpSocket;
use tokio::sync::oneshot;
use tokio::time::{Instant, MissedTickBehavior, interval, timeout};

use crate::{Worker, config, runtime};

const REGISTER_SECS: u32 = 3600;
const REPLY_WINDOW: Duration = Duration::from_secs(4);
const REGISTER_RETRY: Duration = Duration::from_secs(10);
const HEARTBEAT_PERIOD: Duration = Duration::from_secs(30);
const ACK_WINDOW: Duration = Duration::from_secs(8);
const PLAY_WINDOW: Duration = Duration::from_secs(15 * 60);
const SEND_WINDOW: Duration = Duration::from_millis(250);
const MAX_SIP: usize = 8192;

pub(crate) struct GbDriver;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    device_id: String,
}

impl Config {
    fn parse(value: &Value) -> Result<Self, DriverError> {
        let config = config::<Self>(value)?;
        if !digits(&config.device_id, 20) {
            return Err(DriverError::Invalid(
                "device_id must contain exactly 20 ASCII digits".into(),
            ));
        }
        Ok(config)
    }
}

fn digits(value: &str, count: usize) -> bool {
    value.len() == count && value.bytes().all(|b| b.is_ascii_digit())
}

struct Operator {
    upstream: SocketAddrV4,
    platform_id: String,
    domain: String,
    password: Option<String>,
}

impl Operator {
    fn from_env() -> Result<Self, DriverError> {
        let lookup = |key: &str| match env::var(key) {
            Ok(value) => Ok(Some(value)),
            Err(env::VarError::NotPresent) => Ok(None),
            Err(env::VarError::NotUnicode(_)) => {
                Err(runtime(format!("{key} must be valid Unicode")))
            }
        };
        Self::parse(
            lookup("VIDEOSIM_GB_UPSTREAM")?,
            lookup("VIDEOSIM_GB_PLATFORM_ID")?,
            lookup("VIDEOSIM_GB_DOMAIN")?,
            lookup("VIDEOSIM_GB_PASSWORD")?,
        )
    }

    fn parse(
        upstream: Option<String>,
        platform_id: Option<String>,
        domain: Option<String>,
        password: Option<String>,
    ) -> Result<Self, DriverError> {
        let upstream: SocketAddrV4 = upstream
            .and_then(|s| s.parse().ok())
            .filter(|addr: &SocketAddrV4| {
                let first = addr.ip().octets()[0];
                addr.port() != 0 && first != 0 && first < 224
            })
            .ok_or_else(|| {
                runtime("VIDEOSIM_GB_UPSTREAM must be an operator-supplied unicast IPv4:port")
            })?;
        let platform_id = platform_id.filter(|s| digits(s, 20)).ok_or_else(|| {
            runtime("VIDEOSIM_GB_PLATFORM_ID must contain exactly 20 ASCII digits")
        })?;
        let domain = domain.unwrap_or_else(|| platform_id[..10].to_owned());
        if !digits(&domain, 10) {
            return Err(runtime(
                "VIDEOSIM_GB_DOMAIN must contain exactly 10 ASCII digits",
            ));
        }
        Ok(Self {
            upstream,
            platform_id,
            domain,
            password: password.filter(|s| !s.is_empty()),
        })
    }
}

#[derive(Clone, Copy)]
struct Status {
    registered: bool,
    streaming: bool,
    registration: &'static str,
}

struct GbInstance {
    worker: Worker,
    status: Arc<Mutex<Status>>,
    device_id: String,
    local: SocketAddrV4,
}

#[async_trait]
impl ProtocolDriver for GbDriver {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            id: "gb28181".into(), name: "GB28181".into(),
            description: "Single-channel UDP GB28181 live device with embedded H.264 PS/RTP. Upstream SIP address and credentials are operator settings.".into(),
            config_schema: json!({
                "type": "object", "additionalProperties": false, "required": ["device_id"],
                "properties": { "device_id": { "type": "string", "pattern": "^[0-9]{20}$" } }
            }),
            actions: vec![],
        }
    }

    fn validate(&self, value: &Value) -> Result<(), DriverError> {
        Config::parse(value).map(|_| ())
    }

    async fn start(&self, spec: DeviceSpec) -> Result<Box<dyn DeviceInstance>, DriverError> {
        let cfg = Config::parse(&spec.config)?;
        Ok(Box::new(
            start(cfg, spec.name, Operator::from_env()?).await?,
        ))
    }
}

async fn start(cfg: Config, name: String, operator: Operator) -> Result<GbInstance, DriverError> {
    let socket = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))
        .await
        .map_err(runtime)?;
    // The only SIP peer is configured by the operator, and the kernel rejects
    // datagrams from other addresses and ports even before they reach parsing.
    socket.connect(operator.upstream).await.map_err(runtime)?;
    let std::net::SocketAddr::V4(local) = socket.local_addr().map_err(runtime)? else {
        return Err(runtime("expected an IPv4 SIP socket"));
    };
    let status = Arc::new(Mutex::new(Status {
        registered: false,
        streaming: false,
        registration: "registering",
    }));
    let device_id = cfg.device_id.clone();
    let endpoint = Endpoint {
        socket,
        local,
        operator,
        cfg,
        name,
        status: status.clone(),
        call_id: format!("{:016x}@{}", rand::random::<u64>(), local.ip()),
        from_tag: random_tag(),
        cseq: 1,
        registered: false,
        reg_pending: None,
        register_at: Instant::now(),
        heartbeat_at: Instant::now(),
        heartbeat: None,
        missed_heartbeats: 0,
        stream: None,
    };
    let worker = Worker::spawn(move |stop| endpoint.run(stop));
    Ok(GbInstance {
        worker,
        status,
        device_id,
        local,
    })
}

#[async_trait]
impl DeviceInstance for GbInstance {
    async fn snapshot(&self) -> RuntimeSnapshot {
        let stopped = self.worker.finished().await;
        let state = *self.status.lock().unwrap();
        RuntimeSnapshot {
            status: if stopped {
                "stopped"
            } else if state.registered {
                "running"
            } else {
                "starting"
            }
            .into(),
            details: json!({
                "device_id": self.device_id, "local_sip": self.local.to_string(),
                "registration": if stopped { "stopped" } else { state.registration },
                "registered": !stopped && state.registered, "streaming": !stopped && state.streaming,
                "transport": "udp", "codec": "H264/PS"
            }),
        }
    }

    async fn action(&self, action: &str, _params: Value) -> Result<Value, DriverError> {
        Err(DriverError::Unsupported(action.into()))
    }

    async fn stop(&self) -> Result<(), DriverError> {
        self.worker.stop().await
    }
}

struct Transaction {
    call_id: String,
    cseq: String,
    branch: String,
}

impl Transaction {
    fn new(message: &SipMessage) -> Self {
        Self {
            call_id: message.get_header("Call-ID").unwrap().to_owned(),
            cseq: message.get_header("CSeq").unwrap().to_owned(),
            branch: parameter(message.get_header("Via").unwrap(), "branch")
                .unwrap()
                .to_owned(),
        }
    }

    fn matches(&self, message: &SipMessage) -> bool {
        message.get_header("Call-ID") == Some(self.call_id.as_str())
            && message.get_header("CSeq") == Some(self.cseq.as_str())
            && message
                .get_header("Via")
                .and_then(|v| parameter(v, "branch"))
                == Some(self.branch.as_str())
    }
}

struct Registration {
    transaction: Transaction,
    authenticated: bool,
    deadline: Instant,
}

struct Endpoint {
    socket: UdpSocket,
    local: SocketAddrV4,
    operator: Operator,
    cfg: Config,
    name: String,
    status: Arc<Mutex<Status>>,
    call_id: String,
    from_tag: String,
    cseq: u32,
    registered: bool,
    reg_pending: Option<Registration>,
    register_at: Instant,
    heartbeat_at: Instant,
    heartbeat: Option<Transaction>,
    missed_heartbeats: u8,
    stream: Option<Stream>,
}

impl Endpoint {
    async fn run(mut self, mut stop: oneshot::Receiver<()>) -> Result<(), DriverError> {
        let mut buf = vec![0; 65_535];
        let mut tick = interval(FRAME_PERIOD);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = &mut stop => break,
                result = self.socket.recv(&mut buf) => {
                    match result {
                        Ok(n) if n <= MAX_SIP => {
                            if let Some(message) = parse_sip(&buf[..n]) { self.handle(message).await; }
                        }
                        Ok(_) => {},
                        Err(_) => {
                            // A connected UDP socket may report ICMP port-unreachable.
                            // Keep registration attempts bounded even if the platform is offline.
                            tokio::time::sleep(FRAME_PERIOD).await;
                        }
                    }
                }
                _ = tick.tick() => self.tick().await,
            }
        }
        self.stream = None;
        if self.registered {
            let _ = timeout(Duration::from_secs(1), self.deregister(&mut buf)).await;
        }
        Ok(())
    }

    fn set_status(&self, registration: &'static str) {
        let mut status = self.status.lock().unwrap();
        status.registered = self.registered;
        status.streaming = self.stream.as_ref().is_some_and(|s| s.acked);
        status.registration = registration;
    }

    fn update_stream_status(&self) {
        self.status.lock().unwrap().streaming = self.stream.as_ref().is_some_and(|s| s.acked);
    }

    fn next_cseq(&mut self) -> u32 {
        let current = self.cseq;
        self.cseq = if current == 0x7fff_ffff {
            1
        } else {
            current + 1
        };
        current
    }

    async fn tick(&mut self) {
        let now = Instant::now();
        if self
            .reg_pending
            .as_ref()
            .is_some_and(|reg| now >= reg.deadline)
        {
            self.retry_registration();
        }
        if self.reg_pending.is_none() && now >= self.register_at {
            if !self.registered {
                self.set_status("registering");
            }
            self.begin_registration(None).await;
        }
        if self.registered && now >= self.heartbeat_at {
            if self.heartbeat.is_some() {
                self.missed_heartbeats += 1;
            }
            if self.missed_heartbeats >= 3 {
                self.retry_registration();
            } else {
                let cseq = self.next_cseq();
                let body = format!(
                    "<Notify><CmdType>Keepalive</CmdType><SN>{cseq}</SN><DeviceID>{}</DeviceID><Status>OK</Status></Notify>",
                    self.cfg.device_id
                );
                let message = self.xml_message(cseq, &body);
                self.heartbeat = Some(Transaction::new(&message));
                let _ = self.send(&message).await;
                self.heartbeat_at = now + HEARTBEAT_PERIOD;
            }
        }
        if let Some(stream) = self.stream.as_mut()
            && (now >= stream.deadline || (stream.acked && stream.frame().await.is_err()))
        {
            self.stream = None;
            self.update_stream_status();
        }
    }

    fn retry_registration(&mut self) {
        self.registered = false;
        self.stream = None;
        self.reg_pending = None;
        self.heartbeat = None;
        self.missed_heartbeats = 0;
        self.register_at = Instant::now() + REGISTER_RETRY;
        self.set_status("retrying");
    }

    fn register_message(&mut self, expires: u32, auth: Option<&DigestAuthParams>) -> SipMessage {
        let cseq = self.next_cseq();
        let authorization = auth
            .zip(self.operator.password.as_deref())
            .map(|(auth, password)| {
                let uri = format!("sip:{}@{}", self.operator.platform_id, self.operator.domain);
                let mut value = build_digest_auth(
                    &self.cfg.device_id,
                    &auth.realm,
                    password,
                    &auth.nonce,
                    &uri,
                    "REGISTER",
                    auth.algorithm.as_deref().unwrap_or("MD5"),
                    auth.qop.as_deref(),
                );
                if let Some(opaque) = &auth.opaque {
                    value.push_str(&format!(", opaque=\"{opaque}\""));
                }
                value
            });
        let mut message = build_register_request(
            &self.cfg.device_id,
            &self.local.ip().to_string(),
            self.local.port(),
            &self.operator.platform_id,
            &self.operator.domain,
            expires,
            authorization.as_deref(),
            &self.call_id,
            cseq,
            &self.from_tag,
            "video-sim/0.1",
        );
        let aor = format!("<sip:{}@{}>", self.cfg.device_id, self.operator.domain);
        if let Some((_, to)) = message.headers.iter_mut().find(|(key, _)| key == "To") {
            *to = aor;
        }
        message
    }

    async fn begin_registration(&mut self, auth: Option<DigestAuthParams>) {
        let message = self.register_message(REGISTER_SECS, auth.as_ref());
        if self.send(&message).await.is_ok() {
            self.reg_pending = Some(Registration {
                transaction: Transaction::new(&message),
                authenticated: auth.is_some(),
                deadline: Instant::now() + REPLY_WINDOW,
            });
        } else {
            self.retry_registration();
        }
    }

    async fn deregister(&mut self, buf: &mut [u8]) -> io::Result<()> {
        let message = self.register_message(0, None);
        self.send(&message).await?;
        let tx = Transaction::new(&message);
        loop {
            let n = self.socket.recv(buf).await?;
            if n > MAX_SIP {
                continue;
            }
            let Some(response) =
                parse_sip(&buf[..n]).filter(|r| tx.matches(r) && r.method.is_none())
            else {
                continue;
            };
            if response.status_code == Some(SipStatusCode::Unauthorized)
                && self.operator.password.is_some()
                && let Some(auth) = supported_challenge(&response)
            {
                let message = self.register_message(0, Some(&auth));
                self.send(&message).await?;
            }
            return Ok(());
        }
    }

    async fn handle(&mut self, message: SipMessage) {
        let Some(method) = message.method else {
            self.handle_response(message).await;
            return;
        };
        // Only our exact device AOR or Contact may be addressed. A SIP header
        // or request URI can never determine a network destination.
        let to_device = |uri: &str| {
            uri.strip_prefix("sip:")
                .and_then(|s| s.split_once('@'))
                .is_some_and(|(id, _)| id == self.cfg.device_id)
        };
        if !message.uri.as_deref().is_some_and(to_device)
            || ["Via", "From", "To", "Call-ID", "CSeq"]
                .iter()
                .any(|h| message.get_header(h).is_none_or(str::is_empty))
        {
            return;
        }
        let Some(cseq) = sequence(&message, method) else {
            return;
        };
        match method {
            SipMethod::Options => {
                let _ = self.send(&reply(&message, "200 OK")).await;
            }
            _ if !self.registered => {
                if method != SipMethod::Ack {
                    let _ = self.send(&reply(&message, "403 Forbidden")).await;
                }
            }
            SipMethod::Message => self.query(&message).await,
            SipMethod::Invite => self.invite(&message, cseq).await,
            SipMethod::Ack => {
                if let Some(stream) = self.stream.as_mut()
                    && stream.matches(&message)
                    && stream.invite_cseq == cseq
                    && !stream.acked
                {
                    stream.acked = true;
                    stream.deadline = Instant::now() + PLAY_WINDOW;
                    self.update_stream_status();
                }
            }
            SipMethod::Bye => {
                let matched = self
                    .stream
                    .as_ref()
                    .is_some_and(|s| s.matches(&message) && s.acked && cseq > s.invite_cseq);
                if matched {
                    self.stream = None;
                    self.update_stream_status();
                }
                let status = if matched {
                    "200 OK"
                } else {
                    "481 Call/Transaction Does Not Exist"
                };
                let _ = self.send(&reply(&message, status)).await;
            }
            _ => {
                let _ = self.send(&reply(&message, "405 Method Not Allowed")).await;
            }
        }
    }

    async fn handle_response(&mut self, response: SipMessage) {
        let Some(code) = response.status_code else {
            return;
        };
        if let Some(pending) = self.reg_pending.as_ref()
            && pending.transaction.matches(&response)
        {
            if code.code() < 200 {
                return;
            }
            match code {
                SipStatusCode::Ok => {
                    let expiry = response
                        .get_header("Expires")
                        .or_else(|| {
                            response
                                .get_header("Contact")
                                .and_then(|v| parameter(v, "expires"))
                        })
                        .and_then(|v| v.parse::<u32>().ok())
                        .unwrap_or(REGISTER_SECS);
                    if expiry == 0 {
                        self.retry_registration();
                        return;
                    }
                    let now = Instant::now();
                    if !self.registered {
                        self.heartbeat_at = now;
                    }
                    self.registered = true;
                    self.reg_pending = None;
                    self.register_at =
                        now + Duration::from_millis(u64::from(expiry.min(REGISTER_SECS)) * 800);
                    self.set_status("registered");
                }
                SipStatusCode::Unauthorized
                    if !pending.authenticated && self.operator.password.is_some() =>
                {
                    if let Some(challenge) = supported_challenge(&response) {
                        self.begin_registration(Some(challenge)).await;
                    } else {
                        self.retry_registration();
                    }
                }
                _ => self.retry_registration(),
            }
        } else if code == SipStatusCode::Ok
            && self
                .heartbeat
                .as_ref()
                .is_some_and(|h| h.matches(&response))
        {
            self.heartbeat = None;
            self.missed_heartbeats = 0;
        }
    }

    async fn query(&mut self, message: &SipMessage) {
        let content_type = message.get_header("Content-Type").unwrap_or_default();
        if !content_type
            .split(';')
            .next()
            .unwrap_or_default()
            .eq_ignore_ascii_case("Application/MANSCDP+xml")
        {
            let _ = self
                .send(&reply(message, "415 Unsupported Media Type"))
                .await;
            return;
        }
        let Some((command, sn)) = query_fields(&message.body, &self.cfg.device_id) else {
            let _ = self.send(&reply(message, "400 Bad Request")).await;
            return;
        };
        let id = &self.cfg.device_id;
        let name = xml_name(&self.name);
        let data = match command.as_str() {
            "Catalog" => format!(
                "<SumNum>1</SumNum><DeviceList Num=\"1\"><Item><DeviceID>{id}</DeviceID><Name>{name}</Name><Manufacturer>VideoSim</Manufacturer><Model>EmbeddedH264</Model><Owner>VideoSim</Owner><CivilCode>{}</CivilCode><Address>Lab</Address><Parental>0</Parental><SafetyWay>0</SafetyWay><RegisterWay>1</RegisterWay><Secrecy>0</Secrecy><Status>ON</Status></Item></DeviceList>",
                &id[..6]
            ),
            "DeviceInfo" => format!(
                "<Result>OK</Result><DeviceName>{name}</DeviceName><Manufacturer>VideoSim</Manufacturer><Model>EmbeddedH264</Model><Firmware>0.1</Firmware><Channel>1</Channel>"
            ),
            _ => {
                let _ = self.send(&reply(message, "501 Not Implemented")).await;
                return;
            }
        };
        let body = format!(
            "<Response><CmdType>{command}</CmdType><SN>{sn}</SN><DeviceID>{id}</DeviceID>{data}</Response>"
        );
        let _ = self.send(&reply(message, "200 OK")).await;
        let cseq = self.next_cseq();
        let response = self.xml_message(cseq, &body);
        let _ = self.send(&response).await;
    }

    fn xml_message(&self, cseq: u32, xml: &str) -> SipMessage {
        let local = self.local;
        let id = &self.cfg.device_id;
        let domain = &self.operator.domain;
        let platform_id = &self.operator.platform_id;
        let uri = format!("sip:{platform_id}@{domain}");
        let body = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n{xml}");
        let headers = [
            (
                "Via",
                format!("SIP/2.0/UDP {local};rport;branch={}", random_branch()),
            ),
            ("From", format!("<sip:{id}@{domain}>;tag={}", random_tag())),
            ("To", format!("<{uri}>")),
            (
                "Call-ID",
                format!("{:016x}@{}", rand::random::<u64>(), local.ip()),
            ),
            ("CSeq", format!("{cseq} MESSAGE")),
            ("Max-Forwards", "70".into()),
            ("Content-Type", "Application/MANSCDP+xml".into()),
            ("Content-Length", body.len().to_string()),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect();
        SipMessage {
            start_line: format!("MESSAGE {uri} SIP/2.0"),
            method: Some(SipMethod::Message),
            status_code: None,
            uri: Some(uri),
            version: "SIP/2.0".into(),
            headers,
            body,
        }
    }

    async fn invite(&mut self, message: &SipMessage, cseq: u32) {
        if let Some(stream) = self.stream.as_ref() {
            if stream.invite.matches(message) {
                let _ = self.send(&stream.response).await;
            } else {
                let _ = self.send(&reply(message, "486 Busy Here")).await;
            }
            return;
        }
        let offered = media_offer(message, self.operator.upstream);
        let Some((destination, ssrc)) = offered else {
            let _ = self.send(&reply(message, "488 Not Acceptable Here")).await;
            return;
        };
        let Some(from_tag) = message.get_header("From").and_then(|v| parameter(v, "tag")) else {
            let _ = self.send(&reply(message, "400 Bad Request")).await;
            return;
        };
        if message
            .get_header("To")
            .and_then(|v| parameter(v, "tag"))
            .is_some()
        {
            let _ = self
                .send(&reply(message, "481 Call/Transaction Does Not Exist"))
                .await;
            return;
        }
        let Some(invite) = transaction(message) else {
            return;
        };
        let media = async {
            let media = UdpSocket::bind(SocketAddrV4::new(*self.local.ip(), 0)).await?;
            media.connect(destination).await?;
            Ok::<_, io::Error>(media)
        }
        .await;
        let Ok(socket) = media else {
            let _ = self
                .send(&reply(message, "500 Server Internal Error"))
                .await;
            return;
        };
        let Ok(media_addr) = socket.local_addr() else {
            return;
        };
        let id = &self.cfg.device_id;
        let ip = self.local.ip();
        let port = media_addr.port();
        let tag = rand::random::<u32>();
        let sdp = format!(
            "v=0\r\no={id} 0 0 IN IP4 {ip}\r\ns=Play\r\nc=IN IP4 {ip}\r\nt=0 0\r\nm=video {port} RTP/AVP 96\r\na=sendonly\r\na=rtpmap:96 PS/90000\r\ny={ssrc:010}\r\n"
        );
        let response = build_invite_response(
            message,
            id,
            &sdp,
            tag,
            cseq,
            &ip.to_string(),
            self.local.port(),
        );
        if self.send(&response).await.is_ok() {
            self.stream = Some(Stream {
                invite,
                invite_cseq: cseq,
                from_tag: from_tag.to_owned(),
                to_tag: tag.to_string(),
                response,
                socket,
                packetizer: RtpPacketizer::new(rand::random(), ssrc),
                acked: false,
                deadline: Instant::now() + ACK_WINDOW,
                index: 0,
                timestamp: 0,
            });
        }
    }

    async fn send(&self, message: &SipMessage) -> io::Result<()> {
        timeout(
            SEND_WINDOW,
            self.socket.send(message.serialize().as_bytes()),
        )
        .await??;
        Ok(())
    }
}

struct Stream {
    invite: Transaction,
    invite_cseq: u32,
    from_tag: String,
    to_tag: String,
    response: SipMessage,
    socket: UdpSocket,
    packetizer: RtpPacketizer,
    acked: bool,
    deadline: Instant,
    index: usize,
    timestamp: u64,
}

impl Stream {
    fn matches(&self, message: &SipMessage) -> bool {
        message.get_header("Call-ID") == Some(self.invite.call_id.as_str())
            && message.get_header("From").and_then(|v| parameter(v, "tag"))
                == Some(self.from_tag.as_str())
            && message.get_header("To").and_then(|v| parameter(v, "tag"))
                == Some(self.to_tag.as_str())
    }

    async fn frame(&mut self) -> io::Result<()> {
        let unit = &sample()[self.index];
        let ps = mux_h264_to_ps(
            &unit.nalus,
            unit.is_key_frame,
            self.timestamp,
            self.timestamp,
        );
        let packets = self.packetizer.program_stream(&ps, self.timestamp as u32);
        timeout(SEND_WINDOW, async {
            for packet in packets {
                self.socket.send(&packet).await?;
            }
            Ok::<_, io::Error>(())
        })
        .await??;
        self.index = (self.index + 1) % sample().len();
        self.timestamp += u64::from(RTP_TICKS_PER_FRAME);
        Ok(())
    }
}

fn transaction(message: &SipMessage) -> Option<Transaction> {
    parameter(message.get_header("Via")?, "branch")?;
    Some(Transaction::new(message))
}

fn parameter<'a>(header: &'a str, key: &str) -> Option<&'a str> {
    header.split(';').skip(1).find_map(|part| {
        let (name, value) = part.trim().split_once('=')?;
        (name.eq_ignore_ascii_case(key) && !value.is_empty()).then_some(value)
    })
}

fn sequence(message: &SipMessage, expected: SipMethod) -> Option<u32> {
    let mut parts = message.get_header("CSeq")?.split_ascii_whitespace();
    let number = parts.next()?.parse::<u32>().ok()?;
    let method = parts.next()?.parse::<SipMethod>().ok()?;
    (method == expected && number < 0x8000_0000 && parts.next().is_none()).then_some(number)
}

fn parse_sip(bytes: &[u8]) -> Option<SipMessage> {
    let separator = bytes.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
    let mut message = SipMessage::parse(std::str::from_utf8(&bytes[..separator]).ok()?).ok()?;
    let body = &bytes[separator..];
    if message.version != "SIP/2.0"
        || message
            .get_header("Content-Length")
            .is_some_and(|v| v.parse::<usize>().ok() != Some(body.len()))
        || message
            .headers
            .iter()
            .any(|(k, v)| k.chars().chain(v.chars()).any(char::is_control))
    {
        return None;
    }
    message.body = decode_wire_body(body);
    Some(message)
}

fn reply(request: &SipMessage, status: &str) -> SipMessage {
    let mut headers: Vec<_> = request
        .headers
        .iter()
        .filter(|(name, _)| {
            ["Via", "From", "To", "Call-ID", "CSeq"]
                .iter()
                .any(|h| name.eq_ignore_ascii_case(h))
        })
        .cloned()
        .collect();
    for (name, value) in &mut headers {
        if name.eq_ignore_ascii_case("To") && parameter(value, "tag").is_none() {
            value.push_str(&format!(";tag={}", random_tag()));
        }
    }
    headers.push(("Content-Length".into(), "0".into()));
    SipMessage {
        start_line: format!("SIP/2.0 {status}"),
        method: None,
        status_code: None,
        uri: None,
        version: "SIP/2.0".into(),
        headers,
        body: String::new(),
    }
}

fn supported_challenge(message: &SipMessage) -> Option<DigestAuthParams> {
    let mut auth = parse_401_challenge(message).ok()?;
    let allowed = |s: &str| {
        !s.is_empty()
            && s.len() <= 256
            && !s.contains(['"', '\\'])
            && !s.chars().any(char::is_control)
    };
    if !allowed(&auth.realm)
        || !allowed(&auth.nonce)
        || auth.opaque.as_deref().is_some_and(|s| !allowed(s))
        || auth
            .algorithm
            .as_deref()
            .is_some_and(|s| !s.eq_ignore_ascii_case("MD5") && !s.eq_ignore_ascii_case("SHA-256"))
    {
        return None;
    }
    if let Some(qop) = &mut auth.qop {
        if !qop
            .split(',')
            .any(|s| s.trim().eq_ignore_ascii_case("auth"))
        {
            return None;
        }
        *qop = "auth".into();
    }
    Some(auth)
}

fn media_offer(message: &SipMessage, upstream: SocketAddrV4) -> Option<(SocketAddrV4, u32)> {
    if !message
        .get_header("Content-Type")?
        .split(';')
        .next()?
        .trim()
        .eq_ignore_ascii_case("application/sdp")
    {
        return None;
    }
    let offer = SdpSession::parse(&message.body).ok()?;
    if !offer.session_name.eq_ignore_ascii_case("Play")
        || offer.media.len() != 1
        || message
            .body
            .lines()
            .filter(|line| line.trim_start().starts_with("c="))
            .count()
            != 1
    {
        return None;
    }
    let mut connection = offer
        .connection_address
        .as_deref()?
        .split_ascii_whitespace();
    if connection.next() != Some("IN")
        || connection.next() != Some("IP4")
        || connection.next()?.parse::<Ipv4Addr>().ok()? != *upstream.ip()
        || connection.next().is_some()
    {
        return None;
    }
    let media = &offer.media[0];
    if media.media_type != "video"
        || !media.proto.eq_ignore_ascii_case("RTP/AVP")
        || !media.payload_types.contains(&96)
        || media.port < 1024
        || media.attributes.iter().any(|(k, v)| {
            matches!(k.as_str(), "sendonly" | "inactive")
                || (k == "rtpmap"
                    && v.split_ascii_whitespace().next() == Some("96")
                    && !v.eq_ignore_ascii_case("96 PS/90000"))
        })
    {
        return None;
    }
    Some((SocketAddrV4::new(*upstream.ip(), media.port), offer.ssrc?))
}

fn query_fields(body: &str, id: &str) -> Option<(String, u32)> {
    let document = roxmltree::Document::parse(body).ok()?;
    let root = document.root_element();
    if !root.has_tag_name("Query") {
        return None;
    }
    let field = |key| {
        root.children()
            .find(|n| n.has_tag_name(key))
            .and_then(|n| n.text())
            .or_else(|| root.attribute(key))
            .map(str::trim)
    };
    (field("DeviceID")? == id).then_some((field("CmdType")?.to_owned(), field("SN")?.parse().ok()?))
}

fn xml_name(name: &str) -> String {
    let mut out = String::new();
    for c in name
        .chars()
        .filter(|c| !c.is_control() && *c != '\u{fffe}' && *c != '\u{ffff}')
        .take(80)
    {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    if out.is_empty() {
        "VideoSim".into()
    } else {
        out
    }
}

#[cfg(test)]
mod tests;

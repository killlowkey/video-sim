//! GB/T 28181 device simulator supporting global or per-device upstream SIP settings,
//! multi-channel catalog & live streaming, UDP/TCP transport, and custom media/bitrate profiles.

use std::collections::HashMap;
use std::env;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::{Arc, Mutex, RwLock};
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
use sim_media::{BUILTIN_ID, MediaLibrary, RtpPacketizer, StreamProfile};
use sim_sdk::{
    DeviceInstance, DeviceSpec, DriverDescriptor, DriverError, GbSettings, ProtocolDriver,
    RuntimeSnapshot, async_trait,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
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
const CONNECT_WINDOW: Duration = Duration::from_secs(4);
const MAX_SIP: usize = 16384;
const MAX_CHANNELS: u16 = 64;

pub(crate) struct GbDriver {
    pub(crate) settings: Arc<RwLock<GbSettings>>,
    pub(crate) media: Arc<MediaLibrary>,
}

fn default_channels() -> u16 {
    1
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Config {
    pub(crate) device_id: String,
    #[serde(default = "default_channels")]
    pub(crate) channels: u16,
    #[serde(default)]
    pub(crate) transport: Option<String>,
    #[serde(default)]
    pub(crate) upstream: Option<String>,
    #[serde(default)]
    pub(crate) platform_id: Option<String>,
    #[serde(default)]
    pub(crate) domain: Option<String>,
    #[serde(default)]
    pub(crate) password: Option<String>,
    #[serde(default)]
    pub(crate) media_file: Option<String>,
    #[serde(default)]
    pub(crate) fps: Option<u32>,
    #[serde(default)]
    pub(crate) bitrate_kbps: Option<u32>,
}

impl Config {
    fn parse(value: &Value) -> Result<Self, DriverError> {
        let cfg = config::<Self>(value)?;
        if !digits(&cfg.device_id, 20) {
            return Err(DriverError::Invalid(
                "国标设备编码 (device_id) 必须是 20 位纯数字".into(),
            ));
        }
        if !(1..=MAX_CHANNELS).contains(&cfg.channels) {
            return Err(DriverError::Invalid(format!(
                "通道数量须在 1–{MAX_CHANNELS} 之间"
            )));
        }
        if let Some(t) = non_empty(cfg.transport.as_deref()) {
            parse_transport(t)?;
        }
        if let Some(up) = non_empty(cfg.upstream.as_deref()) {
            parse_ipv4_upstream(up)?;
        }
        if let Some(pid) = non_empty(cfg.platform_id.as_deref())
            && !digits(pid, 20)
        {
            return Err(DriverError::Invalid(
                "上级平台编码必须是 20 位纯数字".into(),
            ));
        }
        if let Some(dom) = non_empty(cfg.domain.as_deref())
            && !digits(dom, 10)
        {
            return Err(DriverError::Invalid("SIP 域必须是 10 位纯数字".into()));
        }
        if let Some(fps) = cfg.fps
            && !(1..=60).contains(&fps)
        {
            return Err(DriverError::Invalid("帧率 (fps) 须在 1–60 之间".into()));
        }
        if let Some(bitrate) = cfg.bitrate_kbps
            && bitrate > 16384
        {
            return Err(DriverError::Invalid(
                "目标码率 (bitrate_kbps) 不能超过 16384".into(),
            ));
        }
        Ok(cfg)
    }

    fn channel_ids(&self) -> Vec<String> {
        build_channel_ids(&self.device_id, self.channels)
    }
}

pub(crate) fn build_channel_ids(device_id: &str, channels: u16) -> Vec<String> {
    if channels <= 1 {
        return vec![device_id.to_owned()];
    }
    let prefix = &device_id[..10];
    let base_seq: u64 = device_id[13..].parse().unwrap_or(1);
    (0..u64::from(channels))
        .map(|offset| {
            let seq = (base_seq + offset) % 10_000_000;
            format!("{prefix}132{seq:07}")
        })
        .collect()
}

pub fn validate_gb_settings(settings: &GbSettings) -> Result<(), String> {
    if let Some(up) = non_empty(Some(settings.upstream.as_str())) {
        parse_ipv4_upstream(up).map_err(|e| e.to_string())?;
    }
    if let Some(pid) = non_empty(Some(settings.platform_id.as_str()))
        && !digits(pid, 20)
    {
        return Err("上级平台编码必须是 20 位纯数字".into());
    }
    if let Some(dom) = non_empty(Some(settings.domain.as_str()))
        && !digits(dom, 10)
    {
        return Err("SIP 域必须是 10 位纯数字".into());
    }
    if let Some(t) = non_empty(Some(settings.transport.as_str())) {
        parse_transport(t).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn gb_settings_from_env() -> GbSettings {
    GbSettings {
        upstream: env::var("VIDEOSIM_GB_UPSTREAM").unwrap_or_default(),
        platform_id: env::var("VIDEOSIM_GB_PLATFORM_ID").unwrap_or_default(),
        domain: env::var("VIDEOSIM_GB_DOMAIN").unwrap_or_default(),
        password: env::var("VIDEOSIM_GB_PASSWORD").unwrap_or_default(),
        transport: env::var("VIDEOSIM_GB_TRANSPORT")
            .ok()
            .filter(|v| matches!(v.to_ascii_lowercase().as_str(), "udp" | "tcp"))
            .unwrap_or_else(|| "udp".into()),
    }
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn digits(value: &str, count: usize) -> bool {
    value.len() == count && value.bytes().all(|b| b.is_ascii_digit())
}

fn parse_ipv4_upstream(raw: &str) -> Result<SocketAddrV4, DriverError> {
    raw.parse::<SocketAddrV4>()
        .ok()
        .filter(|addr| {
            let first = addr.ip().octets()[0];
            addr.port() != 0 && first != 0 && first < 224
        })
        .ok_or_else(|| {
            DriverError::Invalid("上级国标地址必须是单播 IPv4:端口（例如 127.0.0.1:5060）".into())
        })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SipTransport {
    Udp,
    Tcp,
}

impl SipTransport {
    fn as_str(self) -> &'static str {
        match self {
            Self::Udp => "udp",
            Self::Tcp => "tcp",
        }
    }

    fn via_proto(self) -> &'static str {
        match self {
            Self::Udp => "UDP",
            Self::Tcp => "TCP",
        }
    }
}

fn parse_transport(raw: &str) -> Result<SipTransport, DriverError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "udp" | "" => Ok(SipTransport::Udp),
        "tcp" => Ok(SipTransport::Tcp),
        _ => Err(DriverError::Invalid("连接协议仅支持 udp 或 tcp".into())),
    }
}

struct Operator {
    upstream: SocketAddrV4,
    platform_id: String,
    domain: String,
    password: Option<String>,
    transport: SipTransport,
}

impl Operator {
    fn resolve(cfg: &Config, global: &GbSettings) -> Result<Self, DriverError> {
        let env_fallback = gb_settings_from_env();
        let pick = |dev: Option<&str>, glob: &str, env_val: &str| -> Option<String> {
            non_empty(dev)
                .or_else(|| non_empty(Some(glob)))
                .or_else(|| non_empty(Some(env_val)))
                .map(str::to_owned)
        };

        let upstream = pick(
            cfg.upstream.as_deref(),
            &global.upstream,
            &env_fallback.upstream,
        );
        let platform_id = pick(
            cfg.platform_id.as_deref(),
            &global.platform_id,
            &env_fallback.platform_id,
        );
        let domain = pick(cfg.domain.as_deref(), &global.domain, &env_fallback.domain);
        let password = pick(
            cfg.password.as_deref(),
            &global.password,
            &env_fallback.password,
        );
        let transport_raw = pick(
            cfg.transport.as_deref(),
            &global.transport,
            &env_fallback.transport,
        );
        Self::parse(upstream, platform_id, domain, password, transport_raw)
    }

    fn parse(
        upstream: Option<String>,
        platform_id: Option<String>,
        domain: Option<String>,
        password: Option<String>,
        transport: Option<String>,
    ) -> Result<Self, DriverError> {
        let upstream = upstream
            .ok_or_else(|| {
                runtime("尚未配置上级国标地址，请在顶部「国标设置」或设备配置中填写 IPv4:端口")
            })
            .and_then(|s| parse_ipv4_upstream(&s).map_err(|e| runtime(e.to_string())))?;
        let platform_id = platform_id.filter(|s| digits(s, 20)).ok_or_else(|| {
            runtime("尚未配置 20 位上级平台编码，请在「国标设置」或设备配置中填写")
        })?;
        let domain = domain.unwrap_or_else(|| platform_id[..10].to_owned());
        if !digits(&domain, 10) {
            return Err(runtime("SIP 域必须是 10 位纯数字"));
        }
        let transport = parse_transport(transport.as_deref().unwrap_or("udp"))
            .map_err(|e| runtime(e.to_string()))?;
        Ok(Self {
            upstream,
            platform_id,
            domain,
            password: password.filter(|s| !s.is_empty()),
            transport,
        })
    }
}

#[derive(Clone, Copy)]
struct Status {
    registered: bool,
    active_streams: usize,
    registration: &'static str,
}

struct GbInstance {
    worker: Worker,
    status: Arc<Mutex<Status>>,
    device_id: String,
    channels: Vec<String>,
    upstream: SocketAddrV4,
    platform_id: String,
    transport: SipTransport,
    local: SocketAddrV4,
    profile: StreamProfile,
}

#[async_trait]
impl ProtocolDriver for GbDriver {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            id: "gb28181".into(),
            name: "GB28181".into(),
            description:
                "GB/T 28181 设备模拟，支持全局或单设备上级平台、多通道、UDP/TCP 连接与自定义码流。"
                    .into(),
            config_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["device_id"],
                "properties": {
                    "device_id": { "type": "string", "pattern": "^[0-9]{20}$" },
                    "channels": { "type": "integer", "minimum": 1, "maximum": MAX_CHANNELS, "default": 1 },
                    "transport": { "type": "string", "enum": ["udp", "tcp"] },
                    "upstream": { "type": "string" },
                    "platform_id": { "type": "string", "pattern": "^[0-9]{20}$" },
                    "domain": { "type": "string", "pattern": "^[0-9]{10}$" },
                    "password": { "type": "string" },
                    "media_file": { "type": "string", "default": BUILTIN_ID },
                    "fps": { "type": "integer", "minimum": 1, "maximum": 60 },
                    "bitrate_kbps": { "type": "integer", "minimum": 0, "maximum": 16384 }
                }
            }),
            actions: vec![],
        }
    }

    fn validate(&self, value: &Value) -> Result<(), DriverError> {
        Config::parse(value).map(|_| ())
    }

    async fn start(&self, spec: DeviceSpec) -> Result<Box<dyn DeviceInstance>, DriverError> {
        let cfg = Config::parse(&spec.config)?;
        let global = self.settings.read().unwrap().clone();
        let operator = Operator::resolve(&cfg, &global)?;
        let clip = self
            .media
            .resolve(cfg.media_file.as_deref())
            .map_err(DriverError::Invalid)?;
        let profile = StreamProfile::new(clip, cfg.fps, cfg.bitrate_kbps);
        Ok(Box::new(start(cfg, spec.name, operator, profile).await?))
    }
}

enum SipLink {
    Udp { socket: UdpSocket, buf: Vec<u8> },
    Tcp { stream: TcpStream, buf: Vec<u8> },
}

impl SipLink {
    async fn connect(operator: &Operator) -> Result<(Self, SocketAddrV4), DriverError> {
        match operator.transport {
            SipTransport::Udp => {
                let socket = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))
                    .await
                    .map_err(runtime)?;
                socket.connect(operator.upstream).await.map_err(runtime)?;
                let std::net::SocketAddr::V4(local) = socket.local_addr().map_err(runtime)? else {
                    return Err(runtime("expected an IPv4 SIP socket"));
                };
                Ok((
                    Self::Udp {
                        socket,
                        buf: vec![0; 65_535],
                    },
                    local,
                ))
            }
            SipTransport::Tcp => {
                let stream = timeout(CONNECT_WINDOW, TcpStream::connect(operator.upstream))
                    .await
                    .map_err(|_| runtime("连接国标 TCP 上级超时"))?
                    .map_err(runtime)?;
                let _ = stream.set_nodelay(true);
                let std::net::SocketAddr::V4(local) = stream.local_addr().map_err(runtime)? else {
                    return Err(runtime("expected an IPv4 SIP TCP socket"));
                };
                Ok((
                    Self::Tcp {
                        stream,
                        buf: Vec::with_capacity(4096),
                    },
                    local,
                ))
            }
        }
    }

    async fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        match self {
            Self::Udp { socket, .. } => {
                timeout(SEND_WINDOW, socket.send(bytes)).await??;
                Ok(())
            }
            Self::Tcp { stream, .. } => {
                timeout(SEND_WINDOW, stream.write_all(bytes)).await??;
                Ok(())
            }
        }
    }

    async fn recv_message(&mut self) -> io::Result<Option<SipMessage>> {
        match self {
            Self::Udp { socket, buf } => {
                let n = socket.recv(buf).await?;
                if n > MAX_SIP {
                    return Ok(None);
                }
                Ok(parse_sip(&buf[..n]))
            }
            Self::Tcp { stream, buf } => loop {
                if let Some(msg) = extract_tcp_sip(buf) {
                    return Ok(Some(msg));
                }
                if buf.len() > MAX_SIP * 2 {
                    buf.clear();
                }
                let mut tmp = [0u8; 4096];
                let n = stream.read(&mut tmp).await?;
                if n == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "SIP TCP peer closed connection",
                    ));
                }
                buf.extend_from_slice(&tmp[..n]);
            },
        }
    }
}

fn extract_tcp_sip(buf: &mut Vec<u8>) -> Option<SipMessage> {
    let sep = buf.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
    let header_str = std::str::from_utf8(&buf[..sep]).ok()?;
    let content_len = header_str
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k.trim().eq_ignore_ascii_case("Content-Length") {
                v.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    if content_len > MAX_SIP {
        buf.clear();
        return None;
    }
    if buf.len() < sep + content_len {
        return None;
    }
    let frame: Vec<u8> = buf.drain(..sep + content_len).collect();
    parse_sip(&frame)
}

async fn start(
    cfg: Config,
    name: String,
    operator: Operator,
    profile: StreamProfile,
) -> Result<GbInstance, DriverError> {
    let (link, local) = SipLink::connect(&operator).await?;
    let status = Arc::new(Mutex::new(Status {
        registered: false,
        active_streams: 0,
        registration: "registering",
    }));
    let device_id = cfg.device_id.clone();
    let channels = cfg.channel_ids();
    let upstream = operator.upstream;
    let platform_id = operator.platform_id.clone();
    let transport = operator.transport;
    let endpoint = Endpoint {
        link,
        local,
        operator,
        cfg,
        channels: channels.clone(),
        name,
        profile: profile.clone(),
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
        streams: HashMap::new(),
    };
    let worker = Worker::spawn(move |stop| endpoint.run(stop));
    Ok(GbInstance {
        worker,
        status,
        device_id,
        channels,
        upstream,
        platform_id,
        transport,
        local,
        profile,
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
                "device_id": self.device_id,
                "channels": self.channels.len(),
                "channel_ids": self.channels,
                "upstream": self.upstream.to_string(),
                "platform_id": self.platform_id,
                "local_sip": self.local.to_string(),
                "registration": if stopped { "stopped" } else { state.registration },
                "registered": !stopped && state.registered,
                "streaming": !stopped && state.active_streams > 0,
                "active_streams": if stopped { 0 } else { state.active_streams },
                "transport": self.transport.as_str(),
                "codec": "H264/PS",
                "media_file": self.profile.clip.id,
                "fps": self.profile.fps,
                "bitrate_kbps": self.profile.effective_bitrate_kbps()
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
    link: SipLink,
    local: SocketAddrV4,
    operator: Operator,
    cfg: Config,
    channels: Vec<String>,
    name: String,
    profile: StreamProfile,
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
    streams: HashMap<String, Stream>,
}

impl Endpoint {
    async fn run(mut self, mut stop: oneshot::Receiver<()>) -> Result<(), DriverError> {
        let mut tick = interval(self.profile.frame_period());
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = &mut stop => break,
                result = self.link.recv_message() => {
                    match result {
                        Ok(Some(message)) => self.handle(message).await,
                        Ok(None) => {},
                        Err(_) => {
                            if self.operator.transport == SipTransport::Tcp {
                                self.retry_registration();
                                tokio::time::sleep(Duration::from_secs(1)).await;
                                if let Ok((new_link, new_local)) = SipLink::connect(&self.operator).await {
                                    self.link = new_link;
                                    self.local = new_local;
                                }
                            } else {
                                tokio::time::sleep(self.profile.frame_period()).await;
                            }
                        }
                    }
                }
                _ = tick.tick() => self.tick().await,
            }
        }
        self.streams.clear();
        if self.registered {
            let _ = timeout(Duration::from_secs(1), self.deregister()).await;
        }
        Ok(())
    }

    fn active_stream_count(&self) -> usize {
        self.streams.values().filter(|s| s.acked).count()
    }

    fn set_status(&self, registration: &'static str) {
        let mut status = self.status.lock().unwrap();
        status.registered = self.registered;
        status.active_streams = self.active_stream_count();
        status.registration = registration;
    }

    fn update_stream_status(&self) {
        self.status.lock().unwrap().active_streams = self.active_stream_count();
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

        let mut dead = Vec::new();
        for (call_id, stream) in &mut self.streams {
            if now >= stream.deadline
                || (stream.acked && stream.frame(&self.profile).await.is_err())
            {
                dead.push(call_id.clone());
            }
        }
        if !dead.is_empty() {
            for id in dead {
                self.streams.remove(&id);
            }
            self.update_stream_status();
        }
    }

    fn retry_registration(&mut self) {
        self.registered = false;
        self.streams.clear();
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
        for (key, value) in &mut message.headers {
            if key == "To" {
                *value = aor.clone();
            } else if key == "Via" && self.operator.transport == SipTransport::Tcp {
                *value = value.replacen("SIP/2.0/UDP", "SIP/2.0/TCP", 1);
            } else if key == "Contact" && self.operator.transport == SipTransport::Tcp {
                *value = format!("<sip:{}@{};transport=tcp>", self.cfg.device_id, self.local);
            }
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

    async fn deregister(&mut self) -> io::Result<()> {
        let message = self.register_message(0, None);
        self.send(&message).await?;
        let tx = Transaction::new(&message);
        loop {
            let Some(response) = self.link.recv_message().await? else {
                continue;
            };
            if !(tx.matches(&response) && response.method.is_none()) {
                continue;
            }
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

    fn owns_uri(&self, uri: &str) -> Option<String> {
        let id = uri
            .strip_prefix("sip:")
            .and_then(|s| s.split_once('@'))
            .map(|(id, _)| id)?;
        if id == self.cfg.device_id || self.channels.iter().any(|ch| ch == id) {
            Some(id.to_owned())
        } else {
            None
        }
    }

    async fn handle(&mut self, message: SipMessage) {
        let Some(method) = message.method else {
            self.handle_response(message).await;
            return;
        };
        let Some(target_id) = message.uri.as_deref().and_then(|u| self.owns_uri(u)) else {
            return;
        };
        if ["Via", "From", "To", "Call-ID", "CSeq"]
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
            SipMethod::Invite => self.invite(&message, cseq, &target_id).await,
            SipMethod::Ack => {
                if let Some(call_id) = message.get_header("Call-ID")
                    && let Some(stream) = self.streams.get_mut(call_id)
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
                let call_id = message.get_header("Call-ID").unwrap_or_default().to_owned();
                let matched = self
                    .streams
                    .get(&call_id)
                    .is_some_and(|s| s.matches(&message) && s.acked && cseq > s.invite_cseq);
                if matched {
                    self.streams.remove(&call_id);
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
        let channel_count = self.channels.len();
        let data = match command.as_str() {
            "Catalog" => {
                let mut items = String::new();
                for (idx, ch_id) in self.channels.iter().enumerate() {
                    let ch_name = if channel_count == 1 {
                        name.clone()
                    } else {
                        format!("{name}-CH{:02}", idx + 1)
                    };
                    items.push_str(&format!(
                        "<Item><DeviceID>{ch_id}</DeviceID><Name>{ch_name}</Name><Manufacturer>VideoSim</Manufacturer><Model>EmbeddedH264</Model><Owner>VideoSim</Owner><CivilCode>{}</CivilCode><Address>Lab</Address><Parental>0</Parental><ParentID>{id}</ParentID><SafetyWay>0</SafetyWay><RegisterWay>1</RegisterWay><Secrecy>0</Secrecy><Status>ON</Status></Item>",
                        &ch_id[..6]
                    ));
                }
                format!(
                    "<SumNum>{channel_count}</SumNum><DeviceList Num=\"{channel_count}\">{items}</DeviceList>"
                )
            }
            "DeviceInfo" => format!(
                "<Result>OK</Result><DeviceName>{name}</DeviceName><Manufacturer>VideoSim</Manufacturer><Model>EmbeddedH264</Model><Firmware>0.1</Firmware><Channel>{channel_count}</Channel>"
            ),
            "DeviceStatus" => {
                "<Result>OK</Result><Online>ONLINE</Online><Status>OK</Status>".into()
            }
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
                format!(
                    "SIP/2.0/{} {local};rport;branch={}",
                    self.operator.transport.via_proto(),
                    random_branch()
                ),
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

    async fn invite(&mut self, message: &SipMessage, cseq: u32, target_id: &str) {
        let call_id = message.get_header("Call-ID").unwrap_or_default().to_owned();
        if let Some(existing) = self.streams.get(&call_id) {
            if existing.invite.matches(message) {
                let _ = self.send(&existing.response.clone()).await;
            } else {
                let _ = self.send(&reply(message, "486 Busy Here")).await;
            }
            return;
        }
        if self.streams.len() >= self.channels.len() {
            let _ = self.send(&reply(message, "486 Busy Here")).await;
            return;
        }
        let offered = media_offer(message, self.operator.upstream);
        let Some((destination, ssrc, is_tcp_media)) = offered else {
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

        let (media_sink, port, media_proto, extra_sdp) = if is_tcp_media {
            let Ok(Ok(tcp)) = timeout(CONNECT_WINDOW, TcpStream::connect(destination)).await else {
                let _ = self
                    .send(&reply(message, "500 Server Internal Error"))
                    .await;
                return;
            };
            let _ = tcp.set_nodelay(true);
            let Ok(local_addr) = tcp.local_addr() else {
                return;
            };
            (
                MediaSink::Tcp(tcp),
                local_addr.port(),
                "TCP/RTP/AVP",
                "a=setup:active\r\na=connection:new\r\n",
            )
        } else {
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
            (MediaSink::Udp(socket), media_addr.port(), "RTP/AVP", "")
        };

        let ip = self.local.ip();
        let tag = rand::random::<u32>();
        let bitrate = self.profile.effective_bitrate_kbps();
        let sdp = format!(
            "v=0\r\no={target_id} 0 0 IN IP4 {ip}\r\ns=Play\r\nc=IN IP4 {ip}\r\nb=AS:{bitrate}\r\nt=0 0\r\nm=video {port} {media_proto} 96\r\na=sendonly\r\na=rtpmap:96 PS/90000\r\n{extra_sdp}y={ssrc:010}\r\n"
        );
        let response = build_invite_response(
            message,
            target_id,
            &sdp,
            tag,
            cseq,
            &ip.to_string(),
            self.local.port(),
        );
        if self.send(&response).await.is_ok() {
            self.streams.insert(
                call_id,
                Stream {
                    invite,
                    invite_cseq: cseq,
                    from_tag: from_tag.to_owned(),
                    to_tag: tag.to_string(),
                    response,
                    sink: media_sink,
                    packetizer: RtpPacketizer::new(rand::random(), ssrc),
                    acked: false,
                    deadline: Instant::now() + ACK_WINDOW,
                    index: 0,
                    timestamp: 0,
                },
            );
        }
    }

    async fn send(&mut self, message: &SipMessage) -> io::Result<()> {
        self.link.send(message.serialize().as_bytes()).await
    }
}

enum MediaSink {
    Udp(UdpSocket),
    Tcp(TcpStream),
}

impl MediaSink {
    async fn send_packet(&mut self, packet: &[u8]) -> io::Result<()> {
        match self {
            Self::Udp(socket) => {
                socket.send(packet).await?;
                Ok(())
            }
            Self::Tcp(stream) => {
                let len = u16::try_from(packet.len()).unwrap_or(u16::MAX);
                stream.write_all(&len.to_be_bytes()).await?;
                stream.write_all(&packet[..usize::from(len)]).await
            }
        }
    }
}

struct Stream {
    invite: Transaction,
    invite_cseq: u32,
    from_tag: String,
    to_tag: String,
    response: SipMessage,
    sink: MediaSink,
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

    async fn frame(&mut self, profile: &StreamProfile) -> io::Result<()> {
        let (nalus, is_key_frame) = profile.frame_nalus(self.index);
        let slices: Vec<&[u8]> = nalus.iter().map(Vec::as_slice).collect();
        let ps = mux_h264_to_ps(&slices, is_key_frame, self.timestamp, self.timestamp);
        let packets = self.packetizer.program_stream(&ps, self.timestamp as u32);
        timeout(SEND_WINDOW, async {
            for packet in packets {
                self.sink.send_packet(&packet).await?;
            }
            Ok::<_, io::Error>(())
        })
        .await??;
        self.index = (self.index + 1) % profile.clip.units.len();
        self.timestamp += u64::from(profile.rtp_ticks_per_frame());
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

fn media_offer(message: &SipMessage, upstream: SocketAddrV4) -> Option<(SocketAddrV4, u32, bool)> {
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
    let is_tcp = media.proto.eq_ignore_ascii_case("TCP/RTP/AVP");
    if media.media_type != "video"
        || (!media.proto.eq_ignore_ascii_case("RTP/AVP") && !is_tcp)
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
    Some((
        SocketAddrV4::new(*upstream.ip(), media.port),
        offer.ssrc?,
        is_tcp,
    ))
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

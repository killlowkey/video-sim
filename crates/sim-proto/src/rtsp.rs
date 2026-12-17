//! Loopback-only RTSP/1.0 server for the embedded H.264 stream. No forwarding,
//! URLs in device config, or server-initiated media connections.

use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::{Value, json};
use sim_media::{
    FRAME_PERIOD, RTP_HEADER_LEN, RTP_PAYLOAD_TYPE, RTP_TICKS_PER_FRAME, RtpPacketizer, h264_fmtp,
    sample,
};
use sim_sdk::{
    DeviceInstance, DeviceSpec, DriverDescriptor, DriverError, ProtocolDriver, RuntimeSnapshot,
    async_trait,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, tcp::OwnedReadHalf, tcp::OwnedWriteHalf};
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio::time::{MissedTickBehavior, interval, timeout};

use crate::{Worker, config, runtime};

const MAX_CLIENTS: usize = 8;
const MAX_HEADER: usize = 8192;
const MAX_BODY: usize = 8192;
const CLIENT_TIMEOUT: Duration = Duration::from_secs(65);
const WRITE_TIMEOUT: Duration = Duration::from_secs(3);
const METHODS: &str = "OPTIONS, DESCRIBE, SETUP, PLAY, TEARDOWN, GET_PARAMETER";

pub(crate) struct RtspDriver;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    port: u16,
}

struct RtspInstance {
    worker: Worker,
    url: String,
}

#[async_trait]
impl ProtocolDriver for RtspDriver {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            id: "rtsp".into(),
            name: "RTSP".into(),
            description: "Loopback RTSP with an embedded H.264 live stream (TCP interleaved)."
                .into(),
            config_schema: json!({
                "type": "object", "additionalProperties": false,
                "properties": { "port": { "type": "integer", "minimum": 0, "maximum": 65535, "default": 0 } }
            }),
            actions: vec![],
        }
    }

    fn validate(&self, value: &Value) -> Result<(), DriverError> {
        config::<Config>(value).map(|_| ())
    }

    async fn start(&self, spec: DeviceSpec) -> Result<Box<dyn DeviceInstance>, DriverError> {
        let settings = config::<Config>(&spec.config)?;
        let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, settings.port);
        let listener = TcpListener::bind(addr).await.map_err(runtime)?;
        let url = format!("rtsp://{}/live", listener.local_addr().map_err(runtime)?);
        let base = url.clone();
        let worker = Worker::spawn(move |stop| serve(listener, base, stop));
        Ok(Box::new(RtspInstance { worker, url }))
    }
}

#[async_trait]
impl DeviceInstance for RtspInstance {
    async fn snapshot(&self) -> RuntimeSnapshot {
        RuntimeSnapshot {
            status: if self.worker.finished().await {
                "stopped"
            } else {
                "running"
            }
            .into(),
            details: json!({"url": self.url, "transport": "tcp-interleaved", "codec": "H264"}),
        }
    }

    async fn action(&self, action: &str, _params: Value) -> Result<Value, DriverError> {
        Err(DriverError::Unsupported(action.into()))
    }

    async fn stop(&self) -> Result<(), DriverError> {
        self.worker.stop().await
    }
}

async fn serve(
    listener: TcpListener,
    url: String,
    mut stop: oneshot::Receiver<()>,
) -> Result<(), DriverError> {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            _ = &mut stop => break,
            _ = clients.join_next(), if !clients.is_empty() => {},
            accepted = listener.accept() => {
                let (stream, _) = accepted.map_err(runtime)?;
                if clients.len() < MAX_CLIENTS {
                    let base = url.clone();
                    clients.spawn(async move { let _ = client(stream, &base).await; });
                }
            }
        }
    }
    clients.shutdown().await;
    Ok(())
}

struct Request {
    method: String,
    target: String,
    seq: u32,
    headers: HashMap<String, String>,
}

async fn read_request(reader: &mut BufReader<OwnedReadHalf>) -> io::Result<Request> {
    loop {
        // Interleaved client RTCP is bounded and discarded; it never influences the send target.
        if reader.fill_buf().await?.first() != Some(&b'$') {
            break;
        }
        let mut prefix = [0; 4];
        reader.read_exact(&mut prefix).await?;
        let len = usize::from(u16::from_be_bytes([prefix[2], prefix[3]]));
        discard(reader, len).await?;
    }

    let mut buf = Vec::new();
    let mut limited = (&mut *reader).take(MAX_HEADER as u64);
    loop {
        let offset = buf.len();
        if limited.read_until(b'\n', &mut buf).await? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "incomplete RTSP header",
            ));
        }
        if buf[offset..] == *b"\r\n" {
            break;
        }
    }
    let header = std::str::from_utf8(&buf).map_err(io::Error::other)?;
    let mut lines = header.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split_ascii_whitespace();
    let method = first.next().ok_or_else(bad_request)?.to_owned();
    let target = first.next().ok_or_else(bad_request)?.to_owned();
    if first.next() != Some("RTSP/1.0") || first.next().is_some() {
        return Err(bad_request());
    }
    let mut headers = HashMap::new();
    for line in lines.take_while(|line| !line.is_empty()) {
        let (key, value) = line.split_once(':').ok_or_else(bad_request)?;
        if headers
            .insert(key.trim().to_ascii_lowercase(), value.trim().to_owned())
            .is_some()
        {
            return Err(bad_request());
        }
    }
    let seq = headers
        .get("cseq")
        .and_then(|v| v.parse().ok())
        .ok_or_else(bad_request)?;
    if let Some(len) = headers.get("content-length") {
        discard(reader, len.parse().map_err(|_| bad_request())?).await?;
    }
    Ok(Request {
        method,
        target,
        seq,
        headers,
    })
}

fn bad_request() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid RTSP request")
}

async fn discard(reader: &mut BufReader<OwnedReadHalf>, len: usize) -> io::Result<()> {
    if len > MAX_BODY {
        return Err(bad_request());
    }
    let mut buf = [0; MAX_BODY];
    reader.read_exact(&mut buf[..len]).await?;
    Ok(())
}

async fn write(writer: &mut OwnedWriteHalf, data: &[u8]) -> io::Result<()> {
    timeout(WRITE_TIMEOUT, writer.write_all(data)).await?
}

async fn respond(
    writer: &mut OwnedWriteHalf,
    seq: u32,
    status: &str,
    extra: &str,
    body: &str,
) -> io::Result<()> {
    let result = format!(
        "RTSP/1.0 {status}\r\nCSeq: {seq}\r\nServer: video-sim\r\n{extra}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    write(writer, result.as_bytes()).await
}

fn path(target: &str) -> &str {
    if let Some((_, part)) = target
        .strip_prefix("rtsp://")
        .and_then(|uri| uri.split_once('/'))
    {
        // Slice out the slash too. Host is never used to route anything.
        &target[target.len() - part.len() - 1..]
    } else {
        target
    }
}

fn channels(transport: &str) -> Option<(u8, u8)> {
    for alternative in transport.split(',') {
        let mut fields = alternative.trim().split(';').map(str::trim);
        if !fields
            .next()
            .is_some_and(|f| f.eq_ignore_ascii_case("RTP/AVP/TCP"))
        {
            continue;
        }
        let mut channels = None;
        let mut valid = true;
        for field in fields {
            if field.eq_ignore_ascii_case("multicast") {
                valid = false;
            }
            if let Some((name, value)) = field.split_once('=')
                && name.eq_ignore_ascii_case("interleaved")
            {
                let pair = value
                    .split_once('-')
                    .and_then(|(a, b)| Some((a.parse::<u8>().ok()?, b.parse::<u8>().ok()?)));
                if !pair.is_some_and(|(a, b)| a.checked_add(1) == Some(b)) || channels.is_some() {
                    valid = false;
                }
                channels = pair;
            }
        }
        if valid {
            return channels.or(Some((0, 1)));
        }
    }
    None
}

struct Stream {
    channels: (u8, u8),
    session: String,
    packetizer: RtpPacketizer,
    timestamp: u32,
    index: usize,
    packets: u32,
    octets: u32,
    playing: bool,
}

impl Stream {
    fn new(channels: (u8, u8)) -> Self {
        Self {
            channels,
            session: format!("{:016x}", rand::random::<u64>()),
            packetizer: RtpPacketizer::new(rand::random(), rand::random()),
            timestamp: rand::random(),
            index: 0,
            packets: 0,
            octets: 0,
            playing: false,
        }
    }

    fn matches(&self, request: &Request) -> bool {
        request
            .headers
            .get("session")
            .is_some_and(|s| s.split(';').next() == Some(self.session.as_str()))
    }

    fn advance(&mut self, out: &mut Vec<u8>) {
        let index = self.index;
        for packet in self
            .packetizer
            .h264(&sample()[index % sample().len()], self.timestamp)
        {
            interleave(out, self.channels.0, &packet);
            self.packets = self.packets.wrapping_add(1);
            self.octets = self
                .octets
                .wrapping_add((packet.len() - RTP_HEADER_LEN) as u32);
        }
        if index.is_multiple_of(usize::try_from(sim_media::FPS).unwrap() * 5) {
            interleave(out, self.channels.1, &self.sender_report());
        }
        self.timestamp = self.timestamp.wrapping_add(RTP_TICKS_PER_FRAME);
        self.index = index.wrapping_add(1);
    }

    fn sender_report(&self) -> Vec<u8> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let seconds = (now.as_secs() + 2_208_988_800) as u32;
        let fraction = ((u64::from(now.subsec_nanos()) << 32) / 1_000_000_000) as u32;
        let words = [
            self.packetizer.ssrc,
            seconds,
            fraction,
            self.timestamp,
            self.packets,
            self.octets,
        ];
        let mut report = vec![0x80, 200, 0, 6]; // Sender Report
        report.extend(words.into_iter().flat_map(u32::to_be_bytes));
        report.extend([0x81, 202, 0, 4]); // SDES, one 16-byte chunk
        report.extend(self.packetizer.ssrc.to_be_bytes());
        report.extend(b"\x01\x08videosim\x00\x00");
        report
    }
}

fn interleave(out: &mut Vec<u8>, channel: u8, packet: &[u8]) {
    out.extend_from_slice(&[b'$', channel]);
    out.extend_from_slice(&(packet.len() as u16).to_be_bytes());
    out.extend_from_slice(packet);
}

async fn client(stream: TcpStream, base: &str) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let (read, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read);
    let mut stream: Option<Stream> = None;
    let mut ticker = interval(FRAME_PERIOD);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut out = Vec::new();
    loop {
        let request = {
            let request = timeout(CLIENT_TIMEOUT, read_request(&mut reader));
            tokio::pin!(request);
            loop {
                tokio::select! {
                    result = &mut request => break result??,
                    _ = ticker.tick(), if stream.as_ref().is_some_and(|s| s.playing) => {
                        out.clear();
                        stream.as_mut().unwrap().advance(&mut out);
                        write(&mut writer, &out).await?;
                    }
                }
            }
        };
        let cseq = request.seq;
        let target = path(&request.target);
        let aggregate = matches!(target, "/live" | "/live/");
        let track = target == "/live/trackID=0";
        let session = stream.as_mut().filter(|s| s.matches(&request));
        match request.method.as_str() {
            "OPTIONS" if aggregate || track || target == "*" => {
                respond(
                    &mut writer,
                    cseq,
                    "200 OK",
                    &format!("Public: {METHODS}\r\n"),
                    "",
                )
                .await?;
            }
            _ if !aggregate && !track => {
                respond(&mut writer, cseq, "404 Not Found", "", "").await?;
            }
            "DESCRIBE" if aggregate => {
                let sdp = format!(
                    "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=Video-Sim\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\na=control:*\r\na=range:npt=0-\r\nm=video 0 RTP/AVP {RTP_PAYLOAD_TYPE}\r\na=rtpmap:{RTP_PAYLOAD_TYPE} H264/90000\r\na=fmtp:{RTP_PAYLOAD_TYPE} {}\r\na=control:trackID=0\r\n",
                    h264_fmtp()
                );
                respond(
                    &mut writer,
                    cseq,
                    "200 OK",
                    &format!("Content-Type: application/sdp\r\nContent-Base: {base}/\r\n"),
                    &sdp,
                )
                .await?;
            }
            "SETUP" if track => {
                let Some(pair) = request
                    .headers
                    .get("transport")
                    .and_then(|value| channels(value))
                else {
                    respond(&mut writer, cseq, "461 Unsupported Transport", "", "").await?;
                    continue;
                };
                if stream.is_some() {
                    respond(
                        &mut writer,
                        cseq,
                        "455 Method Not Valid in This State",
                        "",
                        "",
                    )
                    .await?;
                    continue;
                }
                if request.headers.contains_key("session") {
                    respond(&mut writer, cseq, "454 Session Not Found", "", "").await?;
                    continue;
                }
                let new = Stream::new(pair);
                let (rtp, rtcp) = pair;
                let transport = format!(
                    "Transport: RTP/AVP/TCP;unicast;interleaved={rtp}-{rtcp};ssrc={:08X}\r\nSession: {};timeout={}\r\n",
                    new.packetizer.ssrc,
                    new.session,
                    CLIENT_TIMEOUT.as_secs()
                );
                respond(&mut writer, cseq, "200 OK", &transport, "").await?;
                stream = Some(new);
            }
            "PLAY" if aggregate => {
                let Some(session) = session else {
                    respond(&mut writer, cseq, "454 Session Not Found", "", "").await?;
                    continue;
                };
                let info = format!(
                    "Session: {}\r\nRange: npt=0.000-\r\nRTP-Info: url={base}/trackID=0;seq={};rtptime={}\r\n",
                    session.session,
                    session.packetizer.next_sequence(),
                    session.timestamp
                );
                respond(&mut writer, cseq, "200 OK", &info, "").await?;
                if !session.playing {
                    ticker.reset_immediately();
                }
                session.playing = true;
            }
            "GET_PARAMETER" | "TEARDOWN" => {
                if let Some(session) = session {
                    respond(
                        &mut writer,
                        cseq,
                        "200 OK",
                        &format!("Session: {}\r\n", session.session),
                        "",
                    )
                    .await?;
                    if request.method == "TEARDOWN" {
                        return Ok(());
                    }
                } else {
                    respond(&mut writer, cseq, "454 Session Not Found", "", "").await?;
                }
            }
            _ => {
                respond(
                    &mut writer,
                    cseq,
                    "405 Method Not Allowed",
                    &format!("Allow: {METHODS}\r\n"),
                    "",
                )
                .await?;
            }
        }
    }
}

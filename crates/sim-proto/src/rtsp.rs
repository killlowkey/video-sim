//! RTSP/1.0 server supporting embedded and uploaded H.264 streams with configurable FPS and bitrate.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sim_media::{
    BUILTIN_ID, MediaLibrary, RTP_HEADER_LEN, RTP_PAYLOAD_TYPE, RtpPacketizer, StreamProfile,
};
use sim_sdk::{
    ActionDescriptor, ConnectedPeer, DeviceInstance, DeviceSpec, DriverDescriptor, DriverError,
    PlatformSettings, ProtocolDriver, RuntimeSnapshot, TrafficMeter, async_trait,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, tcp::OwnedReadHalf, tcp::OwnedWriteHalf};
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio::time::{MissedTickBehavior, interval, timeout};

use crate::{Worker, bind_tcp_v4, config, now_unix_ms, runtime};

const MAX_CLIENTS: usize = 32;
const MAX_HEADER: usize = 8192;
const MAX_BODY: usize = 8192;
const CLIENT_TIMEOUT: Duration = Duration::from_secs(65);
const WRITE_TIMEOUT: Duration = Duration::from_secs(3);
const METHODS: &str = "OPTIONS, DESCRIBE, SETUP, PLAY, TEARDOWN, GET_PARAMETER, PAUSE";
const CHANNEL_OFFLINE: &str = "503 Service Unavailable";
pub(crate) const TOGGLE_CHANNEL_STATUS: &str = "toggle_channel_status";

pub(crate) fn channel_status_action(max_channels: u16) -> ActionDescriptor {
    ActionDescriptor {
        id: TOGGLE_CHANNEL_STATUS.into(),
        description: "设置通道上线或离线；离线会断开该通道的实时拉流。".into(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["channel", "online"],
            "properties": {
                "channel": { "type": "integer", "minimum": 1, "maximum": max_channels, "default": 1 },
                "online": { "type": "boolean", "default": false }
            }
        }),
    }
}

pub(crate) struct RtspDriver {
    pub(crate) media: Arc<MediaLibrary>,
    pub(crate) platform: Arc<RwLock<PlatformSettings>>,
    pub(crate) traffic: Arc<TrafficMeter>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    port: u16,
    #[serde(default)]
    media_file: Option<String>,
    #[serde(default)]
    fps: Option<u32>,
    #[serde(default)]
    bitrate_kbps: Option<u32>,
}

impl Config {
    fn parse(value: &Value) -> Result<Self, DriverError> {
        let cfg = config::<Self>(value)?;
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
}

#[derive(Clone, Serialize)]
pub(crate) struct RtspStreamSnapshot {
    pub(crate) call_id: String,
    pub(crate) channel_id: String,
    pub(crate) stream_type: &'static str,
    pub(crate) protocol: &'static str,
    pub(crate) destination: String,
    pub(crate) ssrc: String,
    pub(crate) codec: &'static str,
    pub(crate) media_file: String,
    pub(crate) fps: u32,
    pub(crate) bitrate_kbps: u32,
    pub(crate) speed: f64,
    pub(crate) paused: bool,
    pub(crate) frames_sent: u64,
    pub(crate) bytes_sent: u64,
    pub(crate) started_at_ms: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StreamSource {
    Live(u16),
    Replay(u16),
}

struct RtspLiveStream {
    call_id: String,
    channel_id: String,
    source: StreamSource,
    destination: String,
    ssrc: String,
    media_file: String,
    fps: u32,
    bitrate_kbps: u32,
    started_at_ms: u64,
    speed_bits: AtomicU64,
    paused: AtomicBool,
    frames_sent: AtomicU64,
    bytes_sent: AtomicU64,
}

struct RtspStreamEntry {
    stats: Arc<RtspLiveStream>,
    // Dropping the entry wakes the client and closes its connection.
    _cancel_on_drop: oneshot::Sender<()>,
}

async fn stream_cancelled(cancel: Option<&mut oneshot::Receiver<()>>) {
    if let Some(cancel) = cancel {
        let _ = cancel.await;
    } else {
        std::future::pending::<()>().await;
    }
}

struct RtspPlayback {
    online: Vec<bool>,
    streams: BTreeMap<u64, RtspStreamEntry>,
}

impl RtspPlayback {
    fn is_online(&self, channel: u16) -> bool {
        channel != 0 && self.online.get(usize::from(channel - 1)) == Some(&true)
    }
}

#[derive(Clone)]
pub(crate) struct RtspChannelStatus {
    // Keep play registration and offline transitions under the same lock.
    playback: Arc<Mutex<RtspPlayback>>,
}

impl RtspChannelStatus {
    pub(crate) fn is_online(&self, channel: u16) -> bool {
        self.playback.lock().unwrap().is_online(channel)
    }

    pub(crate) fn set_online(&self, channel: u16, online: bool) -> Result<(), DriverError> {
        let mut playback = self.playback.lock().unwrap();
        let count = playback.online.len();
        let current = channel
            .checked_sub(1)
            .and_then(|index| playback.online.get_mut(usize::from(index)))
            .ok_or_else(|| DriverError::Invalid(format!("通道须在 1–{count} 之间")))?;
        *current = online;
        if !online {
            playback
                .streams
                .retain(|_, entry| entry.stats.source != StreamSource::Live(channel));
        }
        Ok(())
    }

    pub(crate) fn snapshot(&self) -> Vec<bool> {
        self.playback.lock().unwrap().online.clone()
    }
}

struct RtspPeers {
    next_id: AtomicU64,
    active: Mutex<BTreeMap<u64, ConnectedPeer>>,
    channel_status: RtspChannelStatus,
    traffic: Arc<TrafficMeter>,
}

impl RtspPeers {
    fn new(channels: u16, traffic: Arc<TrafficMeter>) -> Self {
        Self {
            next_id: AtomicU64::new(0),
            active: Mutex::new(BTreeMap::new()),
            channel_status: RtspChannelStatus {
                playback: Arc::new(Mutex::new(RtspPlayback {
                    online: vec![true; usize::from(channels)],
                    streams: BTreeMap::new(),
                })),
            },
            traffic,
        }
    }
    fn register(&self, peer_addr: SocketAddr) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let now = now_unix_ms();
        self.active.lock().unwrap().insert(
            id,
            ConnectedPeer {
                ip: peer_addr.ip().to_string(),
                remote_addr: peer_addr.to_string(),
                protocol: "RTSP".into(),
                role: "已连接".into(),
                active: true,
                connected_at_ms: now,
                last_seen_ms: now,
                detail: None,
            },
        );
        id
    }

    fn update(&self, id: u64, role: Option<&str>, detail: Option<String>) {
        if let Some(peer) = self.active.lock().unwrap().get_mut(&id) {
            peer.last_seen_ms = now_unix_ms();
            if let Some(r) = role {
                peer.role = r.to_owned();
            }
            if detail.is_some() {
                peer.detail = detail;
            }
        }
    }

    fn start_stream(
        &self,
        id: u64,
        call_id: String,
        channel_id: &str,
        source: StreamSource,
        ssrc: u32,
        profile: &StreamProfile,
    ) -> Option<(Arc<RtspLiveStream>, oneshot::Receiver<()>)> {
        let destination = self
            .active
            .lock()
            .unwrap()
            .get(&id)
            .map(|p| p.remote_addr.clone())
            .unwrap_or_default();
        let mut playback = self.channel_status.playback.lock().unwrap();
        if let StreamSource::Live(channel) = source
            && !playback.is_online(channel)
        {
            return None;
        }
        let stats = Arc::new(RtspLiveStream {
            call_id,
            channel_id: channel_id.to_owned(),
            source,
            destination,
            ssrc: format!("{ssrc:08X}"),
            media_file: profile.clip.id.clone(),
            fps: profile.fps,
            bitrate_kbps: profile.effective_bitrate_kbps(),
            started_at_ms: now_unix_ms(),
            speed_bits: AtomicU64::new(1.0f64.to_bits()),
            paused: AtomicBool::new(false),
            frames_sent: AtomicU64::new(0),
            bytes_sent: AtomicU64::new(0),
        });
        let (cancel, cancelled) = oneshot::channel();
        playback.streams.insert(
            id,
            RtspStreamEntry {
                stats: Arc::clone(&stats),
                _cancel_on_drop: cancel,
            },
        );
        Some((stats, cancelled))
    }

    fn stop_stream(&self, id: u64) {
        self.channel_status
            .playback
            .lock()
            .unwrap()
            .streams
            .remove(&id);
    }

    fn stop_stream_by_call_id(&self, call_id: &str) -> bool {
        let mut playback = self.channel_status.playback.lock().unwrap();
        let streams = &mut playback.streams;
        let key = streams
            .iter()
            .find(|(_, entry)| entry.stats.call_id == call_id)
            .map(|(k, _)| *k);
        key.is_some_and(|key| streams.remove(&key).is_some())
    }

    fn remove(&self, id: u64) {
        self.active.lock().unwrap().remove(&id);
        self.stop_stream(id);
    }

    fn snapshot(&self) -> Vec<ConnectedPeer> {
        self.active.lock().unwrap().values().cloned().collect()
    }

    fn stream_snapshots(&self) -> Vec<RtspStreamSnapshot> {
        self.channel_status
            .playback
            .lock()
            .unwrap()
            .streams
            .values()
            .map(|entry| &entry.stats)
            .map(|s| RtspStreamSnapshot {
                call_id: s.call_id.clone(),
                channel_id: s.channel_id.clone(),
                stream_type: match s.source {
                    StreamSource::Live(_) => "Play",
                    StreamSource::Replay(_) => "Playback",
                },
                protocol: "RTSP/TCP",
                destination: s.destination.clone(),
                ssrc: s.ssrc.clone(),
                codec: "H264",
                media_file: s.media_file.clone(),
                fps: s.fps,
                bitrate_kbps: s.bitrate_kbps,
                speed: f64::from_bits(s.speed_bits.load(Ordering::Relaxed)),
                paused: s.paused.load(Ordering::Relaxed),
                frames_sent: s.frames_sent.load(Ordering::Relaxed),
                bytes_sent: s.bytes_sent.load(Ordering::Relaxed),
                started_at_ms: s.started_at_ms,
            })
            .collect()
    }
}

struct RtspPeerGuard {
    peers: Arc<RtspPeers>,
    id: u64,
}

impl Drop for RtspPeerGuard {
    fn drop(&mut self) {
        self.peers.remove(self.id);
    }
}

pub(crate) struct RtspServer {
    pub(crate) worker: Worker,
    pub(crate) port: u16,
    pub(crate) platform: Arc<RwLock<PlatformSettings>>,
    pub(crate) profile: StreamProfile,
    peers: Arc<RtspPeers>,
}

impl RtspServer {
    pub(crate) fn display_host(&self) -> String {
        self.platform.read().unwrap().display_host().to_owned()
    }

    pub(crate) fn url(&self) -> String {
        format!("rtsp://{}:{}/live", self.display_host(), self.port)
    }

    pub(crate) fn channel_status(&self) -> RtspChannelStatus {
        self.peers.channel_status.clone()
    }

    pub(crate) fn toggle_channel_status(&self, params: &Value) -> Result<Value, DriverError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct ToggleInput {
            channel: u16,
            online: bool,
        }
        let input = config::<ToggleInput>(params)?;
        self.channel_status()
            .set_online(input.channel, input.online)?;
        Ok(json!({ "channel": input.channel, "online": input.online }))
    }

    pub(crate) fn connections(&self) -> Vec<ConnectedPeer> {
        self.peers.snapshot()
    }

    pub(crate) fn streams(&self) -> Vec<RtspStreamSnapshot> {
        self.peers.stream_snapshots()
    }

    pub(crate) fn stop_stream(&self, call_id: &str) -> bool {
        self.peers.stop_stream_by_call_id(call_id)
    }

    pub(crate) async fn stop(&self) -> Result<(), DriverError> {
        self.worker.stop().await
    }

    pub(crate) async fn finished(&self) -> bool {
        self.worker.finished().await
    }
}

pub(crate) async fn spawn_rtsp(
    bind_ip: Ipv4Addr,
    port: u16,
    channels: u16,
    profile: StreamProfile,
    platform: Arc<RwLock<PlatformSettings>>,
    traffic: Arc<TrafficMeter>,
) -> Result<RtspServer, DriverError> {
    let addr = SocketAddrV4::new(bind_ip, port);
    let listener = bind_tcp_v4(addr).map_err(runtime)?;
    let bound_port = listener.local_addr().map_err(runtime)?.port();
    let serve_profile = profile.clone();
    let serve_platform = Arc::clone(&platform);
    let channels = channels.max(1);
    let peers = Arc::new(RtspPeers::new(channels, traffic));
    let serve_peers = Arc::clone(&peers);
    let worker = Worker::spawn(move |stop| {
        serve(
            listener,
            bound_port,
            channels,
            serve_profile,
            serve_platform,
            serve_peers,
            stop,
        )
    });
    Ok(RtspServer {
        worker,
        port: bound_port,
        platform,
        profile,
        peers,
    })
}

struct RtspInstance {
    server: RtspServer,
}

#[async_trait]
impl ProtocolDriver for RtspDriver {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            id: "rtsp".into(),
            name: "RTSP".into(),
            description: "RTSP 1.0 H.264 实时推流服务，支持自定义推流文件、帧率与码率。".into(),
            config_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "port": { "type": "integer", "minimum": 0, "maximum": 65535, "default": 0 },
                    "media_file": { "type": "string", "default": BUILTIN_ID },
                    "fps": { "type": "integer", "minimum": 1, "maximum": 60 },
                    "bitrate_kbps": { "type": "integer", "minimum": 0, "maximum": 16384 }
                }
            }),
            actions: vec![channel_status_action(1)],
        }
    }

    fn validate(&self, value: &Value) -> Result<(), DriverError> {
        Config::parse(value).map(|_| ())
    }

    async fn start(&self, spec: DeviceSpec) -> Result<Box<dyn DeviceInstance>, DriverError> {
        let settings = Config::parse(&spec.config)?;
        let clip = self
            .media
            .resolve(settings.media_file.as_deref())
            .map_err(DriverError::Invalid)?;
        let profile = StreamProfile::new(clip, settings.fps, settings.bitrate_kbps);
        let server = spawn_rtsp(
            Ipv4Addr::UNSPECIFIED,
            settings.port,
            1,
            profile,
            Arc::clone(&self.platform),
            Arc::clone(&self.traffic),
        )
        .await?;
        Ok(Box::new(RtspInstance { server }))
    }
}

#[async_trait]
impl DeviceInstance for RtspInstance {
    async fn snapshot(&self) -> RuntimeSnapshot {
        let stopped = self.server.finished().await;
        let connections = if stopped {
            Vec::new()
        } else {
            self.server.connections()
        };
        let streams = if stopped {
            Vec::new()
        } else {
            self.server.streams()
        };
        let url = self.server.url();
        RuntimeSnapshot {
            status: if stopped { "stopped" } else { "running" }.into(),
            details: json!({
                "url": url,
                "stream_urls": [&url],
                "channel_online": self.server.channel_status().snapshot(),
                "port": self.server.port,
                "transport": "tcp-interleaved",
                "codec": "H264",
                "media_file": self.server.profile.clip.id,
                "fps": self.server.profile.fps,
                "bitrate_kbps": self.server.profile.effective_bitrate_kbps(),
                "streaming": !stopped && !streams.is_empty(),
                "active_streams": streams.len(),
                "streams": streams,
                "connection_count": connections.len(),
                "connections": connections
            }),
        }
    }

    async fn action(&self, action: &str, params: Value) -> Result<Value, DriverError> {
        match action {
            TOGGLE_CHANNEL_STATUS => self.server.toggle_channel_status(&params),
            _ => Err(DriverError::Unsupported(action.into())),
        }
    }

    async fn stop(&self) -> Result<(), DriverError> {
        self.server.stop().await
    }

    async fn stop_stream(&self, call_id: &str) -> Result<bool, DriverError> {
        Ok(self.server.stop_stream(call_id))
    }

    fn resolved_config_patch(&self) -> Option<Value> {
        Some(json!({ "port": self.server.port }))
    }
}

async fn serve(
    listener: TcpListener,
    bound_port: u16,
    channels: u16,
    profile: StreamProfile,
    platform: Arc<RwLock<PlatformSettings>>,
    peers: Arc<RtspPeers>,
    mut stop: oneshot::Receiver<()>,
) -> Result<(), DriverError> {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            _ = &mut stop => break,
            _ = clients.join_next(), if !clients.is_empty() => {},
            accepted = listener.accept() => {
                let (stream, peer_addr) = accepted.map_err(runtime)?;
                if clients.len() < MAX_CLIENTS {
                    let host = {
                        let plat = platform.read().unwrap();
                        if let Some(configured) = plat.configured_host() {
                            configured.to_owned()
                        } else if let Ok(local) = stream.local_addr()
                            && !local.ip().is_unspecified()
                        {
                            local.ip().to_string()
                        } else {
                            "127.0.0.1".into()
                        }
                    };
                    let base = format!("rtsp://{host}:{bound_port}");
                    let prof = profile.clone();
                    let peer_id = peers.register(peer_addr);
                    let guard = RtspPeerGuard {
                        peers: Arc::clone(&peers),
                        id: peer_id,
                    };
                    let peer_tracker = Arc::clone(&peers);
                    clients.spawn(async move {
                        let _guard = guard;
                        let _ = client(stream, &base, &host, channels, prof, peer_tracker, peer_id).await;
                    });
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
        &target[target.len() - part.len() - 1..]
    } else {
        target
    }
}

fn match_stream_path(target: &str, channels: u16) -> Option<(StreamSource, bool)> {
    let trailing_track_after_query = target.contains('?') && target.ends_with("/trackID=0");
    let clean = target
        .split('?')
        .next()
        .unwrap_or(target)
        .strip_prefix('/')?;
    let (prefix, rest) = clean.split_once('/').unwrap_or((clean, ""));
    let (channel, track) = match rest {
        "" => (1, trailing_track_after_query),
        "trackID=0" => (1, true),
        _ => {
            let rest = rest.strip_prefix("ch")?;
            let (number, track) = match rest.strip_suffix("/trackID=0") {
                Some(number) => (number, true),
                None => (rest.trim_end_matches('/'), trailing_track_after_query),
            };
            let channel = number
                .parse::<u16>()
                .ok()
                .filter(|n| (1..=channels).contains(n))?;
            (channel, track)
        }
    };
    let source = match prefix {
        "live" => StreamSource::Live(channel),
        "replay" => StreamSource::Replay(channel),
        _ => return None,
    };
    Some((source, track))
}

fn channels(transport: &str) -> Option<(u8, u8)> {
    for alternative in transport.split(',') {
        let mut fields = alternative.trim().split(';').map(str::trim);
        if fields
            .next()
            .is_none_or(|f| !f.eq_ignore_ascii_case("RTP/AVP/TCP"))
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
                if pair.is_none_or(|(a, b)| a.checked_add(1) != Some(b)) || channels.is_some() {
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
    source: StreamSource,
    session: String,
    packetizer: RtpPacketizer,
    profile: StreamProfile,
    timestamp: u32,
    index: usize,
    packets: u32,
    octets: u32,
    playing: bool,
}

impl Stream {
    fn new(channels: (u8, u8), source: StreamSource, profile: StreamProfile) -> Self {
        Self {
            channels,
            source,
            session: format!("{:016x}", rand::random::<u64>()),
            packetizer: RtpPacketizer::new(rand::random(), rand::random()),
            profile,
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
        let (nalus, _) = self.profile.frame_nalus(index);
        for packet in self.packetizer.h264_nalus(&nalus, self.timestamp) {
            interleave(out, self.channels.0, &packet);
            self.packets = self.packets.wrapping_add(1);
            self.octets = self
                .octets
                .wrapping_add((packet.len() - RTP_HEADER_LEN) as u32);
        }
        let report_stride = usize::try_from(self.profile.fps).unwrap_or(10).max(1) * 5;
        if index.is_multiple_of(report_stride) {
            interleave(out, self.channels.1, &self.sender_report());
        }
        self.timestamp = self
            .timestamp
            .wrapping_add(self.profile.rtp_ticks_per_frame());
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
        let mut report = vec![0x80, 200, 0, 6];
        report.extend(words.into_iter().flat_map(u32::to_be_bytes));
        report.extend([0x81, 202, 0, 4]);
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

async fn client(
    stream: TcpStream,
    base: &str,
    sdp_host: &str,
    channel_count: u16,
    profile: StreamProfile,
    peers: Arc<RtspPeers>,
    peer_id: u64,
) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let (read, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read);
    let mut active_stream: Option<Stream> = None;
    let mut live_stats: Option<Arc<RtspLiveStream>> = None;
    let mut cancel = None;
    let mut ticker = interval(profile.frame_period());
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut out = Vec::new();
    let mut content_base = format!("{base}/live/");
    loop {
        let request = {
            let request = timeout(CLIENT_TIMEOUT, read_request(&mut reader));
            tokio::pin!(request);
            loop {
                tokio::select! {
                    _ = stream_cancelled(cancel.as_mut()) => return Ok(()),
                    result = &mut request => break result??,
                    _ = ticker.tick(), if active_stream.as_ref().is_some_and(|s| s.playing) => {
                        out.clear();
                        active_stream.as_mut().unwrap().advance(&mut out);
                        tokio::select! {
                            biased;
                            _ = stream_cancelled(cancel.as_mut()) => return Ok(()),
                            result = write(&mut writer, &out) => result?,
                        }
                        peers.traffic.record(1, out.len() as u64);
                        if let Some(ref stats) = live_stats {
                            stats.frames_sent.fetch_add(1, Ordering::Relaxed);
                            stats.bytes_sent.fetch_add(out.len() as u64, Ordering::Relaxed);
                        }
                    }
                }
            }
        };
        let cseq = request.seq;
        let target = path(&request.target);
        peers.update(peer_id, None, None);
        let stream_path = match_stream_path(target, channel_count);
        let session = active_stream.as_mut().filter(|s| s.matches(&request));
        match (request.method.as_str(), stream_path) {
            ("OPTIONS", _) if stream_path.is_some() || target == "*" => {
                respond(
                    &mut writer,
                    cseq,
                    "200 OK",
                    &format!("Public: {METHODS}\r\n"),
                    "",
                )
                .await?;
            }
            (_, None) => {
                respond(&mut writer, cseq, "404 Not Found", "", "").await?;
            }
            ("DESCRIBE", Some((StreamSource::Live(channel), false)))
            | ("SETUP", Some((StreamSource::Live(channel), true)))
            | ("PLAY", Some((StreamSource::Live(channel), _)))
                if !peers.channel_status.is_online(channel) =>
            {
                respond(&mut writer, cseq, CHANNEL_OFFLINE, "", "").await?;
            }
            ("DESCRIBE", Some((_, false))) => {
                peers.update(peer_id, Some("协商拉流"), Some(target.to_owned()));
                let no_query = request.target.split('?').next().unwrap_or(&request.target);
                let prefix = if no_query.starts_with("rtsp://") {
                    ""
                } else {
                    base
                };
                content_base = format!("{prefix}{}/", no_query.trim_end_matches('/'));
                let bitrate = profile.effective_bitrate_kbps();
                let sdp = format!(
                    "v=0\r\no=- 0 0 IN IP4 {sdp_host}\r\ns=Video-Sim\r\nc=IN IP4 {sdp_host}\r\nb=AS:{bitrate}\r\nt=0 0\r\na=control:*\r\na=range:npt=0-\r\nm=video 0 RTP/AVP {RTP_PAYLOAD_TYPE}\r\na=rtpmap:{RTP_PAYLOAD_TYPE} H264/90000\r\na=fmtp:{RTP_PAYLOAD_TYPE} {}\r\na=framerate:{}\r\na=control:trackID=0\r\n",
                    profile.clip.fmtp, profile.fps
                );
                respond(
                    &mut writer,
                    cseq,
                    "200 OK",
                    &format!("Content-Type: application/sdp\r\nContent-Base: {content_base}\r\n"),
                    &sdp,
                )
                .await?;
            }
            ("SETUP", Some((source, true))) => {
                let Some(pair) = request
                    .headers
                    .get("transport")
                    .and_then(|value| channels(value))
                else {
                    respond(&mut writer, cseq, "461 Unsupported Transport", "", "").await?;
                    continue;
                };
                if active_stream.is_some() {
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
                let new = Stream::new(pair, source, profile.clone());
                let (rtp, rtcp) = pair;
                let transport = format!(
                    "Transport: RTP/AVP/TCP;unicast;interleaved={rtp}-{rtcp};ssrc={:08X}\r\nSession: {};timeout={}\r\n",
                    new.packetizer.ssrc,
                    new.session,
                    CLIENT_TIMEOUT.as_secs()
                );
                respond(&mut writer, cseq, "200 OK", &transport, "").await?;
                active_stream = Some(new);
            }
            ("PLAY", Some((source, _))) => {
                let Some(session) = session.filter(|s| s.source == source) else {
                    respond(&mut writer, cseq, "454 Session Not Found", "", "").await?;
                    continue;
                };
                if live_stats.is_none() {
                    let clean_target = target.split('?').next().unwrap_or(target);
                    let Some((stats, cancelled)) = peers.start_stream(
                        peer_id,
                        session.session.clone(),
                        clean_target,
                        source,
                        session.packetizer.ssrc,
                        &session.profile,
                    ) else {
                        respond(&mut writer, cseq, CHANNEL_OFFLINE, "", "").await?;
                        continue;
                    };
                    live_stats = Some(stats);
                    cancel = Some(cancelled);
                }
                let scale = request
                    .headers
                    .get("scale")
                    .and_then(|v| v.trim().parse::<f64>().ok())
                    .filter(|s| s.is_finite() && *s > 0.0)
                    .map(|s| s.clamp(0.25, 16.0));
                if let Some(spd) = scale {
                    let base_ns = session.profile.frame_period().as_nanos() as f64;
                    let scaled_ns = (base_ns / spd).clamp(2_000_000.0, 2_000_000_000.0) as u64;
                    ticker = interval(Duration::from_nanos(scaled_ns));
                    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
                }
                let scale_hdr = scale
                    .map(|s| format!("Scale: {s:.2}\r\n"))
                    .unwrap_or_default();
                let info = format!(
                    "Session: {}\r\nRange: npt=0.000-\r\n{scale_hdr}RTP-Info: url={content_base}trackID=0;seq={};rtptime={}\r\n",
                    session.session,
                    session.packetizer.next_sequence(),
                    session.timestamp
                );
                respond(&mut writer, cseq, "200 OK", &info, "").await?;
                if let Some(ref stats) = live_stats {
                    stats.paused.store(false, Ordering::Relaxed);
                    if let Some(spd) = scale {
                        stats.speed_bits.store(spd.to_bits(), Ordering::Relaxed);
                    }
                }
                if !session.playing {
                    ticker.reset_immediately();
                }
                session.playing = true;
                peers.update(peer_id, Some("拉流播放"), Some(target.to_owned()));
            }
            ("PAUSE", _) => {
                let Some(session) = session else {
                    respond(&mut writer, cseq, "454 Session Not Found", "", "").await?;
                    continue;
                };
                session.playing = false;
                if let Some(ref stats) = live_stats {
                    stats.paused.store(true, Ordering::Relaxed);
                }
                respond(
                    &mut writer,
                    cseq,
                    "200 OK",
                    &format!("Session: {}\r\n", session.session),
                    "",
                )
                .await?;
            }
            ("GET_PARAMETER" | "TEARDOWN", _) => {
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
                        peers.stop_stream(peer_id);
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

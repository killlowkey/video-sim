//! RTSP/1.0 server supporting H.264/H.265 + AAC/G.711 dual-track streams,
//! TCP interleaved and UDP unicast transport, Basic/Digest auth, main/sub streams,
//! per-channel media routing, and runtime weak-network fault injection.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::{Engine, engine::general_purpose::STANDARD};
use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sim_media::{
    AudioCodec, AudioTrack, BUILTIN_ID, FaultInjector, MediaLibrary, NetFaultProfile,
    RTP_HEADER_LEN, RTP_PAYLOAD_TYPE, RtpPacketizer, SharedFaultProfile, StreamProfile,
};
use sim_sdk::{
    ActionDescriptor, ConnectedPeer, DeviceInstance, DeviceSpec, DriverDescriptor, DriverError,
    PlatformSettings, ProtocolDriver, RuntimeSnapshot, TrafficMeter, async_trait,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UdpSocket, tcp::OwnedReadHalf, tcp::OwnedWriteHalf};
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio::time::{Instant, MissedTickBehavior, interval, timeout};

use crate::channel_media::{
    ChannelMediaOverride, ChannelMediaRouter, SET_FAULT_PROFILE, SWITCH_MEDIA, apply_fault_action,
    apply_switch_media_action, audio_mode_schema, fault_action_descriptor, parse_audio_mode,
    resolve_fault_profile, switch_media_action_descriptor, validate_channel_overrides,
};
use crate::ports::PortPool;
use crate::{Worker, bind_tcp_v4, config, now_unix_ms, runtime};

const DEFAULT_MAX_CLIENTS: usize = 128;
const MAX_CLIENTS_LIMIT: usize = 1024;
const MAX_CHANNELS: u16 = 64;
const MAX_HEADER: usize = 8192;
const MAX_BODY: usize = 8192;
const CLIENT_TIMEOUT: Duration = Duration::from_secs(65);
const WRITE_TIMEOUT: Duration = Duration::from_secs(3);
const METHODS: &str = "OPTIONS, DESCRIBE, SETUP, PLAY, TEARDOWN, GET_PARAMETER, PAUSE";
const CHANNEL_OFFLINE: &str = "503 Service Unavailable";
const AUTH_REALM: &str = "VideoSim";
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

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum RtspAuthMode {
    #[default]
    None,
    Basic,
    Digest,
}

pub(crate) type PasswordLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

#[derive(Clone, Default)]
pub(crate) struct RtspAuth {
    pub(crate) mode: RtspAuthMode,
    pub(crate) username: String,
    pub(crate) password: String,
    pub(crate) password_lookup: Option<PasswordLookup>,
}

impl std::fmt::Debug for RtspAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RtspAuth")
            .field("mode", &self.mode)
            .field("username", &self.username)
            .field("has_password_lookup", &self.password_lookup.is_some())
            .finish()
    }
}

impl RtspAuth {
    fn is_enabled(&self) -> bool {
        self.mode != RtspAuthMode::None
            && (self.password_lookup.is_some() || !self.username.is_empty())
    }

    fn lookup_password(&self, username: &str) -> Option<String> {
        if let Some(ref lookup) = self.password_lookup {
            lookup(username)
        } else if username == self.username {
            Some(self.password.clone())
        } else {
            None
        }
    }
}

fn parse_auth_mode(raw: Option<&str>) -> Result<RtspAuthMode, DriverError> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(RtspAuthMode::None);
    };
    match s.to_ascii_lowercase().as_str() {
        "none" | "off" => Ok(RtspAuthMode::None),
        "basic" => Ok(RtspAuthMode::Basic),
        "digest" => Ok(RtspAuthMode::Digest),
        _ => Err(DriverError::Invalid(
            "RTSP 鉴权模式仅支持 none、basic 或 digest".into(),
        )),
    }
}

#[derive(Clone)]
pub(crate) struct RtspOptions {
    pub(crate) auth: RtspAuth,
    pub(crate) max_clients: usize,
    pub(crate) port_pool: PortPool,
    pub(crate) fault: SharedFaultProfile,
    pub(crate) initial_channel_online: Option<Vec<bool>>,
    pub(crate) uniview_paths: bool,
}

impl Default for RtspOptions {
    fn default() -> Self {
        Self {
            auth: RtspAuth::default(),
            max_clients: DEFAULT_MAX_CLIENTS,
            port_pool: PortPool::new(0, 0).unwrap(),
            fault: SharedFaultProfile::default(),
            initial_channel_online: None,
            uniview_paths: false,
        }
    }
}

pub(crate) struct RtspDriver {
    pub(crate) media: Arc<MediaLibrary>,
    pub(crate) platform: Arc<RwLock<PlatformSettings>>,
    pub(crate) traffic: Arc<TrafficMeter>,
}

fn default_channels() -> u16 {
    1
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    port: u16,
    #[serde(default = "default_channels")]
    channels: u16,
    #[serde(default)]
    media_file: Option<String>,
    #[serde(default)]
    fps: Option<u32>,
    #[serde(default)]
    bitrate_kbps: Option<u32>,
    #[serde(default)]
    audio_mode: Option<String>,
    #[serde(default)]
    sub_media_file: Option<String>,
    #[serde(default)]
    sub_fps: Option<u32>,
    #[serde(default)]
    sub_bitrate_kbps: Option<u32>,
    #[serde(default)]
    channel_media: Vec<ChannelMediaOverride>,
    #[serde(default)]
    auth_mode: Option<String>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    max_clients: Option<usize>,
    #[serde(default)]
    udp_port_min: u16,
    #[serde(default)]
    udp_port_max: u16,
    #[serde(default)]
    fault: Option<NetFaultProfile>,
}

impl Config {
    fn parse(value: &Value) -> Result<Self, DriverError> {
        let cfg = config::<Self>(value)?;
        if !(1..=MAX_CHANNELS).contains(&cfg.channels) {
            return Err(DriverError::Invalid(format!(
                "通道数量须在 1–{MAX_CHANNELS} 之间"
            )));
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
        if let Some(fps) = cfg.sub_fps
            && !(1..=60).contains(&fps)
        {
            return Err(DriverError::Invalid("子码流帧率须在 1–60 之间".into()));
        }
        if let Some(bitrate) = cfg.sub_bitrate_kbps
            && bitrate > 16384
        {
            return Err(DriverError::Invalid("子码流码率不能超过 16384".into()));
        }
        parse_audio_mode(cfg.audio_mode.as_deref())?;
        validate_channel_overrides(&cfg.channel_media, cfg.channels)?;
        let auth_mode = parse_auth_mode(cfg.auth_mode.as_deref())?;
        if auth_mode != RtspAuthMode::None
            && cfg
                .username
                .as_deref()
                .map(str::trim)
                .unwrap_or_default()
                .is_empty()
        {
            return Err(DriverError::Invalid("启用 RTSP 鉴权时须填写用户名".into()));
        }
        if let Some(max) = cfg.max_clients
            && !(1..=MAX_CLIENTS_LIMIT).contains(&max)
        {
            return Err(DriverError::Invalid(format!(
                "最大并发客户端数须在 1–{MAX_CLIENTS_LIMIT} 之间"
            )));
        }
        let port_pool =
            PortPool::new(cfg.udp_port_min, cfg.udp_port_max).map_err(DriverError::Invalid)?;
        port_pool
            .validate_udp_pair_range()
            .map_err(DriverError::Invalid)?;
        if let Some(ref f) = cfg.fault {
            f.validate().map_err(DriverError::Invalid)?;
        }
        Ok(cfg)
    }
}

#[derive(Clone, Serialize)]
pub(crate) struct RtspStreamSnapshot {
    pub(crate) call_id: String,
    pub(crate) channel: u16,
    pub(crate) channel_id: String,
    pub(crate) stream_type: &'static str,
    pub(crate) protocol: String,
    pub(crate) destination: String,
    pub(crate) ssrc: String,
    pub(crate) codec: String,
    pub(crate) media_file: String,
    pub(crate) fps: u32,
    pub(crate) bitrate_kbps: u32,
    pub(crate) speed: f64,
    pub(crate) paused: bool,
    pub(crate) frames_sent: u64,
    pub(crate) bytes_sent: u64,
    pub(crate) started_at_ms: u64,
    pub(crate) has_audio: bool,
    pub(crate) fault_active: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum StreamIndex {
    Main,
    Sub,
    Third,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct ReplayBounds {
    begin: u64,
    end: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum StreamSource {
    Live {
        channel: u16,
        stream: StreamIndex,
    },
    Replay {
        channel: u16,
        stream: StreamIndex,
        bounds: Option<ReplayBounds>,
    },
}

impl StreamSource {
    fn channel(self) -> u16 {
        match self {
            Self::Live { channel, .. } | Self::Replay { channel, .. } => channel,
        }
    }

    fn is_sub(self) -> bool {
        let stream = match self {
            Self::Live { stream, .. } | Self::Replay { stream, .. } => stream,
        };
        stream != StreamIndex::Main
    }

    fn replay_duration(self) -> Option<Duration> {
        match self {
            Self::Replay {
                bounds: Some(bounds),
                ..
            } => Some(Duration::from_secs(bounds.end - bounds.begin)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TrackKind {
    Video,
    Audio,
}

struct RtspLiveStream {
    call_id: String,
    channel_id: String,
    source: StreamSource,
    protocol: String,
    destination: String,
    ssrc: String,
    codec: Mutex<String>,
    media_file: Mutex<String>,
    fps: AtomicU64,
    bitrate_kbps: AtomicU64,
    has_audio: AtomicBool,
    started_at_ms: u64,
    speed_bits: AtomicU64,
    paused: AtomicBool,
    frames_sent: AtomicU64,
    bytes_sent: AtomicU64,
}

struct RtspStreamEntry {
    stats: Arc<RtspLiveStream>,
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
            playback.streams.retain(|_, entry| {
                !matches!(entry.stats.source, StreamSource::Live { channel: ch, .. } if ch == channel)
            });
        }
        Ok(())
    }

    pub(crate) fn snapshot(&self) -> Vec<bool> {
        self.playback.lock().unwrap().online.clone()
    }

    #[cfg(test)]
    pub(crate) fn for_test(channels: u16) -> Self {
        Self {
            playback: Arc::new(Mutex::new(RtspPlayback {
                streams: BTreeMap::new(),
                online: vec![true; usize::from(channels)],
            })),
        }
    }
}

struct RtspPeers {
    next_id: AtomicU64,
    active: Mutex<BTreeMap<u64, ConnectedPeer>>,
    channel_status: RtspChannelStatus,
    traffic: Arc<TrafficMeter>,
    fault: SharedFaultProfile,
}

impl RtspPeers {
    fn new(
        channels: u16,
        initial_online: Option<&[bool]>,
        traffic: Arc<TrafficMeter>,
        fault: SharedFaultProfile,
    ) -> Self {
        Self {
            next_id: AtomicU64::new(0),
            active: Mutex::new(BTreeMap::new()),
            channel_status: RtspChannelStatus {
                playback: Arc::new(Mutex::new(RtspPlayback {
                    online: crate::resolve_channel_online(usize::from(channels), initial_online),
                    streams: BTreeMap::new(),
                })),
            },
            traffic,
            fault,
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

    #[allow(clippy::too_many_arguments)]
    fn start_stream(
        &self,
        id: u64,
        call_id: String,
        channel_id: &str,
        source: StreamSource,
        protocol: String,
        ssrc: u32,
        profile: &StreamProfile,
        has_audio: bool,
    ) -> Option<(Arc<RtspLiveStream>, oneshot::Receiver<()>)> {
        let destination = self
            .active
            .lock()
            .unwrap()
            .get(&id)
            .map(|p| p.remote_addr.clone())
            .unwrap_or_default();
        let mut playback = self.channel_status.playback.lock().unwrap();
        if let StreamSource::Live { channel, .. } = source
            && !playback.is_online(channel)
        {
            return None;
        }
        let codec_label = if has_audio {
            profile.codec_label()
        } else {
            profile.clip.video_codec.as_str().to_owned()
        };
        let stats = Arc::new(RtspLiveStream {
            call_id,
            channel_id: channel_id.to_owned(),
            source,
            protocol,
            destination,
            ssrc: format!("{ssrc:08X}"),
            codec: Mutex::new(codec_label),
            media_file: Mutex::new(profile.clip.id.clone()),
            fps: AtomicU64::new(u64::from(profile.fps)),
            bitrate_kbps: AtomicU64::new(u64::from(profile.effective_bitrate_kbps())),
            has_audio: AtomicBool::new(has_audio),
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
        let fault_active = self.fault.is_active();
        self.channel_status
            .playback
            .lock()
            .unwrap()
            .streams
            .values()
            .map(|entry| &entry.stats)
            .map(|s| RtspStreamSnapshot {
                call_id: s.call_id.clone(),
                channel: s.source.channel(),
                channel_id: s.channel_id.clone(),
                stream_type: match s.source {
                    StreamSource::Live {
                        stream: StreamIndex::Main,
                        ..
                    } => "Play",
                    StreamSource::Live { .. } => "SubStream",
                    StreamSource::Replay { .. } => "Playback",
                },
                protocol: s.protocol.clone(),
                destination: s.destination.clone(),
                ssrc: s.ssrc.clone(),
                codec: s.codec.lock().unwrap().clone(),
                media_file: s.media_file.lock().unwrap().clone(),
                fps: s.fps.load(Ordering::Relaxed) as u32,
                bitrate_kbps: s.bitrate_kbps.load(Ordering::Relaxed) as u32,
                speed: f64::from_bits(s.speed_bits.load(Ordering::Relaxed)),
                paused: s.paused.load(Ordering::Relaxed),
                frames_sent: s.frames_sent.load(Ordering::Relaxed),
                bytes_sent: s.bytes_sent.load(Ordering::Relaxed),
                started_at_ms: s.started_at_ms,
                has_audio: s.has_audio.load(Ordering::Relaxed),
                fault_active,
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
    pub(crate) channels: u16,
    pub(crate) platform: Arc<RwLock<PlatformSettings>>,
    pub(crate) router: ChannelMediaRouter,
    pub(crate) fault: SharedFaultProfile,
    pub(crate) auth_mode: RtspAuthMode,
    peers: Arc<RtspPeers>,
}

impl RtspServer {
    pub(crate) fn display_host(&self) -> String {
        self.platform.read().unwrap().display_host().to_owned()
    }

    pub(crate) fn url(&self) -> String {
        format!("rtsp://{}:{}/live", self.display_host(), self.port)
    }

    pub(crate) fn stream_urls(&self) -> Vec<String> {
        let host = self.display_host();
        if self.channels <= 1 {
            vec![format!("rtsp://{host}:{}/live", self.port)]
        } else {
            (1..=self.channels)
                .map(|ch| format!("rtsp://{host}:{}/live/ch{ch}", self.port))
                .collect()
        }
    }

    pub(crate) fn sub_stream_urls(&self) -> Vec<String> {
        let host = self.display_host();
        if self.channels <= 1 {
            vec![format!("rtsp://{host}:{}/live/sub", self.port)]
        } else {
            (1..=self.channels)
                .map(|ch| format!("rtsp://{host}:{}/live/ch{ch}/sub", self.port))
                .collect()
        }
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
    router: ChannelMediaRouter,
    platform: Arc<RwLock<PlatformSettings>>,
    traffic: Arc<TrafficMeter>,
    options: RtspOptions,
) -> Result<RtspServer, DriverError> {
    let addr = SocketAddrV4::new(bind_ip, port);
    let listener = bind_tcp_v4(addr).map_err(runtime)?;
    let bound_port = listener.local_addr().map_err(runtime)?.port();
    let channels = channels.max(1);
    let peers = Arc::new(RtspPeers::new(
        channels,
        options.initial_channel_online.as_deref(),
        traffic,
        options.fault.clone(),
    ));
    let serve_peers = Arc::clone(&peers);
    let serve_router = router.clone();
    let serve_platform = Arc::clone(&platform);
    let fault = options.fault.clone();
    let auth_mode = options.auth.mode;
    let worker = Worker::spawn(move |stop| {
        serve(
            listener,
            bound_port,
            channels,
            serve_router,
            serve_platform,
            serve_peers,
            options,
            stop,
        )
    });
    Ok(RtspServer {
        worker,
        port: bound_port,
        channels,
        platform,
        router,
        fault,
        auth_mode,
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
            description: "RTSP 1.0 音视频推流服务，支持 H.264/H.265、AAC/G.711 双轨、TCP/UDP 单播、鉴权、主子码流与弱网注入。".into(),
            config_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "port": { "type": "integer", "minimum": 0, "maximum": 65535, "default": 0 },
                    "channels": { "type": "integer", "minimum": 1, "maximum": MAX_CHANNELS, "default": 1 },
                    "media_file": { "type": "string", "default": BUILTIN_ID },
                    "fps": { "type": "integer", "minimum": 1, "maximum": 60 },
                    "bitrate_kbps": { "type": "integer", "minimum": 0, "maximum": 16384 },
                    "audio_mode": audio_mode_schema(),
                    "sub_media_file": { "type": "string" },
                    "sub_fps": { "type": "integer", "minimum": 1, "maximum": 60 },
                    "sub_bitrate_kbps": { "type": "integer", "minimum": 0, "maximum": 16384 },
                    "auth_mode": { "type": "string", "enum": ["none", "digest", "basic"], "default": "none" },
                    "username": { "type": "string", "maxLength": 64 },
                    "password": { "type": "string", "maxLength": 128 },
                    "max_clients": { "type": "integer", "minimum": 1, "maximum": MAX_CLIENTS_LIMIT, "default": DEFAULT_MAX_CLIENTS },
                    "udp_port_min": { "type": "integer", "minimum": 0, "maximum": 65535, "default": 0 },
                    "udp_port_max": { "type": "integer", "minimum": 0, "maximum": 65535, "default": 0 },
                    "channel_media": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["channel"],
                            "properties": {
                                "channel": { "type": "integer", "minimum": 1, "maximum": MAX_CHANNELS },
                                "media_file": { "type": "string" },
                                "sub_media_file": { "type": "string" },
                                "fps": { "type": "integer", "minimum": 1, "maximum": 60 },
                                "bitrate_kbps": { "type": "integer", "minimum": 0, "maximum": 16384 },
                                "audio_mode": audio_mode_schema()
                            }
                        }
                    },
                    "fault": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "enabled": { "type": "boolean", "default": false },
                            "packet_loss_pct": { "type": "number", "minimum": 0, "maximum": 50, "default": 0 },
                            "burst_loss_len": { "type": "integer", "minimum": 0, "maximum": 20, "default": 1 },
                            "delay_ms": { "type": "integer", "minimum": 0, "maximum": 5000, "default": 0 },
                            "jitter_ms": { "type": "integer", "minimum": 0, "maximum": 1000, "default": 0 },
                            "drop_keyframes": { "type": "boolean", "default": false },
                            "corrupt_pct": { "type": "number", "minimum": 0, "maximum": 20, "default": 0 },
                            "freeze_until_ms": { "type": "integer", "minimum": 0, "default": 0 }
                        }
                    }
                }
            }),
            actions: vec![
                channel_status_action(MAX_CHANNELS),
                fault_action_descriptor(),
                switch_media_action_descriptor(MAX_CHANNELS),
            ],
        }
    }

    fn validate(&self, value: &Value) -> Result<(), DriverError> {
        Config::parse(value).map(|_| ())
    }

    async fn start(&self, spec: DeviceSpec) -> Result<Box<dyn DeviceInstance>, DriverError> {
        self.start_with_channel_online(spec, None).await
    }

    async fn start_with_channel_online(
        &self,
        spec: DeviceSpec,
        channel_online: Option<&[bool]>,
    ) -> Result<Box<dyn DeviceInstance>, DriverError> {
        let settings = Config::parse(&spec.config)?;
        let audio_mode = parse_audio_mode(settings.audio_mode.as_deref())?;
        let clip = self
            .media
            .resolve(settings.media_file.as_deref())
            .map_err(DriverError::Invalid)?;
        let main_profile =
            StreamProfile::with_audio(clip, settings.fps, settings.bitrate_kbps, audio_mode);
        let sub_profile = if settings.sub_media_file.is_some()
            || settings.sub_fps.is_some()
            || settings.sub_bitrate_kbps.is_some()
        {
            let sub_clip = match settings.sub_media_file.as_deref() {
                Some(f) => self.media.resolve(Some(f)).map_err(DriverError::Invalid)?,
                None => Arc::clone(&main_profile.clip),
            };
            Some(StreamProfile::with_audio(
                sub_clip,
                settings.sub_fps.or(Some(main_profile.fps.min(15))),
                settings.sub_bitrate_kbps,
                audio_mode,
            ))
        } else {
            None
        };
        let router = ChannelMediaRouter::new(
            Arc::clone(&self.media),
            settings.channels,
            main_profile,
            sub_profile,
            &settings.channel_media,
        )?;
        let auth_mode = parse_auth_mode(settings.auth_mode.as_deref())?;
        let options = RtspOptions {
            auth: RtspAuth {
                mode: auth_mode,
                username: settings.username.unwrap_or_default().trim().to_owned(),
                password: settings.password.unwrap_or_default(),
                password_lookup: None,
            },
            max_clients: settings.max_clients.unwrap_or(DEFAULT_MAX_CLIENTS),
            port_pool: PortPool::new(settings.udp_port_min, settings.udp_port_max)
                .map_err(DriverError::Invalid)?,
            fault: resolve_fault_profile(settings.fault)?,
            initial_channel_online: channel_online.map(ToOwned::to_owned),
            uniview_paths: false,
        };
        let server = spawn_rtsp(
            Ipv4Addr::UNSPECIFIED,
            settings.port,
            settings.channels,
            router,
            Arc::clone(&self.platform),
            Arc::clone(&self.traffic),
            options,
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
        let stream_urls = self.server.stream_urls();
        let sub_stream_urls = self.server.sub_stream_urls();
        let main = self.server.router.default_main();
        RuntimeSnapshot {
            status: if stopped { "stopped" } else { "running" }.into(),
            details: json!({
                "url": url,
                "stream_urls": stream_urls,
                "sub_stream_urls": sub_stream_urls,
                "channels": self.server.channels,
                "channel_online": self.server.channel_status().snapshot(),
                "port": self.server.port,
                "transport": "tcp+udp",
                "auth_mode": match self.server.auth_mode {
                    RtspAuthMode::None => "none",
                    RtspAuthMode::Basic => "basic",
                    RtspAuthMode::Digest => "digest",
                },
                "codec": main.codec_label(),
                "has_audio": main.effective_audio().is_some(),
                "media_file": main.clip.id,
                "fps": main.fps,
                "bitrate_kbps": main.effective_bitrate_kbps(),
                "fault_active": self.server.fault.is_active(),
                "fault": self.server.fault.get(),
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
            SET_FAULT_PROFILE => apply_fault_action(&self.server.fault, &params),
            SWITCH_MEDIA => apply_switch_media_action(&self.server.router, &params),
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

#[allow(clippy::too_many_arguments)]
async fn serve(
    listener: TcpListener,
    bound_port: u16,
    channels: u16,
    router: ChannelMediaRouter,
    platform: Arc<RwLock<PlatformSettings>>,
    peers: Arc<RtspPeers>,
    options: RtspOptions,
    mut stop: oneshot::Receiver<()>,
) -> Result<(), DriverError> {
    let mut clients = JoinSet::new();
    let max_clients = options.max_clients.clamp(1, MAX_CLIENTS_LIMIT);
    loop {
        tokio::select! {
            _ = &mut stop => break,
            _ = clients.join_next(), if !clients.is_empty() => {},
            accepted = listener.accept() => {
                let (stream, peer_addr) = accepted.map_err(runtime)?;
                if clients.len() < max_clients {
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
                    let local_bind_ip = stream
                        .local_addr()
                        .ok()
                        .and_then(|a| match a.ip() {
                            IpAddr::V4(ip) if !ip.is_unspecified() => Some(ip),
                            _ => None,
                        })
                        .unwrap_or(Ipv4Addr::UNSPECIFIED);
                    let base = format!("rtsp://{host}:{bound_port}");
                    let client_router = router.clone();
                    let peer_id = peers.register(peer_addr);
                    let guard = RtspPeerGuard {
                        peers: Arc::clone(&peers),
                        id: peer_id,
                    };
                    let peer_tracker = Arc::clone(&peers);
                    let client_opts = options.clone();
                    clients.spawn(async move {
                        let _guard = guard;
                        let _ = client(
                            stream,
                            peer_addr,
                            local_bind_ip,
                            &base,
                            &host,
                            channels,
                            client_router,
                            peer_tracker,
                            peer_id,
                            client_opts,
                        )
                        .await;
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

enum ClientFrame {
    Request(Request),
    Interleaved,
}

async fn read_client_frame(reader: &mut BufReader<OwnedReadHalf>) -> io::Result<ClientFrame> {
    if reader.fill_buf().await?.first() == Some(&b'$') {
        let mut prefix = [0; 4];
        reader.read_exact(&mut prefix).await?;
        let len = usize::from(u16::from_be_bytes([prefix[2], prefix[3]]));
        discard(reader, len).await?;
        return Ok(ClientFrame::Interleaved);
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
    Ok(ClientFrame::Request(Request {
        method,
        target,
        seq,
        headers,
    }))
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

fn content_base_for(target: &str, base: &str) -> String {
    let no_query = target.split('?').next().unwrap_or(target);
    let prefix = if no_query.starts_with("rtsp://") {
        ""
    } else {
        base
    };
    format!("{prefix}{}/", no_query.trim_end_matches('/'))
}

fn strip_track_suffix(input: &str) -> (&str, Option<TrackKind>) {
    if let Some(base) = input.strip_suffix("/trackID=0") {
        (base, Some(TrackKind::Video))
    } else if let Some(base) = input.strip_suffix("/trackID=1") {
        (base, Some(TrackKind::Audio))
    } else if input == "trackID=0" {
        ("", Some(TrackKind::Video))
    } else if input == "trackID=1" {
        ("", Some(TrackKind::Audio))
    } else {
        (input, None)
    }
}

fn match_stream_path(target: &str, channels: u16) -> Option<(StreamSource, Option<TrackKind>)> {
    let trailing_track_after_query = if target.contains('?') {
        if target.ends_with("/trackID=0") {
            Some(TrackKind::Video)
        } else if target.ends_with("/trackID=1") {
            Some(TrackKind::Audio)
        } else {
            None
        }
    } else {
        None
    };

    let clean = target
        .split('?')
        .next()
        .unwrap_or(target)
        .strip_prefix('/')?;
    let (prefix, rest) = clean.split_once('/').unwrap_or((clean, ""));
    let (rest, track_from_path) = strip_track_suffix(rest.trim_end_matches('/'));
    let track = track_from_path.or(trailing_track_after_query);
    let rest = rest.trim_end_matches('/');

    let (channel, sub) = match rest {
        "" | "main" => (1, false),
        "sub" => (1, true),
        _ => {
            let after_ch = rest.strip_prefix("ch")?;
            let (num_str, sub) = match after_ch.split_once('/') {
                Some((n, "sub")) => (n, true),
                Some((n, "main")) | Some((n, "")) => (n, false),
                Some(_) => return None,
                None => (after_ch, false),
            };
            let channel = num_str
                .parse::<u16>()
                .ok()
                .filter(|n| (1..=channels).contains(n))?;
            (channel, sub)
        }
    };

    let source = match prefix {
        "live" => StreamSource::Live {
            channel,
            stream: if sub {
                StreamIndex::Sub
            } else {
                StreamIndex::Main
            },
        },
        "replay" if !sub => StreamSource::Replay {
            channel,
            stream: StreamIndex::Main,
            bounds: None,
        },
        _ => return None,
    };
    Some((source, track))
}

fn match_uniview_stream_path(
    target: &str,
    channels: u16,
) -> Option<(StreamSource, Option<TrackKind>)> {
    fn channel(part: &str, channels: u16) -> Option<u16> {
        let number = u16::try_from(epoch(part, 'c')?).ok()?;
        (1..=channels).contains(&number).then_some(number)
    }

    fn stream_index(part: &str) -> Option<StreamIndex> {
        match part {
            "s0" => Some(StreamIndex::Main),
            "s1" => Some(StreamIndex::Sub),
            "s2" => Some(StreamIndex::Third),
            _ => None,
        }
    }

    fn epoch(part: &str, prefix: char) -> Option<u64> {
        let digits = part.strip_prefix(prefix)?;
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok()
    }

    let (base, track) = strip_track_suffix(target);
    if let Some(live) = base.strip_prefix("/unicast/") {
        let (channel_part, rest) = live.split_once('/')?;
        let (stream_part, "live") = rest.split_once('/')? else {
            return None;
        };
        let source = StreamSource::Live {
            channel: channel(channel_part, channels)?,
            stream: stream_index(stream_part)?,
        };
        return Some((source, track));
    }

    // For SETUP the slash before trackID doubles as the replay path's trailing slash.
    let replay = if track.is_some() {
        base
    } else {
        base.strip_suffix('/')?
    };
    let mut parts = replay.strip_prefix('/')?.split('/');
    let channel = channel(parts.next()?, channels)?;
    let begin = epoch(parts.next()?, 'b')?;
    let end = epoch(parts.next()?, 'e')?;
    if end <= begin || parts.next()? != "replay" {
        return None;
    }
    let stream = stream_index(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    let source = StreamSource::Replay {
        channel,
        stream,
        bounds: Some(ReplayBounds { begin, end }),
    };
    Some((source, track))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClientTransport {
    TcpInterleaved(Option<(u8, u8)>),
    Udp { rtp_port: u16, rtcp_port: u16 },
}

fn parse_transport_header(transport: &str) -> Option<ClientTransport> {
    for alternative in transport.split(',') {
        let mut fields = alternative.trim().split(';').map(str::trim);
        let Some(proto) = fields.next() else {
            continue;
        };
        let is_tcp = proto.eq_ignore_ascii_case("RTP/AVP/TCP");
        let is_udp =
            proto.eq_ignore_ascii_case("RTP/AVP") || proto.eq_ignore_ascii_case("RTP/AVP/UDP");
        if !is_tcp && !is_udp {
            continue;
        }
        let mut channels = None;
        let mut client_ports = None;
        let mut valid = true;
        for field in fields {
            if field.eq_ignore_ascii_case("multicast") {
                valid = false;
            }
            if let Some((name, value)) = field.split_once('=') {
                if is_tcp && name.eq_ignore_ascii_case("interleaved") {
                    let pair = value
                        .split_once('-')
                        .and_then(|(a, b)| Some((a.parse::<u8>().ok()?, b.parse::<u8>().ok()?)));
                    if pair.is_none_or(|(a, b)| a.checked_add(1) != Some(b)) || channels.is_some() {
                        valid = false;
                    }
                    channels = pair;
                } else if is_udp && name.eq_ignore_ascii_case("client_port") {
                    let pair = if let Some((a, b)) = value.split_once('-') {
                        a.parse::<u16>().ok().zip(b.parse::<u16>().ok())
                    } else {
                        value
                            .parse::<u16>()
                            .ok()
                            .and_then(|a| a.checked_add(1).map(|b| (a, b)))
                    };
                    if pair.is_none_or(|(a, b)| a == 0 || b == 0) || client_ports.is_some() {
                        valid = false;
                    }
                    client_ports = pair;
                }
            }
        }
        if !valid {
            continue;
        }
        if is_tcp {
            return Some(ClientTransport::TcpInterleaved(channels));
        }
        if let Some((rtp_port, rtcp_port)) = client_ports {
            return Some(ClientTransport::Udp {
                rtp_port,
                rtcp_port,
            });
        }
    }
    None
}

fn verify_auth(auth: &RtspAuth, nonce: &str, request: &Request) -> bool {
    if !auth.is_enabled() {
        return true;
    }
    let Some(header) = request.headers.get("authorization") else {
        return false;
    };
    match auth.mode {
        RtspAuthMode::None => true,
        RtspAuthMode::Basic => {
            let Some(encoded) = header.strip_prefix("Basic ").map(str::trim) else {
                return false;
            };
            let Ok(decoded) = STANDARD.decode(encoded) else {
                return false;
            };
            let Ok(cred) = std::str::from_utf8(&decoded) else {
                return false;
            };
            let Some((u, p)) = cred.split_once(':') else {
                return false;
            };
            auth.lookup_password(u)
                .is_some_and(|expected| p == expected)
        }
        RtspAuthMode::Digest => {
            let Some(rest) = header.strip_prefix("Digest ").map(str::trim) else {
                return false;
            };
            let params = parse_digest_params(rest);
            let Some(username) = params.get("username") else {
                return false;
            };
            let Some(realm) = params.get("realm") else {
                return false;
            };
            let Some(req_nonce) = params.get("nonce") else {
                return false;
            };
            let Some(uri) = params.get("uri") else {
                return false;
            };
            let Some(response) = params.get("response") else {
                return false;
            };
            if realm != AUTH_REALM || req_nonce != nonce {
                return false;
            }
            let Some(password) = auth.lookup_password(username) else {
                return false;
            };
            let ha1 = md5_hex(&format!("{username}:{realm}:{password}"));
            let ha2 = md5_hex(&format!("{}:{}", request.method, uri));
            let expected = md5_hex(&format!("{ha1}:{nonce}:{ha2}"));
            response.eq_ignore_ascii_case(&expected)
        }
    }
}

pub(crate) fn parse_digest_params(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut chars = raw.chars().peekable();
    loop {
        while matches!(chars.peek(), Some(c) if c.is_ascii_whitespace() || *c == ',') {
            chars.next();
        }
        if chars.peek().is_none() {
            break;
        }
        let mut key = String::new();
        while let Some(&c) = chars.peek() {
            if c == '=' || c == ',' {
                break;
            }
            key.push(c);
            chars.next();
        }
        let key = key.trim().to_ascii_lowercase();
        if chars.peek() != Some(&'=') {
            continue;
        }
        chars.next();
        while matches!(chars.peek(), Some(c) if c.is_ascii_whitespace()) {
            chars.next();
        }
        let mut val = String::new();
        if chars.peek() == Some(&'"') {
            chars.next();
            let mut escaped = false;
            for c in chars.by_ref() {
                if escaped {
                    val.push(c);
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    break;
                } else {
                    val.push(c);
                }
            }
            while let Some(&c) = chars.peek() {
                if c == ',' {
                    break;
                }
                chars.next();
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c == ',' {
                    break;
                }
                val.push(c);
                chars.next();
            }
            val = val.trim().to_owned();
        }
        if !key.is_empty() {
            map.insert(key, val);
        }
    }
    map
}

pub(crate) fn md5_hex(input: &str) -> String {
    format!("{:x}", Md5::digest(input.as_bytes()))
}

enum TrackTransport {
    TcpInterleaved(u8, u8),
    Udp { rtp: UdpSocket, rtcp: UdpSocket },
}

impl TrackTransport {
    fn is_udp(&self) -> bool {
        matches!(self, Self::Udp { .. })
    }

    async fn send_rtp(&self, tcp_out: &mut Vec<u8>, packet: &[u8]) -> io::Result<usize> {
        match self {
            Self::TcpInterleaved(ch, _) => {
                let before = tcp_out.len();
                interleave(tcp_out, *ch, packet);
                Ok(tcp_out.len() - before)
            }
            Self::Udp { rtp, .. } => {
                timeout(WRITE_TIMEOUT, rtp.send(packet)).await??;
                Ok(packet.len())
            }
        }
    }

    async fn send_rtcp(&self, tcp_out: &mut Vec<u8>, report: &[u8]) -> io::Result<()> {
        match self {
            Self::TcpInterleaved(_, rtcp_ch) => {
                interleave(tcp_out, *rtcp_ch, report);
                Ok(())
            }
            Self::Udp { rtcp, .. } => {
                let _ = timeout(WRITE_TIMEOUT, rtcp.send(report)).await;
                Ok(())
            }
        }
    }
}

struct TrackState {
    transport: TrackTransport,
    packetizer: RtpPacketizer,
    timestamp: u32,
    index: usize,
    packets: u32,
    octets: u32,
}

impl TrackState {
    fn new(transport: TrackTransport, payload_type: u8) -> Self {
        Self {
            transport,
            packetizer: RtpPacketizer::with_payload_type(
                rand::random(),
                rand::random(),
                payload_type,
            ),
            timestamp: rand::random(),
            index: 0,
            packets: 0,
            octets: 0,
        }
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

struct Stream {
    source: StreamSource,
    session: String,
    profile: StreamProfile,
    video: Option<TrackState>,
    audio: Option<TrackState>,
    playing_since: Option<Instant>,
    replay_position: Duration,
    speed: f64,
}

impl Stream {
    fn new(source: StreamSource, profile: StreamProfile) -> Self {
        Self {
            source,
            session: format!("{:016x}", rand::random::<u64>()),
            profile,
            video: None,
            audio: None,
            playing_since: None,
            replay_position: Duration::ZERO,
            speed: 1.0,
        }
    }

    fn replay_position_at(&self, now: Instant) -> Duration {
        let elapsed = self
            .playing_since
            .map_or(Duration::ZERO, |since| (now - since).mul_f64(self.speed));
        self.replay_position.saturating_add(elapsed)
    }

    fn replay_deadline(&self, now: Instant) -> Option<Instant> {
        self.playing_since?;
        let remaining = self
            .source
            .replay_duration()?
            .saturating_sub(self.replay_position_at(now));
        let wall_time = Duration::try_from_secs_f64(remaining.as_secs_f64() / self.speed).ok()?;
        now.checked_add(wall_time)
    }

    fn pause(&mut self, now: Instant) {
        if let Some(duration) = self.source.replay_duration() {
            self.replay_position = self.replay_position_at(now).min(duration);
        }
        self.playing_since = None;
    }

    fn matches(&self, request: &Request) -> bool {
        request
            .headers
            .get("session")
            .is_some_and(|s| s.split(';').next() == Some(self.session.as_str()))
    }

    fn protocol_label(&self) -> String {
        let any_udp = self.video.as_ref().is_some_and(|t| t.transport.is_udp())
            || self.audio.as_ref().is_some_and(|t| t.transport.is_udp());
        if any_udp {
            "RTSP/UDP".into()
        } else {
            "RTSP/TCP".into()
        }
    }

    fn primary_ssrc(&self) -> u32 {
        self.video
            .as_ref()
            .or(self.audio.as_ref())
            .map(|t| t.packetizer.ssrc)
            .unwrap_or(0)
    }

    async fn advance_video(
        &mut self,
        tcp_out: &mut Vec<u8>,
        fault: &NetFaultProfile,
        injector: &mut FaultInjector,
    ) -> io::Result<usize> {
        let Some(ref mut track) = self.video else {
            return Ok(0);
        };
        let index = track.index;
        let (nalus, is_key) = self.profile.frame_nalus(index);
        let mut sent_bytes = 0usize;

        if !injector.is_frozen(fault) && !injector.should_drop_frame(fault, is_key) {
            let packets = track.packetizer.video_nalus(
                self.profile.clip.video_codec,
                &nalus,
                track.timestamp,
            );
            for mut packet in packets {
                if injector.should_drop_packet(fault) {
                    continue;
                }
                injector.maybe_corrupt(fault, &mut packet, RTP_HEADER_LEN);
                sent_bytes += track.transport.send_rtp(tcp_out, &packet).await?;
                track.packets = track.packets.wrapping_add(1);
                track.octets = track
                    .octets
                    .wrapping_add((packet.len() - RTP_HEADER_LEN) as u32);
            }
            let report_stride = usize::try_from(self.profile.fps).unwrap_or(10).max(1) * 5;
            if index.is_multiple_of(report_stride) {
                let sr = track.sender_report();
                track.transport.send_rtcp(tcp_out, &sr).await?;
            }
        }

        track.timestamp = track
            .timestamp
            .wrapping_add(self.profile.rtp_ticks_per_frame());
        track.index = index.wrapping_add(1);
        Ok(sent_bytes)
    }

    async fn advance_audio(
        &mut self,
        tcp_out: &mut Vec<u8>,
        fault: &NetFaultProfile,
        injector: &mut FaultInjector,
    ) -> io::Result<usize> {
        let Some(audio_track) = self.profile.effective_audio() else {
            return Ok(0);
        };
        if audio_track.frames.is_empty() {
            return Ok(0);
        }
        let Some(ref mut track) = self.audio else {
            return Ok(0);
        };
        let index = track.index;
        let frame = &audio_track.frames[index % audio_track.frames.len()];
        let mut sent_bytes = 0usize;

        if !injector.is_frozen(fault) && !injector.should_drop_packet(fault) {
            let mut packet = match audio_track.codec {
                AudioCodec::Pcma | AudioCodec::Pcmu => {
                    track
                        .packetizer
                        .audio_g711(&frame.data, track.timestamp, index == 0)
                }
                AudioCodec::Aac => track.packetizer.audio_aac(&frame.data, track.timestamp),
            };
            injector.maybe_corrupt(fault, &mut packet, RTP_HEADER_LEN);
            sent_bytes += track.transport.send_rtp(tcp_out, &packet).await?;
            track.packets = track.packets.wrapping_add(1);
            track.octets = track
                .octets
                .wrapping_add((packet.len() - RTP_HEADER_LEN) as u32);
            if index.is_multiple_of(250) {
                let sr = track.sender_report();
                track.transport.send_rtcp(tcp_out, &sr).await?;
            }
        }

        track.timestamp = track.timestamp.wrapping_add(frame.duration_ticks.max(1));
        track.index = index.wrapping_add(1);
        Ok(sent_bytes)
    }
}

fn interleave(out: &mut Vec<u8>, channel: u8, packet: &[u8]) {
    out.extend_from_slice(&[b'$', channel]);
    out.extend_from_slice(&(packet.len() as u16).to_be_bytes());
    out.extend_from_slice(packet);
}

fn audio_interval_for(track: Option<&AudioTrack>, speed: f64) -> Duration {
    let base = track
        .map(|t| t.frame_duration(0))
        .unwrap_or(Duration::from_millis(20));
    let scaled_ns = (base.as_nanos() as f64 / speed.max(0.25)).clamp(2_000_000.0, 2_000_000_000.0);
    Duration::from_nanos(scaled_ns as u64)
}

async fn drain_udp_rtcp(stream: Option<&Stream>, buf_v: &mut [u8], buf_a: &mut [u8]) -> bool {
    let Some(s) = stream else {
        std::future::pending::<()>().await;
        return false;
    };
    let v_rtcp = match s.video.as_ref().map(|t| &t.transport) {
        Some(TrackTransport::Udp { rtcp, .. }) => Some(rtcp),
        _ => None,
    };
    let a_rtcp = match s.audio.as_ref().map(|t| &t.transport) {
        Some(TrackTransport::Udp { rtcp, .. }) => Some(rtcp),
        _ => None,
    };
    match (v_rtcp, a_rtcp) {
        (Some(v), Some(a)) => {
            tokio::select! {
                res = v.recv(buf_v) => res.is_ok(),
                res = a.recv(buf_a) => res.is_ok(),
            }
        }
        (Some(v), None) => v.recv(buf_v).await.is_ok(),
        (None, Some(a)) => a.recv(buf_a).await.is_ok(),
        (None, None) => {
            std::future::pending::<()>().await;
            false
        }
    }
}

fn used_interleaved_channels(stream: Option<&Stream>) -> Vec<(u8, u8)> {
    let mut used = Vec::new();
    if let Some(s) = stream {
        if let Some(ref v) = s.video
            && let TrackTransport::TcpInterleaved(rtp, rtcp) = v.transport
        {
            used.push((rtp, rtcp));
        }
        if let Some(ref a) = s.audio
            && let TrackTransport::TcpInterleaved(rtp, rtcp) = a.transport
        {
            used.push((rtp, rtcp));
        }
    }
    used
}

fn channels_conflict(pair: (u8, u8), used: &[(u8, u8)]) -> bool {
    used.iter()
        .any(|&(a, b)| pair.0 == a || pair.0 == b || pair.1 == a || pair.1 == b)
}

fn allocate_interleaved_pair(used: &[(u8, u8)]) -> Option<(u8, u8)> {
    for rtp in (0u8..=254).step_by(2) {
        let pair = (rtp, rtp + 1);
        if !channels_conflict(pair, used) {
            return Some(pair);
        }
    }
    None
}

fn sync_media_profile(
    s: &mut Stream,
    router: &ChannelMediaRouter,
    video_ticker: &mut tokio::time::Interval,
    audio_ticker: &mut tokio::time::Interval,
    live_stats: Option<&Arc<RtspLiveStream>>,
) {
    let latest = router.profile_for(s.source.channel(), s.source.is_sub());
    if !Arc::ptr_eq(&latest.clip, &s.profile.clip)
        || latest.fps != s.profile.fps
        || latest.bitrate_kbps != s.profile.bitrate_kbps
        || latest.audio_mode != s.profile.audio_mode
    {
        let clip_changed = !Arc::ptr_eq(&latest.clip, &s.profile.clip);
        let old_fps = s.profile.fps;
        let old_audio_sig = s
            .profile
            .effective_audio()
            .map(|a| (a.codec, a.sample_rate, a.channels, a.frame_duration(0)));
        s.profile = latest;
        if clip_changed && let Some(ref mut v) = s.video {
            v.index = 0;
        }
        if s.profile.fps != old_fps {
            let base_ns = s.profile.frame_period().as_nanos() as f64;
            let scaled_ns = (base_ns / s.speed).clamp(2_000_000.0, 2_000_000_000.0) as u64;
            *video_ticker = interval(Duration::from_nanos(scaled_ns));
            video_ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        }
        let new_audio = s.profile.effective_audio();
        let new_audio_sig =
            new_audio.map(|a| (a.codec, a.sample_rate, a.channels, a.frame_duration(0)));
        if new_audio_sig != old_audio_sig || clip_changed {
            if let Some(ref mut a) = s.audio {
                a.index = 0;
                if let Some(audio_track) = new_audio {
                    let new_pt = audio_track.codec.rtp_payload_type();
                    if a.packetizer.payload_type() != new_pt {
                        a.packetizer = RtpPacketizer::with_payload_type(
                            a.packetizer.next_sequence(),
                            a.packetizer.ssrc,
                            new_pt,
                        );
                    }
                }
            }
            *audio_ticker = interval(audio_interval_for(new_audio, s.speed));
            audio_ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        }
        if let Some(stats) = live_stats {
            let has_audio = s.audio.is_some() && s.profile.effective_audio().is_some();
            *stats.media_file.lock().unwrap() = s.profile.clip.id.clone();
            *stats.codec.lock().unwrap() = if has_audio {
                s.profile.codec_label()
            } else {
                s.profile.clip.video_codec.as_str().to_owned()
            };
            stats.has_audio.store(has_audio, Ordering::Relaxed);
            stats.fps.store(u64::from(s.profile.fps), Ordering::Relaxed);
            stats.bitrate_kbps.store(
                u64::from(s.profile.effective_bitrate_kbps()),
                Ordering::Relaxed,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn client(
    stream: TcpStream,
    peer_addr: SocketAddr,
    local_bind_ip: Ipv4Addr,
    base: &str,
    sdp_host: &str,
    channel_count: u16,
    router: ChannelMediaRouter,
    peers: Arc<RtspPeers>,
    peer_id: u64,
    options: RtspOptions,
) -> io::Result<()> {
    client_with_timeout(
        stream,
        peer_addr,
        local_bind_ip,
        base,
        sdp_host,
        channel_count,
        router,
        peers,
        peer_id,
        options,
        CLIENT_TIMEOUT,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn client_with_timeout(
    stream: TcpStream,
    peer_addr: SocketAddr,
    local_bind_ip: Ipv4Addr,
    base: &str,
    sdp_host: &str,
    channel_count: u16,
    router: ChannelMediaRouter,
    peers: Arc<RtspPeers>,
    peer_id: u64,
    options: RtspOptions,
    client_timeout: Duration,
) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let (read, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read);
    let mut active_stream: Option<Stream> = None;
    let mut live_stats: Option<Arc<RtspLiveStream>> = None;
    let mut cancel = None;
    let default_profile = router.default_main();
    let mut video_ticker = interval(default_profile.frame_period());
    video_ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut audio_ticker = interval(Duration::from_millis(20));
    audio_ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut out = Vec::with_capacity(4096);
    let mut rtcp_buf_v = [0u8; 512];
    let mut rtcp_buf_a = [0u8; 512];
    let mut content_base = format!("{base}/live/");
    let nonce = format!(
        "{:016x}{:016x}",
        rand::random::<u64>(),
        rand::random::<u64>()
    );
    let mut injector = FaultInjector::new(rand::random());
    let session_deadline = tokio::time::sleep(client_timeout);
    tokio::pin!(session_deadline);

    loop {
        let request = {
            loop {
                let frame_fut = read_client_frame(&mut reader);
                tokio::pin!(frame_fut);
                let frame = loop {
                    let now = Instant::now();
                    let replay_deadline =
                        active_stream.as_ref().and_then(|s| s.replay_deadline(now));
                    if replay_deadline == Some(now) {
                        let s = active_stream.as_mut().unwrap();
                        s.playing_since = None;
                        s.replay_position = s.source.replay_duration().unwrap();
                        cancel = None;
                        peers.stop_stream(peer_id);
                        live_stats = None;
                        peers.update(peer_id, Some("回放结束"), None);
                        continue;
                    }
                    let video_playing = active_stream
                        .as_ref()
                        .is_some_and(|s| s.playing_since.is_some() && s.video.is_some());
                    let audio_playing = active_stream.as_ref().is_some_and(|s| {
                        s.playing_since.is_some()
                            && s.audio.is_some()
                            && s.profile.effective_audio().is_some()
                    });
                    let end = replay_deadline.unwrap_or(now);
                    tokio::select! {
                        _ = stream_cancelled(cancel.as_mut()) => return Ok(()),
                        _ = &mut session_deadline => {
                            return Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "RTSP session timed out",
                            ));
                        }
                        result = &mut frame_fut => break result?,
                        _ = tokio::time::sleep_until(end), if replay_deadline.is_some() => {},
                        got_rtcp = drain_udp_rtcp(active_stream.as_ref(), &mut rtcp_buf_v, &mut rtcp_buf_a) => {
                            if got_rtcp {
                                session_deadline.as_mut().reset(Instant::now() + client_timeout);
                                peers.update(peer_id, None, None);
                            }
                        }
                        _ = video_ticker.tick(), if video_playing => {
                            let fault = options.fault.get();
                            if let Some(delay) = injector.extra_delay(&fault) {
                                tokio::select! {
                                    biased;
                                    _ = stream_cancelled(cancel.as_mut()) => return Ok(()),
                                    _ = tokio::time::sleep_until(end), if replay_deadline.is_some() => continue,
                                    _ = tokio::time::sleep(delay) => {}
                                }
                            }
                            if replay_deadline.is_some() && Instant::now() >= end {
                                continue;
                            }
                            let s = active_stream.as_mut().unwrap();
                            // Hot-swap media profile seamlessly when switch_media updates the channel.
                            sync_media_profile(
                                s,
                                &router,
                                &mut video_ticker,
                                &mut audio_ticker,
                                live_stats.as_ref(),
                            );
                            out.clear();
                            let sent_bytes = s.advance_video(&mut out, &fault, &mut injector).await?;
                            if !out.is_empty() {
                                tokio::select! {
                                    biased;
                                    _ = stream_cancelled(cancel.as_mut()) => return Ok(()),
                                    result = write(&mut writer, &out) => result?,
                                }
                            }
                            if sent_bytes > 0 {
                                peers.traffic.record(1, sent_bytes as u64);
                                if let Some(ref stats) = live_stats {
                                    stats.frames_sent.fetch_add(1, Ordering::Relaxed);
                                    stats.bytes_sent.fetch_add(sent_bytes as u64, Ordering::Relaxed);
                                }
                            }
                        }
                        _ = audio_ticker.tick(), if audio_playing => {
                            if replay_deadline.is_some() && Instant::now() >= end {
                                continue;
                            }
                            let fault = options.fault.get();
                            let s = active_stream.as_mut().unwrap();
                            sync_media_profile(
                                s,
                                &router,
                                &mut video_ticker,
                                &mut audio_ticker,
                                live_stats.as_ref(),
                            );
                            out.clear();
                            let sent_bytes = s.advance_audio(&mut out, &fault, &mut injector).await?;
                            if !out.is_empty() {
                                tokio::select! {
                                    biased;
                                    _ = stream_cancelled(cancel.as_mut()) => return Ok(()),
                                    result = write(&mut writer, &out) => result?,
                                }
                            }
                            if sent_bytes > 0 {
                                peers.traffic.record(0, sent_bytes as u64);
                                if let Some(ref stats) = live_stats {
                                    stats.bytes_sent.fetch_add(sent_bytes as u64, Ordering::Relaxed);
                                }
                            }
                        }
                    }
                };
                match frame {
                    ClientFrame::Interleaved => {
                        session_deadline
                            .as_mut()
                            .reset(Instant::now() + client_timeout);
                        peers.update(peer_id, None, None);
                    }
                    ClientFrame::Request(req) => {
                        session_deadline
                            .as_mut()
                            .reset(Instant::now() + client_timeout);
                        break req;
                    }
                }
            }
        };

        let cseq = request.seq;
        let target = path(&request.target);
        peers.update(peer_id, None, None);

        if request.method != "OPTIONS" && !verify_auth(&options.auth, &nonce, &request) {
            let challenge = match options.auth.mode {
                RtspAuthMode::Basic => {
                    format!("WWW-Authenticate: Basic realm=\"{AUTH_REALM}\"\r\n")
                }
                RtspAuthMode::Digest => format!(
                    "WWW-Authenticate: Digest realm=\"{AUTH_REALM}\", nonce=\"{nonce}\", algorithm=MD5\r\n"
                ),
                RtspAuthMode::None => String::new(),
            };
            respond(&mut writer, cseq, "401 Unauthorized", &challenge, "").await?;
            continue;
        }

        let uniview_path = options
            .uniview_paths
            .then(|| match_uniview_stream_path(target, channel_count))
            .flatten();
        let stream_path = uniview_path.or_else(|| match_stream_path(target, channel_count));
        let session_matches = active_stream.as_ref().is_some_and(|s| s.matches(&request));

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
            ("GET_PARAMETER", _) if stream_path.is_some() || target == "*" => {
                if let Some(session) = active_stream.as_mut().filter(|_| session_matches) {
                    respond(
                        &mut writer,
                        cseq,
                        "200 OK",
                        &format!("Session: {}\r\n", session.session),
                        "",
                    )
                    .await?;
                } else {
                    respond(&mut writer, cseq, "454 Session Not Found", "", "").await?;
                }
            }
            (_, None) => {
                respond(&mut writer, cseq, "404 Not Found", "", "").await?;
            }
            ("DESCRIBE", Some((StreamSource::Live { channel, .. }, None)))
            | ("SETUP", Some((StreamSource::Live { channel, .. }, Some(_))))
            | ("PLAY", Some((StreamSource::Live { channel, .. }, _)))
                if !peers.channel_status.is_online(channel) =>
            {
                respond(&mut writer, cseq, CHANNEL_OFFLINE, "", "").await?;
            }
            ("DESCRIBE", Some((source, None))) => {
                peers.update(peer_id, Some("协商拉流"), Some(target.to_owned()));
                let profile = router.profile_for(source.channel(), source.is_sub());
                content_base = content_base_for(&request.target, base);
                let control =
                    if uniview_path.is_some() && matches!(source, StreamSource::Live { .. }) {
                        // Track IDs resolve against Content-Base, but the live aggregate has no final slash.
                        content_base.trim_end_matches('/')
                    } else {
                        "*"
                    };
                let range = source
                    .replay_duration()
                    .map_or_else(|| "0-".to_owned(), |d| format!("0-{}", d.as_secs()));
                let bitrate = profile.effective_bitrate_kbps();
                let video_rtpmap = profile.clip.video_codec.rtpmap_encoding();
                let audio_sdp = profile
                    .effective_audio()
                    .map(|a| a.sdp_lines(1))
                    .unwrap_or_default();
                let sdp = format!(
                    "v=0\r\no=- 0 0 IN IP4 {sdp_host}\r\ns=Video-Sim\r\nc=IN IP4 {sdp_host}\r\nb=AS:{bitrate}\r\nt=0 0\r\na=control:{control}\r\na=range:npt={range}\r\nm=video 0 RTP/AVP {RTP_PAYLOAD_TYPE}\r\na=rtpmap:{RTP_PAYLOAD_TYPE} {video_rtpmap}\r\na=fmtp:{RTP_PAYLOAD_TYPE} {}\r\na=framerate:{}\r\na=control:trackID=0\r\n{audio_sdp}",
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
            ("SETUP", Some((source, Some(track_kind)))) => {
                let Some(client_transport) = request
                    .headers
                    .get("transport")
                    .and_then(|value| parse_transport_header(value))
                else {
                    respond(&mut writer, cseq, "461 Unsupported Transport", "", "").await?;
                    continue;
                };

                let profile = router.profile_for(source.channel(), source.is_sub());
                if track_kind == TrackKind::Audio && profile.effective_audio().is_none() {
                    respond(&mut writer, cseq, "404 Not Found", "", "").await?;
                    continue;
                }

                let has_session_hdr = request.headers.contains_key("session");
                if let Some(ref existing) = active_stream {
                    if has_session_hdr && !existing.matches(&request) {
                        respond(&mut writer, cseq, "454 Session Not Found", "", "").await?;
                        continue;
                    }
                    if existing.source != source {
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
                    let already_setup = match track_kind {
                        TrackKind::Video => existing.video.is_some(),
                        TrackKind::Audio => existing.audio.is_some(),
                    };
                    if already_setup {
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
                } else if has_session_hdr {
                    respond(&mut writer, cseq, "454 Session Not Found", "", "").await?;
                    continue;
                }

                let (track_transport, transport_resp) = match client_transport {
                    ClientTransport::TcpInterleaved(requested) => {
                        let used = used_interleaved_channels(active_stream.as_ref());
                        let pair = match requested {
                            Some(pair) => {
                                if channels_conflict(pair, &used) {
                                    respond(&mut writer, cseq, "461 Unsupported Transport", "", "")
                                        .await?;
                                    continue;
                                }
                                pair
                            }
                            None => {
                                let Some(pair) = allocate_interleaved_pair(&used) else {
                                    respond(&mut writer, cseq, "461 Unsupported Transport", "", "")
                                        .await?;
                                    continue;
                                };
                                pair
                            }
                        };
                        let (rtp, rtcp) = pair;
                        (
                            TrackTransport::TcpInterleaved(rtp, rtcp),
                            format!("RTP/AVP/TCP;unicast;interleaved={rtp}-{rtcp}"),
                        )
                    }
                    ClientTransport::Udp {
                        rtp_port,
                        rtcp_port,
                    } => {
                        let peer_ip = match peer_addr.ip() {
                            IpAddr::V4(v4) => v4,
                            IpAddr::V6(_) => {
                                respond(&mut writer, cseq, "461 Unsupported Transport", "", "")
                                    .await?;
                                continue;
                            }
                        };
                        let Ok((rtp_sock, rtcp_sock)) =
                            options.port_pool.bind_udp_pair(local_bind_ip).await
                        else {
                            respond(&mut writer, cseq, "500 Internal Server Error", "", "").await?;
                            continue;
                        };
                        if rtp_sock
                            .connect(SocketAddrV4::new(peer_ip, rtp_port))
                            .await
                            .is_err()
                            || rtcp_sock
                                .connect(SocketAddrV4::new(peer_ip, rtcp_port))
                                .await
                                .is_err()
                        {
                            respond(&mut writer, cseq, "500 Internal Server Error", "", "").await?;
                            continue;
                        }
                        let server_rtp = rtp_sock.local_addr().map(|a| a.port()).unwrap_or(0);
                        let server_rtcp = rtcp_sock.local_addr().map(|a| a.port()).unwrap_or(0);
                        (
                            TrackTransport::Udp {
                                rtp: rtp_sock,
                                rtcp: rtcp_sock,
                            },
                            format!(
                                "RTP/AVP;unicast;client_port={rtp_port}-{rtcp_port};server_port={server_rtp}-{server_rtcp}"
                            ),
                        )
                    }
                };

                let pt = match track_kind {
                    TrackKind::Video => RTP_PAYLOAD_TYPE,
                    TrackKind::Audio => profile
                        .effective_audio()
                        .map(|a| a.codec.rtp_payload_type())
                        .unwrap_or(8),
                };
                let track = TrackState::new(track_transport, pt);
                let ssrc = track.packetizer.ssrc;

                let s = active_stream.get_or_insert_with(|| Stream::new(source, profile));
                match track_kind {
                    TrackKind::Video => s.video = Some(track),
                    TrackKind::Audio => s.audio = Some(track),
                }

                let extra = format!(
                    "Transport: {transport_resp};ssrc={ssrc:08X}\r\nSession: {};timeout={}\r\n",
                    s.session,
                    CLIENT_TIMEOUT.as_secs()
                );
                respond(&mut writer, cseq, "200 OK", &extra, "").await?;
            }
            ("PLAY", Some((source, _))) => {
                let Some(session) = active_stream
                    .as_mut()
                    .filter(|s| session_matches && s.source == source)
                else {
                    respond(&mut writer, cseq, "454 Session Not Found", "", "").await?;
                    continue;
                };
                let replay_range = source
                    .replay_duration()
                    .map(|duration| (session.replay_position_at(Instant::now()), duration));
                if replay_range.is_some_and(|(position, duration)| position >= duration) {
                    respond(&mut writer, cseq, "457 Invalid Range", "", "").await?;
                    continue;
                }
                if live_stats.is_none() {
                    let clean_target = target.split('?').next().unwrap_or(target);
                    let has_audio =
                        session.audio.is_some() && session.profile.effective_audio().is_some();
                    let Some((stats, cancelled)) = peers.start_stream(
                        peer_id,
                        session.session.clone(),
                        clean_target,
                        source,
                        session.protocol_label(),
                        session.primary_ssrc(),
                        &session.profile,
                        has_audio,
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
                    session.speed = spd;
                }
                let base_ns = session.profile.frame_period().as_nanos() as f64;
                let scaled_ns =
                    (base_ns / session.speed).clamp(2_000_000.0, 2_000_000_000.0) as u64;
                video_ticker = interval(Duration::from_nanos(scaled_ns));
                video_ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);

                let a_dur = audio_interval_for(session.profile.effective_audio(), session.speed);
                audio_ticker = interval(a_dur);
                audio_ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);

                let scale_hdr = scale
                    .map(|s| format!("Scale: {s:.2}\r\n"))
                    .unwrap_or_default();

                if uniview_path.is_some() {
                    let (aggregate, _) = strip_track_suffix(&request.target);
                    content_base = content_base_for(aggregate, base);
                }
                let mut rtp_info_parts = Vec::new();
                if let Some(ref v) = session.video {
                    rtp_info_parts.push(format!(
                        "url={content_base}trackID=0;seq={};rtptime={}",
                        v.packetizer.next_sequence(),
                        v.timestamp
                    ));
                }
                if let Some(ref a) = session.audio {
                    rtp_info_parts.push(format!(
                        "url={content_base}trackID=1;seq={};rtptime={}",
                        a.packetizer.next_sequence(),
                        a.timestamp
                    ));
                }
                let rtp_info = rtp_info_parts.join(",");
                let range = replay_range.map_or_else(
                    || "0.000-".to_owned(),
                    |(position, duration)| {
                        format!(
                            "{}.{:03}-{}",
                            position.as_secs(),
                            position.subsec_millis(),
                            duration.as_secs(),
                        )
                    },
                );
                let info = format!(
                    "Session: {}\r\nRange: npt={range}\r\n{scale_hdr}RTP-Info: {rtp_info}\r\n",
                    session.session,
                );
                respond(&mut writer, cseq, "200 OK", &info, "").await?;
                if let Some(ref stats) = live_stats {
                    stats.paused.store(false, Ordering::Relaxed);
                    if let Some(spd) = scale {
                        stats.speed_bits.store(spd.to_bits(), Ordering::Relaxed);
                    }
                }
                if session.playing_since.is_none() {
                    video_ticker.reset_immediately();
                    audio_ticker.reset_immediately();
                }
                if let Some((position, _)) = replay_range {
                    session.replay_position = position;
                }
                session.playing_since = Some(Instant::now());
                peers.update(peer_id, Some("拉流播放"), Some(target.to_owned()));
            }
            ("PAUSE", _) => {
                let Some(session) = active_stream.as_mut().filter(|_| session_matches) else {
                    respond(&mut writer, cseq, "454 Session Not Found", "", "").await?;
                    continue;
                };
                session.pause(Instant::now());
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
            ("TEARDOWN", _) => {
                if let Some(session) = active_stream.as_mut().filter(|_| session_matches) {
                    respond(
                        &mut writer,
                        cseq,
                        "200 OK",
                        &format!("Session: {}\r\n", session.session),
                        "",
                    )
                    .await?;
                    peers.stop_stream(peer_id);
                    return Ok(());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniview_paths_match_main_sub_and_third_tracks() {
        for (index, stream) in [StreamIndex::Main, StreamIndex::Sub, StreamIndex::Third]
            .into_iter()
            .enumerate()
        {
            let live = format!("/unicast/c2/s{index}/live");
            let live_source = StreamSource::Live { channel: 2, stream };
            assert_eq!(
                match_uniview_stream_path(&live, 2),
                Some((live_source, None))
            );
            assert_eq!(live_source.is_sub(), index != 0);
            assert_eq!(match_stream_path(&live, 2), None);

            let replay = format!("/c2/b0/e18446744073709551615/replay/s{index}/");
            let replay_source = StreamSource::Replay {
                channel: 2,
                stream,
                bounds: Some(ReplayBounds {
                    begin: 0,
                    end: u64::MAX,
                }),
            };
            assert_eq!(
                match_uniview_stream_path(&replay, 2),
                Some((replay_source, None))
            );
            assert_eq!(replay_source.is_sub(), index != 0);
            assert_eq!(match_stream_path(&replay, 2), None);

            for (track_id, kind) in [(0, TrackKind::Video), (1, TrackKind::Audio)] {
                let live_track = format!("{live}/trackID={track_id}");
                let replay_track = format!("{replay}trackID={track_id}");
                assert_eq!(
                    match_uniview_stream_path(&live_track, 2),
                    Some((live_source, Some(kind)))
                );
                assert_eq!(
                    match_uniview_stream_path(&replay_track, 2),
                    Some((replay_source, Some(kind)))
                );
            }
        }
        assert!(!RtspOptions::default().uniview_paths);
    }

    #[test]
    fn uniview_paths_reject_invalid_channels_times_or_segments() {
        for path in [
            "/unicast/c0/s0/live",
            "/unicast/c3/s0/live",
            "/unicast/c+1/s0/live",
            "/unicast/c1/s3/live",
            "/unicast/c1/s0/live/",
            "/unicast/c1/s0/live/trackID=3",
            "/unicast/c1/s0/live?other",
            "/c1/b1/e1/replay/s0/",
            "/c1/b2/e1/replay/s0/",
            "/c1/b-1/e1/replay/s0/",
            "/c1/b+0/e1/replay/s0/",
            "/c1/b0/e18446744073709551616/replay/s0/",
            "/c1/b0/e1/replay/s0",
            "/c1/b0/e1/replay/s0//trackID=0",
            "/c1/b0/e1/replay/s0/trackID=1/",
        ] {
            assert_eq!(match_uniview_stream_path(path, 2), None, "{path}");
        }
    }

    #[test]
    fn uniview_replay_deadline_tracks_position_pause_and_scale() {
        let (source, _) =
            match_uniview_stream_path("/c1/b1700000000/e1700000010/replay/s0/", 1).unwrap();
        let profile = StreamProfile::new(sim_media::builtin_clip(), None, None);
        let mut session = Stream::new(source, profile);
        let started = Instant::now();
        session.playing_since = Some(started);
        session.speed = 2.0;
        assert_eq!(
            session.replay_deadline(started),
            Some(started + Duration::from_secs(5))
        );

        session.pause(started + Duration::from_secs(2));
        let resumed = started + Duration::from_secs(20);
        assert_eq!(session.replay_position_at(resumed), Duration::from_secs(4));
        assert_eq!(session.replay_deadline(resumed), None);

        session.playing_since = Some(resumed);
        session.speed = 0.5;
        let end = resumed + Duration::from_secs(12);
        assert_eq!(session.replay_deadline(resumed), Some(end));
        assert_eq!(session.replay_position_at(end), Duration::from_secs(10));
        assert_eq!(session.replay_deadline(end), Some(end));
    }

    #[test]
    fn parse_transport_header_handles_udp_fallback_port_bounds_and_optional_interleaved() {
        // Invalid UDP client_port in first alternative must fall back to valid TCP alternative.
        assert_eq!(
            parse_transport_header(
                "RTP/AVP;unicast;client_port=notaport,RTP/AVP/TCP;unicast;interleaved=0-1"
            ),
            Some(ClientTransport::TcpInterleaved(Some((0, 1))))
        );
        // Single port 65535 must be rejected (cannot pair with 65536).
        assert_eq!(
            parse_transport_header("RTP/AVP;unicast;client_port=65535"),
            None
        );
        // Valid single port expands to (port, port + 1).
        assert_eq!(
            parse_transport_header("RTP/AVP;unicast;client_port=5000"),
            Some(ClientTransport::Udp {
                rtp_port: 5000,
                rtcp_port: 5001,
            })
        );
        // Omitted interleaved preserves None so SETUP allocates free channel pair.
        assert_eq!(
            parse_transport_header("RTP/AVP/TCP;unicast"),
            Some(ClientTransport::TcpInterleaved(None))
        );
        // Interleaved channel conflict and allocation helpers.
        assert_eq!(allocate_interleaved_pair(&[(0, 1)]), Some((2, 3)));
        assert_eq!(allocate_interleaved_pair(&[(1, 2)]), Some((4, 5)));
        assert!(channels_conflict((1, 2), &[(0, 1)]));
        assert!(!channels_conflict((2, 3), &[(0, 1)]));
    }

    #[test]
    fn rtsp_auth_supports_dynamic_password_lookup() {
        let store = Arc::new(Mutex::new(BTreeMap::from([(
            "alice".to_owned(),
            "pass1".to_owned(),
        )])));
        let lookup_store = Arc::clone(&store);
        let auth = RtspAuth {
            mode: RtspAuthMode::Digest,
            username: String::new(),
            password: String::new(),
            password_lookup: Some(Arc::new(move |u| {
                lookup_store.lock().unwrap().get(u).cloned()
            })),
        };
        let nonce = "deadbeef";
        let make_req = |user: &str, pass: &str| {
            let uri = "rtsp://127.0.0.1:8554/live";
            let ha1 = md5_hex(&format!("{user}:{AUTH_REALM}:{pass}"));
            let ha2 = md5_hex(&format!("DESCRIBE:{uri}"));
            let resp = md5_hex(&format!("{ha1}:{nonce}:{ha2}"));
            let mut headers = HashMap::new();
            headers.insert(
                "authorization".into(),
                format!(
                    "Digest username=\"{user}\", realm=\"{AUTH_REALM}\", nonce=\"{nonce}\", uri=\"{uri}\", response=\"{resp}\""
                ),
            );
            Request {
                method: "DESCRIBE".into(),
                target: uri.into(),
                seq: 1,
                headers,
            }
        };
        assert!(verify_auth(&auth, nonce, &make_req("alice", "pass1")));
        assert!(!verify_auth(&auth, nonce, &make_req("alice", "pass2")));
        store.lock().unwrap().insert("alice".into(), "pass2".into());
        assert!(!verify_auth(&auth, nonce, &make_req("alice", "pass1")));
        assert!(verify_auth(&auth, nonce, &make_req("alice", "pass2")));
        store.lock().unwrap().remove("alice");
        assert!(!verify_auth(&auth, nonce, &make_req("alice", "pass2")));
    }

    #[tokio::test]
    async fn rtsp_interleaved_rtcp_refreshes_session_timeout() {
        let listener = bind_tcp_v4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let profile = StreamProfile::new(sim_media::builtin_clip(), Some(10), None);
        let router =
            ChannelMediaRouter::new(Arc::new(MediaLibrary::in_memory()), 1, profile, None, &[])
                .unwrap();
        let peers = Arc::new(RtspPeers::new(
            1,
            None,
            Arc::new(TrafficMeter::default()),
            SharedFaultProfile::default(),
        ));
        let peers_clone = Arc::clone(&peers);
        let server_task = tokio::spawn(async move {
            let (sock, peer_addr) = listener.accept().await.unwrap();
            let peer_id = peers_clone.register(peer_addr);
            let base = format!("rtsp://{addr}");
            client_with_timeout(
                sock,
                peer_addr,
                Ipv4Addr::LOCALHOST,
                &base,
                "127.0.0.1",
                1,
                router,
                peers_clone,
                peer_id,
                RtspOptions::default(),
                Duration::from_millis(250),
            )
            .await
        });

        let mut sock = TcpStream::connect(addr).await.unwrap();
        // Send interleaved RTCP RR frames every 80ms across 400ms (> 250ms timeout).
        let rtcp_rr = [b'$', 1, 0, 8, 0x80, 201, 0, 1, 0, 0, 0, 1];
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_millis(80)).await;
            sock.write_all(&rtcp_rr).await.unwrap();
        }
        // Connection must still respond to OPTIONS after surviving beyond 250ms via RTCP only.
        sock.write_all(b"OPTIONS * RTSP/1.0\r\nCSeq: 1\r\n\r\n")
            .await
            .unwrap();
        let mut buf = [0u8; 256];
        let n = timeout(Duration::from_secs(1), sock.read(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert!(
            std::str::from_utf8(&buf[..n])
                .unwrap()
                .starts_with("RTSP/1.0 200 OK")
        );

        // Now go completely silent and verify timeout triggers.
        let result = timeout(Duration::from_secs(2), server_task)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(result, Err(err) if err.kind() == io::ErrorKind::TimedOut));
    }
}

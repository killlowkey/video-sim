//! Pure-Rust RTMP 1.0 & Enhanced RTMP (H.265/hvc1) active publisher driver.
//! Supports H.264/H.265 + AAC/G.711 dual-track publishing, multi-channel fanout,
//! automatic reconnect, per-channel media routing, and runtime fault injection.

use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sim_media::{
    AudioCodec, BUILTIN_ID, FaultInjector, MediaClip, MediaLibrary, NetFaultProfile,
    SharedFaultProfile, StreamProfile, VideoCodec,
};
use sim_sdk::{
    ConnectedPeer, DeviceInstance, DeviceSpec, DriverDescriptor, DriverError, PlatformSettings,
    ProtocolDriver, RuntimeSnapshot, TrafficMeter, async_trait,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout};

use crate::channel_media::{
    ChannelMediaOverride, ChannelMediaRouter, SET_FAULT_PROFILE, SWITCH_MEDIA, apply_fault_action,
    apply_switch_media_action, audio_mode_schema, fault_action_descriptor, parse_audio_mode,
    resolve_fault_profile, switch_media_action_descriptor, validate_channel_overrides,
};
use crate::rtsp::{TOGGLE_CHANNEL_STATUS, channel_status_action};
use crate::{Worker, config, now_unix_ms};

const MAX_CHANNELS: u16 = 64;
const DEFAULT_RECONNECT_MS: u64 = 3000;
const MAX_RECONNECT_MS: u64 = 30_000;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const OUT_CHUNK_SIZE: usize = 4096;

pub(crate) struct RtmpDriver {
    pub(crate) media: Arc<MediaLibrary>,
    pub(crate) _platform: Arc<RwLock<PlatformSettings>>,
    pub(crate) traffic: Arc<TrafficMeter>,
}

fn default_channels() -> u16 {
    1
}

fn default_reconnect_ms() -> u64 {
    DEFAULT_RECONNECT_MS
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    target_url: String,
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
    #[serde(default = "default_reconnect_ms")]
    reconnect_interval_ms: u64,
    #[serde(default)]
    channel_media: Vec<ChannelMediaOverride>,
    #[serde(default)]
    fault: Option<NetFaultProfile>,
}

#[derive(Clone, Debug)]
struct ParsedRtmpUrl {
    host: String,
    port: u16,
    app: String,
    stream_key: String,
    query: Option<String>,
}

impl ParsedRtmpUrl {
    fn parse(raw: &str) -> Result<Self, DriverError> {
        let trimmed = raw.trim();
        let rest = trimmed
            .strip_prefix("rtmp://")
            .ok_or_else(|| DriverError::Invalid("RTMP 地址必须以 rtmp:// 开头".into()))?;
        let (before_query, query) = match rest.split_once('?') {
            Some((a, b)) => (a, Some(b.to_owned())),
            None => (rest, None),
        };
        let (authority, path) = before_query.split_once('/').ok_or_else(|| {
            DriverError::Invalid(
                "RTMP 地址缺少应用名和流名（例如 rtmp://127.0.0.1:1935/live/test）".into(),
            )
        })?;
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) if !h.contains(':') => {
                let port = p
                    .parse::<u16>()
                    .ok()
                    .filter(|&v| v > 0)
                    .ok_or_else(|| DriverError::Invalid("RTMP 端口无效".into()))?;
                (h.trim().to_owned(), port)
            }
            _ => (authority.trim().to_owned(), 1935),
        };
        if host.is_empty() || host.chars().any(char::is_whitespace) {
            return Err(DriverError::Invalid("RTMP 目标主机名无效".into()));
        }
        let path = path.trim_matches('/');
        let (app, stream_key) = path
            .split_once('/')
            .ok_or_else(|| DriverError::Invalid("RTMP 路径须包含 app/stream_key".into()))?;
        if app.is_empty() || stream_key.is_empty() {
            return Err(DriverError::Invalid("RTMP 应用名和流名不能为空".into()));
        }
        Ok(Self {
            host,
            port,
            app: app.to_owned(),
            stream_key: stream_key.to_owned(),
            query,
        })
    }

    fn channel_stream_key(&self, channel: u16, total_channels: u16) -> String {
        let base = if total_channels <= 1 {
            self.stream_key.clone()
        } else {
            format!("{}_ch{channel}", self.stream_key)
        };
        match &self.query {
            Some(q) => format!("{base}?{q}"),
            None => base,
        }
    }

    fn channel_url(&self, channel: u16, total_channels: u16) -> String {
        let key = self.channel_stream_key(channel, total_channels);
        format!("rtmp://{}:{}/{}/{}", self.host, self.port, self.app, key)
    }

    fn tc_url(&self) -> String {
        format!("rtmp://{}:{}/{}", self.host, self.port, self.app)
    }
}

impl Config {
    fn parse(value: &Value) -> Result<(Self, ParsedRtmpUrl), DriverError> {
        let cfg = config::<Self>(value)?;
        let parsed = ParsedRtmpUrl::parse(&cfg.target_url)?;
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
        if !(500..=60_000).contains(&cfg.reconnect_interval_ms) {
            return Err(DriverError::Invalid(
                "重连间隔 (reconnect_interval_ms) 须在 500–60000 ms 之间".into(),
            ));
        }
        parse_audio_mode(cfg.audio_mode.as_deref())?;
        validate_channel_overrides(&cfg.channel_media, cfg.channels)?;
        if let Some(ref f) = cfg.fault {
            f.validate().map_err(DriverError::Invalid)?;
        }
        Ok((cfg, parsed))
    }
}

#[derive(Clone, Serialize)]
struct RtmpStreamSnapshot {
    call_id: String,
    channel_id: String,
    stream_type: &'static str,
    protocol: &'static str,
    destination: String,
    ssrc: String,
    codec: String,
    media_file: String,
    fps: u32,
    bitrate_kbps: u32,
    speed: f64,
    paused: bool,
    frames_sent: u64,
    bytes_sent: u64,
    started_at_ms: u64,
    has_audio: bool,
    fault_active: bool,
}

struct ChannelRuntime {
    channel: u16,
    call_id: String,
    destination: String,
    online: AtomicBool,
    publishing: AtomicBool,
    frames_sent: AtomicU64,
    bytes_sent: AtomicU64,
    started_at_ms: AtomicU64,
    reconnects: AtomicU64,
    last_error: Mutex<Option<String>>,
    online_tx: watch::Sender<bool>,
}

struct RtmpInstance {
    worker: Worker,
    parsed: ParsedRtmpUrl,
    channels_count: u16,
    channels: Vec<Arc<ChannelRuntime>>,
    router: ChannelMediaRouter,
    fault: SharedFaultProfile,
}

#[async_trait]
impl ProtocolDriver for RtmpDriver {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            id: "rtmp".into(),
            name: "RTMP".into(),
            description: "纯 Rust RTMP 主动推流源，支持 H.264 与 Enhanced RTMP H.265、AAC/G.711 双轨、多路并发、断线自动重连与弱网注入。".into(),
            config_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["target_url"],
                "properties": {
                    "target_url": { "type": "string", "minLength": 10, "maxLength": 512 },
                    "channels": { "type": "integer", "minimum": 1, "maximum": MAX_CHANNELS, "default": 1 },
                    "media_file": { "type": "string", "default": BUILTIN_ID },
                    "fps": { "type": "integer", "minimum": 1, "maximum": 60 },
                    "bitrate_kbps": { "type": "integer", "minimum": 0, "maximum": 16384 },
                    "audio_mode": audio_mode_schema(),
                    "reconnect_interval_ms": { "type": "integer", "minimum": 500, "maximum": 60000, "default": DEFAULT_RECONNECT_MS },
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
        let (cfg, parsed) = Config::parse(&spec.config)?;
        let audio_mode = parse_audio_mode(cfg.audio_mode.as_deref())?;
        let clip = self
            .media
            .resolve(cfg.media_file.as_deref())
            .map_err(DriverError::Invalid)?;
        let profile = StreamProfile::with_audio(clip, cfg.fps, cfg.bitrate_kbps, audio_mode);
        let router = ChannelMediaRouter::new(
            Arc::clone(&self.media),
            cfg.channels,
            profile,
            None,
            &cfg.channel_media,
        )?;
        let fault = resolve_fault_profile(cfg.fault.clone())?;

        let initial_online =
            crate::resolve_channel_online(usize::from(cfg.channels), channel_online);
        let mut channels = Vec::with_capacity(usize::from(cfg.channels));
        let mut rxs = Vec::with_capacity(usize::from(cfg.channels));
        for ch in 1..=cfg.channels {
            let online = initial_online[usize::from(ch - 1)];
            let (tx, rx) = watch::channel(online);
            let runtime = Arc::new(ChannelRuntime {
                channel: ch,
                call_id: format!("rtmp-{}-ch{ch}", spec.id),
                destination: parsed.channel_url(ch, cfg.channels),
                online: AtomicBool::new(online),
                publishing: AtomicBool::new(false),
                frames_sent: AtomicU64::new(0),
                bytes_sent: AtomicU64::new(0),
                started_at_ms: AtomicU64::new(0),
                reconnects: AtomicU64::new(0),
                last_error: Mutex::new(None),
                online_tx: tx,
            });
            channels.push(runtime);
            rxs.push(rx);
        }

        let worker_channels = channels.clone();
        let worker_parsed = parsed.clone();
        let worker_router = router.clone();
        let worker_fault = fault.clone();
        let worker_traffic = Arc::clone(&self.traffic);
        let total_channels = cfg.channels;
        let reconnect_ms = cfg.reconnect_interval_ms;

        let worker = Worker::spawn(move |mut stop| async move {
            let mut set = JoinSet::new();
            for (rt, rx) in worker_channels.into_iter().zip(rxs) {
                let p = worker_parsed.clone();
                let r = worker_router.clone();
                let f = worker_fault.clone();
                let t = Arc::clone(&worker_traffic);
                set.spawn(async move {
                    publish_channel_loop(rt, rx, p, total_channels, reconnect_ms, r, f, t).await;
                });
            }
            tokio::select! {
                _ = &mut stop => {
                    set.shutdown().await;
                }
                _ = async {
                    while set.join_next().await.is_some() {}
                } => {}
            }
            Ok(())
        });

        Ok(Box::new(RtmpInstance {
            worker,
            parsed,
            channels_count: cfg.channels,
            channels,
            router,
            fault,
        }))
    }
}

#[async_trait]
impl DeviceInstance for RtmpInstance {
    async fn snapshot(&self) -> RuntimeSnapshot {
        let stopped = self.worker.finished().await;
        let fault_active = self.fault.is_active();
        let main = self.router.default_main();
        let mut streams = Vec::new();
        let mut connections = Vec::new();
        let mut channel_online = Vec::with_capacity(self.channels.len());
        let mut stream_urls = Vec::with_capacity(self.channels.len());
        let now = now_unix_ms();

        for ch in &self.channels {
            let online = ch.online.load(Ordering::Relaxed);
            channel_online.push(online);
            stream_urls.push(ch.destination.clone());
            if !stopped && ch.publishing.load(Ordering::Relaxed) {
                let prof = self.router.profile_for(ch.channel, false);
                let started = ch.started_at_ms.load(Ordering::Relaxed);
                streams.push(RtmpStreamSnapshot {
                    call_id: ch.call_id.clone(),
                    channel_id: format!("CH{:02}", ch.channel),
                    stream_type: "Play",
                    protocol: "RTMP",
                    destination: ch.destination.clone(),
                    ssrc: format!("CH{:02}", ch.channel),
                    codec: prof.codec_label(),
                    media_file: prof.clip.id.clone(),
                    fps: prof.fps,
                    bitrate_kbps: prof.effective_bitrate_kbps(),
                    speed: 1.0,
                    paused: false,
                    frames_sent: ch.frames_sent.load(Ordering::Relaxed),
                    bytes_sent: ch.bytes_sent.load(Ordering::Relaxed),
                    started_at_ms: started,
                    has_audio: prof.effective_audio().is_some(),
                    fault_active,
                });
                connections.push(ConnectedPeer {
                    ip: self.parsed.host.clone(),
                    remote_addr: format!("{}:{}", self.parsed.host, self.parsed.port),
                    protocol: "RTMP".into(),
                    role: "推流目标服务器".into(),
                    active: true,
                    connected_at_ms: started,
                    last_seen_ms: now,
                    detail: Some(ch.destination.clone()),
                });
            }
        }

        let last_error = self
            .channels
            .iter()
            .find_map(|c| c.last_error.lock().unwrap().clone());
        let reconnects: u64 = self
            .channels
            .iter()
            .map(|c| c.reconnects.load(Ordering::Relaxed))
            .sum();

        RuntimeSnapshot {
            status: if stopped { "stopped" } else { "running" }.into(),
            details: json!({
                "target_url": self.parsed.channel_url(1, 1),
                "url": stream_urls.first().cloned().unwrap_or_default(),
                "stream_urls": stream_urls,
                "channels": self.channels_count,
                "channel_online": channel_online,
                "transport": "rtmp",
                "codec": main.codec_label(),
                "has_audio": main.effective_audio().is_some(),
                "media_file": main.clip.id,
                "fps": main.fps,
                "bitrate_kbps": main.effective_bitrate_kbps(),
                "reconnects": reconnects,
                "last_error": last_error,
                "fault_active": fault_active,
                "fault": self.fault.get(),
                "streaming": !stopped && !streams.is_empty(),
                "active_streams": streams.len(),
                "streams": streams,
                "connection_count": connections.len(),
                "connections": connections,
            }),
        }
    }

    async fn action(&self, action: &str, params: Value) -> Result<Value, DriverError> {
        match action {
            TOGGLE_CHANNEL_STATUS => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct ToggleInput {
                    channel: u16,
                    online: bool,
                }
                let input = config::<ToggleInput>(&params)?;
                let Some(ch) = input
                    .channel
                    .checked_sub(1)
                    .and_then(|idx| self.channels.get(usize::from(idx)))
                else {
                    return Err(DriverError::Invalid(format!(
                        "通道须在 1–{} 之间",
                        self.channels.len()
                    )));
                };
                ch.online.store(input.online, Ordering::Relaxed);
                let _ = ch.online_tx.send(input.online);
                Ok(json!({ "channel": input.channel, "online": input.online }))
            }
            SET_FAULT_PROFILE => apply_fault_action(&self.fault, &params),
            SWITCH_MEDIA => apply_switch_media_action(&self.router, &params),
            _ => Err(DriverError::Unsupported(action.into())),
        }
    }

    async fn stop(&self) -> Result<(), DriverError> {
        self.worker.stop().await
    }

    async fn stop_stream(&self, call_id: &str) -> Result<bool, DriverError> {
        if let Some(ch) = self.channels.iter().find(|c| c.call_id == call_id) {
            ch.online.store(false, Ordering::Relaxed);
            let _ = ch.online_tx.send(false);
            return Ok(true);
        }
        Ok(false)
    }
}

#[allow(clippy::too_many_arguments)]
async fn publish_channel_loop(
    rt: Arc<ChannelRuntime>,
    mut online_rx: watch::Receiver<bool>,
    parsed: ParsedRtmpUrl,
    total_channels: u16,
    base_reconnect_ms: u64,
    router: ChannelMediaRouter,
    fault_handle: SharedFaultProfile,
    traffic: Arc<TrafficMeter>,
) {
    let mut backoff_ms = base_reconnect_ms;
    loop {
        while !*online_rx.borrow() {
            rt.publishing.store(false, Ordering::Relaxed);
            if online_rx.changed().await.is_err() {
                return;
            }
        }

        let res = publish_once(
            &rt,
            &mut online_rx,
            &parsed,
            total_channels,
            &router,
            &fault_handle,
            &traffic,
        )
        .await;

        rt.publishing.store(false, Ordering::Relaxed);
        match res {
            Ok(()) => {
                backoff_ms = base_reconnect_ms;
            }
            Err(err) => {
                *rt.last_error.lock().unwrap() = Some(err.to_string());
                rt.reconnects.fetch_add(1, Ordering::Relaxed);
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(backoff_ms)) => {}
                    changed = online_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                }
                backoff_ms = (backoff_ms.saturating_mul(2)).min(MAX_RECONNECT_MS);
            }
        }
    }
}

async fn publish_once(
    rt: &Arc<ChannelRuntime>,
    online_rx: &mut watch::Receiver<bool>,
    parsed: &ParsedRtmpUrl,
    total_channels: u16,
    router: &ChannelMediaRouter,
    fault_handle: &SharedFaultProfile,
    traffic: &Arc<TrafficMeter>,
) -> io::Result<()> {
    let addr = format!("{}:{}", parsed.host, parsed.port);
    let mut tcp = timeout(CONNECT_TIMEOUT, TcpStream::connect(&addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "连接 RTMP 服务器超时"))??;
    let _ = tcp.set_nodelay(true);

    rtmp_handshake(&mut tcp).await?;

    let mut reader = RtmpReader::new();
    let stream_key = parsed.channel_stream_key(rt.channel, total_channels);
    let profile = router.profile_for(rt.channel, false);

    // 1. Set Chunk Size = 4096
    let chunk_size_payload = (OUT_CHUNK_SIZE as u32).to_be_bytes();
    write_rtmp_message(&mut tcp, 2, 1, 0, 0, &chunk_size_payload).await?;

    // 2. connect (tx = 1)
    let connect_cmd = encode_connect_cmd(&parsed.app, &parsed.tc_url());
    write_rtmp_message(&mut tcp, 3, 20, 0, 0, &connect_cmd).await?;
    reader.wait_for_tx_result(&mut tcp, 1.0).await?;

    // 3. releaseStream (tx = 2) + FCPublish (tx = 3) + createStream (tx = 4)
    let release_cmd = encode_stream_cmd("releaseStream", 2.0, &stream_key);
    write_rtmp_message(&mut tcp, 3, 20, 0, 0, &release_cmd).await?;
    let fcpublish_cmd = encode_stream_cmd("FCPublish", 3.0, &stream_key);
    write_rtmp_message(&mut tcp, 3, 20, 0, 0, &fcpublish_cmd).await?;
    let create_cmd = encode_create_stream_cmd(4.0);
    write_rtmp_message(&mut tcp, 3, 20, 0, 0, &create_cmd).await?;
    let msg_stream_id = reader.wait_for_tx_result(&mut tcp, 4.0).await?.unwrap_or(1);

    // 4. publish (tx = 5)
    let publish_cmd = encode_publish_cmd(5.0, &stream_key);
    write_rtmp_message(&mut tcp, 8, 20, msg_stream_id, 0, &publish_cmd).await?;
    reader.wait_for_publish_start(&mut tcp).await?;

    *rt.last_error.lock().unwrap() = None;
    rt.started_at_ms.store(now_unix_ms(), Ordering::Relaxed);
    rt.publishing.store(true, Ordering::Relaxed);

    // 5. Send metadata + sequence headers
    let mut current_clip = Arc::clone(&profile.clip);
    let mut current_audio_codec = profile.effective_audio().map(|a| a.codec);
    send_headers(&mut tcp, msg_stream_id, &profile).await?;

    let mut injector = FaultInjector::new(rand::random());
    let mut video_index: usize = 0;
    let mut audio_index: usize = 0;
    let mut video_ts_ms: f64 = 0.0;
    let mut audio_ts_ms: f64 = 0.0;
    let mut next_video_at = Instant::now();
    let mut next_audio_at = Instant::now();
    let mut tag_buf = Vec::with_capacity(64 * 1024);

    loop {
        if !*online_rx.borrow() {
            return Ok(());
        }
        let prof = router.profile_for(rt.channel, false);
        let new_audio_codec = prof.effective_audio().map(|a| a.codec);
        if !Arc::ptr_eq(&prof.clip, &current_clip) || new_audio_codec != current_audio_codec {
            current_clip = Arc::clone(&prof.clip);
            current_audio_codec = new_audio_codec;
            video_index = 0;
            audio_index = 0;
            send_headers(&mut tcp, msg_stream_id, &prof).await?;
        }

        let has_audio = prof.effective_audio().is_some();
        let next_tick = if has_audio {
            next_video_at.min(next_audio_at)
        } else {
            next_video_at
        };

        tokio::select! {
            changed = online_rx.changed() => {
                if changed.is_err() || !*online_rx.borrow() {
                    return Ok(());
                }
                continue;
            }
            _ = tokio::time::sleep_until(next_tick) => {}
        }

        let now = Instant::now();
        let fault = fault_handle.get();

        // Send audio tag
        if has_audio
            && now >= next_audio_at
            && let Some(audio) = prof.effective_audio()
            && !audio.frames.is_empty()
        {
            let frame = &audio.frames[audio_index % audio.frames.len()];
            if !injector.is_frozen(&fault) && !injector.should_drop_packet(&fault) {
                tag_buf.clear();
                match audio.codec {
                    AudioCodec::Aac => {
                        tag_buf.extend_from_slice(&[0xAF, 0x01]);
                        tag_buf.extend_from_slice(&frame.data);
                    }
                    AudioCodec::Pcma => {
                        tag_buf.push(0x72);
                        tag_buf.extend_from_slice(&frame.data);
                    }
                    AudioCodec::Pcmu => {
                        tag_buf.push(0x82);
                        tag_buf.extend_from_slice(&frame.data);
                    }
                }
                injector.maybe_corrupt(&fault, &mut tag_buf, 2);
                let written =
                    write_rtmp_message(&mut tcp, 4, 8, msg_stream_id, audio_ts_ms as u32, &tag_buf)
                        .await?;
                rt.bytes_sent.fetch_add(written as u64, Ordering::Relaxed);
                traffic.record(0, written as u64);
            }
            let dur = audio.frame_duration(audio_index);
            audio_ts_ms += dur.as_secs_f64() * 1000.0;
            audio_index = audio_index.wrapping_add(1);
            next_audio_at = if next_audio_at + dur < now {
                now + dur
            } else {
                next_audio_at + dur
            };
        }

        // Send video tag
        if now >= next_video_at {
            if let Some(delay) = injector.extra_delay(&fault) {
                tokio::select! {
                    _ = online_rx.changed() => {
                        if !*online_rx.borrow() {
                            return Ok(());
                        }
                    }
                    _ = tokio::time::sleep(delay) => {}
                }
            }
            let (nalus, is_key) = prof.frame_nalus(video_index);
            if !injector.is_frozen(&fault)
                && !injector.should_drop_frame(&fault, is_key)
                && !injector.should_drop_packet(&fault)
            {
                tag_buf.clear();
                encode_video_frame_tag(prof.clip.video_codec, &nalus, is_key, &mut tag_buf);
                injector.maybe_corrupt(&fault, &mut tag_buf, 5);
                let written =
                    write_rtmp_message(&mut tcp, 6, 9, msg_stream_id, video_ts_ms as u32, &tag_buf)
                        .await?;
                rt.frames_sent.fetch_add(1, Ordering::Relaxed);
                rt.bytes_sent.fetch_add(written as u64, Ordering::Relaxed);
                traffic.record(1, written as u64);
            }

            let step = prof.frame_period();
            video_ts_ms += 1000.0 / f64::from(prof.fps);
            video_index = (video_index + 1) % prof.clip.units.len().max(1);
            next_video_at = if next_video_at + step < now {
                now + step
            } else {
                next_video_at + step
            };
        }
    }
}

async fn send_headers(
    tcp: &mut TcpStream,
    msg_stream_id: u32,
    profile: &StreamProfile,
) -> io::Result<()> {
    let meta = encode_metadata(profile);
    write_rtmp_message(tcp, 4, 18, msg_stream_id, 0, &meta).await?;

    let video_seq = build_video_sequence_header(&profile.clip);
    write_rtmp_message(tcp, 6, 9, msg_stream_id, 0, &video_seq).await?;

    if let Some(audio) = profile.effective_audio()
        && audio.codec == AudioCodec::Aac
    {
        let mut aac_seq = Vec::with_capacity(2 + audio.config.len());
        aac_seq.extend_from_slice(&[0xAF, 0x00]);
        aac_seq.extend_from_slice(&audio.config);
        write_rtmp_message(tcp, 4, 8, msg_stream_id, 0, &aac_seq).await?;
    }
    Ok(())
}

fn build_video_sequence_header(clip: &MediaClip) -> Vec<u8> {
    match clip.video_codec {
        VideoCodec::H264 => {
            let mut out = Vec::with_capacity(16 + clip.sps.len() + clip.pps.len());
            out.extend_from_slice(&[0x17, 0x00, 0x00, 0x00, 0x00]);
            // AVCDecoderConfigurationRecord (avcC)
            let p0 = clip.sps.get(1).copied().unwrap_or(0x42);
            let p1 = clip.sps.get(2).copied().unwrap_or(0xE0);
            let p2 = clip.sps.get(3).copied().unwrap_or(0x1E);
            out.extend_from_slice(&[0x01, p0, p1, p2, 0xFF, 0xE1]);
            out.extend_from_slice(&(clip.sps.len() as u16).to_be_bytes());
            out.extend_from_slice(&clip.sps);
            out.push(0x01);
            out.extend_from_slice(&(clip.pps.len() as u16).to_be_bytes());
            out.extend_from_slice(&clip.pps);
            out
        }
        VideoCodec::H265 => {
            // Enhanced RTMP SequenceStart: IsExHeader=1 (0x80) | KeyFrame (0x10) | PacketType=0
            let mut out = Vec::with_capacity(64 + clip.sps.len() + clip.pps.len());
            out.extend_from_slice(&[0x90, b'h', b'v', b'c', b'1']);
            // Minimal valid HEVCDecoderConfigurationRecord (23-byte header + VPS/SPS/PPS arrays)
            let mut hvcc_hdr = [0u8; 23];
            hvcc_hdr[0] = 0x01; // configurationVersion
            hvcc_hdr[1] = 0x01; // Main profile
            hvcc_hdr[12] = 0x5D; // general_level_idc (level 3.1)
            hvcc_hdr[13] = 0xF0; // min_spatial_segmentation_idc
            hvcc_hdr[15] = 0xFC; // parallelismType
            hvcc_hdr[16] = 0xFD; // chromaFormat = 1 (4:2:0)
            hvcc_hdr[17] = 0xF8; // bitDepthLumaMinus8 = 0
            hvcc_hdr[18] = 0xF8; // bitDepthChromaMinus8 = 0
            hvcc_hdr[21] = 0x0F; // lengthSizeMinusOne = 3 (4-byte length prefix)
            let array_count = if clip.vps.is_some() { 3u8 } else { 2u8 };
            hvcc_hdr[22] = array_count;
            out.extend_from_slice(&hvcc_hdr);

            if let Some(ref vps) = clip.vps {
                out.push(0x80 | 32);
                out.extend_from_slice(&1u16.to_be_bytes());
                out.extend_from_slice(&(vps.len() as u16).to_be_bytes());
                out.extend_from_slice(vps);
            }
            out.push(0x80 | 33);
            out.extend_from_slice(&1u16.to_be_bytes());
            out.extend_from_slice(&(clip.sps.len() as u16).to_be_bytes());
            out.extend_from_slice(&clip.sps);

            out.push(0x80 | 34);
            out.extend_from_slice(&1u16.to_be_bytes());
            out.extend_from_slice(&(clip.pps.len() as u16).to_be_bytes());
            out.extend_from_slice(&clip.pps);
            out
        }
    }
}

fn encode_video_frame_tag<T: AsRef<[u8]>>(
    codec: VideoCodec,
    nalus: &[T],
    is_key: bool,
    out: &mut Vec<u8>,
) {
    match codec {
        VideoCodec::H264 => {
            out.extend_from_slice(&[if is_key { 0x17 } else { 0x27 }, 0x01, 0x00, 0x00, 0x00]);
            for nalu in nalus {
                let n = nalu.as_ref();
                if n.is_empty() || (n[0] & 31 == 9) {
                    continue;
                }
                out.extend_from_slice(&(n.len() as u32).to_be_bytes());
                out.extend_from_slice(n);
            }
        }
        VideoCodec::H265 => {
            // Enhanced RTMP CodedFramesX (PacketType=3, no composition time offset)
            let first = 0x80 | if is_key { 0x10 } else { 0x20 } | 0x03;
            out.extend_from_slice(&[first, b'h', b'v', b'c', b'1']);
            for nalu in nalus {
                let n = nalu.as_ref();
                if n.len() < 2 || ((n[0] >> 1) & 0x3f == 35) {
                    continue;
                }
                out.extend_from_slice(&(n.len() as u32).to_be_bytes());
                out.extend_from_slice(n);
            }
        }
    }
}

async fn rtmp_handshake(tcp: &mut TcpStream) -> io::Result<()> {
    let mut c0c1 = vec![0u8; 1 + 1536];
    c0c1[0] = 0x03;
    for b in &mut c0c1[9..] {
        *b = rand::random();
    }
    timeout(IO_TIMEOUT, tcp.write_all(&c0c1)).await??;

    let mut s0s1s2 = vec![0u8; 1 + 1536 + 1536];
    timeout(IO_TIMEOUT, tcp.read_exact(&mut s0s1s2)).await??;
    if s0s1s2[0] != 0x03 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("不支持的 RTMP 握手版本: {}", s0s1s2[0]),
        ));
    }
    // Echo S1 as C2
    timeout(IO_TIMEOUT, tcp.write_all(&s0s1s2[1..1537])).await??;
    Ok(())
}

async fn write_rtmp_message(
    tcp: &mut TcpStream,
    csid: u8,
    msg_type_id: u8,
    msg_stream_id: u32,
    timestamp: u32,
    payload: &[u8],
) -> io::Result<usize> {
    let len = payload.len();
    let ext_ts = timestamp >= 0x00FF_FFFF;
    let hdr_ts = if ext_ts { 0x00FF_FFFF } else { timestamp };

    let mut wire = Vec::with_capacity(len + 64);
    for (idx, chunk) in payload.chunks(OUT_CHUNK_SIZE).enumerate() {
        if idx == 0 {
            wire.push(csid & 0x3f); // fmt=0
            wire.extend_from_slice(&hdr_ts.to_be_bytes()[1..4]);
            wire.extend_from_slice(&(len as u32).to_be_bytes()[1..4]);
            wire.push(msg_type_id);
            wire.extend_from_slice(&msg_stream_id.to_le_bytes());
        } else {
            wire.push(0xC0 | (csid & 0x3f)); // fmt=3
        }
        if ext_ts {
            wire.extend_from_slice(&timestamp.to_be_bytes());
        }
        wire.extend_from_slice(chunk);
    }
    timeout(IO_TIMEOUT, tcp.write_all(&wire)).await??;
    Ok(wire.len())
}

// --- Minimal AMF0 encoder ---

fn amf0_string(buf: &mut Vec<u8>, s: &str) {
    buf.push(0x02);
    buf.extend_from_slice(&(s.len() as u16).to_be_bytes());
    buf.extend_from_slice(s.as_bytes());
}

fn amf0_prop_name(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(&(s.len() as u16).to_be_bytes());
    buf.extend_from_slice(s.as_bytes());
}

fn amf0_number(buf: &mut Vec<u8>, n: f64) {
    buf.push(0x00);
    buf.extend_from_slice(&n.to_be_bytes());
}

fn amf0_bool(buf: &mut Vec<u8>, v: bool) {
    buf.push(0x01);
    buf.push(u8::from(v));
}

fn amf0_null(buf: &mut Vec<u8>) {
    buf.push(0x05);
}

fn amf0_obj_end(buf: &mut Vec<u8>) {
    buf.extend_from_slice(&[0x00, 0x00, 0x09]);
}

fn encode_connect_cmd(app: &str, tc_url: &str) -> Vec<u8> {
    let mut b = Vec::with_capacity(256);
    amf0_string(&mut b, "connect");
    amf0_number(&mut b, 1.0);
    b.push(0x03); // Object
    amf0_prop_name(&mut b, "app");
    amf0_string(&mut b, app);
    amf0_prop_name(&mut b, "type");
    amf0_string(&mut b, "nonprivate");
    amf0_prop_name(&mut b, "flashVer");
    amf0_string(&mut b, "FMLE/3.0 (compatible; VideoSim)");
    amf0_prop_name(&mut b, "tcUrl");
    amf0_string(&mut b, tc_url);
    amf0_prop_name(&mut b, "fourCcList");
    b.push(0x0A); // Strict array
    b.extend_from_slice(&1u32.to_be_bytes());
    amf0_string(&mut b, "hvc1");
    amf0_obj_end(&mut b);
    b
}

fn encode_stream_cmd(name: &str, tx_id: f64, stream_key: &str) -> Vec<u8> {
    let mut b = Vec::with_capacity(64);
    amf0_string(&mut b, name);
    amf0_number(&mut b, tx_id);
    amf0_null(&mut b);
    amf0_string(&mut b, stream_key);
    b
}

fn encode_create_stream_cmd(tx_id: f64) -> Vec<u8> {
    let mut b = Vec::with_capacity(32);
    amf0_string(&mut b, "createStream");
    amf0_number(&mut b, tx_id);
    amf0_null(&mut b);
    b
}

fn encode_publish_cmd(tx_id: f64, stream_key: &str) -> Vec<u8> {
    let mut b = Vec::with_capacity(64);
    amf0_string(&mut b, "publish");
    amf0_number(&mut b, tx_id);
    amf0_null(&mut b);
    amf0_string(&mut b, stream_key);
    amf0_string(&mut b, "live");
    b
}

fn encode_metadata(profile: &StreamProfile) -> Vec<u8> {
    let mut b = Vec::with_capacity(256);
    amf0_string(&mut b, "@setDataFrame");
    amf0_string(&mut b, "onMetaData");
    b.push(0x08); // ECMA Array
    let prop_count: u32 = if profile.effective_audio().is_some() {
        6
    } else {
        3
    };
    b.extend_from_slice(&prop_count.to_be_bytes());
    amf0_prop_name(&mut b, "videocodecid");
    match profile.clip.video_codec {
        VideoCodec::H264 => amf0_number(&mut b, 7.0),
        VideoCodec::H265 => amf0_number(&mut b, 12.0),
    }
    amf0_prop_name(&mut b, "framerate");
    amf0_number(&mut b, f64::from(profile.fps));
    amf0_prop_name(&mut b, "videodatarate");
    amf0_number(&mut b, f64::from(profile.effective_bitrate_kbps()));
    if let Some(audio) = profile.effective_audio() {
        amf0_prop_name(&mut b, "audiocodecid");
        amf0_number(
            &mut b,
            match audio.codec {
                AudioCodec::Aac => 10.0,
                AudioCodec::Pcma => 7.0,
                AudioCodec::Pcmu => 8.0,
            },
        );
        amf0_prop_name(&mut b, "audiosamplerate");
        amf0_number(&mut b, f64::from(audio.sample_rate));
        amf0_prop_name(&mut b, "stereo");
        amf0_bool(&mut b, audio.channels > 1);
    }
    amf0_obj_end(&mut b);
    b
}

// --- Minimal RTMP Chunk & AMF0 response reader ---

#[derive(Default, Clone)]
struct ChunkHeader {
    msg_len: usize,
    msg_type_id: u8,
    has_ext_ts: bool,
    buf: Vec<u8>,
}

struct RtmpReader {
    in_chunk_size: usize,
    streams: std::collections::HashMap<u32, ChunkHeader>,
}

impl RtmpReader {
    fn new() -> Self {
        Self {
            in_chunk_size: 128,
            streams: std::collections::HashMap::new(),
        }
    }

    async fn read_message(&mut self, tcp: &mut TcpStream) -> io::Result<(u8, Vec<u8>)> {
        loop {
            let mut b0 = [0u8; 1];
            timeout(IO_TIMEOUT, tcp.read_exact(&mut b0)).await??;
            let fmt = b0[0] >> 6;
            let mut csid = u32::from(b0[0] & 0x3f);
            if csid == 0 {
                let mut ext = [0u8; 1];
                timeout(IO_TIMEOUT, tcp.read_exact(&mut ext)).await??;
                csid = 64 + u32::from(ext[0]);
            } else if csid == 1 {
                let mut ext = [0u8; 2];
                timeout(IO_TIMEOUT, tcp.read_exact(&mut ext)).await??;
                csid = 64 + u32::from(ext[0]) + u32::from(ext[1]) * 256;
            }

            let entry = self.streams.entry(csid).or_default();
            match fmt {
                0 => {
                    let mut hdr = [0u8; 11];
                    timeout(IO_TIMEOUT, tcp.read_exact(&mut hdr)).await??;
                    let ts = u32::from_be_bytes([0, hdr[0], hdr[1], hdr[2]]);
                    entry.msg_len = u32::from_be_bytes([0, hdr[3], hdr[4], hdr[5]]) as usize;
                    entry.msg_type_id = hdr[6];
                    entry.has_ext_ts = ts == 0x00FF_FFFF;
                    entry.buf.clear();
                }
                1 => {
                    let mut hdr = [0u8; 7];
                    timeout(IO_TIMEOUT, tcp.read_exact(&mut hdr)).await??;
                    let ts = u32::from_be_bytes([0, hdr[0], hdr[1], hdr[2]]);
                    entry.msg_len = u32::from_be_bytes([0, hdr[3], hdr[4], hdr[5]]) as usize;
                    entry.msg_type_id = hdr[6];
                    entry.has_ext_ts = ts == 0x00FF_FFFF;
                    entry.buf.clear();
                }
                2 => {
                    let mut hdr = [0u8; 3];
                    timeout(IO_TIMEOUT, tcp.read_exact(&mut hdr)).await??;
                    let ts = u32::from_be_bytes([0, hdr[0], hdr[1], hdr[2]]);
                    entry.has_ext_ts = ts == 0x00FF_FFFF;
                }
                _ => {}
            }
            if entry.has_ext_ts {
                let mut ext = [0u8; 4];
                timeout(IO_TIMEOUT, tcp.read_exact(&mut ext)).await??;
            }
            if entry.msg_len > 1024 * 1024 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "RTMP 控制消息过大",
                ));
            }
            let remaining = entry.msg_len.saturating_sub(entry.buf.len());
            let to_read = remaining.min(self.in_chunk_size);
            if to_read > 0 {
                let start = entry.buf.len();
                entry.buf.resize(start + to_read, 0);
                timeout(IO_TIMEOUT, tcp.read_exact(&mut entry.buf[start..])).await??;
            }
            if entry.buf.len() >= entry.msg_len {
                let msg_type = entry.msg_type_id;
                let payload = std::mem::take(&mut entry.buf);
                if msg_type == 1 && payload.len() >= 4 {
                    let new_size = u32::from_be_bytes(payload[0..4].try_into().unwrap()) as usize;
                    if new_size > 0 && new_size <= 16 * 1024 * 1024 {
                        self.in_chunk_size = new_size;
                    }
                    continue;
                }
                return Ok((msg_type, payload));
            }
        }
    }

    async fn wait_for_tx_result(
        &mut self,
        tcp: &mut TcpStream,
        expected_tx: f64,
    ) -> io::Result<Option<u32>> {
        for _ in 0..32 {
            let (msg_type, payload) = self.read_message(tcp).await?;
            if msg_type != 20 {
                continue;
            }
            if let Some((cmd, tx, trailing_num)) = parse_amf0_command_header(&payload) {
                if cmd == "_error" && (tx - expected_tx).abs() < 0.01 {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "RTMP 服务器拒绝请求",
                    ));
                }
                if cmd == "_result" && (tx - expected_tx).abs() < 0.01 {
                    return Ok(trailing_num.map(|n| n as u32));
                }
            }
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "等待 RTMP _result 超时",
        ))
    }

    async fn wait_for_publish_start(&mut self, tcp: &mut TcpStream) -> io::Result<()> {
        for _ in 0..32 {
            let (msg_type, payload) = self.read_message(tcp).await?;
            if msg_type != 20 {
                continue;
            }
            if let Some((cmd, _, _)) = parse_amf0_command_header(&payload) {
                if cmd == "_error" {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "RTMP 服务器拒绝 publish",
                    ));
                }
                if cmd == "onStatus" {
                    let text = String::from_utf8_lossy(&payload);
                    if text.contains("NetStream.Publish.Start") {
                        return Ok(());
                    }
                    if text.contains("Failed")
                        || text.contains("BadName")
                        || text.contains("Rejected")
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "RTMP publish 被拒绝",
                        ));
                    }
                }
            }
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "等待 RTMP publish 响应超时",
        ))
    }
}

fn parse_amf0_command_header(data: &[u8]) -> Option<(String, f64, Option<f64>)> {
    let mut pos = 0usize;
    let cmd = read_amf0_string(data, &mut pos)?;
    let tx = read_amf0_number(data, &mut pos)?;
    // Skip command object (null or object) to inspect optional 4th numeric arg (createStream streamId)
    let trailing_num = if pos < data.len() {
        skip_amf0_value(data, &mut pos)?;
        if pos < data.len() && data[pos] == 0x00 {
            read_amf0_number(data, &mut pos)
        } else {
            None
        }
    } else {
        None
    };
    Some((cmd, tx, trailing_num))
}

fn read_amf0_string(data: &[u8], pos: &mut usize) -> Option<String> {
    if *pos + 3 > data.len() || data[*pos] != 0x02 {
        return None;
    }
    let len = u16::from_be_bytes([data[*pos + 1], data[*pos + 2]]) as usize;
    *pos += 3;
    if *pos + len > data.len() {
        return None;
    }
    let s = std::str::from_utf8(&data[*pos..*pos + len])
        .ok()?
        .to_owned();
    *pos += len;
    Some(s)
}

fn read_amf0_number(data: &[u8], pos: &mut usize) -> Option<f64> {
    if *pos + 9 > data.len() || data[*pos] != 0x00 {
        return None;
    }
    let val = f64::from_be_bytes(data[*pos + 1..*pos + 9].try_into().ok()?);
    *pos += 9;
    Some(val)
}

fn skip_amf0_value(data: &[u8], pos: &mut usize) -> Option<()> {
    if *pos >= data.len() {
        return None;
    }
    let marker = data[*pos];
    *pos += 1;
    match marker {
        0x00 => {
            *pos = (*pos).checked_add(8)?;
            (*pos <= data.len()).then_some(())
        }
        0x01 => {
            *pos = (*pos).checked_add(1)?;
            (*pos <= data.len()).then_some(())
        }
        0x02 => {
            if *pos + 2 > data.len() {
                return None;
            }
            let len = u16::from_be_bytes([data[*pos], data[*pos + 1]]) as usize;
            *pos = (*pos).checked_add(2 + len)?;
            (*pos <= data.len()).then_some(())
        }
        0x05 | 0x06 => Some(()),
        0x03 => {
            while *pos + 3 <= data.len() {
                if data[*pos..*pos + 3] == [0x00, 0x00, 0x09] {
                    *pos += 3;
                    return Some(());
                }
                let klen = u16::from_be_bytes([data[*pos], data[*pos + 1]]) as usize;
                *pos = (*pos).checked_add(2 + klen)?;
                skip_amf0_value(data, pos)?;
            }
            None
        }
        0x08 => {
            *pos = (*pos).checked_add(4)?;
            while *pos + 3 <= data.len() {
                if data[*pos..*pos + 3] == [0x00, 0x00, 0x09] {
                    *pos += 3;
                    return Some(());
                }
                let klen = u16::from_be_bytes([data[*pos], data[*pos + 1]]) as usize;
                *pos = (*pos).checked_add(2 + klen)?;
                skip_amf0_value(data, pos)?;
            }
            None
        }
        0x0A => {
            if *pos + 4 > data.len() {
                return None;
            }
            let count = u32::from_be_bytes(data[*pos..*pos + 4].try_into().ok()?) as usize;
            *pos += 4;
            for _ in 0..count {
                skip_amf0_value(data, pos)?;
            }
            Some(())
        }
        _ => None,
    }
}

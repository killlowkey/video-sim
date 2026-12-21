//! ItcNetTVSDK (TVAPI/V1.0) device simulator: HTTP/JSON session & config APIs,
//! HTTP Digest login, multipart/mixed real-time alarm & channel-status event push
//! (manual, burst, and scheduled auto-simulation with valid JPEG snapshots),
//! recording query/playback/download/frame-stream APIs, and embedded RTSP live/replay streams.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sim_media::{BUILTIN_ID, MediaLibrary, NetFaultProfile, StreamProfile, VideoCodec};
use sim_sdk::{
    ActionDescriptor, ConnectedPeer, DeviceInstance, DeviceSpec, DriverDescriptor, DriverError,
    PlatformSettings, ProtocolDriver, RuntimeSnapshot, TrafficMeter, async_trait,
};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, oneshot};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, interval, sleep, timeout};

use crate::calendar::{civil_from_days, days_from_civil, days_in_month};
use crate::channel_media::{
    ChannelMediaOverride, ChannelMediaRouter, SET_FAULT_PROFILE, SWITCH_MEDIA, apply_fault_action,
    apply_switch_media_action, audio_mode_schema, fault_action_descriptor, parse_audio_mode,
    resolve_fault_profile, switch_media_action_descriptor, validate_channel_overrides,
};
use crate::event_images::{self, PixelRect};
use crate::itc_events::{
    MAX_UPLOAD_IMAGE_BYTES, apply_alarm_overrides, build_classroom_head, resolve_custom_image,
    resolve_custom_image_with_dims, resolve_event, scenario_events,
};
use crate::rtsp::{RtspChannelStatus, RtspOptions, RtspServer, spawn_rtsp};
use crate::{Worker, bind_tcp_v4, config, runtime};

const MAX_HTTP_HEADER: usize = 16 * 1024;
const MAX_HTTP_BODY: usize = 256 * 1024;
const MAX_CLIENTS: usize = 64;
const MAX_CHANNELS: u16 = 64;
const MAX_RECENT_EVENTS: usize = 80;
const MAX_REPLAY_SESSIONS: usize = 128;
const MAX_FRAME_STREAMS: usize = 32;
const MAX_NONCES: usize = 1024;
const RECORD_RETENTION_DAYS: i64 = 30;
const TZ_OFFSET_SECS: i64 = 8 * 3600; // Asia/Shanghai (UTC+8)
const IO_TIMEOUT: Duration = Duration::from_secs(15);
const ALARM_HEARTBEAT: Duration = Duration::from_secs(15);
const SESSION_TTL: Duration = Duration::from_secs(120);
const NONCE_TTL: Duration = Duration::from_secs(300);
const BOUNDARY: &str = "boundary";
const DIGEST_REALM: &str = "ItcNetTV";

pub(crate) struct ItcNetTvDriver {
    pub(crate) media: Arc<MediaLibrary>,
    pub(crate) platform: Arc<RwLock<PlatformSettings>>,
    pub(crate) traffic: Arc<TrafficMeter>,
}

fn default_device_type() -> String {
    "ipc".into()
}

fn default_username() -> String {
    "admin".into()
}

fn default_password() -> String {
    "admin".into()
}

fn default_channels() -> u16 {
    1
}

fn default_model() -> String {
    "VideoSim-ITC-IPC".into()
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    port: u16,
    #[serde(default)]
    rtsp_port: u16,
    #[serde(default = "default_device_type")]
    device_type: String,
    #[serde(default = "default_username")]
    username: String,
    #[serde(default = "default_password")]
    password: String,
    #[serde(default = "default_channels")]
    channels: u16,
    #[serde(default = "default_model")]
    model: String,
    #[serde(default)]
    serial_number: Option<String>,
    #[serde(default)]
    media_file: Option<String>,
    #[serde(default)]
    fps: Option<u32>,
    #[serde(default)]
    bitrate_kbps: Option<u32>,
    #[serde(default)]
    audio_mode: Option<String>,
    #[serde(default)]
    channel_media: Vec<ChannelMediaOverride>,
    #[serde(default)]
    fault: Option<NetFaultProfile>,
}

impl Config {
    fn parse(value: &Value) -> Result<Self, DriverError> {
        let cfg = config::<Self>(value)?;
        if !matches!(
            cfg.device_type.trim().to_ascii_lowercase().as_str(),
            "ipc" | "nvr" | "lb"
        ) {
            return Err(DriverError::Invalid("设备类型仅支持 ipc、nvr 或 lb".into()));
        }
        if !(1..=MAX_CHANNELS).contains(&cfg.channels) {
            return Err(DriverError::Invalid(format!(
                "通道数量须在 1–{MAX_CHANNELS} 之间"
            )));
        }
        if cfg.port != 0 && cfg.port == cfg.rtsp_port {
            return Err(DriverError::Invalid(
                "HTTP 端口 (port) 与 RTSP 端口 (rtsp_port) 不能相同".into(),
            ));
        }
        if cfg.username.len() > 64 || cfg.password.len() > 128 {
            return Err(DriverError::Invalid("用户名或密码长度超限".into()));
        }
        if cfg.model.trim().is_empty() || cfg.model.len() > 64 {
            return Err(DriverError::Invalid("设备型号长度须在 1–64 之间".into()));
        }
        if let Some(sn) = &cfg.serial_number
            && sn.len() > 64
        {
            return Err(DriverError::Invalid("序列号长度不能超过 64".into()));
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
        parse_audio_mode(cfg.audio_mode.as_deref())?;
        validate_channel_overrides(&cfg.channel_media, cfg.channels)?;
        if let Some(ref f) = cfg.fault {
            f.validate().map_err(DriverError::Invalid)?;
        }
        Ok(cfg)
    }

    fn device_type_code(&self) -> i32 {
        match self.device_type.trim().to_ascii_lowercase().as_str() {
            "nvr" => 2,
            "lb" => 3,
            _ => 1,
        }
    }
}

#[derive(Clone, Serialize)]
struct EventRecord {
    seq: u64,
    command: u32,
    command_hex: String,
    event: String,
    label: String,
    channel: u32,
    delivered_listeners: usize,
    timestamp_ms: u64,
    has_image: bool,
    source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    payload_preview: Option<Value>,
}

#[derive(Clone, Serialize)]
struct AutoEventStatus {
    enabled: bool,
    scenario: String,
    events: Vec<String>,
    interval_ms: u64,
    channel: u32,
    include_image: bool,
    max_count: u64,
    sent_count: u64,
}

impl Default for AutoEventStatus {
    fn default() -> Self {
        Self {
            enabled: false,
            scenario: "security".into(),
            events: Vec::new(),
            interval_ms: 3000,
            channel: 0,
            include_image: true,
            max_count: 0,
            sent_count: 0,
        }
    }
}

struct AutoEventWorker {
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl AutoEventWorker {
    fn abort_and_stop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        self.task.abort();
    }
}

struct ReplaySession {
    owner_session_id: String,
    last_seen: Instant,
    session_id: String,
    #[allow(dead_code)]
    channel: u32,
    start_time: String,
    end_time: String,
    url: String,
    speed: f64,
    paused: bool,
    seek_time: i32,
}

struct RecordFrameStreamHandle {
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl RecordFrameStreamHandle {
    fn stop_now(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

struct Session {
    last_seen: Instant,
    ip: String,
    remote_addr: String,
    connected_at_ms: u64,
    last_seen_ms: u64,
}

struct ItcContext {
    name: String,
    cfg: Config,
    serial_number: String,
    mac_address: String,
    http_port: u16,
    rtsp_port: u16,
    platform: Arc<RwLock<PlatformSettings>>,
    router: ChannelMediaRouter,
    traffic: Arc<TrafficMeter>,
    sessions: Mutex<HashMap<String, Session>>,
    nonces: Mutex<HashMap<String, Instant>>,
    channel_status: RtspChannelStatus,
    event_tx: broadcast::Sender<String>,
    logout_tx: broadcast::Sender<String>,
    alarm_listeners: AtomicUsize,
    next_alarm_id: AtomicU64,
    alarm_peers: Mutex<BTreeMap<u64, ConnectedPeer>>,
    event_seq: AtomicU64,
    recent_events: Mutex<VecDeque<EventRecord>>,
    auto_event_generation: AtomicU64,
    auto_event_status: Mutex<AutoEventStatus>,
    auto_event_worker: Mutex<Option<AutoEventWorker>>,
    replay_sessions: Mutex<HashMap<String, ReplaySession>>,
    frame_streams: Mutex<HashMap<String, RecordFrameStreamHandle>>,
    record_status: Mutex<BTreeMap<u32, i32>>,
}

impl ItcContext {
    fn issue_nonce(&self) -> String {
        let nonce = format!(
            "{:016x}{:016x}",
            rand::random::<u64>(),
            rand::random::<u64>()
        );
        let now = Instant::now();
        let mut nonces = self.nonces.lock().unwrap();
        nonces.retain(|_, ts| now.saturating_duration_since(*ts) < NONCE_TTL);
        while nonces.len() >= MAX_NONCES {
            if let Some(oldest_key) = nonces
                .iter()
                .min_by_key(|(_, ts)| *ts)
                .map(|(k, _)| k.clone())
            {
                nonces.remove(&oldest_key);
            } else {
                break;
            }
        }
        nonces.insert(nonce.clone(), now);
        nonce
    }

    fn verify_digest(&self, header: &str, method: &str, req_path: &str, req_target: &str) -> bool {
        let Some(rest) = header.trim().strip_prefix("Digest ") else {
            return false;
        };
        let params = parse_digest_params(rest);
        let Some(username) = params.get("username") else {
            return false;
        };
        let Some(realm) = params.get("realm") else {
            return false;
        };
        let Some(nonce) = params.get("nonce") else {
            return false;
        };
        let Some(uri) = params.get("uri") else {
            return false;
        };
        let Some(response) = params.get("response") else {
            return false;
        };
        if let Some(alg) = params.get("algorithm")
            && !alg.eq_ignore_ascii_case("MD5")
        {
            return false;
        }
        if username != &self.cfg.username || realm != DIGEST_REALM {
            return false;
        }
        if uri != req_target && uri != req_path {
            return false;
        }
        {
            let now = Instant::now();
            let mut nonces = self.nonces.lock().unwrap();
            nonces.retain(|_, ts| now.saturating_duration_since(*ts) < NONCE_TTL);
            let Some(&issued_at) = nonces.get(nonce) else {
                return false;
            };
            if now.saturating_duration_since(issued_at) >= NONCE_TTL {
                return false;
            }
        }
        let ha1 = md5_hex(&format!(
            "{}:{}:{}",
            self.cfg.username, realm, self.cfg.password
        ));
        let ha2 = md5_hex(&format!("{method}:{uri}"));
        let expected = if let Some(qop) = params.get("qop") {
            if !qop.eq_ignore_ascii_case("auth") {
                return false;
            }
            let Some(nc) = params.get("nc") else {
                return false;
            };
            let Some(cnonce) = params.get("cnonce") else {
                return false;
            };
            md5_hex(&format!("{ha1}:{nonce}:{nc}:{cnonce}:{qop}:{ha2}"))
        } else {
            md5_hex(&format!("{ha1}:{nonce}:{ha2}"))
        };
        expected.eq_ignore_ascii_case(response)
    }

    fn prune_replay_sessions_locked(
        &self,
        active_sessions: &HashMap<String, Session>,
        now: Instant,
    ) {
        let mut replays = self.replay_sessions.lock().unwrap();
        replays.retain(|_, r| {
            now.saturating_duration_since(r.last_seen) < SESSION_TTL
                && active_sessions.contains_key(&r.owner_session_id)
        });
    }

    fn create_session(&self, peer_addr: SocketAddr) -> String {
        let id = format!("itc-{:016x}", rand::random::<u64>());
        let now = Instant::now();
        let now_ms = now_unix_ms();
        let mut sessions = self.sessions.lock().unwrap();
        let before = sessions.len();
        sessions.retain(|_, s| now.saturating_duration_since(s.last_seen) < SESSION_TTL);
        if sessions.len() < before {
            self.prune_replay_sessions_locked(&sessions, now);
        }
        sessions.insert(
            id.clone(),
            Session {
                last_seen: now,
                ip: peer_addr.ip().to_string(),
                remote_addr: peer_addr.to_string(),
                connected_at_ms: now_ms,
                last_seen_ms: now_ms,
            },
        );
        id
    }

    fn touch_session(&self, session_id: &str, peer_addr: SocketAddr) -> bool {
        let now = Instant::now();
        let now_ms = now_unix_ms();
        let mut sessions = self.sessions.lock().unwrap();
        let before = sessions.len();
        sessions.retain(|_, s| now.saturating_duration_since(s.last_seen) < SESSION_TTL);
        if sessions.len() < before {
            self.prune_replay_sessions_locked(&sessions, now);
        }
        if let Some(session) = sessions.get_mut(session_id) {
            session.last_seen = now;
            session.last_seen_ms = now_ms;
            session.remote_addr = peer_addr.to_string();
            true
        } else {
            false
        }
    }

    fn is_session_active(&self, session_id: &str) -> bool {
        let now = Instant::now();
        let mut sessions = self.sessions.lock().unwrap();
        let before = sessions.len();
        sessions.retain(|_, s| now.saturating_duration_since(s.last_seen) < SESSION_TTL);
        if sessions.len() < before {
            self.prune_replay_sessions_locked(&sessions, now);
        }
        sessions.contains_key(session_id)
    }

    fn remove_session(&self, session_id: &str) {
        self.sessions.lock().unwrap().remove(session_id);
        self.replay_sessions
            .lock()
            .unwrap()
            .retain(|_, r| r.owner_session_id != session_id);
        let _ = self.logout_tx.send(session_id.to_owned());
    }

    fn active_session_count(&self) -> usize {
        let now = Instant::now();
        let mut sessions = self.sessions.lock().unwrap();
        let before = sessions.len();
        sessions.retain(|_, s| now.saturating_duration_since(s.last_seen) < SESSION_TTL);
        if sessions.len() < before {
            self.prune_replay_sessions_locked(&sessions, now);
        }
        sessions.len()
    }

    fn active_replay_session_count(&self) -> usize {
        let now = Instant::now();
        let mut sessions = self.sessions.lock().unwrap();
        sessions.retain(|_, s| now.saturating_duration_since(s.last_seen) < SESSION_TTL);
        self.prune_replay_sessions_locked(&sessions, now);
        self.replay_sessions.lock().unwrap().len()
    }

    fn register_alarm_peer(&self, peer_addr: SocketAddr, session_id: &str) -> u64 {
        let id = self.next_alarm_id.fetch_add(1, Ordering::Relaxed) + 1;
        let now_ms = now_unix_ms();
        self.alarm_peers.lock().unwrap().insert(
            id,
            ConnectedPeer {
                ip: peer_addr.ip().to_string(),
                remote_addr: peer_addr.to_string(),
                protocol: "SDK 告警订阅".into(),
                role: "实时事件监听".into(),
                active: true,
                connected_at_ms: now_ms,
                last_seen_ms: now_ms,
                detail: Some(session_id.to_owned()),
            },
        );
        id
    }

    fn sdk_connections(&self) -> Vec<ConnectedPeer> {
        let now = Instant::now();
        let mut out: Vec<ConnectedPeer> =
            self.alarm_peers.lock().unwrap().values().cloned().collect();
        let mut sessions = self.sessions.lock().unwrap();
        let before = sessions.len();
        sessions.retain(|_, s| now.saturating_duration_since(s.last_seen) < SESSION_TTL);
        if sessions.len() < before {
            self.prune_replay_sessions_locked(&sessions, now);
        }
        for (sid, s) in sessions.iter() {
            out.push(ConnectedPeer {
                ip: s.ip.clone(),
                remote_addr: s.remote_addr.clone(),
                protocol: "ItcNetTV SDK".into(),
                role: "已登录会话".into(),
                active: true,
                connected_at_ms: s.connected_at_ms,
                last_seen_ms: s.last_seen_ms,
                detail: Some(sid.clone()),
            });
        }
        out
    }

    fn display_host(&self) -> String {
        self.platform.read().unwrap().display_host().to_owned()
    }

    fn resolve_host(&self, req: &ParsedRequest, local_ip: IpAddr) -> String {
        if let Some(configured) = self.platform.read().unwrap().configured_host() {
            return configured.to_owned();
        }
        if let Some(host_hdr) = req.headers.get("host") {
            let trimmed = host_hdr.trim();
            let host_only = if let Some(rest) = trimmed.strip_prefix('[') {
                rest.split(']').next().unwrap_or("")
            } else {
                trimmed.split(':').next().unwrap_or("")
            }
            .trim();
            if !host_only.is_empty() && host_only != "0.0.0.0" {
                return host_only.to_owned();
            }
        }
        if !local_ip.is_unspecified() {
            return local_ip.to_string();
        }
        "127.0.0.1".into()
    }

    fn channel_stream_url(&self, channel: u16) -> String {
        self.channel_stream_url_for(&self.display_host(), channel)
    }

    fn channel_stream_url_for(&self, host: &str, channel: u16) -> String {
        if self.cfg.channels <= 1 {
            format!("rtsp://{host}:{}/live", self.rtsp_port)
        } else {
            format!("rtsp://{host}:{}/live/ch{channel}", self.rtsp_port)
        }
    }

    fn channel_replay_url_for(&self, host: &str, channel: u16, session_id: Option<&str>) -> String {
        let ch = channel.clamp(1, self.cfg.channels.max(1));
        let base = if self.cfg.channels <= 1 {
            format!("rtsp://{host}:{}/replay", self.rtsp_port)
        } else {
            format!("rtsp://{host}:{}/replay/ch{ch}", self.rtsp_port)
        };
        if let Some(sid) = session_id {
            format!("{base}?session={sid}")
        } else {
            base
        }
    }

    fn build_channel_info(&self, channel: u32, online_override: Option<bool>) -> Value {
        self.build_channel_info_for(&self.display_host(), channel, online_override)
    }

    fn build_channel_info_for(
        &self,
        host: &str,
        channel: u32,
        online_override: Option<bool>,
    ) -> Value {
        let ch_u16 = u16::try_from(channel).unwrap_or(1);
        let online = online_override.unwrap_or_else(|| self.channel_status.is_online(ch_u16));
        let rec_status = *self
            .record_status
            .lock()
            .unwrap()
            .get(&channel)
            .unwrap_or(&1);
        let url = self.channel_stream_url_for(host, ch_u16);
        json!({
            "Channel": channel,
            "Enable": 1,
            "Online": if online { 1 } else { 0 },
            "StreamType": 0,
            "HasRecord": 1,
            "RecordStatus": rec_status,
            "DevState": if online { 1 } else { 0 },
            "AppProto": 1,
            "TransProto": 1,
            "MfrsType": 1,
            "CtrlPort": self.http_port,
            "ChannelName": format!("{}-CH{:02}", self.name, channel),
            "DevName": self.name,
            "DevType": self.cfg.device_type.to_uppercase(),
            "SerialNum": self.serial_number,
            "FirmwareVersion": "VideoSim-1.0.0",
            "DeviceIP": host,
            "Mac": self.mac_address,
            "SubnetMask": "255.255.255.0",
            "MfrsName": "ITC",
            "AppProtoName": "ItcNetTV",
            "PreviewMainUrl": url,
            "PreviewSubUrl": url,
        })
    }

    fn alarmer_json(&self, custom: Option<&Value>) -> Value {
        let mut obj = json!({
            "SerialNumber": self.serial_number,
            "DeviceName": self.name.chars().take(31).collect::<String>(),
            "MacAddress": self.mac_address,
            "DeviceIP": self.display_host(),
        });
        if let Some(Value::Object(extra)) = custom
            && let Some(dst) = obj.as_object_mut()
        {
            for (k, v) in extra {
                if let Some(s) = v.as_str() {
                    if !s.trim().is_empty() {
                        dst.insert(k.clone(), json!(s.trim()));
                    }
                } else if !v.is_null() {
                    dst.insert(k.clone(), v.clone());
                }
            }
        }
        obj
    }

    fn emit_event(
        &self,
        req: &TriggerEventInput,
        source: &str,
    ) -> Result<EventRecord, DriverError> {
        let (cmd, event_name, label, payload_kind) = resolve_event(&req.event_type)?;
        let channel = req.channel.unwrap_or(1);
        if channel == 0 || channel > u32::from(self.cfg.channels) {
            return Err(DriverError::Invalid(format!(
                "通道号须在 1–{} 之间",
                self.cfg.channels
            )));
        }
        let ts = now_unix_ms();
        let seq = self.event_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let confidence = req.confidence.unwrap_or(0.95).clamp(0.0, 1.0);
        let object_type = req.object_type.unwrap_or(1);
        let stay_duration = req.stay_duration_sec.unwrap_or(0);
        let scene = event_images::for_itc_command(cmd);
        let default_rect = scene
            .map(|s| {
                if matches!(cmd, 0x3001 | 0x3002 | 0x3007 | 0x6102) {
                    s.face_box()
                } else {
                    s.target_box
                }
            })
            .unwrap_or(PixelRect {
                left: 140,
                top: 110,
                right: 440,
                bottom: 340,
            });
        let left = req.left.unwrap_or(default_rect.left as i32);
        let top = req.top.unwrap_or(default_rect.top as i32);
        let right = req.right.unwrap_or(default_rect.right as i32);
        let bottom = req.bottom.unwrap_or(default_rect.bottom as i32);

        let custom_panorama = resolve_custom_image_with_dims(
            req.panorama_image_base64.as_deref(),
            MAX_UPLOAD_IMAGE_BYTES,
        )?;
        let custom_target =
            resolve_custom_image(req.target_image_base64.as_deref(), MAX_UPLOAD_IMAGE_BYTES)?;
        let custom_lib_face =
            resolve_custom_image(req.lib_face_image_base64.as_deref(), MAX_UPLOAD_IMAGE_BYTES)?;
        let custom_cap_face =
            resolve_custom_image(req.cap_face_image_base64.as_deref(), MAX_UPLOAD_IMAGE_BYTES)?;
        let custom_plate =
            resolve_custom_image(req.plate_image_base64.as_deref(), MAX_UPLOAD_IMAGE_BYTES)?;

        let fallback_builtin = req.include_image.unwrap_or(true);

        let panorama_pair = |fallback: bool| -> Option<(&str, usize)> {
            if let Some(ref img) = custom_panorama {
                Some((img.base64.as_str(), img.len))
            } else if fallback {
                scene.map(|s| s.panorama.base64_and_len())
            } else {
                None
            }
        };
        let target_pair = |fallback: bool| -> Option<(&str, usize)> {
            if let Some((ref b64, len)) = custom_target {
                Some((b64.as_str(), len))
            } else if fallback {
                scene.map(|s| s.target.base64_and_len())
            } else {
                None
            }
        };
        let cap_face_pair = |fallback: bool| -> Option<(&str, usize)> {
            if let Some((ref b64, len)) = custom_cap_face {
                Some((b64.as_str(), len))
            } else if let Some((ref b64, len)) = custom_target {
                Some((b64.as_str(), len))
            } else if fallback {
                scene.map(|s| s.cap_face_or_target().base64_and_len())
            } else {
                None
            }
        };
        let lib_face_pair = |fallback: bool| -> Option<(&str, usize)> {
            if let Some((ref b64, len)) = custom_lib_face {
                Some((b64.as_str(), len))
            } else if let Some((ref b64, len)) = custom_target {
                Some((b64.as_str(), len))
            } else if fallback {
                scene.map(|s| s.lib_face_or_target().base64_and_len())
            } else {
                None
            }
        };
        let plate_pair = |fallback: bool| -> Option<(&str, usize)> {
            if let Some((ref b64, len)) = custom_plate {
                Some((b64.as_str(), len))
            } else if let Some((ref b64, len)) = custom_target {
                Some((b64.as_str(), len))
            } else if fallback {
                scene.map(|s| s.plate_or_target().base64_and_len())
            } else {
                None
            }
        };
        let include_image = fallback_builtin;

        let mut detail_summary: Option<String> = None;

        // Collect merged overrides from both `custom_alarm_info` and `fields`
        let mut merged_overrides = serde_json::Map::new();
        if let Some(Value::Object(m)) = &req.custom_alarm_info {
            for (k, v) in m {
                merged_overrides.insert(k.clone(), v.clone());
            }
        }
        if let Some(Value::Object(m)) = &req.fields {
            for (k, v) in m {
                merged_overrides.insert(k.clone(), v.clone());
            }
        }

        let payload = if cmd == 0x7001 {
            let online = req
                .online
                .or_else(|| merged_overrides.get("Online").and_then(Value::as_bool))
                .or_else(|| {
                    merged_overrides
                        .get("Online")
                        .and_then(Value::as_i64)
                        .map(|n| n != 0)
                })
                .unwrap_or(true);
            // The channel range was validated above (at most MAX_CHANNELS).
            self.channel_status.set_online(channel as u16, online)?;
            detail_summary = Some(if online {
                "上线".into()
            } else {
                "离线".into()
            });
            let mut ch_info = self.build_channel_info(channel, Some(online));
            if let Some(dst) = ch_info.as_object_mut() {
                for (k, v) in &merged_overrides {
                    if k == "Online" {
                        dst.insert(k.clone(), json!(if online { 1 } else { 0 }));
                    } else if let Some(s) = v.as_str() {
                        if !s.trim().is_empty() {
                            dst.insert(k.clone(), json!(s.trim()));
                        }
                    } else if !v.is_null() {
                        dst.insert(k.clone(), v.clone());
                    }
                }
            }
            json!({
                "Command": cmd,
                "Event": event_name,
                "enqueue_ts": ts,
                "ChannelInfo": ch_info,
            })
        } else {
            let mut alarm_info = match payload_kind {
                "basic" => {
                    let mut ch_flags =
                        vec![0u8; usize::from(self.cfg.channels).max(channel as usize)];
                    if let Some(slot) = ch_flags.get_mut((channel - 1) as usize) {
                        *slot = 1;
                    }
                    let mut obj = json!({
                        "AlarmType": cmd,
                        "AlarmInputNumber": channel,
                        "AlarmOutputNumber": [1],
                        "AlarmRelateChannel": ch_flags,
                        "Channel": ch_flags,
                        "DiskNumber": [0],
                        "TimestampMs": ts,
                    });
                    if let Some((b64, len)) = panorama_pair(include_image)
                        && let Some(m) = obj.as_object_mut()
                    {
                        m.insert("PanoramaImgLen".into(), json!(len));
                        m.insert("PanoramaImgBase64".into(), json!(b64));
                    }
                    obj
                }
                "rule" => {
                    let rule_name = req
                        .rule_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("警戒区1");
                    let rule_id = req.rule_id.unwrap_or(1);
                    let target_id = req.target_id.unwrap_or(seq as u32);
                    detail_summary = Some(format!("{rule_name} · {:.0}%", confidence * 100.0));
                    let mut obj = json!({
                        "AlarmType": cmd,
                        "Channel": channel,
                        "RuleID": rule_id,
                        "RuleType": cmd,
                        "RuleName": rule_name,
                        "TargetID": target_id,
                        "ObjectType": object_type,
                        "Confidence": confidence,
                        "StayDurationSec": stay_duration,
                        "Left": left,
                        "Top": top,
                        "Right": right,
                        "Bottom": bottom,
                        "TimestampMs": ts,
                    });
                    if let Some(m) = obj.as_object_mut() {
                        if let Some((b64, len)) = panorama_pair(include_image) {
                            m.insert("PanoramaImgLen".into(), json!(len));
                            m.insert("PanoramaImgBase64".into(), json!(b64));
                        }
                        if let Some((b64, len)) = target_pair(include_image) {
                            m.insert("TargetImgLen".into(), json!(len));
                            m.insert("TargetImgBase64".into(), json!(b64));
                        }
                    }
                    obj
                }
                "region_trigger" => {
                    let obj_id = req
                        .object_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("sim-obj-{seq}"));
                    let people = req
                        .people_count
                        .unwrap_or(if cmd == 0x3003 { 6 } else { 3 });
                    detail_summary = Some(format!("{people} 人 · {:.0}%", confidence * 100.0));
                    let mut obj = json!({
                        "AlarmType": cmd,
                        "Channel": channel,
                        "RegionCount": 1,
                        "ObjectType": object_type,
                        "Confidence": confidence,
                        "Left": left,
                        "Top": top,
                        "Right": right,
                        "Bottom": bottom,
                        "ObjectID": obj_id,
                        "Regions": [{
                            "RuleID": req.rule_id.unwrap_or(1),
                            "PeopleCount": people,
                            "PointCount": 4,
                            "PointX": [100.0, 900.0, 900.0, 100.0],
                            "PointY": [100.0, 100.0, 700.0, 700.0],
                        }],
                        "TimestampMs": ts,
                    });
                    if let Some(m) = obj.as_object_mut() {
                        if let Some((b64, len)) = panorama_pair(include_image) {
                            m.insert("PanoramaImgLen".into(), json!(len));
                            m.insert("PanoramaImgBase64".into(), json!(b64));
                        }
                        let detail_img = if matches!(cmd, 0x3001 | 0x3002) {
                            cap_face_pair(include_image)
                        } else {
                            target_pair(include_image)
                        };
                        if let Some((b64, len)) = detail_img {
                            m.insert("ImgLen".into(), json!(len));
                            m.insert("ImgDataBase64".into(), json!(b64));
                        }
                    }
                    obj
                }
                "face_compare" => {
                    let face_name = req
                        .face_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("张三");
                    let lib_name = req
                        .face_lib_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("重点人员库");
                    let similarity = req.similarity.unwrap_or(92).min(100);
                    let compare_result =
                        req.compare_result
                            .unwrap_or(if similarity >= 60 { 1 } else { 0 });
                    let event_id = req.event_id.unwrap_or(seq as i32);
                    let face_id = req.face_id.unwrap_or((1000 + (seq % 9000)) as i32);
                    detail_summary = Some(format!("{face_name} ({lib_name}) {similarity}%"));
                    let mut obj = json!({
                        "AlarmType": cmd,
                        "Channel": channel,
                        "TimestampMs": ts,
                        "EventId": event_id,
                        "CompareResult": compare_result,
                        "Similarity": similarity,
                        "FaceID": face_id,
                        "FaceName": face_name,
                        "FaceLibName": lib_name,
                        "LibFacePath": format!("/faces/lib/{seq}.jpg"),
                        "CapFacePath": format!("/faces/cap/{seq}.jpg"),
                        "CapImagePath": format!("/faces/full/{seq}.jpg"),
                    });
                    if let Some(m) = obj.as_object_mut() {
                        if let Some((b64, len)) = lib_face_pair(include_image) {
                            m.insert("LibFaceImgLen".into(), json!(len));
                            m.insert("LibFaceImgBase64".into(), json!(b64));
                        }
                        if let Some((b64, len)) = cap_face_pair(include_image) {
                            m.insert("CapFaceImgLen".into(), json!(len));
                            m.insert("CapFaceImgBase64".into(), json!(b64));
                        }
                        if let Some((b64, len)) = panorama_pair(include_image) {
                            m.insert("PanoramaImgLen".into(), json!(len));
                            m.insert("PanoramaImgBase64".into(), json!(b64));
                        }
                    }
                    obj
                }
                "flow_heat" => {
                    let people = req.people_count.unwrap_or(5);
                    detail_summary = Some(format!("客流 {people} 人"));
                    let mut obj = json!({
                        "AlarmType": cmd,
                        "Channel": channel,
                        "TargetCount": 2,
                        "PeopleCount": people,
                        "Targets": [
                            { "ObjectType": 1, "Confidence": confidence, "Left": 160, "Top": 120, "Right": 240, "Bottom": 220, "TrackId": (seq as i32) * 10 + 1 },
                            { "ObjectType": 1, "Confidence": (confidence - 0.03).clamp(0.0, 1.0), "Left": 420, "Top": 150, "Right": 500, "Bottom": 260, "TrackId": (seq as i32) * 10 + 2 },
                        ],
                        "TimestampMs": ts,
                    });
                    if let Some((b64, len)) = panorama_pair(include_image)
                        && let Some(m) = obj.as_object_mut()
                    {
                        m.insert("PanoramaImgLen".into(), json!(len));
                        m.insert("PanoramaImgBase64".into(), json!(b64));
                    }
                    obj
                }
                "bar_counter" => {
                    detail_summary = Some("吧台卫生异常".into());
                    let mut obj = json!({
                        "AlarmType": cmd,
                        "Channel": channel,
                        "RegionCount": 1,
                        "TargetCount": 1,
                        "Regions": [{
                            "RuleID": req.rule_id.unwrap_or(1),
                            "PointCount": 4,
                            "PointX": [120.0, 760.0, 760.0, 120.0],
                            "PointY": [200.0, 200.0, 620.0, 620.0],
                            "Category": "吧台杂物",
                        }],
                        "Targets": [{
                            "ObjectType": object_type,
                            "Confidence": confidence,
                            "Left": 220,
                            "Top": 260,
                            "Right": 360,
                            "Bottom": 420,
                            "TrackId": seq as i32,
                        }],
                        "TimestampMs": ts,
                    });
                    if let Some((b64, len)) = panorama_pair(include_image)
                        && let Some(m) = obj.as_object_mut()
                    {
                        m.insert("PanoramaImgLen".into(), json!(len));
                        m.insert("PanoramaImgBase64".into(), json!(b64));
                    }
                    obj
                }
                "region_stay" => {
                    let stay_sec = req.stay_duration_sec.unwrap_or(45);
                    let people = req.people_count.unwrap_or(2);
                    detail_summary = Some(format!("停留 {stay_sec}s · {people} 人"));
                    let mut obj = json!({
                        "AlarmType": cmd,
                        "Channel": channel,
                        "StayDurationSec": stay_sec,
                        "TargetCount": 1,
                        "PeopleCount": people,
                        "Targets": [{
                            "ObjectType": object_type,
                            "Confidence": confidence,
                            "Left": left,
                            "Top": top,
                            "Right": right,
                            "Bottom": bottom,
                            "TrackId": seq as i32,
                        }],
                        "TimestampMs": ts,
                    });
                    if let Some(m) = obj.as_object_mut() {
                        if let Some((b64, len)) = panorama_pair(include_image) {
                            m.insert("PanoramaImgLen".into(), json!(len));
                            m.insert("PanoramaImgBase64".into(), json!(b64));
                        }
                        if let Some((b64, len)) = target_pair(include_image) {
                            m.insert("TargetImgLen".into(), json!(len));
                            m.insert("TargetImgBase64".into(), json!(b64));
                        }
                    }
                    obj
                }
                "shelf_placement" => {
                    detail_summary = Some("缺货 1 / 错放 1".into());
                    let mut obj = json!({
                        "AlarmType": cmd,
                        "Channel": channel,
                        "OutOfStockCount": 1,
                        "MisplacedCount": 1,
                        "OutOfStock": [{
                            "RuleID": 1,
                            "PointCount": 4,
                            "PointX": [80.0, 420.0, 420.0, 80.0],
                            "PointY": [120.0, 120.0, 420.0, 420.0],
                            "Category": "矿泉水",
                        }],
                        "Misplaced": [{
                            "RuleID": 2,
                            "PointCount": 4,
                            "PointX": [460.0, 820.0, 820.0, 460.0],
                            "PointY": [120.0, 120.0, 420.0, 420.0],
                            "Category": "零食区混放",
                        }],
                        "TimestampMs": ts,
                    });
                    if let Some((b64, len)) = panorama_pair(include_image)
                        && let Some(m) = obj.as_object_mut()
                    {
                        m.insert("PanoramaImgLen".into(), json!(len));
                        m.insert("PanoramaImgBase64".into(), json!(b64));
                    }
                    obj
                }
                "plate" => {
                    let plate = req
                        .plate_number
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("粤A88888");
                    detail_summary = Some(format!("{plate} · {:.0}%", confidence * 100.0));
                    let mut obj = json!({
                        "AlarmType": cmd,
                        "Channel": channel,
                        "PlateNumber": plate,
                        "PlateColor": req.plate_color.unwrap_or(1),
                        "VehicleType": req.vehicle_type.unwrap_or(1),
                        "Confidence": confidence,
                        "Speed": req.speed.unwrap_or(36),
                        "LaneNo": req.lane_no.unwrap_or(1),
                        "TimestampMs": ts,
                    });
                    if let Some(m) = obj.as_object_mut() {
                        if let Some((b64, len)) = plate_pair(include_image) {
                            m.insert("PlateImgLen".into(), json!(len));
                            m.insert("PlateImgBase64".into(), json!(b64));
                        }
                        if let Some((b64, len)) = panorama_pair(include_image) {
                            m.insert("PanoramaImgLen".into(), json!(len));
                            m.insert("PanoramaImgBase64".into(), json!(b64));
                        }
                    }
                    obj
                }
                "exception" => {
                    let status = req.status.unwrap_or(1).min(1);
                    detail_summary = Some(if status == 1 {
                        "触发".into()
                    } else {
                        "恢复".into()
                    });
                    json!({
                        "AlarmType": cmd,
                        "Channel": channel,
                        "DiskNo": req.disk_no.unwrap_or(1),
                        "Status": status,
                        "TimestampMs": ts,
                    })
                }
                "statistics" => {
                    let enter = req.enter_count.unwrap_or(12);
                    let leave = req.leave_count.unwrap_or(8);
                    let current = req.current_people.unwrap_or(enter.saturating_sub(leave));
                    detail_summary = Some(format!("进 {enter} / 出 {leave} · 当前 {current} 人"));
                    let mut target_item = json!({
                        "TrackID": seq as u32,
                        "RuleID": req.rule_id.unwrap_or(1),
                        "SnapshotType": 1,
                        "Left": left,
                        "Top": top,
                        "Right": right,
                        "Bottom": bottom,
                        "TimestampMs": ts,
                        "Direction": 1,
                        "Confidence": confidence,
                    });
                    if let Some((b64, len)) = target_pair(include_image)
                        && let Some(tm) = target_item.as_object_mut()
                    {
                        tm.insert("ImgLen".into(), json!(len));
                        tm.insert("ImgDataBase64".into(), json!(b64));
                    }
                    let mut obj = json!({
                        "AlarmType": cmd,
                        "Channel": channel,
                        "StatisticsType": if cmd == 0x6002 { 2 } else { 1 },
                        "RuleID": req.rule_id.unwrap_or(1),
                        "TimestampMs": ts,
                        "ReportSeq": seq as u32,
                        "EnterCount": enter,
                        "LeaveCount": leave,
                        "TotalCount": u64::from(enter) + u64::from(leave),
                        "CurrentPeopleCount": current,
                        "AverageStayTimeSec": 35,
                        "TargetCount": 1,
                        "Targets": [target_item],
                    });
                    if let Some((b64, len)) = panorama_pair(include_image)
                        && let Some(m) = obj.as_object_mut()
                    {
                        m.insert("PanoramaImgLen".into(), json!(len));
                        m.insert("PanoramaImgBase64".into(), json!(b64));
                    }
                    obj
                }
                "capture_people" | "capture_face" | "capture_vehicle" => {
                    let capture_type = (cmd - 0x6100).max(1);
                    let plate = req
                        .plate_number
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("粤A88888");
                    let (pano_w, pano_h) = custom_panorama
                        .as_ref()
                        .and_then(|img| img.dims)
                        .or_else(|| scene.map(|s| (s.panorama.width, s.panorama.height)))
                        .unwrap_or((512, 342));
                    let (region_x, region_y) = default_rect.itc_region_pct(pano_w, pano_h);
                    let extra = match cmd {
                        0x6102 => {
                            detail_summary = Some("人脸抓拍 · 青年".into());
                            json!({
                                "Male": 1,
                                "AgeLabel": 2,
                                "Glasses": 0,
                                "Beard": 0,
                                "Mask": 0,
                                "EmotionLabel": 1,
                                "FaceExpression": 1,
                                "TargetRegion": { "PointCount": 4, "PointX": region_x, "PointY": region_y },
                            })
                        }
                        0x6103 | 0x6104 => {
                            detail_summary = Some(format!("车牌 {plate}"));
                            json!({
                                "VehicleType": if cmd == 0x6103 { 1 } else { 2 },
                                "VehicleColor": 1,
                                "VehicleBrand": "ITC-Sim",
                                "LicensePlateNumber": plate,
                                "TargetRegion": { "PointCount": 4, "PointX": region_x, "PointY": region_y },
                            })
                        }
                        _ => {
                            detail_summary = Some("行人目标抓拍".into());
                            json!({
                                "Male": 1,
                                "AgeLabel": 2,
                                "Bag": 1,
                                "TopColorLabel": 2,
                                "BottomColorLabel": 1,
                                "TargetRegion": { "PointCount": 4, "PointX": region_x, "PointY": region_y },
                            })
                        }
                    };
                    let capture_crop = if cmd == 0x6102 {
                        cap_face_pair(include_image)
                    } else {
                        target_pair(include_image)
                    };
                    let crops = if let Some((b64, _)) = capture_crop {
                        json!([{
                            "CropX": default_rect.left,
                            "CropY": default_rect.top,
                            "CropWidth": default_rect.width(),
                            "CropHeight": default_rect.height(),
                            "TargetType": capture_type,
                            "Confidence": confidence,
                            "TrackID": seq as i32,
                            "ImgBase64": b64,
                        }])
                    } else {
                        json!([])
                    };
                    let crop_count = crops.as_array().map_or(0, Vec::len);
                    let mut obj = json!({
                        "AlarmType": cmd,
                        "Channel": channel,
                        "CaptureType": capture_type,
                        "TimestampMs": ts,
                        "PanoramaWidth": pano_w,
                        "PanoramaHeight": pano_h,
                        "CropCount": crop_count,
                        "Crops": crops,
                        "ExtraInfo": extra,
                    });
                    if let Some((b64, len)) = panorama_pair(include_image)
                        && let Some(m) = obj.as_object_mut()
                    {
                        m.insert("PanoramaImgLen".into(), json!(len));
                        m.insert("PanoramaImgBase64".into(), json!(b64));
                    }
                    obj
                }
                "classroom_counters" => {
                    let present = req.people_count.unwrap_or(42) as i32;
                    detail_summary = Some(format!("到课 {present} 人 · 专注度 86%"));
                    let mut map = build_classroom_head(1, 312, 0x9B, channel, seq, ts, 2);
                    map.insert("PresentNum".into(), json!(present));
                    map.insert("NamedNum".into(), json!((present - 2).max(0)));
                    map.insert("ExpectedNum".into(), json!(45));
                    map.insert("AbsentNum".into(), json!((45 - present).max(0)));
                    map.insert("AttendFlags".into(), json!(0x9Bu32));
                    map.insert("ClassStartWallMs".into(), json!(ts.saturating_sub(60_000)));
                    map.insert("PersonMax".into(), json!(present + 1));
                    map.insert("PersonNum".into(), json!(present));
                    map.insert("StudentNum".into(), json!((present - 1).max(0)));
                    map.insert("TeacherNum".into(), json!(1));
                    map.insert("StuEvidence".into(), json!((present - 4).max(0)));
                    map.insert("ActionBegin".into(), json!([5, 10, 2, 4, 1, 3]));
                    map.insert("ExprBegin".into(), json!([0, 0, 0, 12, 28, 1, 1]));
                    map.insert("TeachBegin".into(), json!([1, 1, 1, 2, 1]));
                    map.insert(
                        "TeachActiveMs".into(),
                        json!([60000, 10000, 15000, 20000, 12000]),
                    );
                    map.insert("StudyBegin".into(), json!([30, 5, 1, 4, 2]));
                    map.insert(
                        "StudyActiveMs".into(),
                        json!([180000, 30000, 5000, 20000, 10000]),
                    );
                    map.insert(
                        "AlertBegin".into(),
                        json!([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
                    );
                    map.insert("LeftMid".into(), json!(0));
                    map.insert("StuAttentionPct".into(), json!(86));
                    map.insert("DisciplinePct".into(), json!(4));
                    map.insert("GatherNum".into(), json!(0));
                    map.insert("DeskLeanNum".into(), json!(2));
                    map.insert("PatrolAgeSec".into(), json!(30));
                    map.insert("AlertActiveMask".into(), json!(0u32));
                    Value::Object(map)
                }
                "classroom_segments" => {
                    detail_summary = Some("行为段上报 · 1 条".into());
                    let mut map = build_classroom_head(2, 1352, 0, channel, seq, ts, 2);
                    map.insert("Count".into(), json!(1));
                    map.insert(
                        "Items".into(),
                        json!([{
                            "Kind": 1,
                            "Phase": 1,
                            "Behavior": 107,
                            "PersonID": 0,
                            "SeatID": -1,
                            "ExprClass": -1,
                            "BeginWallMs": ts.saturating_sub(5000),
                            "EndWallMs": ts,
                            "DurationMs": 5000,
                            "EventSeq": seq,
                        }]),
                    );
                    Value::Object(map)
                }
                "classroom_alerts" => {
                    detail_summary = Some("课堂 AI 预警 · 1 条".into());
                    let mut map = build_classroom_head(3, 328, 0, channel, seq, ts, 2);
                    map.insert("Count".into(), json!(1));
                    map.insert(
                        "Items".into(),
                        json!([{
                            "Type": 1,
                            "Phase": 1,
                            "Value": 3,
                            "WallMs": ts,
                            "BeginWallMs": ts.saturating_sub(3000),
                            "DurationMs": 0,
                            "EventSeq": 0,
                        }]),
                    );
                    Value::Object(map)
                }
                _ => {
                    // Default: NET_AlarmAiObjectInfo_S
                    let obj_id = req
                        .object_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("sim-obj-{seq}"));
                    detail_summary = Some(format!("置信度 {:.0}%", confidence * 100.0));
                    let mut obj = json!({
                        "AlarmType": cmd,
                        "Channel": channel,
                        "ObjectType": object_type,
                        "Confidence": confidence,
                        "Left": left,
                        "Top": top,
                        "Right": right,
                        "Bottom": bottom,
                        "ObjectID": obj_id,
                        "StayDurationSec": stay_duration,
                        "TimestampMs": ts,
                    });
                    if let Some(m) = obj.as_object_mut() {
                        if let Some((b64, len)) = panorama_pair(include_image) {
                            m.insert("PanoramaImgLen".into(), json!(len));
                            m.insert("PanoramaImgBase64".into(), json!(b64));
                        }
                        let detail_img = if matches!(cmd, 0x3001 | 0x3002) {
                            cap_face_pair(include_image)
                        } else {
                            target_pair(include_image)
                        };
                        if let Some((b64, len)) = detail_img {
                            m.insert("ImgLen".into(), json!(len));
                            m.insert("ImgDataBase64".into(), json!(b64));
                        }
                    }
                    obj
                }
            };

            if !merged_overrides.is_empty() {
                apply_alarm_overrides(&mut alarm_info, &merged_overrides, ts)?;
                // For capture events, if user edited Crops without ImgBase64, inject target/face crop image
                let override_crop_img = if cmd == 0x6102 {
                    cap_face_pair(include_image)
                } else {
                    target_pair(include_image)
                };
                if matches!(
                    payload_kind,
                    "capture_people" | "capture_face" | "capture_vehicle"
                ) && let Some((b64, _)) = override_crop_img
                    && let Some(crops) = alarm_info.get_mut("Crops").and_then(Value::as_array_mut)
                {
                    for crop in crops {
                        if let Some(cm) = crop.as_object_mut()
                            && cm
                                .get("ImgBase64")
                                .and_then(Value::as_str)
                                .is_none_or(str::is_empty)
                        {
                            cm.insert("ImgBase64".into(), json!(b64));
                        }
                    }
                }
                // For statistics events, if user edited Targets without ImgDataBase64, inject target image
                if payload_kind == "statistics"
                    && let Some((b64, len)) = target_pair(include_image)
                    && let Some(targets) =
                        alarm_info.get_mut("Targets").and_then(Value::as_array_mut)
                {
                    for target in targets {
                        if let Some(tm) = target.as_object_mut()
                            && tm
                                .get("ImgDataBase64")
                                .and_then(Value::as_str)
                                .is_none_or(str::is_empty)
                        {
                            tm.insert("ImgLen".into(), json!(len));
                            tm.insert("ImgDataBase64".into(), json!(b64));
                        }
                    }
                }
            }

            json!({
                "Command": cmd,
                "Event": event_name,
                "enqueue_ts": ts,
                "Alarmer": self.alarmer_json(req.custom_alarmer.as_ref()),
                "AlarmInfo": alarm_info,
            })
        };

        let has_image = payload
            .get("AlarmInfo")
            .and_then(Value::as_object)
            .is_some_and(|m| {
                let top_non_empty = |key: &str| {
                    m.get(key)
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
                };
                top_non_empty("PanoramaImgBase64")
                    || top_non_empty("TargetImgBase64")
                    || top_non_empty("ImgDataBase64")
                    || top_non_empty("LibFaceImgBase64")
                    || top_non_empty("CapFaceImgBase64")
                    || top_non_empty("PlateImgBase64")
                    || m.get("Crops").and_then(Value::as_array).is_some_and(|arr| {
                        arr.iter().any(|item| {
                            item.get("ImgBase64")
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.trim().is_empty())
                        })
                    })
                    || m.get("Targets")
                        .and_then(Value::as_array)
                        .is_some_and(|arr| {
                            arr.iter().any(|item| {
                                item.get("ImgDataBase64")
                                    .and_then(Value::as_str)
                                    .is_some_and(|s| !s.trim().is_empty())
                            })
                        })
            });

        let wire_json = serde_json::to_string(&payload).map_err(runtime)?;
        let delivered = self.event_tx.send(wire_json).unwrap_or(0);
        let preview = compact_preview(&payload);
        let record = EventRecord {
            seq,
            command: cmd,
            command_hex: format!("0x{cmd:04X}"),
            event: event_name,
            label,
            channel,
            delivered_listeners: delivered,
            timestamp_ms: ts,
            has_image,
            source: source.to_owned(),
            detail: detail_summary,
            payload_preview: Some(preview),
        };
        let mut recent = self.recent_events.lock().unwrap();
        recent.push_front(record.clone());
        while recent.len() > MAX_RECENT_EVENTS {
            recent.pop_back();
        }
        Ok(record)
    }

    fn stop_auto_events(&self) -> AutoEventStatus {
        let mut worker_slot = self.auto_event_worker.lock().unwrap();
        self.auto_event_generation.fetch_add(1, Ordering::SeqCst);
        if let Some(mut worker) = worker_slot.take() {
            worker.abort_and_stop();
        }
        let mut st = self.auto_event_status.lock().unwrap();
        st.enabled = false;
        st.clone()
    }

    fn stop_all_background(&self) {
        self.stop_auto_events();
        let mut streams = self.frame_streams.lock().unwrap();
        for (_, mut handle) in streams.drain() {
            handle.stop_now();
        }
    }

    fn start_auto_events(
        self: &Arc<Self>,
        input: StartAutoEventsInput,
    ) -> Result<AutoEventStatus, DriverError> {
        let interval_ms = input.interval_ms.unwrap_or(3000).clamp(500, 300_000);
        let channel = input.channel.unwrap_or(0);
        if channel > u32::from(self.cfg.channels) {
            return Err(DriverError::Invalid(format!(
                "通道号须在 0–{} 之间（0 表示全通道轮询）",
                self.cfg.channels
            )));
        }
        let scenario = input
            .scenario
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("security")
            .to_owned();
        let events: Vec<String> = if let Some(list) = input.events
            && !list.is_empty()
        {
            for ev in &list {
                resolve_event(ev)?;
            }
            list
        } else {
            scenario_events(&scenario)
                .iter()
                .map(|s| (*s).to_owned())
                .collect()
        };
        if events.is_empty() {
            return Err(DriverError::Invalid("事件列表不能为空".into()));
        }
        let include_image = input.include_image.unwrap_or(true);
        let max_count = input.max_count.unwrap_or(0);

        let mut worker_slot = self.auto_event_worker.lock().unwrap();
        let generation = self.auto_event_generation.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(mut old_worker) = worker_slot.take() {
            old_worker.abort_and_stop();
        }

        let status = AutoEventStatus {
            enabled: true,
            scenario,
            events: events.clone(),
            interval_ms,
            channel,
            include_image,
            max_count,
            sent_count: 0,
        };
        *self.auto_event_status.lock().unwrap() = status.clone();

        let ctx = Arc::clone(self);
        let (stop_tx, mut stop_rx) = oneshot::channel();
        let task = tokio::spawn(async move {
            let mut ticker = interval(Duration::from_millis(interval_ms));
            let mut idx: usize = 0;
            let total_channels = u32::from(ctx.cfg.channels).max(1);
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    _ = ticker.tick() => {
                        if ctx.auto_event_generation.load(Ordering::SeqCst) != generation {
                            break;
                        }
                        let ev_key = &events[idx % events.len()];
                        let ch = if channel == 0 {
                            (idx as u32 % total_channels) + 1
                        } else {
                            channel
                        };
                        let req = TriggerEventInput {
                            event_type: ev_key.clone(),
                            channel: Some(ch),
                            include_image: Some(include_image),
                            rule_name: Some(format!("自动巡检区-{}", (idx % 3) + 1)),
                            plate_number: Some(format!("粤A{:05}", 10000 + (idx * 7919) % 89999)),
                            face_name: Some(format!("访客{}", (idx % 20) + 1)),
                            face_lib_name: Some("重点人员库".into()),
                            similarity: Some(85 + (idx as u32 % 14)),
                            object_type: Some(1),
                            online: Some(idx.is_multiple_of(2)),
                            status: Some(1),
                            confidence: Some(0.88 + ((idx % 10) as f64) * 0.01),
                            enter_count: Some(10 + idx as u32),
                            leave_count: Some(6 + (idx as u32 / 2)),
                            current_people: Some(4 + (idx as u32 % 8)),
                            ..Default::default()
                        };
                        let _ = ctx.emit_event(&req, "auto");
                        idx = idx.wrapping_add(1);
                        let done = {
                            let mut st = ctx.auto_event_status.lock().unwrap();
                            if ctx.auto_event_generation.load(Ordering::SeqCst) != generation {
                                true
                            } else {
                                st.sent_count = st.sent_count.saturating_add(1);
                                if max_count > 0 && st.sent_count >= max_count {
                                    st.enabled = false;
                                    true
                                } else {
                                    false
                                }
                            }
                        };
                        if done {
                            break;
                        }
                    }
                }
            }
            let mut st = ctx.auto_event_status.lock().unwrap();
            if ctx.auto_event_generation.load(Ordering::SeqCst) == generation {
                st.enabled = false;
            }
        });

        *worker_slot = Some(AutoEventWorker {
            stop: Some(stop_tx),
            task,
        });
        Ok(status)
    }

    fn build_download_payload(&self, channel: u16, duration_secs: i64) -> Vec<u8> {
        let profile = self.router.profile_for(channel, false);
        let secs = duration_secs.clamp(2, 30) as usize;
        let frames_needed = secs
            .saturating_mul(profile.fps.max(1) as usize)
            .clamp(20, 300);
        let mut out = Vec::with_capacity(frames_needed * 1024);
        for i in 0..frames_needed {
            let (nalus, _) = profile.frame_nalus(i);
            for nalu in nalus {
                out.extend_from_slice(&[0, 0, 0, 1]);
                out.extend_from_slice(&nalu);
            }
        }
        out
    }
}

fn compact_preview(payload: &Value) -> Value {
    match payload {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                if k.ends_with("Base64") {
                    if let Some(s) = v.as_str() {
                        out.insert(
                            k.clone(),
                            json!(format!("<JPEG base64, {} chars>", s.len())),
                        );
                    }
                } else {
                    out.insert(k.clone(), compact_preview(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(compact_preview).collect()),
        _ => payload.clone(),
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct TriggerEventInput {
    event_type: String,
    #[serde(default)]
    channel: Option<u32>,
    #[serde(default)]
    include_image: Option<bool>,
    #[serde(default)]
    rule_id: Option<u32>,
    #[serde(default)]
    rule_name: Option<String>,
    #[serde(default)]
    target_id: Option<u32>,
    #[serde(default)]
    object_id: Option<String>,
    #[serde(default)]
    stay_duration_sec: Option<u32>,
    #[serde(default)]
    left: Option<i32>,
    #[serde(default)]
    top: Option<i32>,
    #[serde(default)]
    right: Option<i32>,
    #[serde(default)]
    bottom: Option<i32>,
    #[serde(default)]
    plate_number: Option<String>,
    #[serde(default)]
    plate_color: Option<u32>,
    #[serde(default)]
    vehicle_type: Option<u32>,
    #[serde(default)]
    speed: Option<u32>,
    #[serde(default)]
    lane_no: Option<u32>,
    #[serde(default)]
    face_name: Option<String>,
    #[serde(default)]
    face_lib_name: Option<String>,
    #[serde(default)]
    similarity: Option<u32>,
    #[serde(default)]
    compare_result: Option<i32>,
    #[serde(default)]
    face_id: Option<i32>,
    #[serde(default)]
    event_id: Option<i32>,
    #[serde(default)]
    object_type: Option<u32>,
    #[serde(default)]
    online: Option<bool>,
    #[serde(default)]
    status: Option<u32>,
    #[serde(default)]
    disk_no: Option<u32>,
    #[serde(default)]
    confidence: Option<f64>,
    #[serde(default)]
    enter_count: Option<u32>,
    #[serde(default)]
    leave_count: Option<u32>,
    #[serde(default)]
    current_people: Option<u32>,
    #[serde(default)]
    people_count: Option<u32>,
    #[serde(default)]
    count: Option<u32>,
    #[serde(default)]
    interval_ms: Option<u64>,
    #[serde(default)]
    panorama_image_base64: Option<String>,
    #[serde(default)]
    target_image_base64: Option<String>,
    #[serde(default)]
    lib_face_image_base64: Option<String>,
    #[serde(default)]
    cap_face_image_base64: Option<String>,
    #[serde(default)]
    plate_image_base64: Option<String>,
    #[serde(default)]
    fields: Option<Value>,
    #[serde(default)]
    custom_alarm_info: Option<Value>,
    #[serde(default)]
    custom_alarmer: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartAutoEventsInput {
    #[serde(default)]
    scenario: Option<String>,
    #[serde(default)]
    events: Option<Vec<String>>,
    #[serde(default)]
    interval_ms: Option<u64>,
    #[serde(default)]
    channel: Option<u32>,
    #[serde(default)]
    include_image: Option<bool>,
    #[serde(default)]
    max_count: Option<u64>,
}

struct ItcInstance {
    worker: Worker,
    rtsp: RtspServer,
    ctx: Arc<ItcContext>,
}

#[async_trait]
impl ProtocolDriver for ItcNetTvDriver {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            id: "itc_nettv".into(),
            name: "ItcNetTVSDK".into(),
            description:
                "ITC 自研 NetTVSDK (TVAPI/V1.0) 设备模拟，支持 Digest 登录、录像查询/回放/下载/帧流、RTSP 码流与手动/批量/自动实时告警事件推送。"
                    .into(),
            config_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "port": { "type": "integer", "minimum": 0, "maximum": 65535, "default": 0 },
                    "rtsp_port": { "type": "integer", "minimum": 0, "maximum": 65535, "default": 0 },
                    "device_type": { "type": "string", "enum": ["ipc", "nvr", "lb"], "default": "ipc" },
                    "username": { "type": "string", "default": "admin", "maxLength": 64 },
                    "password": { "type": "string", "default": "admin", "maxLength": 128 },
                    "channels": { "type": "integer", "minimum": 1, "maximum": MAX_CHANNELS, "default": 1 },
                    "model": { "type": "string", "default": "VideoSim-ITC-IPC", "maxLength": 64 },
                    "serial_number": { "type": "string", "maxLength": 64 },
                    "media_file": { "type": "string", "default": BUILTIN_ID },
                    "fps": { "type": "integer", "minimum": 1, "maximum": 60 },
                    "bitrate_kbps": { "type": "integer", "minimum": 0, "maximum": 16384 },
                    "audio_mode": audio_mode_schema()
                }
            }),
            actions: vec![
                ActionDescriptor {
                    id: "trigger_event".into(),
                    description:
                        "向所有已订阅 AlarmListen 的 ItcNetTVSDK 客户端推送一条或多条模拟告警/状态事件（对齐最新 1216 SDK 全部 95 种事件或 0x1001–0x70FF 命令码，支持自定义事件每个字段及上传本地图片/Base64）。"
                            .into(),
                    input_schema: {
                        let mut props = serde_json::Map::new();
                        props.insert("event_type".into(), json!({ "type": "string", "default": "motion_detect" }));
                        props.insert("channel".into(), json!({ "type": "integer", "minimum": 1, "maximum": MAX_CHANNELS, "default": 1 }));
                        props.insert("include_image".into(), json!({ "type": "boolean", "default": true }));
                        props.insert("rule_id".into(), json!({ "type": "integer", "minimum": 0 }));
                        props.insert("rule_name".into(), json!({ "type": "string", "maxLength": 64 }));
                        props.insert("target_id".into(), json!({ "type": "integer", "minimum": 0 }));
                        props.insert("object_id".into(), json!({ "type": "string", "maxLength": 64 }));
                        props.insert("stay_duration_sec".into(), json!({ "type": "integer", "minimum": 0 }));
                        props.insert("left".into(), json!({ "type": "integer" }));
                        props.insert("top".into(), json!({ "type": "integer" }));
                        props.insert("right".into(), json!({ "type": "integer" }));
                        props.insert("bottom".into(), json!({ "type": "integer" }));
                        props.insert("plate_number".into(), json!({ "type": "string", "maxLength": 32 }));
                        props.insert("plate_color".into(), json!({ "type": "integer", "minimum": 0 }));
                        props.insert("vehicle_type".into(), json!({ "type": "integer", "minimum": 0 }));
                        props.insert("speed".into(), json!({ "type": "integer", "minimum": 0 }));
                        props.insert("lane_no".into(), json!({ "type": "integer", "minimum": 0 }));
                        props.insert("face_name".into(), json!({ "type": "string", "maxLength": 64 }));
                        props.insert("face_lib_name".into(), json!({ "type": "string", "maxLength": 64 }));
                        props.insert("similarity".into(), json!({ "type": "integer", "minimum": 0, "maximum": 100 }));
                        props.insert("compare_result".into(), json!({ "type": "integer", "minimum": 0, "maximum": 1 }));
                        props.insert("face_id".into(), json!({ "type": "integer" }));
                        props.insert("event_id".into(), json!({ "type": "integer" }));
                        props.insert("object_type".into(), json!({ "type": "integer", "minimum": 0, "maximum": 20 }));
                        props.insert("online".into(), json!({ "type": "boolean" }));
                        props.insert("status".into(), json!({ "type": "integer", "minimum": 0, "maximum": 1 }));
                        props.insert("disk_no".into(), json!({ "type": "integer", "minimum": 0 }));
                        props.insert("confidence".into(), json!({ "type": "number", "minimum": 0.0, "maximum": 1.0 }));
                        props.insert("enter_count".into(), json!({ "type": "integer", "minimum": 0 }));
                        props.insert("leave_count".into(), json!({ "type": "integer", "minimum": 0 }));
                        props.insert("current_people".into(), json!({ "type": "integer", "minimum": 0 }));
                        props.insert("people_count".into(), json!({ "type": "integer", "minimum": 0 }));
                        props.insert("count".into(), json!({ "type": "integer", "minimum": 1, "maximum": 50, "default": 1 }));
                        props.insert("interval_ms".into(), json!({ "type": "integer", "minimum": 0, "maximum": 5000, "default": 0 }));
                        props.insert("panorama_image_base64".into(), json!({ "type": "string" }));
                        props.insert("target_image_base64".into(), json!({ "type": "string" }));
                        props.insert("lib_face_image_base64".into(), json!({ "type": "string" }));
                        props.insert("cap_face_image_base64".into(), json!({ "type": "string" }));
                        props.insert("plate_image_base64".into(), json!({ "type": "string" }));
                        props.insert("fields".into(), json!({ "type": "object" }));
                        props.insert("custom_alarm_info".into(), json!({ "type": "object" }));
                        props.insert("custom_alarmer".into(), json!({ "type": "object" }));
                        json!({
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["event_type"],
                            "properties": Value::Object(props),
                        })
                    },
                },
                ActionDescriptor {
                    id: "start_auto_events".into(),
                    description: "启动后台定时自动事件模拟（支持场景预设、自定义事件池、单/多通道轮询与间隔控制）。".into(),
                    input_schema: json!({
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "scenario": { "type": "string", "enum": ["security", "campus", "traffic", "retail", "warehouse", "classroom", "ai_all", "capture", "custom"], "default": "security" },
                            "events": { "type": "array", "items": { "type": "string" } },
                            "interval_ms": { "type": "integer", "minimum": 500, "maximum": 300000, "default": 3000 },
                            "channel": { "type": "integer", "minimum": 0, "maximum": MAX_CHANNELS, "default": 0 },
                            "include_image": { "type": "boolean", "default": true },
                            "max_count": { "type": "integer", "minimum": 0, "default": 0 }
                        }
                    }),
                },
                ActionDescriptor {
                    id: "stop_auto_events".into(),
                    description: "停止后台定时自动事件模拟。".into(),
                    input_schema: json!({
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {}
                    }),
                },
                ActionDescriptor {
                    id: "clear_event_history".into(),
                    description: "清空当前设备的模拟事件历史记录。".into(),
                    input_schema: json!({
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {}
                    }),
                },
                ActionDescriptor {
                    id: "toggle_channel_status".into(),
                    description: "推送通道上线/离线状态变更事件 (0x7001)。".into(),
                    input_schema: json!({
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["online"],
                        "properties": {
                            "channel": { "type": "integer", "minimum": 1, "maximum": MAX_CHANNELS, "default": 1 },
                            "online": { "type": "boolean", "default": false }
                        }
                    }),
                },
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
        let cfg = Config::parse(&spec.config)?;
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
        let options = RtspOptions {
            fault: resolve_fault_profile(cfg.fault.clone())?,
            initial_channel_online: channel_online.map(ToOwned::to_owned),
            ..RtspOptions::default()
        };
        let listener =
            bind_tcp_v4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, cfg.port)).map_err(runtime)?;
        let http_port = listener.local_addr().map_err(runtime)?.port();
        let rtsp = spawn_rtsp(
            Ipv4Addr::UNSPECIFIED,
            cfg.rtsp_port,
            cfg.channels,
            router.clone(),
            Arc::clone(&self.platform),
            Arc::clone(&self.traffic),
            options,
        )
        .await?;

        let short_id: String = spec
            .id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(8)
            .collect();
        let serial_number = cfg
            .serial_number
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("VS-ITC-{}", short_id.to_uppercase()));
        let mac_hash = Md5::digest(spec.id.as_bytes());
        let mac_address = format!(
            "02:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
            mac_hash[0], mac_hash[1], mac_hash[2], mac_hash[3], mac_hash[4]
        );
        let record_status = (1..=u32::from(cfg.channels)).map(|ch| (ch, 1)).collect();

        let (event_tx, _) = broadcast::channel(256);
        let (logout_tx, _) = broadcast::channel(32);
        let ctx = Arc::new(ItcContext {
            name: spec.name,
            cfg,
            serial_number,
            mac_address,
            http_port,
            rtsp_port: rtsp.port,
            platform: Arc::clone(&self.platform),
            router,
            traffic: Arc::clone(&self.traffic),
            sessions: Mutex::new(HashMap::new()),
            nonces: Mutex::new(HashMap::new()),
            channel_status: rtsp.channel_status(),
            event_tx,
            logout_tx,
            alarm_listeners: AtomicUsize::new(0),
            next_alarm_id: AtomicU64::new(0),
            alarm_peers: Mutex::new(BTreeMap::new()),
            event_seq: AtomicU64::new(0),
            recent_events: Mutex::new(VecDeque::new()),
            auto_event_generation: AtomicU64::new(0),
            auto_event_status: Mutex::new(AutoEventStatus::default()),
            auto_event_worker: Mutex::new(None),
            replay_sessions: Mutex::new(HashMap::new()),
            frame_streams: Mutex::new(HashMap::new()),
            record_status: Mutex::new(record_status),
        });
        let serve_ctx = Arc::clone(&ctx);
        let worker = Worker::spawn(move |stop| serve_http(listener, serve_ctx, stop));
        Ok(Box::new(ItcInstance { worker, rtsp, ctx }))
    }
}

#[async_trait]
impl DeviceInstance for ItcInstance {
    async fn snapshot(&self) -> RuntimeSnapshot {
        let stopped = self.worker.finished().await || self.rtsp.finished().await;
        let stream_urls: Vec<String> = (1..=self.ctx.cfg.channels)
            .map(|ch| self.ctx.channel_stream_url(ch))
            .collect();
        let recent_events: Vec<EventRecord> = self
            .ctx
            .recent_events
            .lock()
            .unwrap()
            .iter()
            .cloned()
            .collect();
        let auto_event = self.ctx.auto_event_status.lock().unwrap().clone();
        let replay_sessions_count = self.ctx.active_replay_session_count();
        let mut connections = if stopped {
            Vec::new()
        } else {
            let mut list = self.ctx.sdk_connections();
            list.extend(self.rtsp.connections());
            list
        };
        connections.sort_by_key(|a| std::cmp::Reverse(a.last_seen_ms));
        let streams = if stopped {
            Vec::new()
        } else {
            self.rtsp.streams()
        };
        RuntimeSnapshot {
            status: if stopped { "stopped" } else { "running" }.into(),
            details: json!({
                "sdk_url": format!("http://{}:{}", self.ctx.display_host(), self.ctx.http_port),
                "port": self.ctx.http_port,
                "sdk_port": self.ctx.http_port,
                "rtsp_port": self.ctx.rtsp_port,
                "rtsp_url": self.rtsp.url(),
                "stream_urls": stream_urls,
                "channel_online": self.ctx.channel_status.snapshot(),
                "device_type": self.ctx.cfg.device_type.to_uppercase(),
                "model": self.ctx.cfg.model,
                "serial_number": self.ctx.serial_number,
                "mac_address": self.ctx.mac_address,
                "username": self.ctx.cfg.username,
                "channels": self.ctx.cfg.channels,
                "record_enabled": true,
                "record_days": RECORD_RETENTION_DAYS,
                "replay_sessions": if stopped { 0 } else { replay_sessions_count },
                "active_sessions": if stopped { 0 } else { self.ctx.active_session_count() },
                "alarm_listeners": if stopped { 0 } else { self.ctx.alarm_listeners.load(Ordering::Relaxed) },
                "events_sent": self.ctx.event_seq.load(Ordering::Relaxed),
                "auto_event": auto_event,
                "recent_events": recent_events,
                "codec": self.rtsp.router.default_main().codec_label(),
                "has_audio": self.rtsp.router.default_main().effective_audio().is_some(),
                "media_file": self.rtsp.router.default_main().clip.id,
                "fps": self.rtsp.router.default_main().fps,
                "bitrate_kbps": self.rtsp.router.default_main().effective_bitrate_kbps(),
                "fault_active": self.rtsp.fault.is_active(),
                "fault": self.rtsp.fault.get(),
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
            "trigger_event" => {
                let input = config::<TriggerEventInput>(&params)?;
                let count = input.count.unwrap_or(1).clamp(1, 50);
                let delay_ms = input.interval_ms.unwrap_or(0).min(5000);
                let source = if count > 1 { "burst" } else { "manual" };
                let mut last_record = None;
                for i in 0..count {
                    if i > 0 && delay_ms > 0 {
                        sleep(Duration::from_millis(delay_ms)).await;
                    }
                    last_record = Some(self.ctx.emit_event(&input, source)?);
                }
                let rec = last_record.unwrap();
                let mut out = json!(rec);
                if count > 1
                    && let Some(m) = out.as_object_mut()
                {
                    m.insert("burst_count".into(), json!(count));
                }
                Ok(out)
            }
            "start_auto_events" => {
                let input = config::<StartAutoEventsInput>(&params)?;
                let st = self.ctx.start_auto_events(input)?;
                Ok(json!(st))
            }
            "stop_auto_events" => {
                let st = self.ctx.stop_auto_events();
                Ok(json!(st))
            }
            "clear_event_history" => {
                self.ctx.recent_events.lock().unwrap().clear();
                Ok(json!({ "cleared": true }))
            }
            "toggle_channel_status" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct ToggleInput {
                    #[serde(default)]
                    channel: Option<u32>,
                    online: bool,
                }
                let input = config::<ToggleInput>(&params)?;
                let record = self.ctx.emit_event(
                    &TriggerEventInput {
                        event_type: "channel_status".into(),
                        channel: input.channel,
                        include_image: Some(false),
                        online: Some(input.online),
                        ..Default::default()
                    },
                    "manual",
                )?;
                Ok(json!(record))
            }
            SET_FAULT_PROFILE => apply_fault_action(&self.rtsp.fault, &params),
            SWITCH_MEDIA => apply_switch_media_action(&self.rtsp.router, &params),
            _ => Err(DriverError::Unsupported(action.into())),
        }
    }

    async fn stop(&self) -> Result<(), DriverError> {
        self.ctx.stop_all_background();
        let r1 = self.worker.stop().await;
        let r2 = self.rtsp.stop().await;
        r1.and(r2)
    }

    async fn stop_stream(&self, call_id: &str) -> Result<bool, DriverError> {
        Ok(self.rtsp.stop_stream(call_id))
    }

    fn resolved_config_patch(&self) -> Option<Value> {
        Some(json!({
            "port": self.ctx.http_port,
            "rtsp_port": self.ctx.rtsp_port
        }))
    }
}

async fn serve_http(
    listener: TcpListener,
    ctx: Arc<ItcContext>,
    mut stop: oneshot::Receiver<()>,
) -> Result<(), DriverError> {
    let mut clients = JoinSet::new();
    let (shutdown_tx, _) = broadcast::channel::<()>(1);
    loop {
        tokio::select! {
            _ = &mut stop => break,
            _ = clients.join_next(), if !clients.is_empty() => {},
            accepted = listener.accept() => {
                let (stream, peer_addr) = accepted.map_err(runtime)?;
                if clients.len() < MAX_CLIENTS {
                    let c = Arc::clone(&ctx);
                    let rx = shutdown_tx.subscribe();
                    clients.spawn(async move {
                        let _ = handle_connection(stream, peer_addr, c, rx).await;
                    });
                }
            }
        }
    }
    let _ = shutdown_tx.send(());
    clients.shutdown().await;
    Ok(())
}

struct ParsedRequest {
    method: String,
    target: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl ParsedRequest {
    fn json_body(&self) -> Option<Value> {
        if self.body.is_empty() {
            None
        } else {
            serde_json::from_slice(&self.body).ok()
        }
    }

    fn param_str(&self, body: Option<&Value>, keys: &[&str]) -> Option<String> {
        for key in keys {
            if let Some(val) = body
                .and_then(|b| b.get(*key))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(val.to_owned());
            }
            if let Some(val) = self
                .query
                .get(*key)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
            {
                return Some(val.to_owned());
            }
        }
        None
    }

    fn param_i32(&self, body: Option<&Value>, keys: &[&str]) -> Option<i32> {
        for key in keys {
            if let Some(val) = body.and_then(|b| b.get(*key)) {
                if let Some(n) = val.as_i64() {
                    return i32::try_from(n).ok();
                }
                if let Some(s) = val.as_str()
                    && let Ok(n) = s.trim().parse::<i32>()
                {
                    return Some(n);
                }
            }
            if let Some(val) = self.query.get(*key)
                && let Ok(n) = val.trim().parse::<i32>()
            {
                return Some(n);
            }
        }
        None
    }

    fn param_i64(&self, body: Option<&Value>, keys: &[&str]) -> Option<i64> {
        for key in keys {
            if let Some(val) = body.and_then(|b| b.get(*key)) {
                if let Some(n) = val.as_i64() {
                    return Some(n);
                }
                if let Some(s) = val.as_str()
                    && let Ok(n) = s.trim().parse::<i64>()
                {
                    return Some(n);
                }
            }
            if let Some(val) = self.query.get(*key)
                && let Ok(n) = val.trim().parse::<i64>()
            {
                return Some(n);
            }
        }
        None
    }

    fn param_f64(&self, body: Option<&Value>, keys: &[&str]) -> Option<f64> {
        for key in keys {
            if let Some(val) = body.and_then(|b| b.get(*key)) {
                if let Some(n) = val.as_f64().filter(|v| v.is_finite()) {
                    return Some(n);
                }
                if let Some(s) = val.as_str()
                    && let Some(n) = s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
                {
                    return Some(n);
                }
            }
            if let Some(val) = self.query.get(*key)
                && let Some(n) = val.trim().parse::<f64>().ok().filter(|v| v.is_finite())
            {
                return Some(n);
            }
        }
        None
    }

    fn param_bool(&self, body: Option<&Value>, keys: &[&str]) -> Option<bool> {
        for key in keys {
            if let Some(val) = body.and_then(|b| b.get(*key)) {
                if let Some(b) = val.as_bool() {
                    return Some(b);
                }
                if let Some(n) = val.as_i64() {
                    return Some(n != 0);
                }
            }
            if let Some(val) = self.query.get(*key) {
                if val.eq_ignore_ascii_case("true") || val == "1" {
                    return Some(true);
                }
                if val.eq_ignore_ascii_case("false") || val == "0" {
                    return Some(false);
                }
            }
        }
        None
    }
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((h << 4) | l) as u8);
            i += 3;
            continue;
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

async fn read_request<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> io::Result<Option<ParsedRequest>> {
    let mut header_bytes = Vec::new();
    let res = timeout(IO_TIMEOUT, async {
        loop {
            let offset = header_bytes.len();
            let remaining = (MAX_HTTP_HEADER + 1).saturating_sub(offset);
            if remaining == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "header too large",
                ));
            }
            let mut limited = (&mut *reader).take(remaining as u64);
            let n = limited.read_until(b'\n', &mut header_bytes).await?;
            if n == 0 {
                if header_bytes.is_empty() {
                    return Ok(false);
                }
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof"));
            }
            if header_bytes.len() > MAX_HTTP_HEADER {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "header too large",
                ));
            }
            if header_bytes[offset..] == *b"\r\n" || header_bytes[offset..] == *b"\n" {
                return Ok(true);
            }
        }
    })
    .await;

    match res {
        Ok(Ok(true)) => {}
        _ => return Ok(None),
    }

    let header_str = String::from_utf8_lossy(&header_bytes);
    let mut lines = header_str.lines();
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_ascii_uppercase();
    let target = parts.next().unwrap_or("/");
    let (path, query_str) = target.split_once('?').unwrap_or((target, ""));
    let mut query = HashMap::new();
    for pair in query_str.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        query.insert(percent_decode(k), percent_decode(v));
    }

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let content_len: usize = match headers.get("content-length") {
        Some(v) => match v.trim().parse::<usize>() {
            Ok(n) => n,
            Err(_) => return Ok(None),
        },
        None => 0,
    };
    if content_len > MAX_HTTP_BODY {
        return Ok(None);
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0
        && !matches!(
            timeout(IO_TIMEOUT, reader.read_exact(&mut body)).await,
            Ok(Ok(_))
        )
    {
        return Ok(None);
    }

    Ok(Some(ParsedRequest {
        method,
        target: target.to_owned(),
        path: path.to_owned(),
        query,
        headers,
        body,
    }))
}

async fn handle_connection(
    stream: TcpStream,
    peer_addr: SocketAddr,
    ctx: Arc<ItcContext>,
    mut shutdown: broadcast::Receiver<()>,
) -> io::Result<()> {
    let _ = stream.set_nodelay(true);
    let local_ip = stream
        .local_addr()
        .map(|a| a.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
    let (read_half, mut writer) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    loop {
        let Some(req) = read_request(&mut reader).await? else {
            return Ok(());
        };

        let close_after = req
            .headers
            .get("connection")
            .is_some_and(|v| v.eq_ignore_ascii_case("close"));

        // Direct record download endpoint used by NET_clientDownloadRecordFile
        if req.path.starts_with("/download/sdk-replay/")
            || req.path.starts_with("/download/replay/")
        {
            let ch = req
                .param_i32(None, &["id", "channel", "Channel", "ChnId"])
                .unwrap_or(1)
                .clamp(1, i32::from(ctx.cfg.channels.max(1))) as u16;
            let start_s = req
                .param_i64(None, &["startTime", "StartTime"])
                .unwrap_or(0);
            let end_s = req
                .param_i64(None, &["endTime", "EndTime"])
                .unwrap_or_else(|| start_s.saturating_add(10));
            let duration = end_s.saturating_sub(start_s).max(5);
            let payload = ctx.build_download_payload(ch, duration);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nX-Total-Estimate-Bytes: {}\r\nContent-Disposition: attachment; filename=\"record.mp4\"\r\nConnection: {}\r\n\r\n",
                payload.len(),
                payload.len(),
                if close_after { "close" } else { "keep-alive" }
            );
            timeout(IO_TIMEOUT, async {
                writer.write_all(head.as_bytes()).await?;
                writer.write_all(&payload).await?;
                writer.flush().await
            })
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "download write timeout"))??;
            ctx.traffic.record(0, payload.len() as u64);
            if close_after {
                return Ok(());
            }
            continue;
        }

        if req.path == "/TVAPI/V1.0/Event/AlarmListen" {
            let Some(session_id) = req
                .query
                .get("session_id")
                .filter(|sid| ctx.touch_session(sid, peer_addr))
                .cloned()
            else {
                write_json(
                    &mut writer,
                    401,
                    "Unauthorized",
                    &json!({"Code": 401, "Message": "Session expired"}),
                    &[],
                    true,
                )
                .await?;
                return Ok(());
            };
            return serve_alarm_stream(
                &mut reader,
                &mut writer,
                peer_addr,
                ctx,
                session_id,
                &mut shutdown,
            )
            .await;
        }

        if req.path == "/TVAPI/V1.0/RecordFrameStream/Start" {
            let (code, reason, payload) =
                handle_record_frame_stream_start(&ctx, peer_addr, &req).await;
            write_json(&mut writer, code, reason, &payload, &[], close_after).await?;
            if close_after {
                return Ok(());
            }
            continue;
        }

        if req.path == "/TVAPI/V1.0/RecordFrameStream/Stop" {
            let (code, reason, payload) = handle_record_frame_stream_stop(&ctx, peer_addr, &req);
            write_json(&mut writer, code, reason, &payload, &[], close_after).await?;
            if close_after {
                return Ok(());
            }
            continue;
        }

        let host = ctx.resolve_host(&req, local_ip);
        let (status_code, status_text, extra_headers, payload) =
            dispatch_rpc(&ctx, peer_addr, &host, &req);
        write_json(
            &mut writer,
            status_code,
            status_text,
            &payload,
            &extra_headers,
            close_after,
        )
        .await?;
        if close_after {
            return Ok(());
        }
    }
}

// ============================================================================
// Calendar & Simulated Recording Timeline Helpers
// ============================================================================

fn local_now_secs() -> i64 {
    let unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    unix + TZ_OFFSET_SECS
}

fn today_ymd_and_sec() -> (i32, u32, u32, i32) {
    let now = local_now_secs();
    let days = now.div_euclid(86400);
    let sec = now.rem_euclid(86400) as i32;
    let (y, m, d) = civil_from_days(days);
    (y, m, d, sec)
}

fn parse_ymd(raw: &str) -> Option<(i32, u32, u32)> {
    let date_part = raw.trim().split([' ', 'T']).next()?;
    let mut parts = date_part.split('-');
    let y = parts.next()?.parse::<i32>().ok()?;
    let m = parts.next()?.parse::<u32>().ok()?;
    let d = parts.next()?.parse::<u32>().ok()?;
    if (1970..=2100).contains(&y) && (1..=12).contains(&m) && (1..=days_in_month(y, m)).contains(&d)
    {
        Some((y, m, d))
    } else {
        None
    }
}

fn parse_hms_to_sec(raw: &str) -> Option<i32> {
    let time_part = raw.trim().split([' ', 'T']).nth(1).unwrap_or(raw.trim());
    let mut parts = time_part.split(':');
    let h = parts.next()?.parse::<i32>().ok()?;
    let m = parts.next()?.parse::<i32>().ok()?;
    let s = parts
        .next()
        .and_then(|v| v.get(..2).unwrap_or(v).parse::<i32>().ok())
        .unwrap_or(0);
    if (0..=23).contains(&h) && (0..=59).contains(&m) && (0..=59).contains(&s) {
        Some(h * 3600 + m * 60 + s)
    } else {
        None
    }
}

fn format_hms_compact(sec: i32) -> String {
    let s = sec.clamp(0, 86399);
    format!("{:02}{:02}{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

fn format_hms_colon(sec: i32) -> String {
    let s = sec.clamp(0, 86399);
    format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

/// Generate simulated 1-hour recording segments `(start_sec, end_sec)` for a given date.
fn generate_day_segments(
    y: i32,
    m: u32,
    d: u32,
    range_start: Option<i32>,
    range_end: Option<i32>,
) -> Vec<(i32, i32)> {
    let (ty, tm, td, now_sec) = today_ymd_and_sec();
    let today_days = days_from_civil(ty, tm, td);
    let target_days = days_from_civil(y, m, d);
    if target_days > today_days || (today_days - target_days) >= RECORD_RETENTION_DAYS {
        return Vec::new();
    }
    let day_limit = if target_days == today_days {
        now_sec.clamp(60, 86399)
    } else {
        86399
    };
    let clip_start = range_start.unwrap_or(0).clamp(0, day_limit);
    let clip_end = range_end.unwrap_or(day_limit).clamp(clip_start, day_limit);
    if clip_end <= clip_start {
        return Vec::new();
    }

    let mut segments = Vec::new();
    let mut cur = (clip_start / 3600) * 3600;
    while cur < clip_end {
        let seg_start = cur.max(clip_start);
        let seg_end = (cur + 3600).min(clip_end);
        if seg_end > seg_start {
            segments.push((seg_start, seg_end));
        }
        cur += 3600;
    }
    segments
}

type TimeRanges = Vec<(i32, i32)>;

fn generate_event_segments(segments: &[(i32, i32)]) -> (TimeRanges, TimeRanges, TimeRanges) {
    let Some(&(first_s, _)) = segments.first() else {
        return (Vec::new(), Vec::new(), Vec::new());
    };
    let last_e = segments.last().map(|s| s.1).unwrap_or(first_s);
    let span = last_e - first_s;
    if span < 60 {
        return (vec![(first_s, last_e)], Vec::new(), Vec::new());
    }
    let p1 = first_s + span / 5;
    let p2 = first_s + (span * 3) / 5;
    let v1 = first_s + span / 3;
    let o1 = first_s + (span * 4) / 5;
    let mk = |start: i32, dur: i32| (start, (start + dur).min(last_e));
    (
        vec![mk(p1, 90), mk(p2, 120)],
        vec![mk(v1, 75)],
        vec![mk(o1, 60)],
    )
}

fn generate_recorded_dates_for_month(year: i32, month: u32) -> Vec<String> {
    let (ty, tm, td, _) = today_ymd_and_sec();
    let today_days = days_from_civil(ty, tm, td);
    let mut dates = Vec::new();
    let max_d = days_in_month(year, month);
    for day in 1..=max_d {
        let days = days_from_civil(year, month, day);
        if days <= today_days && (today_days - days) < RECORD_RETENTION_DAYS {
            dates.push(format!("{year:04}-{month:02}-{day:02}"));
        }
    }
    dates
}

fn build_replay_record_list_data(ctx: &ItcContext, req: &ParsedRequest) -> Value {
    let body = req.json_body();
    let ch = req
        .param_i32(body.as_ref(), &["Channel", "channel", "ChnId"])
        .unwrap_or(1)
        .clamp(1, i32::from(ctx.cfg.channels.max(1)));
    let filter_by_event = req
        .param_bool(body.as_ref(), &["FilterByEventType"])
        .unwrap_or(false);
    let event_type = req.param_i32(body.as_ref(), &["EventType"]).unwrap_or(0);

    let (ty, tm, td, _) = today_ymd_and_sec();
    let date_raw = req
        .param_str(body.as_ref(), &["Date", "date"])
        .or_else(|| req.param_str(body.as_ref(), &["StartTime", "startTime"]))
        .unwrap_or_else(|| format!("{ty:04}-{tm:02}-{td:02}"));
    let (y, m, d) = parse_ymd(&date_raw).unwrap_or((ty, tm, td));
    let date_str = format!("{y:04}-{m:02}-{d:02}");

    let start_raw = req.param_str(body.as_ref(), &["StartTime", "startTime"]);
    let end_raw = req.param_str(body.as_ref(), &["EndTime", "endTime"]);
    let start_sec = start_raw.as_deref().and_then(parse_hms_to_sec);
    let end_sec = end_raw.as_deref().and_then(parse_hms_to_sec);

    let segments = generate_day_segments(y, m, d, start_sec, end_sec);
    let (person_ev, vehicle_ev, other_ev) = generate_event_segments(&segments);
    let to_json_times = |list: &[(i32, i32)]| -> Vec<Value> {
        list.iter()
            .map(|&(s, e)| json!({"StartTime": s, "EndTime": e}))
            .collect()
    };

    json!({
        "Channel": ch,
        "FilterByEventType": filter_by_event,
        "EventType": event_type,
        "Date": date_str,
        "StartTime": start_raw.unwrap_or_else(|| format!("{date_str} 00:00:00")),
        "EndTime": end_raw.unwrap_or_else(|| format!("{date_str} 23:59:59")),
        "VideoCount": segments.len(),
        "VideoTimes": to_json_times(&segments),
        "PersonEventCount": person_ev.len(),
        "PersonEventTimes": to_json_times(&person_ev),
        "VehicleEventCount": vehicle_ev.len(),
        "VehicleEventTimes": to_json_times(&vehicle_ev),
        "OtherEventCount": other_ev.len(),
        "OtherEventTimes": to_json_times(&other_ev),
    })
}

fn build_record_find_results(
    ctx: &ItcContext,
    req: &ParsedRequest,
    body: Option<&Value>,
) -> (Value, Vec<Value>) {
    let find_obj = body.and_then(|b| b.get("Find")).or(body);
    let ch = req
        .param_i32(find_obj, &["ChnId", "Channel", "channel"])
        .unwrap_or(1)
        .clamp(1, i32::from(ctx.cfg.channels.max(1)));
    let find_type = req.param_i32(find_obj, &["Type", "type"]).unwrap_or(0);
    let year_str = req
        .param_str(find_obj, &["Year", "year"])
        .unwrap_or_default();
    let month_str = req
        .param_str(find_obj, &["Month", "month"])
        .unwrap_or_default();
    let date_str_in = req
        .param_str(find_obj, &["Date", "date"])
        .unwrap_or_default();
    let start_time_in = req
        .param_str(find_obj, &["StartTime", "startTime"])
        .unwrap_or_default();
    let end_time_in = req
        .param_str(find_obj, &["EndTime", "endTime"])
        .unwrap_or_default();
    let filename_in = req
        .param_str(find_obj, &["Filename", "FileName", "filename"])
        .unwrap_or_default();

    let find_echo = json!({
        "ChnId": ch,
        "Type": find_type,
        "Year": year_str,
        "Month": month_str,
        "Date": date_str_in,
        "StartTime": start_time_in,
        "EndTime": end_time_in,
        "Filename": filename_in,
    });

    let (ty, tm, td, _) = today_ymd_and_sec();

    // Date-calendar query mode: when Year+Month provided without specific Date/StartTime, or Type == 1
    if date_str_in.is_empty()
        && start_time_in.is_empty()
        && (!year_str.is_empty() || !month_str.is_empty() || find_type == 1)
    {
        let qy = year_str.parse::<i32>().unwrap_or(ty);
        let qm = month_str.parse::<u32>().unwrap_or(tm).clamp(1, 12);
        let dates = generate_recorded_dates_for_month(qy, qm);
        let item = json!({
            "ChnId": ch,
            "DateCount": dates.len(),
            "Dates": dates,
            "Filename": "",
            "VideoTimeCount": 0,
            "VideoTimes": [],
        });
        return (find_echo, vec![item]);
    }

    // Determine target date(s)
    let (y, m, d) = parse_ymd(&date_str_in)
        .or_else(|| parse_ymd(&start_time_in))
        .unwrap_or((ty, tm, td));
    let date_fmt = format!("{y:04}-{m:02}-{d:02}");
    let date_compact = format!("{y:04}{m:02}{d:02}");
    let start_sec = parse_hms_to_sec(&start_time_in);
    let end_sec = parse_hms_to_sec(&end_time_in);
    let segments = generate_day_segments(y, m, d, start_sec, end_sec);

    let mut results = Vec::with_capacity(segments.len());
    for (s, e) in segments {
        let fname = format!(
            "CH{:02}_{}_{}_{}.mp4",
            ch,
            date_compact,
            format_hms_compact(s),
            format_hms_compact(e)
        );
        if !filename_in.is_empty() && !fname.contains(&filename_in) {
            continue;
        }
        results.push(json!({
            "ChnId": ch,
            "DateCount": 1,
            "Dates": [date_fmt],
            "Filename": fname,
            "VideoTimeCount": 1,
            "VideoTimes": [{"StartTime": s, "EndTime": e}],
        }));
    }
    (find_echo, results)
}

fn parse_datetime_secs(raw: &str) -> Option<i64> {
    let (y, m, d) = parse_ymd(raw)?;
    let hms = i64::from(parse_hms_to_sec(raw)?);
    Some(
        days_from_civil(y, m, d)
            .saturating_mul(86_400)
            .saturating_add(hms),
    )
}

fn compute_frame_stream_duration_secs(start_raw: Option<&str>, end_raw: Option<&str>) -> usize {
    if let (Some(s_raw), Some(e_raw)) = (start_raw, end_raw) {
        if let (Some(s_dt), Some(e_dt)) = (parse_datetime_secs(s_raw), parse_datetime_secs(e_raw)) {
            let diff = e_dt.saturating_sub(s_dt);
            if diff > 0 {
                return diff.clamp(5, 3600) as usize;
            }
            return 60;
        }
        if let (Some(s), Some(e)) = (parse_hms_to_sec(s_raw), parse_hms_to_sec(e_raw)) {
            let diff = i64::from(e) - i64::from(s);
            if diff > 0 {
                return diff.clamp(5, 3600) as usize;
            }
            if diff < 0 && parse_ymd(s_raw).is_none() && parse_ymd(e_raw).is_none() {
                return (diff + 86_400).clamp(5, 3600) as usize;
            }
        }
    }
    60
}

fn handle_replay_control(
    ctx: &ItcContext,
    host: &str,
    owner_session_id: &str,
    req: &ParsedRequest,
) -> Value {
    let body = req.json_body();
    let ch = req
        .param_i32(body.as_ref(), &["Channel", "channel", "ChnId"])
        .unwrap_or(1)
        .clamp(1, i32::from(ctx.cfg.channels.max(1))) as u32;
    let ctrl_type = req
        .param_i32(body.as_ref(), &["CtrlType", "ctrlType"])
        .unwrap_or(1);
    let speed = req
        .param_f64(body.as_ref(), &["Speed", "speed"])
        .unwrap_or(1.0);
    let safe_speed = if speed.is_finite() && speed > 0.0 {
        speed.clamp(0.25, 16.0)
    } else {
        1.0
    };
    let seek_time = req
        .param_i32(body.as_ref(), &["SeekTime", "seekTime"])
        .unwrap_or(0);
    let replay_type = req
        .param_i32(body.as_ref(), &["ReplayType", "replayType"])
        .unwrap_or(0);
    let req_sid = req
        .param_str(body.as_ref(), &["SessionId", "sessionId"])
        .unwrap_or_default();
    let start_time = req
        .param_str(body.as_ref(), &["StartTime", "startTime"])
        .unwrap_or_default();
    let end_time = req
        .param_str(body.as_ref(), &["EndTime", "endTime"])
        .unwrap_or_default();
    let user_ip = req
        .param_str(body.as_ref(), &["UserIp", "userIp"])
        .unwrap_or_default();

    let now = Instant::now();
    let mut sessions = ctx.replay_sessions.lock().unwrap();
    sessions.retain(|_, r| now.saturating_duration_since(r.last_seen) < SESSION_TTL);
    let (sid, url, eff_speed, eff_seek, eff_start, eff_end) = match ctrl_type {
        1 => {
            // START
            let sid = if req_sid.is_empty() {
                format!("replay-{:012x}", rand::random::<u64>() & 0xFFFF_FFFF_FFFF)
            } else {
                req_sid
            };
            if !sessions.contains_key(&sid) {
                while sessions.len() >= MAX_REPLAY_SESSIONS {
                    if let Some(oldest_key) = sessions
                        .iter()
                        .min_by_key(|(_, r)| r.last_seen)
                        .map(|(k, _)| k.clone())
                    {
                        sessions.remove(&oldest_key);
                    } else {
                        break;
                    }
                }
            }
            let url = ctx.channel_replay_url_for(host, ch as u16, Some(&sid));
            sessions.insert(
                sid.clone(),
                ReplaySession {
                    owner_session_id: owner_session_id.to_owned(),
                    last_seen: now,
                    session_id: sid.clone(),
                    channel: ch,
                    start_time: start_time.clone(),
                    end_time: end_time.clone(),
                    url: url.clone(),
                    speed: safe_speed,
                    paused: false,
                    seek_time,
                },
            );
            (sid, url, safe_speed, seek_time, start_time, end_time)
        }
        2 => {
            // STOP
            let removed = if sessions
                .get(&req_sid)
                .is_some_and(|s| s.owner_session_id == owner_session_id)
            {
                sessions.remove(&req_sid)
            } else {
                None
            };
            let url = removed
                .as_ref()
                .map(|s| s.url.clone())
                .unwrap_or_else(|| ctx.channel_replay_url_for(host, ch as u16, None));
            (req_sid, url, 1.0, 0, start_time, end_time)
        }
        _ => {
            if let Some(sess) = sessions
                .get_mut(&req_sid)
                .filter(|s| s.owner_session_id == owner_session_id)
            {
                sess.last_seen = now;
                match ctrl_type {
                    3 => sess.speed = safe_speed,
                    4 => sess.paused = true,
                    5 => sess.seek_time = seek_time,
                    6 => sess.paused = false,
                    _ => {}
                }
                (
                    sess.session_id.clone(),
                    sess.url.clone(),
                    sess.speed,
                    sess.seek_time,
                    sess.start_time.clone(),
                    sess.end_time.clone(),
                )
            } else {
                let url = ctx.channel_replay_url_for(
                    host,
                    ch as u16,
                    (!req_sid.is_empty()).then_some(req_sid.as_str()),
                );
                (req_sid, url, safe_speed, seek_time, start_time, end_time)
            }
        }
    };

    json!({
        "Channel": ch,
        "CtrlType": ctrl_type,
        "Speed": eff_speed,
        "SeekTime": eff_seek,
        "ReplayType": replay_type,
        "SessionId": sid,
        "StartTime": eff_start,
        "EndTime": eff_end,
        "Url": url,
        "UserIp": user_ip,
    })
}

async fn handle_record_frame_stream_start(
    ctx: &Arc<ItcContext>,
    peer_addr: SocketAddr,
    req: &ParsedRequest,
) -> (u16, &'static str, Value) {
    let Some(session_id) = req
        .query
        .get("session_id")
        .filter(|sid| ctx.touch_session(sid, peer_addr))
    else {
        return (
            401,
            "Unauthorized",
            json!({"Code": 401, "Message": "Invalid or expired session"}),
        );
    };
    let _ = session_id;
    if ctx.frame_streams.lock().unwrap().len() >= MAX_FRAME_STREAMS {
        return (
            429,
            "Too Many Requests",
            json!({"Code": 429, "Message": "Too many active record frame streams"}),
        );
    }
    let body = req.json_body();
    let ch = req
        .param_i32(body.as_ref(), &["channel", "Channel", "uChannel"])
        .unwrap_or(1)
        .clamp(1, i32::from(ctx.cfg.channels.max(1)));
    let start_raw = req.param_str(body.as_ref(), &["startTime", "StartTime"]);
    let end_raw = req.param_str(body.as_ref(), &["endTime", "EndTime"]);
    let duration_secs =
        compute_frame_stream_duration_secs(start_raw.as_deref(), end_raw.as_deref());
    let listener = match bind_tcp_v4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)) {
        Ok(l) => l,
        Err(err) => {
            return (
                500,
                "Internal Server Error",
                json!({"Code": 500, "Message": err.to_string()}),
            );
        }
    };
    let tcp_port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let stream_id = format!("rfs-{:012x}", rand::random::<u64>() & 0xFFFF_FFFF_FFFF);
    let profile = ctx.router.profile_for(ch as u16, false);
    let codec_type: u8 = match profile.clip.video_codec {
        VideoCodec::H264 => 1,
        VideoCodec::H265 => 2,
    };

    {
        let mut streams = ctx.frame_streams.lock().unwrap();
        if streams.len() >= MAX_FRAME_STREAMS {
            return (
                429,
                "Too Many Requests",
                json!({"Code": 429, "Message": "Too many active record frame streams"}),
            );
        }
        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
        streams.insert(
            stream_id.clone(),
            RecordFrameStreamHandle {
                stop: Some(stop_tx),
                task: None,
            },
        );
        let sid_clone = stream_id.clone();
        let ctx_cleanup = Arc::clone(ctx);

        let task = tokio::spawn(async move {
            let accepted = tokio::select! {
                _ = &mut stop_rx => {
                    ctx_cleanup.frame_streams.lock().unwrap().remove(&sid_clone);
                    return;
                }
                res = timeout(Duration::from_secs(15), listener.accept()) => match res {
                    Ok(Ok((sock, _))) => sock,
                    _ => {
                        ctx_cleanup.frame_streams.lock().unwrap().remove(&sid_clone);
                        return;
                    }
                }
            };
            let mut sock = accepted;
            let _ = sock.set_nodelay(true);
            let ssrc: u32 = rand::random();
            let fps = profile.fps.max(1);
            let max_frames = (fps as usize)
                .saturating_mul(duration_secs)
                .clamp(25, 108_000);
            let mut ticker = interval(profile.frame_period());
            let mut ts: u32 = 0;

            for idx in 0..max_frames {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    _ = ticker.tick() => {
                        let (nalus, is_key) = profile.frame_nalus(idx);
                        let mut payload = Vec::new();
                        for nalu in nalus {
                            payload.extend_from_slice(&[0, 0, 0, 1]);
                            payload.extend_from_slice(&nalu);
                        }
                        let mut flags: u32 = 0x0000_0001; // MARKER
                        if is_key {
                            flags |= 0x0000_0002; // KEY_FRAME
                        }
                        let header = build_record_frame_header(96, idx as u16, ts, ssrc, payload.len() as u32, flags);
                        let write_res = timeout(IO_TIMEOUT, async {
                            sock.write_all(&header).await?;
                            sock.write_all(&payload).await
                        })
                        .await;
                        if !matches!(write_res, Ok(Ok(()))) {
                            break;
                        }
                        ctx_cleanup
                            .traffic
                            .record(1, (header.len() + payload.len()) as u64);
                        ts = ts.wrapping_add(profile.rtp_ticks_per_frame());
                    }
                }
            }
            // Send stream END packet (payloadType=127, flag=STREAM_END 0x4)
            let end_hdr =
                build_record_frame_header(127, max_frames as u16, ts, ssrc, 0, 0x0000_0004);
            let _ = timeout(IO_TIMEOUT, async {
                sock.write_all(&end_hdr).await?;
                sock.flush().await
            })
            .await;
            ctx_cleanup.frame_streams.lock().unwrap().remove(&sid_clone);
        });

        if let Some(entry) = streams.get_mut(&stream_id) {
            entry.task = Some(task);
        }
    }

    (
        200,
        "OK",
        json!({
            "Code": 0,
            "Message": "OK",
            "Data": {
                "streamId": stream_id,
                "channel": ch,
                "tcpPort": tcp_port,
                "mediaType": 1,
                "codecType": codec_type,
                "width": 1920,
                "height": 1080,
            }
        }),
    )
}

fn handle_record_frame_stream_stop(
    ctx: &ItcContext,
    peer_addr: SocketAddr,
    req: &ParsedRequest,
) -> (u16, &'static str, Value) {
    let Some(_) = req
        .query
        .get("session_id")
        .filter(|sid| ctx.touch_session(sid, peer_addr))
    else {
        return (
            401,
            "Unauthorized",
            json!({"Code": 401, "Message": "Invalid or expired session"}),
        );
    };
    let body = req.json_body();
    if let Some(sid) = req.param_str(body.as_ref(), &["streamId", "StreamId"])
        && let Some(mut handle) = ctx.frame_streams.lock().unwrap().remove(&sid)
    {
        handle.stop_now();
    }
    (200, "OK", json!({"Code": 0, "Message": "OK", "Data": {}}))
}

fn build_record_frame_header(
    payload_type: u8,
    seq: u16,
    timestamp: u32,
    ssrc: u32,
    payload_len: u32,
    flags: u32,
) -> [u8; 20] {
    // Matches C struct NET_RecordFrameRtpHeader_S (network byte order / big-endian, 20 bytes)
    let mut hdr = [0u8; 20];
    hdr[0] = 2; // byVersion
    hdr[1] = payload_type;
    hdr[2..4].copy_from_slice(&seq.to_be_bytes());
    hdr[4..8].copy_from_slice(&timestamp.to_be_bytes());
    hdr[8..12].copy_from_slice(&ssrc.to_be_bytes());
    hdr[12..16].copy_from_slice(&payload_len.to_be_bytes());
    hdr[16..20].copy_from_slice(&flags.to_be_bytes());
    hdr
}

fn dispatch_rpc(
    ctx: &ItcContext,
    peer_addr: SocketAddr,
    host: &str,
    req: &ParsedRequest,
) -> (u16, &'static str, Vec<(String, String)>, Value) {
    if req.path == "/TVAPI/V1.0/Basic/Login" {
        if !ctx.cfg.password.is_empty() {
            let authed = req
                .headers
                .get("authorization")
                .is_some_and(|h| ctx.verify_digest(h, &req.method, &req.path, &req.target));
            if !authed {
                let nonce = ctx.issue_nonce();
                let challenge = format!(
                    "Digest realm=\"{DIGEST_REALM}\", nonce=\"{nonce}\", qop=\"auth\", algorithm=MD5"
                );
                return (
                    401,
                    "Unauthorized",
                    vec![("WWW-Authenticate".into(), challenge)],
                    json!({"Code": 401, "Message": "Unauthorized"}),
                );
            }
        }
        let session_id = ctx.create_session(peer_addr);
        return (
            200,
            "OK",
            vec![],
            json!({
                "Code": 0,
                "Message": "OK",
                "Data": { "SessionId": session_id }
            }),
        );
    }

    let Some(session_id) = req.query.get("session_id") else {
        return (
            401,
            "Unauthorized",
            vec![],
            json!({"Code": 401, "Message": "Missing session_id"}),
        );
    };

    if req.path == "/TVAPI/V1.0/Basic/Logout" {
        ctx.remove_session(session_id);
        return (
            200,
            "OK",
            vec![],
            json!({"Code": 0, "Message": "OK", "Data": {}}),
        );
    }

    if !ctx.touch_session(session_id, peer_addr) {
        return (
            401,
            "Unauthorized",
            vec![],
            json!({"Code": 401, "Message": "Invalid or expired session"}),
        );
    }

    match req.path.as_str() {
        "/TVAPI/V1.0/Basic/KeepLive" => (
            200,
            "OK",
            vec![],
            json!({"Code": 0, "Message": "OK", "Data": {}}),
        ),
        "/TVAPI/V1.0/Device/GetInfo" => (
            200,
            "OK",
            vec![],
            json!({
                "Code": 0,
                "Message": "OK",
                "Data": {
                    "DevType": ctx.cfg.device_type_code(),
                    "DevModel": ctx.cfg.model,
                }
            }),
        ),
        "/TVAPI/V1.0/Device/GetDevConfig" => {
            let command: i32 = req
                .query
                .get("command")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let channel: i32 = req
                .query
                .get("channel")
                .or_else(|| req.query.get("ChnId"))
                .and_then(|v| v.parse().ok())
                .unwrap_or(-1);
            let ch_clamped = channel.max(1).min(i32::from(ctx.cfg.channels.max(1))) as u32;
            let data = match command {
                100 => json!({
                    "DevType": ctx.cfg.device_type_code(),
                    "DevModel": ctx.cfg.model,
                    "SerialNum": ctx.serial_number,
                    "FirmwareVersion": "VideoSim-1.0.0",
                    "WebVersion": "1.0.0",
                    "Manufacturer": "ITC",
                    "DeviceName": ctx.name,
                    "ChannelNum": ctx.cfg.channels,
                    "AlarmInPortNum": 1,
                    "AlarmOutPortNum": 1,
                    "HardDiskCount": 1,
                    "HardDiskStatus": 1,
                    "IPv4Address": host,
                    "MacAddress": ctx.mac_address,
                }),
                122 => {
                    let body = req.json_body();
                    let ch = u16::try_from(ch_clamped).unwrap_or(1);
                    let stream_index = req
                        .param_i32(body.as_ref(), &["StreamIndex", "streamIndex"])
                        .unwrap_or(0);
                    let url = ctx.channel_stream_url_for(host, ch);
                    json!({
                        "Channel": ch,
                        "StreamIndex": stream_index,
                        "RtspUrl": url,
                        "PreviewMainUrl": url,
                        "PreviewSubUrl": url,
                    })
                }
                123 => {
                    let body = req.json_body();
                    let ch = u16::try_from(ch_clamped).unwrap_or(1);
                    let url = ctx.channel_replay_url_for(host, ch, None);
                    let start_time = req
                        .param_str(body.as_ref(), &["StartTime", "startTime"])
                        .unwrap_or_default();
                    let end_time = req
                        .param_str(body.as_ref(), &["EndTime", "endTime"])
                        .unwrap_or_default();
                    json!({
                        "Channel": ch,
                        "StartTime": start_time,
                        "EndTime": end_time,
                        "Url": url,
                        "PreviewMainUrl": url,
                    })
                }
                124 => build_replay_record_list_data(ctx, req),
                300 | 301 => {
                    let channels: Vec<Value> =
                        if channel >= 1 && channel <= i32::from(ctx.cfg.channels) {
                            vec![ctx.build_channel_info_for(host, channel as u32, None)]
                        } else {
                            (1..=u32::from(ctx.cfg.channels))
                                .map(|ch| ctx.build_channel_info_for(host, ch, None))
                                .collect()
                        };
                    json!({
                        "ChannelCount": channels.len(),
                        "Channels": channels,
                        "HasMore": 0,
                        "Page": 1,
                    })
                }
                474 => {
                    let st = *ctx
                        .record_status
                        .lock()
                        .unwrap()
                        .get(&ch_clamped)
                        .unwrap_or(&1);
                    json!({
                        "Channel": if channel == 0 { 0 } else { ch_clamped },
                        "Status": st,
                    })
                }
                475 => {
                    let day_schedules: Vec<Value> = (1..=7)
                        .map(|day| {
                            json!({
                                "DayOfWeek": day,
                                "RecordTimeCount": 1,
                                "RecordTimes": [{
                                    "StartTime": "00:00:00",
                                    "EndTime": "23:59:59",
                                    "RecordType": 1,
                                }],
                            })
                        })
                        .collect();
                    json!({
                        "Channel": if channel == 0 { 0 } else { ch_clamped },
                        "IsEnable": 1,
                        "DayScheduleCount": 7,
                        "DaySchedules": day_schedules,
                    })
                }
                477 => json!({
                    "Channel": if channel == 0 { 0 } else { ch_clamped },
                    "LoopWrite": 1,
                    "PreTime": 5,
                    "DelayTime": 10,
                    "StreamType": 0,
                    "RecordAudio": 1,
                    "EnRedundancy": 0,
                    "SaveDays": RECORD_RETENTION_DAYS,
                    "ExtValid": 1,
                }),
                479 => {
                    let (find_echo, mut results) = build_record_find_results(ctx, req, None);
                    results.truncate(48);
                    json!({
                        "Find": find_echo,
                        "ResultCount": results.len(),
                        "Infos": results,
                    })
                }
                523 => json!({
                    "Status": 1,
                    "RecordMode": 1,
                    "Name": ctx.name,
                    "FileName": format!("{}-live.mp4", ctx.name),
                    "RecordTime": 3600,
                }),
                526 => {
                    let cur_page = req
                        .param_i32(None, &["CurPage", "curPage"])
                        .unwrap_or(1)
                        .max(1) as usize;
                    let page_size = req
                        .param_i32(None, &["PageSize", "pageSize"])
                        .unwrap_or(20)
                        .clamp(1, 256) as usize;
                    let (ty, tm, td, _) = today_ymd_and_sec();
                    let segments = generate_day_segments(ty, tm, td, None, None);
                    let total = segments.len();
                    let start_idx = (cur_page - 1).saturating_mul(page_size).min(total);
                    let end_idx = (start_idx + page_size).min(total);
                    let items: Vec<Value> = segments[start_idx..end_idx]
                        .iter()
                        .map(|&(s, e)| {
                            json!({
                                "FileName": format!("CH{:02}_{:04}{:02}{:02}_{}_{}.mp4", ch_clamped, ty, tm, td, format_hms_compact(s), format_hms_compact(e)),
                                "GroupId": 1,
                                "GroupName": "Default",
                                "StartTime": format!("{ty:04}-{tm:02}-{td:02} {}", format_hms_colon(s)),
                                "DurationTime": format_hms_colon(e - s),
                                "FileSize": ((e - s) as u64) * 128 * 1024,
                                "FileFormat": 1,
                                "Damaged": 0,
                            })
                        })
                        .collect();
                    json!({
                        "CurPage": cur_page,
                        "PageSize": page_size,
                        "CurPageSize": items.len(),
                        "Total": total,
                        "FileCount": items.len(),
                        "FileItems": items,
                    })
                }
                581 | 582 => json!({
                    "Channel": ch_clamped,
                    "LockStatus": if command == 581 { 1 } else { 0 },
                }),
                _ => json!({}),
            };
            (
                200,
                "OK",
                vec![],
                json!({"Code": 0, "Message": "OK", "Data": data}),
            )
        }
        "/TVAPI/V1.0/Device/SetDevConfig" => {
            let command: i32 = req
                .query
                .get("command")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let body = req.json_body();
            let data = match command {
                125 => handle_replay_control(ctx, host, session_id, req),
                473 | 522 => {
                    let ch = req
                        .param_i32(body.as_ref(), &["Channel", "ChnId", "channel"])
                        .unwrap_or(1)
                        .clamp(1, i32::from(ctx.cfg.channels.max(1)))
                        as u32;
                    let st = req
                        .param_i32(body.as_ref(), &["RecordStatus", "Status"])
                        .unwrap_or(1);
                    ctx.record_status.lock().unwrap().insert(ch, st);
                    json!({"Channel": ch, "RecordStatus": st, "Status": st})
                }
                581 | 582 => json!({
                    "LockStatus": if command == 581 { 1 } else { 0 }
                }),
                _ => json!({}),
            };
            (
                200,
                "OK",
                vec![],
                json!({"Code": 0, "Message": "OK", "Data": data}),
            )
        }
        "/TVAPI/V1.0/Replay/GetUrl" => {
            let body = req.json_body();
            let ch = req
                .param_i32(body.as_ref(), &["Channel", "channel", "ChnId"])
                .unwrap_or(1)
                .clamp(1, i32::from(ctx.cfg.channels.max(1))) as u16;
            let start_time = req
                .param_str(body.as_ref(), &["StartTime", "startTime"])
                .unwrap_or_default();
            let end_time = req
                .param_str(body.as_ref(), &["EndTime", "endTime"])
                .unwrap_or_default();
            let url = ctx.channel_replay_url_for(host, ch, None);
            (
                200,
                "OK",
                vec![],
                json!({
                    "Code": 0,
                    "Message": "OK",
                    "Data": {
                        "Channel": ch,
                        "StartTime": start_time,
                        "EndTime": end_time,
                        "Url": url,
                        "PreviewMainUrl": url,
                    }
                }),
            )
        }
        "/TVAPI/V1.0/Replay/GetRecordList" => {
            let data = build_replay_record_list_data(ctx, req);
            (
                200,
                "OK",
                vec![],
                json!({"Code": 0, "Message": "OK", "Data": data}),
            )
        }
        "/TVAPI/V1.0/Replay/Control" => {
            let data = handle_replay_control(ctx, host, session_id, req);
            (
                200,
                "OK",
                vec![],
                json!({"Code": 0, "Message": "OK", "Data": data}),
            )
        }
        "/TVAPI/V1.0/Record/QueryFiles" => {
            let body = req.json_body();
            let page_obj = body.as_ref().and_then(|b| b.get("Page"));
            let cur_page = req
                .param_i32(page_obj, &["CurPage", "curPage"])
                .unwrap_or(1)
                .max(1) as usize;
            let page_size = req
                .param_i32(page_obj, &["PageSize", "pageSize"])
                .unwrap_or(48)
                .clamp(1, 100) as usize;
            let (find_echo, all_results) = build_record_find_results(ctx, req, body.as_ref());
            let data_total = all_results.len();
            let page_total = data_total.div_ceil(page_size).max(1);
            let start = (cur_page - 1).saturating_mul(page_size).min(data_total);
            let end = (start + page_size).min(data_total);
            let page_items = all_results[start..end].to_vec();
            let has_more = end < data_total;
            (
                200,
                "OK",
                vec![],
                json!({
                    "Code": 0,
                    "Message": "OK",
                    "Data": {
                        "Find": find_echo,
                        "Page": {
                            "CurPage": cur_page,
                            "PageSize": page_size,
                            "DataTotal": data_total,
                            "PageTotal": page_total,
                            "HasMore": has_more,
                        },
                        "ResultCount": page_items.len(),
                        "Infos": page_items,
                    }
                }),
            )
        }
        "/TVAPI/V1.0/Device/Capability" | "/TVAPI/V1.0/DeviceControl" => (
            200,
            "OK",
            vec![],
            json!({"Code": 0, "Message": "OK", "Data": {}}),
        ),
        _ => (
            404,
            "Not Found",
            vec![],
            json!({"Code": 404, "Message": "Not Found"}),
        ),
    }
}

struct ListenerGuard {
    ctx: Arc<ItcContext>,
    peer_id: u64,
}

impl Drop for ListenerGuard {
    fn drop(&mut self) {
        self.ctx.alarm_listeners.fetch_sub(1, Ordering::Relaxed);
        self.ctx.alarm_peers.lock().unwrap().remove(&self.peer_id);
    }
}

async fn serve_alarm_stream(
    reader: &mut BufReader<OwnedReadHalf>,
    writer: &mut OwnedWriteHalf,
    peer_addr: SocketAddr,
    ctx: Arc<ItcContext>,
    session_id: String,
    shutdown: &mut broadcast::Receiver<()>,
) -> io::Result<()> {
    ctx.alarm_listeners.fetch_add(1, Ordering::Relaxed);
    let peer_id = ctx.register_alarm_peer(peer_addr, &session_id);
    let _guard = ListenerGuard {
        ctx: Arc::clone(&ctx),
        peer_id,
    };
    let mut rx = ctx.event_tx.subscribe();
    let mut logout_rx = ctx.logout_tx.subscribe();

    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: multipart/mixed; boundary={BOUNDARY}\r\nTransfer-Encoding: chunked\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\n"
    );
    timeout(IO_TIMEOUT, async {
        writer.write_all(header.as_bytes()).await?;
        write_chunk(writer, format!("--{BOUNDARY}\r\n").as_bytes()).await?;
        write_multipart_json(writer, r#"{"type":"heartbeat"}"#).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "alarm stream init write timeout"))??;

    let mut hb = interval(ALARM_HEARTBEAT);
    hb.tick().await; // consume immediate first tick
    let mut peer_buf = [0u8; 64];

    loop {
        tokio::select! {
            _ = shutdown.recv() => {
                let _ = timeout(IO_TIMEOUT, async {
                    writer.write_all(b"0\r\n\r\n").await?;
                    writer.flush().await
                })
                .await;
                return Ok(());
            }
            logged_out = logout_rx.recv() => {
                let should_close = match logged_out {
                    Ok(sid) => sid == session_id,
                    Err(broadcast::error::RecvError::Lagged(_)) => !ctx.is_session_active(&session_id),
                    Err(broadcast::error::RecvError::Closed) => true,
                };
                if should_close {
                    let _ = timeout(IO_TIMEOUT, async {
                        writer.write_all(b"0\r\n\r\n").await?;
                        writer.flush().await
                    })
                    .await;
                    return Ok(());
                }
            }
            read_res = reader.read(&mut peer_buf) => {
                match read_res {
                    Ok(0) | Err(_) => return Ok(()),
                    Ok(_) => {}
                }
            }
            _ = hb.tick() => {
                timeout(IO_TIMEOUT, async {
                    write_multipart_json(writer, r#"{"type":"heartbeat"}"#).await?;
                    writer.flush().await
                })
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "alarm heartbeat write timeout"))??;
            }
            msg = rx.recv() => {
                match msg {
                    Ok(json_body) => {
                        timeout(IO_TIMEOUT, async {
                            write_multipart_json(writer, &json_body).await?;
                            writer.flush().await
                        })
                        .await
                        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "alarm event write timeout"))??;
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                }
            }
        }
    }
}

async fn write_chunk<W: AsyncWriteExt + Unpin>(stream: &mut W, data: &[u8]) -> io::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    let header = format!("{:X}\r\n", data.len());
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(data).await?;
    stream.write_all(b"\r\n").await?;
    Ok(())
}

async fn write_multipart_json<W: AsyncWriteExt + Unpin>(
    stream: &mut W,
    json_body: &str,
) -> io::Result<()> {
    let part = format!(
        "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{}\r\n--{BOUNDARY}\r\n",
        json_body.len(),
        json_body
    );
    write_chunk(stream, part.as_bytes()).await
}

async fn write_json<W: AsyncWriteExt + Unpin>(
    stream: &mut W,
    status: u16,
    reason: &str,
    payload: &Value,
    extra_headers: &[(String, String)],
    close: bool,
) -> io::Result<()> {
    let body = serde_json::to_vec(payload).unwrap_or_else(|_| b"{}".to_vec());
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: {}\r\n",
        body.len(),
        if close { "close" } else { "keep-alive" }
    );
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    timeout(IO_TIMEOUT, async {
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(&body).await?;
        stream.flush().await
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "http response write timeout"))?
}

fn parse_digest_params(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut rest = raw.trim();
    while !rest.is_empty() {
        let Some((k, after_eq)) = rest.split_once('=') else {
            break;
        };
        let key = k.trim().trim_start_matches(',').trim().to_ascii_lowercase();
        let after_eq = after_eq.trim_start();
        let (val, next) = if let Some(stripped) = after_eq.strip_prefix('"') {
            if let Some(end) = stripped.find('"') {
                (
                    &stripped[..end],
                    stripped[end + 1..].trim_start_matches([',', ' ']),
                )
            } else {
                (stripped, "")
            }
        } else if let Some(comma) = after_eq.find(',') {
            (after_eq[..comma].trim(), after_eq[comma + 1..].trim_start())
        } else {
            (after_eq.trim(), "")
        };
        map.insert(key, val.to_owned());
        rest = next;
    }
    map
}

fn md5_hex(input: &str) -> String {
    format!("{:x}", Md5::digest(input.as_bytes()))
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use sim_sdk::DeviceSpec;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    async fn http_json_call(port: u16, method: &str, path: &str, body: Option<&Value>) -> Value {
        let mut sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let payload = body
            .map(|b| serde_json::to_string(b).unwrap())
            .unwrap_or_default();
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        sock.write_all(req.as_bytes()).await.unwrap();
        let mut raw = String::new();
        sock.read_to_string(&mut raw).await.unwrap();
        serde_json::from_str(raw.split_once("\r\n\r\n").unwrap().1).unwrap()
    }

    async fn digest_login(port: u16, username: &str, password: &str) -> String {
        let mut sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        sock.write_all(
            b"POST /TVAPI/V1.0/Basic/Login HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\n\r\n",
        )
        .await
        .unwrap();
        let mut reader = BufReader::new(&mut sock);
        let mut status_line = String::new();
        reader.read_line(&mut status_line).await.unwrap();
        assert!(status_line.contains("401"));
        let mut auth_hdr = String::new();
        let mut content_len = 0usize;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                if k.eq_ignore_ascii_case("www-authenticate") {
                    auth_hdr = v.trim().to_owned();
                } else if k.eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
        }
        let mut discard = vec![0u8; content_len];
        reader.read_exact(&mut discard).await.unwrap();

        let params = parse_digest_params(auth_hdr.strip_prefix("Digest ").unwrap());
        let nonce = &params["nonce"];
        let uri = "/TVAPI/V1.0/Basic/Login";
        let ha1 = md5_hex(&format!("{username}:ItcNetTV:{password}"));
        let ha2 = md5_hex(&format!("POST:{uri}"));
        let cnonce = "abc123";
        let nc = "00000001";
        let resp_hash = md5_hex(&format!("{ha1}:{nonce}:{nc}:{cnonce}:auth:{ha2}"));
        let auth_val = format!(
            "Digest username=\"{username}\", realm=\"ItcNetTV\", nonce=\"{nonce}\", uri=\"{uri}\", algorithm=MD5, qop=auth, nc={nc}, cnonce=\"{cnonce}\", response=\"{resp_hash}\""
        );
        let req2 = format!(
            "POST {uri} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth_val}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let mut sock2 = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        sock2.write_all(req2.as_bytes()).await.unwrap();
        let mut raw = String::new();
        sock2.read_to_string(&mut raw).await.unwrap();
        let body_json: Value = serde_json::from_str(raw.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(body_json["Code"], 0);
        body_json["Data"]["SessionId"].as_str().unwrap().to_owned()
    }

    #[tokio::test]
    async fn itc_channel_status_is_shared_by_actions_and_sdk_queries() {
        let driver = ItcNetTvDriver {
            media: Arc::new(MediaLibrary::in_memory()),
            platform: Arc::new(RwLock::new(PlatformSettings::default())),
            traffic: Arc::new(TrafficMeter::default()),
        };
        let inst = driver
            .start(DeviceSpec {
                id: "itc-channel-test".into(),
                name: "SimITC".into(),
                driver: "itc_nettv".into(),
                config: json!({ "device_type": "nvr", "channels": 2 }),
            })
            .await
            .unwrap();
        let snap = inst.snapshot().await;
        assert_eq!(snap.details["channel_online"], json!([true, true]));
        let port = snap.details["sdk_port"].as_u64().unwrap() as u16;
        let session_id = digest_login(port, "admin", "admin").await;
        let query = format!("/TVAPI/V1.0/Device/GetDevConfig?command=300&session_id={session_id}");

        let event = inst
            .action(
                "toggle_channel_status",
                json!({ "channel": 2, "online": false }),
            )
            .await
            .unwrap();
        assert_eq!(event["command_hex"], "0x7001");
        assert_eq!(
            inst.snapshot().await.details["channel_online"],
            json!([true, false])
        );
        let channels = http_json_call(port, "GET", &query, None).await;
        assert_eq!(channels["Data"]["Channels"][0]["Online"], 1);
        assert_eq!(channels["Data"]["Channels"][1]["Online"], 0);
        assert!(
            inst.action(
                "toggle_channel_status",
                json!({ "channel": 3, "online": false })
            )
            .await
            .is_err()
        );

        inst.action(
            "trigger_event",
            json!({ "event_type": "channel_status", "channel": 2, "online": true }),
        )
        .await
        .unwrap();
        assert_eq!(
            inst.snapshot().await.details["channel_online"],
            json!([true, true])
        );
        let channels = http_json_call(port, "GET", &query, None).await;
        assert_eq!(channels["Data"]["Channels"][1]["Online"], 1);
        inst.stop().await.unwrap();
    }

    #[tokio::test]
    async fn itc_nettv_digest_login_and_realtime_alarm_push() {
        let driver = ItcNetTvDriver {
            media: Arc::new(MediaLibrary::in_memory()),
            platform: Arc::new(RwLock::new(PlatformSettings::default())),
            traffic: Arc::new(TrafficMeter::default()),
        };
        let inst = driver
            .start(DeviceSpec {
                id: "itc-test-1".into(),
                name: "SimITC".into(),
                driver: "itc_nettv".into(),
                config: json!({
                    "port": 0,
                    "rtsp_port": 0,
                    "device_type": "nvr",
                    "username": "admin",
                    "password": "secret",
                    "channels": 4,
                    "model": "ITC-NVR-SIM"
                }),
            })
            .await
            .unwrap();

        let snap = inst.snapshot().await;
        let port = snap.details["sdk_port"].as_u64().unwrap() as u16;
        assert_eq!(snap.status, "running");
        assert_eq!(snap.details["device_type"], "NVR");

        let session_id = digest_login(port, "admin", "secret").await;

        // Connect AlarmListen and verify manually triggered event + real JPEG snapshots are delivered
        let alarm_sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (alarm_r, mut alarm_w) = alarm_sock.into_split();
        let listen_req = format!(
            "GET /TVAPI/V1.0/Event/AlarmListen?session_id={session_id} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
        );
        alarm_w.write_all(listen_req.as_bytes()).await.unwrap();
        let mut alarm_reader = BufReader::new(alarm_r);
        let mut resp_head = String::new();
        loop {
            let mut line = String::new();
            timeout(Duration::from_secs(2), alarm_reader.read_line(&mut line))
                .await
                .unwrap()
                .unwrap();
            resp_head.push_str(&line);
            if line == "\r\n" || line.is_empty() {
                break;
            }
        }
        assert!(resp_head.contains("multipart/mixed; boundary=boundary"));

        let res = inst
            .action(
                "trigger_event",
                json!({ "event_type": "smoke_fire", "channel": 2, "include_image": true }),
            )
            .await
            .unwrap();
        assert_eq!(res["command_hex"], "0x3026");
        assert_eq!(res["delivered_listeners"], 1);
        assert_eq!(res["has_image"], true);

        let frame = read_alarm_listen_json(&mut alarm_reader).await;
        assert_eq!(frame["Event"], "SmokeFire");
        assert_eq!(frame["AlarmInfo"]["Channel"], 2);
        let pano_b64 = frame["AlarmInfo"]["PanoramaImgBase64"].as_str().unwrap();
        let pano_bytes = crate::itc_events::base64_decode(pano_b64).unwrap();
        assert_eq!(
            frame["AlarmInfo"]["PanoramaImgLen"].as_u64().unwrap() as usize,
            pano_bytes.len()
        );
        assert!(event_images::jpeg_dimensions(&pano_bytes).is_some());
        let crop_b64 = frame["AlarmInfo"]["ImgDataBase64"].as_str().unwrap();
        let crop_bytes = crate::itc_events::base64_decode(crop_b64).unwrap();
        assert_eq!(
            frame["AlarmInfo"]["ImgLen"].as_u64().unwrap() as usize,
            crop_bytes.len()
        );
        assert!(event_images::jpeg_dimensions(&crop_bytes).is_some());
        assert_ne!(pano_bytes, crop_bytes);

        // Verify Replay/GetRecordList, Record/QueryFiles, Replay/Control, and Download
        let rec_list = http_json_call(
            port,
            "POST",
            &format!("/TVAPI/V1.0/Replay/GetRecordList?session_id={session_id}"),
            Some(&json!({ "Channel": 2 })),
        )
        .await;
        assert_eq!(rec_list["Code"], 0);
        assert!(rec_list["Data"]["VideoCount"].as_u64().unwrap() >= 1);

        let query_res = http_json_call(
            port,
            "POST",
            &format!("/TVAPI/V1.0/Record/QueryFiles?session_id={session_id}"),
            Some(&json!({ "Find": { "ChnId": 2 }, "Page": { "CurPage": 1, "PageSize": 10 } })),
        )
        .await;
        assert_eq!(query_res["Code"], 0);
        assert!(query_res["Data"]["ResultCount"].as_u64().unwrap() >= 1);
        assert!(query_res["Data"]["Page"]["DataTotal"].as_u64().unwrap() >= 1);

        let ctrl_res = http_json_call(
            port,
            "POST",
            &format!("/TVAPI/V1.0/Replay/Control?session_id={session_id}"),
            Some(&json!({ "Channel": 2, "CtrlType": 1 })),
        )
        .await;
        assert_eq!(ctrl_res["Code"], 0);
        let replay_url = ctrl_res["Data"]["Url"].as_str().unwrap().to_owned();
        assert!(replay_url.contains("/replay/ch2"));
        assert!(!ctrl_res["Data"]["SessionId"].as_str().unwrap().is_empty());

        // Verify RTSP playback works end-to-end on the EXACT replay_url (with ?session=...)
        {
            let rtsp_port = snap.details["rtsp_port"].as_u64().unwrap() as u16;
            let mut rtsp =
                BufReader::new(TcpStream::connect(("127.0.0.1", rtsp_port)).await.unwrap());
            let describe = format!(
                "DESCRIBE {replay_url} RTSP/1.0\r\nCSeq: 1\r\nAccept: application/sdp\r\n\r\n"
            );
            rtsp.get_mut().write_all(describe.as_bytes()).await.unwrap();
            let mut head = String::new();
            loop {
                let mut line = String::new();
                rtsp.read_line(&mut line).await.unwrap();
                head.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            assert!(head.starts_with("RTSP/1.0 200 OK"), "{head}");
            let content_base = head
                .lines()
                .find_map(|l| l.strip_prefix("Content-Base: "))
                .unwrap()
                .trim()
                .to_owned();
            assert!(
                !content_base.contains('?'),
                "Content-Base must strip query: {content_base}"
            );
            let cl: usize = head
                .lines()
                .find_map(|l| l.strip_prefix("Content-Length: "))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let mut sdp = vec![0u8; cl];
            rtsp.read_exact(&mut sdp).await.unwrap();
            assert!(String::from_utf8_lossy(&sdp).contains("a=control:trackID=0"));

            let setup_url = format!("{content_base}trackID=0");
            let setup = format!(
                "SETUP {setup_url} RTSP/1.0\r\nCSeq: 2\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n\r\n"
            );
            rtsp.get_mut().write_all(setup.as_bytes()).await.unwrap();
            let mut setup_head = String::new();
            loop {
                let mut line = String::new();
                rtsp.read_line(&mut line).await.unwrap();
                setup_head.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            assert!(setup_head.starts_with("RTSP/1.0 200 OK"), "{setup_head}");
            let rtsp_sess = setup_head
                .lines()
                .find_map(|l| l.strip_prefix("Session: "))
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .trim()
                .to_owned();

            let play = format!(
                "PLAY {replay_url} RTSP/1.0\r\nCSeq: 3\r\nSession: {rtsp_sess}\r\nScale: 2.0\r\n\r\n"
            );
            rtsp.get_mut().write_all(play.as_bytes()).await.unwrap();
            let mut play_head = String::new();
            loop {
                let mut line = String::new();
                rtsp.read_line(&mut line).await.unwrap();
                play_head.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            assert!(play_head.starts_with("RTSP/1.0 200 OK"), "{play_head}");
            let mut prefix = [0u8; 4];
            timeout(Duration::from_secs(2), rtsp.read_exact(&mut prefix))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(prefix[0], b'$');

            let pause =
                format!("PAUSE {replay_url} RTSP/1.0\r\nCSeq: 4\r\nSession: {rtsp_sess}\r\n\r\n");
            rtsp.get_mut().write_all(pause.as_bytes()).await.unwrap();
            let teardown = format!(
                "TEARDOWN {replay_url} RTSP/1.0\r\nCSeq: 5\r\nSession: {rtsp_sess}\r\n\r\n"
            );
            rtsp.get_mut().write_all(teardown.as_bytes()).await.unwrap();
        }

        // Verify RecordFrameStream sends network byte order (big-endian) 20-byte headers
        {
            let rfs = http_json_call(
                port,
                "POST",
                &format!("/TVAPI/V1.0/RecordFrameStream/Start?session_id={session_id}"),
                Some(&json!({"channel": 2, "startTime": "2026-12-17 00:00:00", "endTime": "2026-12-17 00:01:00"})),
            )
            .await;
            assert_eq!(rfs["Code"], 0);
            let tcp_port = rfs["Data"]["tcpPort"].as_u64().unwrap() as u16;
            let stream_id = rfs["Data"]["streamId"].as_str().unwrap().to_owned();
            let mut fstream = TcpStream::connect(("127.0.0.1", tcp_port)).await.unwrap();
            let mut hdr = [0u8; 20];
            timeout(Duration::from_secs(2), fstream.read_exact(&mut hdr))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(hdr[0], 2);
            assert_eq!(hdr[1], 96);
            let payload_len = u32::from_be_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]);
            assert!(
                payload_len > 0 && payload_len < 1_000_000,
                "unexpected big-endian len: {payload_len}"
            );
            let mut frame_data = vec![0u8; payload_len as usize];
            fstream.read_exact(&mut frame_data).await.unwrap();
            assert_eq!(&frame_data[..4], &[0, 0, 0, 1]);
            let _ = http_json_call(
                port,
                "POST",
                &format!("/TVAPI/V1.0/RecordFrameStream/Stop?session_id={session_id}"),
                Some(&json!({"streamId": stream_id})),
            )
            .await;
        }

        // Verify GetDevConfig(122) returns RtspUrl
        let rtsp_cfg = http_json_call(
            port,
            "GET",
            &format!(
                "/TVAPI/V1.0/Device/GetDevConfig?channel=2&command=122&session_id={session_id}"
            ),
            None,
        )
        .await;
        assert_eq!(rtsp_cfg["Code"], 0);
        assert!(
            rtsp_cfg["Data"]["RtspUrl"]
                .as_str()
                .unwrap()
                .contains("/live/ch2")
        );

        // Verify download endpoint returns real video bytes
        let mut dl_sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        dl_sock
            .write_all(b"GET /download/sdk-replay/2026-12-17?id=2&startTime=0&endTime=10&taskId=t1 HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut dl_raw = Vec::new();
        dl_sock.read_to_end(&mut dl_raw).await.unwrap();
        let split_pos = dl_raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let dl_head = String::from_utf8_lossy(&dl_raw[..split_pos]);
        assert!(dl_head.contains("200 OK"));
        assert!(dl_head.contains("X-Total-Estimate-Bytes"));
        assert!(dl_raw.len() - split_pos - 4 > 1000);

        // Verify auto-event simulator starts and stops cleanly
        let auto_st = inst
            .action(
                "start_auto_events",
                json!({ "scenario": "campus", "interval_ms": 500, "max_count": 2 }),
            )
            .await
            .unwrap();
        assert_eq!(auto_st["enabled"], true);
        sleep(Duration::from_millis(650)).await;
        let stop_st = inst.action("stop_auto_events", json!({})).await.unwrap();
        assert_eq!(stop_st["enabled"], false);
        assert!(stop_st["sent_count"].as_u64().unwrap() >= 1);

        inst.stop().await.unwrap();
    }

    #[test]
    fn itc_config_port_collision_param_f64_duration_and_image_override_validation() {
        // #51 port == rtsp_port rejected when non-zero
        assert!(Config::parse(&json!({ "port": 8090, "rtsp_port": 8090 })).is_err());
        assert!(Config::parse(&json!({ "port": 0, "rtsp_port": 0 })).is_ok());

        // #51 param_f64 rejects NaN / Infinity
        let req = ParsedRequest {
            method: "POST".into(),
            target: "/test?speed=NaN&other=inf".into(),
            path: "/test".into(),
            query: HashMap::from([
                ("speed".into(), "NaN".into()),
                ("other".into(), "inf".into()),
                ("ok".into(), "2.5".into()),
            ]),
            headers: HashMap::new(),
            body: Vec::new(),
        };
        assert_eq!(req.param_f64(None, &["speed"]), None);
        assert_eq!(req.param_f64(None, &["other"]), None);
        assert_eq!(req.param_f64(None, &["ok"]), Some(2.5));

        // #50 cross-midnight duration calculation
        assert_eq!(
            compute_frame_stream_duration_secs(
                Some("2026-12-17 23:50:00"),
                Some("2026-12-18 00:10:00")
            ),
            1200
        );
        assert_eq!(
            compute_frame_stream_duration_secs(Some("23:50:00"), Some("00:10:00")),
            1200
        );
        assert_eq!(
            compute_frame_stream_duration_secs(
                Some("2026-12-17 10:00:00"),
                Some("2026-12-17 10:05:00")
            ),
            300
        );

        // #51 apply_alarm_overrides ignores empty string and enforces 4 MiB limit
        let mut alarm = json!({
            "PanoramaImgBase64": "AAAA",
            "PanoramaImgLen": 3,
        });
        let mut empty_override = serde_json::Map::new();
        empty_override.insert("PanoramaImgBase64".into(), json!(""));
        apply_alarm_overrides(&mut alarm, &empty_override, 12345).unwrap();
        assert_eq!(alarm["PanoramaImgBase64"], "AAAA");

        let oversized_b64 = "A".repeat(((MAX_UPLOAD_IMAGE_BYTES + 16) / 3 + 1) * 4);
        let mut big_override = serde_json::Map::new();
        big_override.insert("PanoramaImgBase64".into(), json!(oversized_b64));
        assert!(apply_alarm_overrides(&mut alarm, &big_override, 12345).is_err());
    }

    #[tokio::test]
    async fn itc_read_request_pipelining_header_limit_and_truncated_body() {
        // Pipelined Keep-Alive requests on a single BufReader do not drop the second request
        let wire = b"GET /a HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 2\r\n\r\nhiGET /b HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 3\r\n\r\nbye";
        let mut reader = BufReader::new(&wire[..]);
        let r1 = read_request(&mut reader).await.unwrap().unwrap();
        assert_eq!(r1.path, "/a");
        assert_eq!(r1.body, b"hi");
        let r2 = read_request(&mut reader).await.unwrap().unwrap();
        assert_eq!(r2.path, "/b");
        assert_eq!(r2.body, b"bye");

        // Oversized header line without newline is rejected cleanly
        let huge = vec![b'X'; MAX_HTTP_HEADER + 512];
        let mut huge_reader = BufReader::new(&huge[..]);
        assert!(read_request(&mut huge_reader).await.unwrap().is_none());

        // Truncated body returns None instead of zero-filled buffer
        let truncated = b"POST /x HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 50\r\n\r\nshort";
        let mut trunc_reader = BufReader::new(&truncated[..]);
        assert!(read_request(&mut trunc_reader).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn itc_digest_strict_checks_replay_cleanup_total_count_and_auto_event_generation() {
        let driver = ItcNetTvDriver {
            media: Arc::new(MediaLibrary::in_memory()),
            platform: Arc::new(RwLock::new(PlatformSettings::default())),
            traffic: Arc::new(TrafficMeter::default()),
        };
        let inst = driver
            .start(DeviceSpec {
                id: "itc-reg-test".into(),
                name: "SimReg".into(),
                driver: "itc_nettv".into(),
                config: json!({
                    "port": 0,
                    "rtsp_port": 0,
                    "username": "admin",
                    "password": "secret",
                    "channels": 2
                }),
            })
            .await
            .unwrap();
        let snap = inst.snapshot().await;
        let port = snap.details["sdk_port"].as_u64().unwrap() as u16;

        // #51 Digest URI mismatch and bad qop rejected
        let mut sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        sock.write_all(
            b"POST /TVAPI/V1.0/Basic/Login HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
        let mut raw = String::new();
        sock.read_to_string(&mut raw).await.unwrap();
        let www_auth = raw
            .lines()
            .find_map(|l| l.strip_prefix("WWW-Authenticate: "))
            .unwrap();
        let params = parse_digest_params(www_auth.strip_prefix("Digest ").unwrap());
        let nonce = &params["nonce"];
        let ha1 = md5_hex("admin:ItcNetTV:secret");

        // Mismatched URI
        let bad_uri = "/TVAPI/V1.0/Other";
        let ha2_bad = md5_hex(&format!("POST:{bad_uri}"));
        let resp_bad_uri = md5_hex(&format!("{ha1}:{nonce}:00000001:cn1:auth:{ha2_bad}"));
        let auth_bad_uri = format!(
            "Digest username=\"admin\", realm=\"ItcNetTV\", nonce=\"{nonce}\", uri=\"{bad_uri}\", qop=auth, nc=00000001, cnonce=\"cn1\", response=\"{resp_bad_uri}\""
        );
        let mut s_bad = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s_bad
            .write_all(
                format!(
                    "POST /TVAPI/V1.0/Basic/Login HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth_bad_uri}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut raw_bad = String::new();
        s_bad.read_to_string(&mut raw_bad).await.unwrap();
        assert!(raw_bad.starts_with("HTTP/1.1 401"));

        // Invalid qop=auth-int
        let good_uri = "/TVAPI/V1.0/Basic/Login";
        let ha2_good = md5_hex(&format!("POST:{good_uri}"));
        let resp_bad_qop = md5_hex(&format!("{ha1}:{nonce}:00000001:cn1:auth-int:{ha2_good}"));
        let auth_bad_qop = format!(
            "Digest username=\"admin\", realm=\"ItcNetTV\", nonce=\"{nonce}\", uri=\"{good_uri}\", qop=auth-int, nc=00000001, cnonce=\"cn1\", response=\"{resp_bad_qop}\""
        );
        let mut s_qop = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s_qop
            .write_all(
                format!(
                    "POST /TVAPI/V1.0/Basic/Login HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: {auth_bad_qop}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut raw_qop = String::new();
        s_qop.read_to_string(&mut raw_qop).await.unwrap();
        assert!(raw_qop.starts_with("HTTP/1.1 401"));

        // #48 Pipelined Keep-Alive requests on live HTTP server + #51 replay cleanup on logout
        let session_id = digest_login(port, "admin", "secret").await;
        let mut ka_sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req1 = format!(
            "GET /TVAPI/V1.0/Basic/KeepLive?session_id={session_id} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\n\r\n"
        );
        let req2 = format!(
            "GET /TVAPI/V1.0/Device/GetInfo?session_id={session_id} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let mut both = Vec::new();
        both.extend_from_slice(req1.as_bytes());
        both.extend_from_slice(req2.as_bytes());
        ka_sock.write_all(&both).await.unwrap();
        let mut ka_resp = String::new();
        timeout(Duration::from_secs(2), ka_sock.read_to_string(&mut ka_resp))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ka_resp.matches("HTTP/1.1 200 OK").count(), 2);

        // Start a replay session, verify count == 1, then logout and verify count == 0
        let _ = http_json_call(
            port,
            "POST",
            &format!("/TVAPI/V1.0/Replay/Control?session_id={session_id}"),
            Some(&json!({ "Channel": 1, "CtrlType": 1, "Speed": "NaN" })),
        )
        .await;
        assert_eq!(inst.snapshot().await.details["replay_sessions"], 1);
        let _ = http_json_call(
            port,
            "POST",
            &format!("/TVAPI/V1.0/Basic/Logout?session_id={session_id}"),
            None,
        )
        .await;
        assert_eq!(inst.snapshot().await.details["replay_sessions"], 0);

        // #50 Download with extreme i32::MAX startTime does not overflow
        let mut dl_sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        dl_sock
            .write_all(
                format!(
                    "GET /download/sdk-replay/2026-12-17?id=2&startTime={}&endTime={} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
                    i32::MAX,
                    i32::MIN
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut dl_raw = Vec::new();
        dl_sock.read_to_end(&mut dl_raw).await.unwrap();
        assert!(String::from_utf8_lossy(&dl_raw).starts_with("HTTP/1.1 200 OK"));

        // #51 TotalCount u32::MAX + 1 does not overflow
        let ev = inst
            .action(
                "trigger_event",
                json!({
                    "event_type": "people_flow",
                    "enter_count": u32::MAX,
                    "leave_count": 1,
                    "include_image": false
                }),
            )
            .await
            .unwrap();
        assert_eq!(
            ev["payload_preview"]["AlarmInfo"]["TotalCount"],
            u64::from(u32::MAX) + 1
        );

        // #49 Rapid auto_events restart preserves enabled=true
        inst.action(
            "start_auto_events",
            json!({ "scenario": "security", "interval_ms": 500, "max_count": 1 }),
        )
        .await
        .unwrap();
        inst.action(
            "start_auto_events",
            json!({ "scenario": "campus", "interval_ms": 5000, "max_count": 100 }),
        )
        .await
        .unwrap();
        sleep(Duration::from_millis(100)).await;
        assert_eq!(inst.snapshot().await.details["auto_event"]["enabled"], true);
        inst.action("stop_auto_events", json!({})).await.unwrap();

        inst.stop().await.unwrap();
    }

    async fn read_alarm_listen_json(reader: &mut BufReader<OwnedReadHalf>) -> Value {
        let mut stream_buf = Vec::new();
        let boundary_bytes = format!("--{BOUNDARY}").into_bytes();
        loop {
            let mut size_line = String::new();
            timeout(Duration::from_secs(3), reader.read_line(&mut size_line))
                .await
                .unwrap()
                .unwrap();
            let trimmed = size_line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let chunk_len = usize::from_str_radix(trimmed.split(';').next().unwrap_or(""), 16)
                .expect("valid HTTP chunk hex length");
            let mut chunk = vec![0u8; chunk_len];
            timeout(Duration::from_secs(3), reader.read_exact(&mut chunk))
                .await
                .unwrap()
                .unwrap();
            let mut crlf = [0u8; 2];
            timeout(Duration::from_secs(3), reader.read_exact(&mut crlf))
                .await
                .unwrap()
                .unwrap();
            stream_buf.extend_from_slice(&chunk);

            // Check if a complete multipart JSON part has arrived (delimited by the next `--boundary`).
            while let Some(hdr_end) = stream_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let body_start = hdr_end + 4;
                if let Some(rel_next) = stream_buf[body_start..]
                    .windows(boundary_bytes.len())
                    .position(|w| w == boundary_bytes.as_slice())
                {
                    let body_slice = &stream_buf[body_start..body_start + rel_next];
                    let body_str = std::str::from_utf8(body_slice).unwrap().trim();
                    let parsed = serde_json::from_str::<Value>(body_str).ok();
                    stream_buf.drain(..body_start + rel_next);
                    if let Some(val) = parsed
                        && val.get("Command").is_some()
                    {
                        return val;
                    }
                } else {
                    break;
                }
            }
        }
    }

    #[tokio::test]
    async fn itc_event_real_photos_roles_overrides_and_limits() {
        let driver = ItcNetTvDriver {
            media: Arc::new(MediaLibrary::in_memory()),
            platform: Arc::new(RwLock::new(PlatformSettings::default())),
            traffic: Arc::new(TrafficMeter::default()),
        };
        let inst = driver
            .start(DeviceSpec {
                id: "itc-photos-test".into(),
                name: "SimITCPhotos".into(),
                driver: "itc_nettv".into(),
                config: json!({
                    "port": 0,
                    "rtsp_port": 0,
                    "username": "admin",
                    "password": "secret",
                    "channels": 2
                }),
            })
            .await
            .unwrap();
        let port = inst.snapshot().await.details["sdk_port"].as_u64().unwrap() as u16;
        let session_id = digest_login(port, "admin", "secret").await;
        let alarm_sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (alarm_r, mut alarm_w) = alarm_sock.into_split();
        alarm_w
            .write_all(
                format!(
                    "GET /TVAPI/V1.0/Event/AlarmListen?session_id={session_id} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut reader = BufReader::new(alarm_r);
        loop {
            let mut line = String::new();
            timeout(Duration::from_secs(2), reader.read_line(&mut line))
                .await
                .unwrap()
                .unwrap();
            if line == "\r\n" || line.is_empty() {
                break;
            }
        }

        // 1. face_compare: distinct real panorama, cap face, and lib face.
        let rec = inst
            .action("trigger_event", json!({ "event_type": "face_compare" }))
            .await
            .unwrap();
        assert_eq!(rec["has_image"], true);
        let fc = read_alarm_listen_json(&mut reader).await;
        let fc_pano = crate::itc_events::base64_decode(
            fc["AlarmInfo"]["PanoramaImgBase64"].as_str().unwrap(),
        )
        .unwrap();
        let fc_cap =
            crate::itc_events::base64_decode(fc["AlarmInfo"]["CapFaceImgBase64"].as_str().unwrap())
                .unwrap();
        let fc_lib =
            crate::itc_events::base64_decode(fc["AlarmInfo"]["LibFaceImgBase64"].as_str().unwrap())
                .unwrap();
        assert!(event_images::jpeg_dimensions(&fc_pano).is_some());
        assert!(event_images::jpeg_dimensions(&fc_cap).is_some());
        assert!(event_images::jpeg_dimensions(&fc_lib).is_some());
        assert_ne!(fc_pano, fc_cap);
        assert_ne!(fc_cap, fc_lib);

        // Dedicated upload overrides cap_face while target_image_base64 overrides lib_face.
        let tiny_jpeg_a = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/wAALCAABAAEBAREA/8QAFAABAAAAAAAAAAAAAAAAAAAACf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8AVN//2Q==";
        let custom_b = event_images::onvif_snapshot_jpeg();
        let custom_b_b64 = crate::itc_events::base64_encode(custom_b);
        inst.action(
            "trigger_event",
            json!({
                "event_type": "face_compare",
                "target_image_base64": custom_b_b64,
                "cap_face_image_base64": tiny_jpeg_a
            }),
        )
        .await
        .unwrap();
        let fc_custom = read_alarm_listen_json(&mut reader).await;
        assert_eq!(fc_custom["AlarmInfo"]["CapFaceImgBase64"], tiny_jpeg_a);
        assert_eq!(fc_custom["AlarmInfo"]["LibFaceImgBase64"], custom_b_b64);

        // 2. plate_recognition: Chinese label and hex command map to identical real scene.
        inst.action("trigger_event", json!({ "event_type": "车牌识别" }))
            .await
            .unwrap();
        let plate_zh = read_alarm_listen_json(&mut reader).await;
        inst.action("trigger_event", json!({ "event_type": "0x4001" }))
            .await
            .unwrap();
        let plate_hex = read_alarm_listen_json(&mut reader).await;
        assert_eq!(
            plate_zh["AlarmInfo"]["PanoramaImgBase64"],
            plate_hex["AlarmInfo"]["PanoramaImgBase64"]
        );
        assert_eq!(
            plate_zh["AlarmInfo"]["PlateImgBase64"],
            plate_hex["AlarmInfo"]["PlateImgBase64"]
        );
        assert_ne!(
            plate_zh["AlarmInfo"]["PanoramaImgBase64"],
            plate_zh["AlarmInfo"]["PlateImgBase64"]
        );

        // 3. capture_face: PanoramaWidth/Height match real JPEG & Crops override inherits crop photo.
        inst.action(
            "trigger_event",
            json!({
                "event_type": "capture_face",
                "fields": {
                    "Crops": [{ "CropX": 10, "CropY": 10, "CropWidth": 80, "CropHeight": 80, "TargetType": 2, "Confidence": 0.9, "TrackID": 7 }]
                }
            }),
        )
        .await
        .unwrap();
        let cf = read_alarm_listen_json(&mut reader).await;
        let cf_pano = crate::itc_events::base64_decode(
            cf["AlarmInfo"]["PanoramaImgBase64"].as_str().unwrap(),
        )
        .unwrap();
        let (pw, ph) = event_images::jpeg_dimensions(&cf_pano).unwrap();
        assert_eq!(cf["AlarmInfo"]["PanoramaWidth"], pw);
        assert_eq!(cf["AlarmInfo"]["PanoramaHeight"], ph);
        assert_eq!(cf["AlarmInfo"]["CropCount"], 1);
        let cf_crop_b64 = cf["AlarmInfo"]["Crops"][0]["ImgBase64"].as_str().unwrap();
        assert!(
            event_images::jpeg_dimensions(&crate::itc_events::base64_decode(cf_crop_b64).unwrap())
                .is_some()
        );

        // 4. Unknown custom command attaches no unrelated built-in photo, only explicit upload.
        let unk = inst
            .action("trigger_event", json!({ "event_type": "0x30FF" }))
            .await
            .unwrap();
        assert_eq!(unk["has_image"], false);
        let unk_frame = read_alarm_listen_json(&mut reader).await;
        assert!(unk_frame["AlarmInfo"].get("PanoramaImgBase64").is_none());

        let unk_up = inst
            .action(
                "trigger_event",
                json!({ "event_type": "0x30FF", "panorama_image_base64": tiny_jpeg_a }),
            )
            .await
            .unwrap();
        assert_eq!(unk_up["has_image"], true);
        let unk_up_frame = read_alarm_listen_json(&mut reader).await;
        assert_eq!(unk_up_frame["AlarmInfo"]["PanoramaImgBase64"], tiny_jpeg_a);

        // 5. include_image: false omits built-in images; oversized upload is rejected.
        let no_img = inst
            .action(
                "trigger_event",
                json!({ "event_type": "smoke_fire", "include_image": false }),
            )
            .await
            .unwrap();
        assert_eq!(no_img["has_image"], false);
        let no_img_frame = read_alarm_listen_json(&mut reader).await;
        assert!(no_img_frame["AlarmInfo"].get("PanoramaImgBase64").is_none());

        let too_big = crate::itc_events::base64_encode(&vec![0u8; MAX_UPLOAD_IMAGE_BYTES + 1]);
        assert!(
            inst.action(
                "trigger_event",
                json!({ "event_type": "smoke_fire", "panorama_image_base64": too_big })
            )
            .await
            .is_err()
        );

        inst.stop().await.unwrap();
    }
}

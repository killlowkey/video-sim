//! GB/T 28181 device simulator supporting global or per-device upstream SIP settings,
//! multi-channel catalog with IP/PTZ info, preset query/control, live/playback/download streaming,
//! RecordInfo query, MANSRTSP/XML playback control, alarm reporting, and live stream telemetry.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::env;
use std::future::Future;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gb28181_rs::charset::decode_wire_body;
use gb28181_rs::client::parse_401_challenge;
use gb28181_rs::sip::{
    DigestAuthParams, SdpSession, SipMessage, SipMethod, SipStatusCode, build_digest_auth,
    build_invite_response, build_register_request, random_branch, random_tag,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sim_media::{
    BUILTIN_ID, FaultInjector, MediaLibrary, NetFaultProfile, RTP_HEADER_LEN, RtpPacketizer,
    SharedFaultProfile, StreamProfile, mux_audio_to_ps, mux_video_to_ps,
};
use sim_sdk::{
    ActionDescriptor, ConnectedPeer, DEFAULT_GB_PLATFORM_ID, DEFAULT_GB_PORT, DeviceInstance,
    DeviceSpec, DriverDescriptor, DriverError, GbAlarmEvent, GbAlarmInput, GbSettings,
    PlatformSettings, ProtocolDriver, RuntimeSnapshot, TrafficMeter, async_trait,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream, UdpSocket};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};

use crate::channel_media::{
    ChannelMediaOverride, ChannelMediaRouter, SET_FAULT_PROFILE, SWITCH_MEDIA, apply_fault_action,
    apply_switch_media_action, audio_mode_schema, fault_action_descriptor, parse_audio_mode,
    resolve_fault_profile, switch_media_action_descriptor, validate_channel_overrides,
};
use crate::ports::PortPool;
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
const MAX_CATALOG_ITEMS_PER_MSG: usize = 4;
const MAX_RECORD_ITEMS: usize = 6;
const MIN_SPEED: f64 = 0.25;
const MAX_SPEED: f64 = 16.0;

pub(crate) struct GbDriver {
    pub(crate) settings: Arc<RwLock<GbSettings>>,
    pub(crate) platform: Arc<RwLock<PlatformSettings>>,
    pub(crate) media: Arc<MediaLibrary>,
    pub(crate) traffic: Arc<TrafficMeter>,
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
    pub(crate) local_port: u16,
    #[serde(default)]
    pub(crate) upstream_host: Option<String>,
    #[serde(default)]
    pub(crate) upstream_port: Option<u16>,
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
    #[serde(default)]
    pub(crate) audio_mode: Option<String>,
    #[serde(default)]
    pub(crate) media_port_min: Option<u16>,
    #[serde(default)]
    pub(crate) media_port_max: Option<u16>,
    #[serde(default)]
    pub(crate) channel_media: Vec<ChannelMediaOverride>,
    #[serde(default)]
    pub(crate) fault: Option<NetFaultProfile>,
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
        if let Some(host) = non_empty(cfg.upstream_host.as_deref()) {
            parse_ipv4_host(host)?;
        }
        if let Some(port) = cfg.upstream_port
            && port == 0
        {
            return Err(DriverError::Invalid("上级平台端口须在 1–65535 之间".into()));
        }
        if let Some(up) = non_empty(cfg.upstream.as_deref()) {
            parse_ipv4_upstream(up)?;
        }
        if let Some(pid) = non_empty(cfg.platform_id.as_deref())
            && !digits(pid, 20)
        {
            return Err(DriverError::Invalid(
                "服务器 SIP 编号必须是 20 位纯数字".into(),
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
        parse_audio_mode(cfg.audio_mode.as_deref())?;
        validate_channel_overrides(&cfg.channel_media, cfg.channels)?;
        let min_p = cfg.media_port_min.unwrap_or(0);
        let max_p = cfg.media_port_max.unwrap_or(0);
        if min_p > 0 || max_p > 0 {
            PortPool::new(min_p, max_p).map_err(DriverError::Invalid)?;
        }
        if let Some(ref f) = cfg.fault {
            f.validate().map_err(DriverError::Invalid)?;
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
    if let Some(host) = non_empty(Some(settings.upstream_host.as_str())) {
        parse_ipv4_host(host).map_err(|e| e.to_string())?;
        if settings.upstream_port == 0 {
            return Err("上级平台端口须在 1–65535 之间".into());
        }
    } else if let Some(up) = non_empty(Some(settings.upstream.as_str())) {
        parse_ipv4_upstream(up).map_err(|e| e.to_string())?;
    }
    if let Some(pid) = non_empty(Some(settings.platform_id.as_str()))
        && !digits(pid, 20)
    {
        return Err("服务器 SIP 编号必须是 20 位纯数字".into());
    }
    if let Some(dom) = non_empty(Some(settings.domain.as_str()))
        && !digits(dom, 10)
    {
        return Err("SIP 域必须是 10 位纯数字".into());
    }
    if let Some(t) = non_empty(Some(settings.transport.as_str())) {
        parse_transport(t).map_err(|e| e.to_string())?;
    }
    PortPool::new(settings.media_port_min, settings.media_port_max)?;
    Ok(())
}

pub fn gb_settings_from_env() -> GbSettings {
    let mut settings = GbSettings {
        upstream_host: env::var("VIDEOSIM_GB_UPSTREAM_HOST").unwrap_or_default(),
        upstream_port: env::var("VIDEOSIM_GB_UPSTREAM_PORT")
            .ok()
            .and_then(|v| v.trim().parse::<u16>().ok())
            .filter(|&p| p > 0)
            .unwrap_or(DEFAULT_GB_PORT),
        upstream: env::var("VIDEOSIM_GB_UPSTREAM").unwrap_or_default(),
        platform_id: env::var("VIDEOSIM_GB_PLATFORM_ID")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_GB_PLATFORM_ID.into()),
        domain: env::var("VIDEOSIM_GB_DOMAIN").unwrap_or_default(),
        password: env::var("VIDEOSIM_GB_PASSWORD").unwrap_or_default(),
        transport: env::var("VIDEOSIM_GB_TRANSPORT")
            .ok()
            .filter(|v| matches!(v.to_ascii_lowercase().as_str(), "udp" | "tcp"))
            .unwrap_or_else(|| "udp".into()),
        media_port_min: env::var("VIDEOSIM_GB_MEDIA_PORT_MIN")
            .ok()
            .and_then(|v| v.trim().parse::<u16>().ok())
            .unwrap_or(0),
        media_port_max: env::var("VIDEOSIM_GB_MEDIA_PORT_MAX")
            .ok()
            .and_then(|v| v.trim().parse::<u16>().ok())
            .unwrap_or(0),
    };
    settings.normalize();
    settings
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn digits(value: &str, count: usize) -> bool {
    value.len() == count && value.bytes().all(|b| b.is_ascii_digit())
}

fn parse_ipv4_host(raw: &str) -> Result<Ipv4Addr, DriverError> {
    raw.trim()
        .parse::<Ipv4Addr>()
        .ok()
        .filter(|ip| {
            let first = ip.octets()[0];
            first != 0 && first < 224
        })
        .ok_or_else(|| {
            DriverError::Invalid("上级平台地址必须是单播 IPv4 地址（例如 192.168.1.10）".into())
        })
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

#[derive(Clone)]
struct Operator {
    upstream: SocketAddrV4,
    platform_id: String,
    domain: String,
    password: Option<String>,
    transport: SipTransport,
    media_port_min: u16,
    media_port_max: u16,
    port_pool: PortPool,
}

impl Operator {
    fn same_config(&self, other: &Self) -> bool {
        self.upstream == other.upstream
            && self.platform_id == other.platform_id
            && self.domain == other.domain
            && self.password == other.password
            && self.transport == other.transport
            && self.media_port_min == other.media_port_min
            && self.media_port_max == other.media_port_max
    }

    fn needs_reconnect(&self, other: &Self) -> bool {
        self.upstream != other.upstream || self.transport != other.transport
    }

    fn needs_reregister(&self, other: &Self) -> bool {
        self.needs_reconnect(other)
            || self.platform_id != other.platform_id
            || self.domain != other.domain
            || self.password != other.password
    }

    fn resolve(cfg: &Config, global: &GbSettings) -> Result<Self, DriverError> {
        let env_fallback = gb_settings_from_env();
        let pick = |dev: Option<&str>, glob: &str, env_val: &str| -> Option<String> {
            non_empty(dev)
                .or_else(|| non_empty(Some(glob)))
                .or_else(|| non_empty(Some(env_val)))
                .map(str::to_owned)
        };

        let upstream = resolve_upstream(cfg, global, &env_fallback)?;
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
        let (min_p, max_p) =
            if cfg.media_port_min.unwrap_or(0) > 0 || cfg.media_port_max.unwrap_or(0) > 0 {
                (
                    cfg.media_port_min.unwrap_or(0),
                    cfg.media_port_max.unwrap_or(0),
                )
            } else if global.media_port_min > 0 || global.media_port_max > 0 {
                (global.media_port_min, global.media_port_max)
            } else {
                (env_fallback.media_port_min, env_fallback.media_port_max)
            };
        let port_pool = PortPool::new(min_p, max_p).map_err(runtime)?;
        let mut op = Self::parse(Some(upstream), platform_id, domain, password, transport_raw)?;
        op.media_port_min = min_p;
        op.media_port_max = max_p;
        op.port_pool = port_pool;
        Ok(op)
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
                runtime("尚未配置上级平台地址，请在「系统设置」或设备配置中填写 IPv4 地址和端口")
            })
            .and_then(|s| parse_ipv4_upstream(&s).map_err(|e| runtime(e.to_string())))?;
        let platform_id = match platform_id.as_deref().and_then(|s| non_empty(Some(s))) {
            Some(pid) if digits(pid, 20) => pid.to_owned(),
            Some(_) => return Err(runtime("服务器 SIP 编号必须是 20 位纯数字")),
            None => DEFAULT_GB_PLATFORM_ID.to_owned(),
        };
        let domain = domain
            .as_deref()
            .and_then(|s| non_empty(Some(s)))
            .map(str::to_owned)
            .unwrap_or_else(|| platform_id[..10].to_owned());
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
            media_port_min: 0,
            media_port_max: 0,
            port_pool: PortPool::new(0, 0).unwrap(),
        })
    }
}

fn resolve_upstream(
    cfg: &Config,
    global: &GbSettings,
    env_fallback: &GbSettings,
) -> Result<String, DriverError> {
    if let Some(host) = non_empty(cfg.upstream_host.as_deref()) {
        let ip = parse_ipv4_host(host).map_err(|e| runtime(e.to_string()))?;
        let port = cfg.upstream_port.unwrap_or(DEFAULT_GB_PORT);
        if port == 0 {
            return Err(runtime("上级平台端口须在 1–65535 之间"));
        }
        return Ok(SocketAddrV4::new(ip, port).to_string());
    }
    if let Some(up) = non_empty(cfg.upstream.as_deref()) {
        let mut addr = parse_ipv4_upstream(up).map_err(|e| runtime(e.to_string()))?;
        if let Some(port) = cfg.upstream_port
            && port > 0
        {
            addr.set_port(port);
        }
        return Ok(addr.to_string());
    }
    if let Some(host) = non_empty(Some(global.upstream_host.as_str())) {
        let ip = parse_ipv4_host(host).map_err(|e| runtime(e.to_string()))?;
        let fallback_port = if global.upstream_port > 0 {
            global.upstream_port
        } else {
            DEFAULT_GB_PORT
        };
        let port = cfg
            .upstream_port
            .filter(|&p| p > 0)
            .unwrap_or(fallback_port);
        return Ok(SocketAddrV4::new(ip, port).to_string());
    }
    if let Some(up) = non_empty(Some(global.upstream.as_str())) {
        let mut addr = parse_ipv4_upstream(up).map_err(|e| runtime(e.to_string()))?;
        if let Some(port) = cfg.upstream_port
            && port > 0
        {
            addr.set_port(port);
        }
        return Ok(addr.to_string());
    }
    if let Some(host) = non_empty(Some(env_fallback.upstream_host.as_str())) {
        let ip = parse_ipv4_host(host).map_err(|e| runtime(e.to_string()))?;
        let fallback_port = if env_fallback.upstream_port > 0 {
            env_fallback.upstream_port
        } else {
            DEFAULT_GB_PORT
        };
        let port = cfg
            .upstream_port
            .filter(|&p| p > 0)
            .unwrap_or(fallback_port);
        return Ok(SocketAddrV4::new(ip, port).to_string());
    }
    if let Some(up) = non_empty(Some(env_fallback.upstream.as_str())) {
        let mut addr = parse_ipv4_upstream(up).map_err(|e| runtime(e.to_string()))?;
        if let Some(port) = cfg.upstream_port
            && port > 0
        {
            addr.set_port(port);
        }
        return Ok(addr.to_string());
    }
    Err(runtime(
        "尚未配置上级平台地址，请在顶部「国标设置」或设备配置中填写 IPv4 地址和端口",
    ))
}

#[derive(Clone, Serialize)]
struct StreamSnapshot {
    call_id: String,
    channel: u16,
    channel_id: String,
    stream_type: &'static str,
    protocol: &'static str,
    destination: String,
    local_port: u16,
    ssrc: String,
    codec: String,
    media_file: String,
    fps: u32,
    bitrate_kbps: u32,
    speed: f64,
    paused: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    start_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_time: Option<String>,
    frames_sent: u64,
    bytes_sent: u64,
    started_at_ms: u64,
    has_audio: bool,
    fault_active: bool,
}

#[derive(Clone, Serialize)]
struct PresetEntry {
    id: u8,
    name: String,
}

#[derive(Clone, Serialize)]
struct ChannelPresetSnapshot {
    channel_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_preset: Option<u8>,
    presets: Vec<PresetEntry>,
}

#[derive(Clone)]
struct ChannelPresets {
    presets: BTreeMap<u8, String>,
    active_preset: Option<u8>,
}

impl Default for ChannelPresets {
    fn default() -> Self {
        let mut presets = BTreeMap::new();
        presets.insert(1, "Preset_1".into());
        presets.insert(2, "Preset_2".into());
        Self {
            presets,
            active_preset: Some(1),
        }
    }
}

#[derive(Clone)]
struct PresetStore {
    channels: Vec<String>,
    by_channel: BTreeMap<String, ChannelPresets>,
}

impl PresetStore {
    fn new(channels: &[String]) -> Self {
        let mut by_channel = BTreeMap::new();
        for ch in channels {
            by_channel.insert(ch.clone(), ChannelPresets::default());
        }
        Self {
            channels: channels.to_vec(),
            by_channel,
        }
    }

    fn resolve_channel<'a>(&'a self, requested: Option<&str>) -> Option<&'a str> {
        if let Some(id) = requested.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(ch) = self.channels.iter().find(|ch| ch.as_str() == id) {
                return Some(ch.as_str());
            }
            return None;
        }
        self.channels.first().map(String::as_str)
    }

    fn resolve_or_first<'a>(&'a self, target_id: &str) -> Option<&'a str> {
        self.channels
            .iter()
            .find(|ch| ch.as_str() == target_id)
            .or_else(|| self.channels.first())
            .map(String::as_str)
    }

    fn list_for(&self, target_id: &str) -> Vec<PresetEntry> {
        let Some(ch) = self.resolve_or_first(target_id) else {
            return Vec::new();
        };
        let Some(state) = self.by_channel.get(ch) else {
            return Vec::new();
        };
        state
            .presets
            .iter()
            .map(|(&id, name)| PresetEntry {
                id,
                name: name.clone(),
            })
            .collect()
    }

    fn set_preset(
        &mut self,
        channel_id: &str,
        preset_id: u8,
        name: Option<&str>,
    ) -> ChannelPresetSnapshot {
        let ch_key = self
            .resolve_or_first(channel_id)
            .unwrap_or(channel_id)
            .to_owned();
        let entry = self.by_channel.entry(ch_key.clone()).or_default();
        let clean_name = name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(64).collect::<String>());
        match clean_name {
            Some(n) => {
                entry.presets.insert(preset_id, n);
            }
            None => {
                entry
                    .presets
                    .entry(preset_id)
                    .or_insert_with(|| format!("Preset_{preset_id}"));
            }
        }
        entry.active_preset = Some(preset_id);
        self.snapshot_for(&ch_key)
    }

    fn goto_preset(
        &mut self,
        channel_id: &str,
        preset_id: u8,
    ) -> Result<ChannelPresetSnapshot, DriverError> {
        let ch_key = self
            .resolve_or_first(channel_id)
            .unwrap_or(channel_id)
            .to_owned();
        let entry = self.by_channel.entry(ch_key.clone()).or_default();
        if !entry.presets.contains_key(&preset_id) {
            return Err(DriverError::Invalid(format!("预置位 {preset_id} 不存在")));
        }
        entry.active_preset = Some(preset_id);
        Ok(self.snapshot_for(&ch_key))
    }

    fn goto_preset_sip(&mut self, channel_id: &str, preset_id: u8) {
        let ch_key = self
            .resolve_or_first(channel_id)
            .unwrap_or(channel_id)
            .to_owned();
        let entry = self.by_channel.entry(ch_key).or_default();
        if entry.presets.contains_key(&preset_id) {
            entry.active_preset = Some(preset_id);
        }
    }

    fn delete_preset(&mut self, channel_id: &str, preset_id: u8) -> ChannelPresetSnapshot {
        let ch_key = self
            .resolve_or_first(channel_id)
            .unwrap_or(channel_id)
            .to_owned();
        let entry = self.by_channel.entry(ch_key.clone()).or_default();
        entry.presets.remove(&preset_id);
        if entry.active_preset == Some(preset_id) {
            entry.active_preset = None;
        }
        self.snapshot_for(&ch_key)
    }

    fn snapshot_for(&self, channel_id: &str) -> ChannelPresetSnapshot {
        let state = self.by_channel.get(channel_id);
        ChannelPresetSnapshot {
            channel_id: channel_id.to_owned(),
            active_preset: state.and_then(|s| s.active_preset),
            presets: state
                .map(|s| {
                    s.presets
                        .iter()
                        .map(|(&id, name)| PresetEntry {
                            id,
                            name: name.clone(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    fn snapshots(&self) -> Vec<ChannelPresetSnapshot> {
        self.channels
            .iter()
            .map(|ch| self.snapshot_for(ch))
            .collect()
    }
}

#[derive(Clone)]
struct LiveStreamRef {
    snapshot: StreamSnapshot,
    runtime: Arc<GbStreamRuntime>,
}

const MAX_ALARM_HISTORY: usize = 16;
const MAX_ALARM_DESCRIPTION: usize = 128;

struct GbAlarm {
    channel: u16,
    event_type: GbAlarmEvent,
    priority: u8,
    description: Option<String>,
}

impl GbAlarm {
    fn validate(input: GbAlarmInput, channels: &[String]) -> Result<Self, DriverError> {
        let channel = input.channel.unwrap_or(1);
        if !(1..=channels.len()).contains(&usize::from(channel)) {
            return Err(DriverError::Invalid(format!(
                "通道编号须在 1–{} 之间",
                channels.len()
            )));
        }
        let priority = input.priority.unwrap_or(2);
        if !(1..=4).contains(&priority) {
            return Err(DriverError::Invalid("报警级别须在 1–4 之间".into()));
        }
        let description = input
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if description.is_some_and(|s| {
            s.chars().count() > MAX_ALARM_DESCRIPTION
                || s.chars().any(|c| !matches!(c, '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}'))
        }) {
            return Err(DriverError::Invalid("报警描述最多 128 个字符，且不能包含换行或非法 XML 字符".into()));
        }
        Ok(Self {
            channel,
            event_type: input.event_type,
            priority,
            description: description.map(str::to_owned),
        })
    }

    fn codes(&self) -> (u8, u8) {
        use GbAlarmEvent::*;
        match self.event_type {
            ManualVideo => (5, 1),
            MotionDetection => (5, 2),
            ObjectLeft => (5, 3),
            ObjectRemoved => (5, 4),
            Tripwire => (5, 5),
            Intrusion => (5, 6),
            WrongWay => (5, 7),
            Loitering => (5, 8),
            FlowCount => (5, 9),
            CrowdDensity => (5, 10),
            VideoAnomaly => (5, 11),
            FastMovement => (5, 12),
            DiskFailure => (6, 1),
            FanFailure => (6, 2),
        }
    }
}

#[derive(Clone, Serialize)]
struct AlarmReport {
    sn: u32,
    channel: u16,
    channel_id: String,
    event_type: GbAlarmEvent,
    priority: u8,
    alarm_method: u8,
    alarm_type: u8,
    alarm_time: String,
    sip_status: Option<u16>,
    platform_result: Option<&'static str>,
    #[serde(skip)]
    transaction: Transaction,
}

#[derive(Clone)]
struct Status {
    registered: bool,
    active_streams: usize,
    registration: &'static str,
    streams: Vec<LiveStreamRef>,
    channel_online: Vec<bool>,
    alarms: VecDeque<AlarmReport>,
    upstream: SocketAddrV4,
    platform_id: String,
    transport: SipTransport,
    local: SocketAddrV4,
}

enum EndpointCommand {
    StopStream(String, oneshot::Sender<bool>),
    SetChannelOnline {
        index: usize,
        online: bool,
        reply: oneshot::Sender<()>,
    },
    SendAlarm(GbAlarm, oneshot::Sender<Result<Value, DriverError>>),
}

struct GbInstance {
    worker: Worker,
    status: Arc<Mutex<Status>>,
    presets: Arc<Mutex<PresetStore>>,
    command_tx: mpsc::UnboundedSender<EndpointCommand>,
    device_id: String,
    channels: Vec<String>,
    platform: Arc<RwLock<PlatformSettings>>,
    started_at_ms: u64,
    router: ChannelMediaRouter,
    fault: SharedFaultProfile,
}

#[async_trait]
impl ProtocolDriver for GbDriver {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            id: "gb28181".into(),
            name: "GB28181".into(),
            description:
                "GB/T 28181 设备模拟，支持多通道、报警上报、预置位管理、录像查询与倍速回放、UDP/TCP 连接与自定义码流。"
                    .into(),
            config_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["device_id"],
                "properties": {
                    "device_id": { "type": "string", "pattern": "^[0-9]{20}$" },
                    "channels": { "type": "integer", "minimum": 1, "maximum": MAX_CHANNELS, "default": 1 },
                    "transport": { "type": "string", "enum": ["udp", "tcp"] },
                    "local_port": { "type": "integer", "minimum": 0, "maximum": 65535, "default": 0 },
                    "upstream_host": { "type": "string" },
                    "upstream_port": { "type": "integer", "minimum": 1, "maximum": 65535, "default": DEFAULT_GB_PORT },
                    "platform_id": { "type": "string", "pattern": "^[0-9]{20}$", "default": DEFAULT_GB_PLATFORM_ID },
                    "domain": { "type": "string", "pattern": "^[0-9]{10}$" },
                    "password": { "type": "string" },
                    "media_file": { "type": "string", "default": BUILTIN_ID },
                    "fps": { "type": "integer", "minimum": 1, "maximum": 60 },
                    "bitrate_kbps": { "type": "integer", "minimum": 0, "maximum": 16384 },
                    "audio_mode": audio_mode_schema(),
                    "media_port_min": { "type": "integer", "minimum": 0, "maximum": 65535 },
                    "media_port_max": { "type": "integer", "minimum": 0, "maximum": 65535 }
                }
            }),
            actions: vec![
                ActionDescriptor {
                    id: "set_preset".into(),
                    description: "设置或修改指定预置位（编号 1–255）。".into(),
                    input_schema: json!({
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["preset_id"],
                        "properties": {
                            "preset_id": { "type": "integer", "minimum": 1, "maximum": 255, "default": 1 },
                            "name": { "type": "string", "maxLength": 64 },
                            "channel_id": { "type": "string", "pattern": "^[0-9]{20}$" }
                        }
                    }),
                },
                ActionDescriptor {
                    id: "goto_preset".into(),
                    description: "调用指定预置位（编号 1–255）。".into(),
                    input_schema: json!({
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["preset_id"],
                        "properties": {
                            "preset_id": { "type": "integer", "minimum": 1, "maximum": 255, "default": 1 },
                            "channel_id": { "type": "string", "pattern": "^[0-9]{20}$" }
                        }
                    }),
                },
                ActionDescriptor {
                    id: "delete_preset".into(),
                    description: "删除指定预置位（编号 1–255）。".into(),
                    input_schema: json!({
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["preset_id"],
                        "properties": {
                            "preset_id": { "type": "integer", "minimum": 1, "maximum": 255, "default": 1 },
                            "channel_id": { "type": "string", "pattern": "^[0-9]{20}$" }
                        }
                    }),
                },
                ActionDescriptor {
                    id: "toggle_channel_status".into(),
                    description: "设置指定通道的在线状态。离线时停止实时推流，不影响录像回放。".into(),
                    input_schema: json!({
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["channel", "online"],
                        "properties": {
                            "channel": { "type": "integer", "minimum": 1, "maximum": MAX_CHANNELS },
                            "online": { "type": "boolean" }
                        }
                    }),
                },
                ActionDescriptor {
                    id: "trigger_gb_alarm".into(),
                    description: "从已注册的国标设备向上级平台上报一条通道报警。".into(),
                    input_schema: json!({
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["event_type"],
                        "properties": {
                            "event_type": {"type": "string", "enum": GbAlarmEvent::ALL},
                            "channel": {"type": "integer", "minimum": 1, "maximum": MAX_CHANNELS, "default": 1},
                            "priority": {"type": "integer", "minimum": 1, "maximum": 4, "default": 2},
                            "description": {"type": "string", "maxLength": MAX_ALARM_DESCRIPTION}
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
        let global = self.settings.read().unwrap().clone();
        let operator = Operator::resolve(&cfg, &global)?;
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
        Ok(Box::new(
            start_with_router(
                cfg,
                spec.name,
                operator,
                Some(Arc::clone(&self.settings)),
                router,
                fault,
                channel_online,
                Arc::clone(&self.platform),
                Arc::clone(&self.traffic),
            )
            .await?,
        ))
    }
}

enum SipLink {
    Udp { socket: UdpSocket, buf: Vec<u8> },
    Tcp { stream: TcpStream, buf: Vec<u8> },
    Disconnected,
}

enum TcpSipFrame {
    NeedMore,
    Ignored,
    Message(SipMessage),
}

impl SipLink {
    fn is_connected(&self) -> bool {
        !matches!(self, Self::Disconnected)
    }

    async fn connect(
        operator: &Operator,
        local_port: u16,
    ) -> Result<(Self, SocketAddrV4), DriverError> {
        match operator.transport {
            SipTransport::Udp => {
                let socket = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, local_port))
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
                let connect_fut = async {
                    if local_port > 0 {
                        let sock = TcpSocket::new_v4()?;
                        #[cfg(unix)]
                        sock.set_reuseaddr(true)?;
                        sock.bind(std::net::SocketAddr::V4(SocketAddrV4::new(
                            Ipv4Addr::UNSPECIFIED,
                            local_port,
                        )))?;
                        sock.connect(std::net::SocketAddr::V4(operator.upstream))
                            .await
                    } else {
                        TcpStream::connect(operator.upstream).await
                    }
                };
                let stream = timeout(CONNECT_WINDOW, connect_fut)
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
            Self::Disconnected => Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "SIP link disconnected",
            )),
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
                loop {
                    match extract_tcp_sip(buf) {
                        TcpSipFrame::Message(msg) => return Ok(Some(msg)),
                        TcpSipFrame::Ignored => continue,
                        TcpSipFrame::NeedMore => break,
                    }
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
            Self::Disconnected => Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "SIP link disconnected",
            )),
        }
    }
}

fn extract_tcp_sip(buf: &mut Vec<u8>) -> TcpSipFrame {
    if buf.starts_with(b"\r\n") {
        buf.drain(..2);
        return TcpSipFrame::Ignored;
    }
    let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        return TcpSipFrame::NeedMore;
    };
    let sep = pos + 4;
    if sep > MAX_SIP {
        buf.drain(..sep);
        return TcpSipFrame::Ignored;
    }
    let Ok(header_str) = std::str::from_utf8(&buf[..sep]) else {
        buf.drain(..sep);
        return TcpSipFrame::Ignored;
    };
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
        return TcpSipFrame::Ignored;
    }
    if buf.len() < sep + content_len {
        return TcpSipFrame::NeedMore;
    }
    let frame: Vec<u8> = buf.drain(..sep + content_len).collect();
    match parse_sip(&frame) {
        Some(msg) => TcpSipFrame::Message(msg),
        None => TcpSipFrame::Ignored,
    }
}

#[cfg_attr(not(test), allow(dead_code))]
async fn start(
    cfg: Config,
    name: String,
    operator: Operator,
    profile: StreamProfile,
    platform: Arc<RwLock<PlatformSettings>>,
    traffic: Arc<TrafficMeter>,
) -> Result<GbInstance, DriverError> {
    let router = ChannelMediaRouter::single(Arc::new(MediaLibrary::in_memory()), profile);
    start_with_router(
        cfg,
        name,
        operator,
        None,
        router,
        SharedFaultProfile::default(),
        None,
        platform,
        traffic,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn start_with_router(
    cfg: Config,
    name: String,
    operator: Operator,
    gb_settings: Option<Arc<RwLock<GbSettings>>>,
    router: ChannelMediaRouter,
    fault: SharedFaultProfile,
    channel_online: Option<&[bool]>,
    platform: Arc<RwLock<PlatformSettings>>,
    traffic: Arc<TrafficMeter>,
) -> Result<GbInstance, DriverError> {
    let (link, local) = SipLink::connect(&operator, cfg.local_port).await?;
    let device_id = cfg.device_id.clone();
    let channels = cfg.channel_ids();
    let status = Arc::new(Mutex::new(Status {
        registered: false,
        active_streams: 0,
        registration: "registering",
        streams: Vec::new(),
        channel_online: crate::resolve_channel_online(channels.len(), channel_online),
        alarms: VecDeque::new(),
        upstream: operator.upstream,
        platform_id: operator.platform_id.clone(),
        transport: operator.transport,
        local,
    }));
    let presets = Arc::new(Mutex::new(PresetStore::new(&channels)));
    let (command_tx, command_rx) = mpsc::unbounded_channel();
    let (media_event_tx, media_event_rx) = mpsc::unbounded_channel();
    let endpoint = Endpoint {
        link,
        local,
        platform: Arc::clone(&platform),
        gb_settings,
        operator,
        cfg,
        channels: channels.clone(),
        name,
        router: router.clone(),
        fault: fault.clone(),
        status: status.clone(),
        presets: presets.clone(),
        call_id: format!("{:016x}@{}", rand::random::<u64>(), local.ip()),
        from_tag: random_tag(),
        cseq: 1,
        registered: false,
        reg_pending: None,
        register_at: Instant::now(),
        reconnect_at: None,
        heartbeat_at: Instant::now(),
        heartbeat: None,
        missed_heartbeats: 0,
        streams: HashMap::new(),
        command_rx,
        media_event_tx,
        media_event_rx,
        traffic,
    };
    let worker = Worker::spawn(move |stop| endpoint.run(stop));
    Ok(GbInstance {
        worker,
        status,
        presets,
        command_tx,
        device_id,
        channels,
        platform,
        started_at_ms: now_unix_ms(),
        router,
        fault,
    })
}

#[async_trait]
impl DeviceInstance for GbInstance {
    async fn snapshot(&self) -> RuntimeSnapshot {
        let stopped = self.worker.finished().await;
        let state = self.status.lock().unwrap().clone();
        let fault_active = self.fault.is_active();
        let live_streams: Vec<StreamSnapshot> = state
            .streams
            .iter()
            .map(|entry| {
                let mut snap = entry.snapshot.clone();
                snap.frames_sent = entry.runtime.frames_sent.load(Ordering::Relaxed);
                snap.bytes_sent = entry.runtime.bytes_sent.load(Ordering::Relaxed);
                snap.paused = entry.runtime.paused.load(Ordering::Relaxed);
                snap.speed = f64::from_bits(entry.runtime.speed_bits.load(Ordering::Relaxed));
                snap.fault_active = fault_active;
                snap
            })
            .collect();
        let presets = self.presets.lock().unwrap().snapshots();
        let local_sip = match self.platform.read().unwrap().configured_host() {
            Some(host) => format!("{host}:{}", state.local.port()),
            None => state.local.to_string(),
        };
        let mut connections: Vec<ConnectedPeer> = Vec::new();
        if !stopped {
            let now = now_unix_ms();
            connections.push(ConnectedPeer {
                ip: state.upstream.ip().to_string(),
                remote_addr: state.upstream.to_string(),
                protocol: format!("GB28181 SIP/{}", state.transport.as_str().to_uppercase()),
                role: if state.registered {
                    "上级信令平台".into()
                } else {
                    "上级平台（注册中）".into()
                },
                active: state.registered,
                connected_at_ms: self.started_at_ms,
                last_seen_ms: now,
                detail: Some(state.platform_id.clone()),
            });
            for stream in &live_streams {
                let ip = stream
                    .destination
                    .rsplit_once(':')
                    .map(|(h, _)| h)
                    .unwrap_or(&stream.destination)
                    .to_owned();
                connections.push(ConnectedPeer {
                    ip,
                    remote_addr: stream.destination.clone(),
                    protocol: format!("GB28181 {}", stream.protocol),
                    role: format!("媒体推流 ({})", stream.stream_type),
                    active: true,
                    connected_at_ms: stream.started_at_ms,
                    last_seen_ms: now,
                    detail: Some(format!("{} · SSRC {}", stream.channel_id, stream.ssrc)),
                });
            }
        }
        let main = self.router.default_main();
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
                "channel_online": state.channel_online,
                "upstream_host": state.upstream.ip().to_string(),
                "upstream_port": state.upstream.port(),
                "upstream": state.upstream.to_string(),
                "platform_id": state.platform_id,
                "local_sip": local_sip,
                "registration": if stopped { "stopped" } else { state.registration },
                "registered": !stopped && state.registered,
                "gb_alarms": state.alarms,
                "streaming": !stopped && state.active_streams > 0,
                "active_streams": if stopped { 0 } else { state.active_streams },
                "streams": if stopped { Vec::<StreamSnapshot>::new() } else { live_streams },
                "presets": presets,
                "transport": state.transport.as_str(),
                "codec": main.ps_codec_label(),
                "has_audio": main.effective_audio().is_some(),
                "media_file": main.clip.id,
                "fps": main.fps,
                "bitrate_kbps": main.effective_bitrate_kbps(),
                "fault_active": self.fault.is_active(),
                "fault": self.fault.get(),
                "connection_count": connections.len(),
                "connections": connections
            }),
        }
    }

    async fn action(&self, action: &str, params: Value) -> Result<Value, DriverError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct SetPresetParams {
            preset_id: u8,
            #[serde(default)]
            name: Option<String>,
            #[serde(default)]
            channel_id: Option<String>,
        }

        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct PresetIdParams {
            preset_id: u8,
            #[serde(default)]
            channel_id: Option<String>,
        }

        match action {
            "toggle_channel_status" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct ToggleInput {
                    channel: usize,
                    online: bool,
                }

                let input = config::<ToggleInput>(&params)?;
                if !(1..=self.channels.len()).contains(&input.channel) {
                    return Err(DriverError::Invalid(format!(
                        "通道编号须在 1–{} 之间",
                        self.channels.len()
                    )));
                }
                let (reply, done) = oneshot::channel();
                self.command_tx
                    .send(EndpointCommand::SetChannelOnline {
                        index: input.channel - 1,
                        online: input.online,
                        reply,
                    })
                    .map_err(|_| runtime("国标设备已停止"))?;
                done.await.map_err(|_| runtime("国标设备已停止"))?;
                Ok(json!({ "channel": input.channel, "online": input.online }))
            }
            "set_preset" => {
                let p = config::<SetPresetParams>(&params)?;
                if p.preset_id == 0 {
                    return Err(DriverError::Invalid("预置位编号须在 1–255 之间".into()));
                }
                let mut store = self.presets.lock().unwrap();
                let ch = store
                    .resolve_channel(p.channel_id.as_deref())
                    .ok_or_else(|| DriverError::Invalid("指定的通道编码不存在".into()))?
                    .to_owned();
                let snap = store.set_preset(&ch, p.preset_id, p.name.as_deref());
                Ok(json!(snap))
            }
            "goto_preset" => {
                let p = config::<PresetIdParams>(&params)?;
                if p.preset_id == 0 {
                    return Err(DriverError::Invalid("预置位编号须在 1–255 之间".into()));
                }
                let mut store = self.presets.lock().unwrap();
                let ch = store
                    .resolve_channel(p.channel_id.as_deref())
                    .ok_or_else(|| DriverError::Invalid("指定的通道编码不存在".into()))?
                    .to_owned();
                let snap = store.goto_preset(&ch, p.preset_id)?;
                Ok(json!(snap))
            }
            "delete_preset" => {
                let p = config::<PresetIdParams>(&params)?;
                if p.preset_id == 0 {
                    return Err(DriverError::Invalid("预置位编号须在 1–255 之间".into()));
                }
                let mut store = self.presets.lock().unwrap();
                let ch = store
                    .resolve_channel(p.channel_id.as_deref())
                    .ok_or_else(|| DriverError::Invalid("指定的通道编码不存在".into()))?
                    .to_owned();
                let snap = store.delete_preset(&ch, p.preset_id);
                Ok(json!(snap))
            }
            "trigger_gb_alarm" => {
                let alarm = GbAlarm::validate(config(&params)?, &self.channels)?;
                let (reply, done) = oneshot::channel();
                self.command_tx
                    .send(EndpointCommand::SendAlarm(alarm, reply))
                    .map_err(|_| runtime("国标设备已停止"))?;
                timeout(REPLY_WINDOW, done)
                    .await
                    .map_err(|_| runtime("等待国标设备发送报警超时"))?
                    .map_err(|_| runtime("国标设备已停止"))?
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
        let (tx, rx) = oneshot::channel();
        if self
            .command_tx
            .send(EndpointCommand::StopStream(call_id.to_owned(), tx))
            .is_err()
        {
            return Ok(false);
        }
        Ok(timeout(Duration::from_secs(2), rx)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(false))
    }

    fn resolved_config_patch(&self) -> Option<Value> {
        let local_port = self.status.lock().unwrap().local.port();
        Some(json!({ "local_port": local_port }))
    }
}

#[derive(Clone)]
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

enum MediaEvent {
    Ended {
        call_id: String,
        channel_id: String,
        completed: bool,
    },
}

struct Endpoint {
    link: SipLink,
    local: SocketAddrV4,
    platform: Arc<RwLock<PlatformSettings>>,
    gb_settings: Option<Arc<RwLock<GbSettings>>>,
    operator: Operator,
    cfg: Config,
    channels: Vec<String>,
    name: String,
    router: ChannelMediaRouter,
    fault: SharedFaultProfile,
    status: Arc<Mutex<Status>>,
    presets: Arc<Mutex<PresetStore>>,
    call_id: String,
    from_tag: String,
    cseq: u32,
    registered: bool,
    reg_pending: Option<Registration>,
    register_at: Instant,
    reconnect_at: Option<Instant>,
    heartbeat_at: Instant,
    heartbeat: Option<Transaction>,
    missed_heartbeats: u8,
    streams: HashMap<String, Stream>,
    command_rx: mpsc::UnboundedReceiver<EndpointCommand>,
    media_event_tx: mpsc::UnboundedSender<MediaEvent>,
    media_event_rx: mpsc::UnboundedReceiver<MediaEvent>,
    traffic: Arc<TrafficMeter>,
}

type PendingConnect =
    Pin<Box<dyn Future<Output = Result<(SipLink, SocketAddrV4), DriverError>> + Send>>;

impl Endpoint {
    async fn run(mut self, mut stop: oneshot::Receiver<()>) -> Result<(), DriverError> {
        let mut status_ticker = tokio::time::interval(Duration::from_millis(500));
        status_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut pending_connect: Option<PendingConnect> = None;

        loop {
            if !self.link.is_connected()
                && pending_connect.is_none()
                && self.reconnect_at.is_some_and(|at| Instant::now() >= at)
            {
                self.reconnect_at = None;
                let op = self.operator.clone();
                let local_port = self.cfg.local_port;
                pending_connect = Some(Box::pin(
                    async move { SipLink::connect(&op, local_port).await },
                ));
            }

            let wakeup = self.next_wakeup(pending_connect.is_some());
            tokio::select! {
                _ = &mut stop => break,
                res = async { pending_connect.as_mut().unwrap().await }, if pending_connect.is_some() => {
                    pending_connect = None;
                    match res {
                        Ok((new_link, new_local)) => {
                            self.link = new_link;
                            self.local = new_local;
                            self.sync_endpoint_info();
                            self.reconnect_at = None;
                            self.register_at = Instant::now();
                        }
                        Err(_) => {
                            self.reconnect_at = Some(Instant::now() + Duration::from_secs(1));
                        }
                    }
                }
                Some(command) = self.command_rx.recv() => match command {
                    EndpointCommand::StopStream(call_id, reply) => {
                        let stopped = self.stop_stream_by_call_id(&call_id).await;
                        let _ = reply.send(stopped);
                    }
                    EndpointCommand::SetChannelOnline { index, online, reply } => {
                        self.set_channel_online(index, online);
                        let _ = reply.send(());
                    }
                    EndpointCommand::SendAlarm(alarm, reply) => {
                        if !reply.is_closed() {
                            let _ = reply.send(self.send_alarm(alarm).await);
                        }
                    }
                },
                Some(event) = self.media_event_rx.recv() => match event {
                    MediaEvent::Ended { call_id, channel_id, completed } => {
                        if let Some((dialog_call_id, to_tag, from_tag)) =
                            self.streams.get(&call_id).map(|s| {
                                (
                                    s.invite.call_id.clone(),
                                    s.to_tag.clone(),
                                    s.from_tag.clone(),
                                )
                            })
                        {
                            if completed {
                                let cseq = self.next_cseq();
                                let body = format!(
                                    "<Notify><CmdType>MediaStatus</CmdType><SN>{cseq}</SN><DeviceID>{channel_id}</DeviceID><NotifyType>121</NotifyType></Notify>"
                                );
                                let message = self.in_dialog_xml_message(
                                    cseq,
                                    &dialog_call_id,
                                    &channel_id,
                                    &to_tag,
                                    &from_tag,
                                    &body,
                                );
                                let _ = self.send(&message).await;
                            }
                            self.streams.remove(&call_id);
                            self.update_stream_status();
                        }
                    }
                },
                _ = status_ticker.tick() => {
                    if !self.streams.is_empty() {
                        self.update_stream_status();
                    }
                    if self.reload_global_settings() {
                        pending_connect = None;
                    }
                }
                result = self.link.recv_message(), if self.link.is_connected() => {
                    match result {
                        Ok(Some(message)) => self.handle(message).await,
                        Ok(None) => {},
                        Err(_) => {
                            if self.operator.transport == SipTransport::Tcp {
                                // Explicitly drop old TCP stream before scheduling reconnect.
                                self.link = SipLink::Disconnected;
                                self.retry_registration();
                                self.reconnect_at = Some(Instant::now() + Duration::from_secs(1));
                            } else {
                                tokio::select! {
                                    _ = &mut stop => break,
                                    _ = tokio::time::sleep(Duration::from_millis(20)) => {}
                                }
                            }
                        }
                    }
                }
                _ = tokio::time::sleep_until(wakeup) => {
                    if self.reload_global_settings() {
                        pending_connect = None;
                    }
                    self.tick().await;
                }
            }
        }
        drop(pending_connect);
        self.streams.clear();
        self.update_stream_status();
        if self.registered && self.link.is_connected() {
            let _ = timeout(Duration::from_secs(1), self.deregister()).await;
        }
        Ok(())
    }

    fn sync_endpoint_info(&self) {
        let mut status = self.status.lock().unwrap();
        status.upstream = self.operator.upstream;
        status.platform_id = self.operator.platform_id.clone();
        status.transport = self.operator.transport;
        status.local = self.local;
    }

    fn reload_global_settings(&mut self) -> bool {
        let Some(settings_lock) = &self.gb_settings else {
            return false;
        };
        let latest = settings_lock.read().unwrap().clone();
        let Ok(next_op) = Operator::resolve(&self.cfg, &latest) else {
            return false;
        };
        if self.operator.same_config(&next_op) {
            return false;
        }
        let need_reconnect = self.operator.needs_reconnect(&next_op);
        let need_reregister = self.operator.needs_reregister(&next_op);
        self.operator = next_op;
        self.sync_endpoint_info();
        if need_reconnect {
            self.link = SipLink::Disconnected;
            self.retry_registration();
            self.register_at = Instant::now();
            self.reconnect_at = Some(Instant::now());
            return true;
        }
        if need_reregister {
            self.registered = false;
            self.reg_pending = None;
            self.heartbeat = None;
            self.missed_heartbeats = 0;
            self.register_at = Instant::now();
            self.set_status("registering");
        }
        false
    }

    fn next_wakeup(&self, connecting: bool) -> Instant {
        let now = Instant::now();
        let mut next = now + Duration::from_secs(5);
        if !self.link.is_connected() {
            if !connecting && let Some(at) = self.reconnect_at {
                next = next.min(at);
            }
        } else {
            if let Some(reg) = &self.reg_pending {
                next = next.min(reg.deadline);
            } else {
                next = next.min(self.register_at);
            }
            if self.registered {
                next = next.min(self.heartbeat_at);
            }
        }
        for stream in self.streams.values() {
            next = next.min(stream.deadline);
        }
        next
    }

    fn build_stream_snapshots(&self) -> Vec<LiveStreamRef> {
        let fault_active = self.fault.is_active();
        let mut list: Vec<LiveStreamRef> = self
            .streams
            .values()
            .filter(|s| s.acked)
            .map(|s| {
                let profile = self.router.profile_for(s.channel_num, false);
                LiveStreamRef {
                    snapshot: s.snapshot(&profile, fault_active),
                    runtime: Arc::clone(&s.runtime),
                }
            })
            .collect();
        list.sort_by(|a, b| {
            a.snapshot
                .started_at_ms
                .cmp(&b.snapshot.started_at_ms)
                .then_with(|| a.snapshot.call_id.cmp(&b.snapshot.call_id))
        });
        list
    }

    async fn stop_stream_by_call_id(&mut self, call_id: &str) -> bool {
        let Some(stream) = self.streams.remove(call_id) else {
            return false;
        };
        let cseq = self.next_cseq();
        let domain = &self.operator.domain;
        let platform_id = &self.operator.platform_id;
        let uri = format!("sip:{platform_id}@{domain}");
        let headers = [
            (
                "Via",
                format!(
                    "SIP/2.0/{} {};rport;branch={}",
                    self.operator.transport.via_proto(),
                    self.local,
                    random_branch()
                ),
            ),
            (
                "From",
                format!("<sip:{}@{domain}>;tag={}", stream.channel_id, stream.to_tag),
            ),
            ("To", format!("<{uri}>;tag={}", stream.from_tag)),
            ("Call-ID", stream.invite.call_id.clone()),
            ("CSeq", format!("{cseq} BYE")),
            ("Max-Forwards", "70".into()),
            ("Content-Length", "0".into()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
        let bye = SipMessage {
            start_line: format!("BYE {uri} SIP/2.0"),
            method: Some(SipMethod::Bye),
            status_code: None,
            uri: Some(uri),
            version: "SIP/2.0".into(),
            headers,
            body: String::new(),
        };
        let _ = self.send(&bye).await;
        self.update_stream_status();
        true
    }

    fn set_channel_online(&mut self, index: usize, online: bool) {
        if online {
            self.status.lock().unwrap().channel_online[index] = true;
            return;
        }

        // The device URI also accepts live requests; treat it as an alias for channel 1.
        let channel_id = &self.channels[index];
        let device_id = &self.cfg.device_id;
        self.streams.retain(|_, stream| {
            let matches_channel =
                &stream.channel_id == channel_id || (index == 0 && &stream.channel_id == device_id);
            !matches_channel || stream.mode != StreamMode::Play
        });
        let snapshots = self.build_stream_snapshots();
        let mut status = self.status.lock().unwrap();
        status.channel_online[index] = false;
        status.active_streams = snapshots.len();
        status.streams = snapshots;
    }

    fn is_channel_online(&self, target_id: &str) -> bool {
        let index = self
            .channels
            .iter()
            .position(|id| id == target_id)
            .unwrap_or(0);
        self.status.lock().unwrap().channel_online[index]
    }

    fn set_status(&self, registration: &'static str) {
        let snapshots = self.build_stream_snapshots();
        let mut status = self.status.lock().unwrap();
        status.registered = self.registered;
        status.active_streams = snapshots.len();
        status.registration = registration;
        status.streams = snapshots;
    }

    fn update_stream_status(&self) {
        let snapshots = self.build_stream_snapshots();
        let mut status = self.status.lock().unwrap();
        status.active_streams = snapshots.len();
        status.streams = snapshots;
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
        if self.link.is_connected() {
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
        }

        let mut dead = Vec::new();
        for (call_id, stream) in &self.streams {
            if now >= stream.deadline {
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
        } else if self.operator.transport == SipTransport::Tcp {
            self.link = SipLink::Disconnected;
            self.retry_registration();
            self.reconnect_at = Some(Instant::now() + Duration::from_secs(1));
        } else {
            self.retry_registration();
        }
    }

    async fn deregister(&mut self) -> io::Result<()> {
        let message = self.register_message(0, None);
        self.send(&message).await?;
        let mut tx = Transaction::new(&message);
        let mut authenticated = false;
        loop {
            let Some(response) = self.link.recv_message().await? else {
                continue;
            };
            if !(tx.matches(&response) && response.method.is_none()) {
                continue;
            }
            let Some(code) = response.status_code else {
                continue;
            };
            if code.code() < 200 {
                continue;
            }
            if code == SipStatusCode::Unauthorized
                && !authenticated
                && self.operator.password.is_some()
                && let Some(auth) = supported_challenge(&response)
            {
                let message = self.register_message(0, Some(&auth));
                self.send(&message).await?;
                tx = Transaction::new(&message);
                authenticated = true;
                continue;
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

    fn channel_name(&self, channel_id: &str) -> String {
        let base = xml_name(&self.name);
        if self.channels.len() <= 1 {
            return base;
        }
        if let Some(idx) = self.channels.iter().position(|ch| ch == channel_id) {
            format!("{base}-CH{:02}", idx + 1)
        } else {
            base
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
            SipMethod::Message => self.handle_message(&message).await,
            SipMethod::Invite => self.invite(&message, cseq, &target_id).await,
            SipMethod::Ack => {
                if let Some(call_id) = message.get_header("Call-ID")
                    && let Some(stream) = self.streams.get_mut(call_id)
                    && stream.matches(&message)
                    && stream.invite_cseq == cseq
                    && !stream.acked
                {
                    let now = Instant::now();
                    stream.acked = true;
                    stream.deadline = now + PLAY_WINDOW;
                    stream.started_at_ms = now_unix_ms();
                    stream.spawn_worker(
                        self.router.clone(),
                        self.fault.clone(),
                        Arc::clone(&self.traffic),
                        self.media_event_tx.clone(),
                    );
                    self.update_stream_status();
                }
            }
            SipMethod::Info => self.info(&message).await,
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

    async fn info(&mut self, message: &SipMessage) {
        let call_id = message.get_header("Call-ID").unwrap_or_default().to_owned();
        let matched = self
            .streams
            .get(&call_id)
            .is_some_and(|s| s.matches(message));
        if !matched {
            let _ = self
                .send(&reply(message, "481 Call/Transaction Does Not Exist"))
                .await;
            return;
        }

        let content_type = message
            .get_header("Content-Type")
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or_default()
            .trim();

        let (control, mansrtsp_cseq) = if content_type.eq_ignore_ascii_case("Application/MANSRTSP")
            || message.body.contains("MANSRTSP/")
        {
            match parse_mansrtsp_control(&message.body) {
                Some((ctl, seq)) => (Some(ctl), Some(seq)),
                None => (None, None),
            }
        } else if content_type.eq_ignore_ascii_case("Application/MANSCDP+xml")
            || message.body.contains("<Control")
        {
            (parse_xml_playback_control(&message.body), None)
        } else {
            (None, None)
        };

        if let Some(ctl) = control {
            let mut remove = false;
            if let Some(stream) = self.streams.get_mut(&call_id) {
                match ctl {
                    PlaybackControl::Pause => {
                        stream.apply_control(PlaybackControl::Pause);
                        stream.deadline = Instant::now() + PLAY_WINDOW;
                    }
                    PlaybackControl::Play { speed, seek_secs } => {
                        stream.apply_control(PlaybackControl::Play { speed, seek_secs });
                        stream.deadline = Instant::now() + PLAY_WINDOW;
                    }
                    PlaybackControl::Teardown => {
                        remove = true;
                    }
                }
            }
            if remove {
                self.streams.remove(&call_id);
            }
            self.update_stream_status();
        }

        let response = if let Some(seq) = mansrtsp_cseq {
            let body = format!("MANSRTSP/1.0 200 OK\r\nCSeq: {seq}\r\n");
            reply_with_body(message, "200 OK", "Application/MANSRTSP", body)
        } else {
            reply(message, "200 OK")
        };
        let _ = self.send(&response).await;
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
        } else if code.code() >= 200
            && let Some(alarm) = self
                .status
                .lock()
                .unwrap()
                .alarms
                .iter_mut()
                .find(|alarm| alarm.transaction.matches(&response))
        {
            alarm.sip_status = Some(code.code());
        }
    }

    async fn handle_message(&mut self, message: &SipMessage) {
        let content_type = message.get_header("Content-Type").unwrap_or_default();
        if !content_type
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .eq_ignore_ascii_case("Application/MANSCDP+xml")
        {
            let _ = self
                .send(&reply(message, "415 Unsupported Media Type"))
                .await;
            return;
        }
        let Ok(document) = roxmltree::Document::parse(strip_xml_decl(&message.body)) else {
            let _ = self.send(&reply(message, "400 Bad Request")).await;
            return;
        };
        let root = document.root_element();
        if root.has_tag_name("Query") {
            self.handle_query(message, root).await;
        } else if root.has_tag_name("Control") {
            self.handle_control(message, root).await;
        } else if root.has_tag_name("Response") && xml_child_text(root, "CmdType") == Some("Alarm")
        {
            let code = self.record_alarm_response(root);
            let _ = self.send(&reply(message, code)).await;
        } else {
            let _ = self.send(&reply(message, "400 Bad Request")).await;
        }
    }

    fn record_alarm_response(&self, root: roxmltree::Node<'_, '_>) -> &'static str {
        let Some(sn) = xml_child_text(root, "SN").and_then(|n| n.parse::<u32>().ok()) else {
            return "400 Bad Request";
        };
        let Some(channel_id) =
            xml_child_text(root, "DeviceID").filter(|id| self.channels.iter().any(|ch| ch == id))
        else {
            return "400 Bad Request";
        };
        let result = match xml_child_text(root, "Result") {
            Some("OK") => "OK",
            Some("ERROR") => "ERROR",
            _ => return "400 Bad Request",
        };
        if let Some(alarm) = self
            .status
            .lock()
            .unwrap()
            .alarms
            .iter_mut()
            .find(|alarm| alarm.sn == sn && alarm.channel_id == channel_id)
        {
            alarm.platform_result = Some(result);
        }
        "200 OK"
    }

    async fn handle_query(&mut self, message: &SipMessage, root: roxmltree::Node<'_, '_>) {
        let Some(query) = parse_query_node(root, &self.cfg.device_id, &self.channels) else {
            let _ = self.send(&reply(message, "400 Bad Request")).await;
            return;
        };
        let id = self.cfg.device_id.clone();
        let queried_id = &query.device_id;
        let name = xml_name(&self.name);
        let channel_count = self.channels.len();
        let local_ip = self
            .platform
            .read()
            .unwrap()
            .configured_host()
            .map(str::to_owned)
            .unwrap_or_else(|| self.local.ip().to_string());
        let local_port = self.local.port();
        if query.cmd_type == "Catalog" {
            let _ = self.send(&reply(message, "200 OK")).await;
            let channel_online = self.status.lock().unwrap().channel_online.clone();
            let channels = self.channels.clone();
            if channels.is_empty() {
                let body = format!(
                    "<Response><CmdType>Catalog</CmdType><SN>{}</SN><DeviceID>{id}</DeviceID><SumNum>0</SumNum><DeviceList Num=\"0\"></DeviceList></Response>",
                    query.sn
                );
                let cseq = self.next_cseq();
                let response = self.xml_message(cseq, &body);
                let _ = self.send(&response).await;
                return;
            }
            for (batch_idx, chunk) in channels.chunks(MAX_CATALOG_ITEMS_PER_MSG).enumerate() {
                let mut items = String::new();
                for (offset, ch_id) in chunk.iter().enumerate() {
                    let idx = batch_idx * MAX_CATALOG_ITEMS_PER_MSG + offset;
                    let ch_name = if channel_count == 1 {
                        name.clone()
                    } else {
                        format!("{name}-CH{:02}", idx + 1)
                    };
                    let online = if channel_online.get(idx).copied().unwrap_or(true) {
                        "ON"
                    } else {
                        "OFF"
                    };
                    items.push_str(&format!(
                        "<Item><DeviceID>{ch_id}</DeviceID><Name>{ch_name}</Name><Manufacturer>VideoSim</Manufacturer><Model>EmbeddedH264</Model><Owner>VideoSim</Owner><CivilCode>{}</CivilCode><Address>Lab</Address><Parental>0</Parental><ParentID>{id}</ParentID><SafetyWay>0</SafetyWay><RegisterWay>1</RegisterWay><Secrecy>0</Secrecy><IPAddress>{local_ip}</IPAddress><Port>{local_port}</Port><Status>{online}</Status><Longitude>0.0</Longitude><Latitude>0.0</Latitude><Info><PTZType>1</PTZType></Info></Item>",
                        &ch_id[..6]
                    ));
                }
                let batch_num = chunk.len();
                let body = format!(
                    "<Response><CmdType>Catalog</CmdType><SN>{}</SN><DeviceID>{id}</DeviceID><SumNum>{channel_count}</SumNum><DeviceList Num=\"{batch_num}\">{items}</DeviceList></Response>",
                    query.sn
                );
                let cseq = self.next_cseq();
                let response = self.xml_message(cseq, &body);
                let _ = self.send(&response).await;
            }
            return;
        }
        let response_device_id;
        let data = match query.cmd_type.as_str() {
            "DeviceInfo" => {
                response_device_id = id.as_str();
                format!(
                    "<Result>OK</Result><DeviceName>{name}</DeviceName><Manufacturer>VideoSim</Manufacturer><Model>EmbeddedH264</Model><Firmware>0.1</Firmware><Channel>{channel_count}</Channel>"
                )
            }
            "DeviceStatus" => {
                response_device_id = id.as_str();
                "<Result>OK</Result><Online>ONLINE</Online><Status>OK</Status>".into()
            }
            "PresetQuery" => {
                response_device_id = queried_id.as_str();
                let presets = self.presets.lock().unwrap().list_for(queried_id);
                let count = presets.len();
                let mut items = String::new();
                for preset in &presets {
                    items.push_str(&format!(
                        "<Item><PresetID>{}</PresetID><PresetName>{}</PresetName></Item>",
                        preset.id,
                        xml_name(&preset.name)
                    ));
                }
                format!("<PresetList Num=\"{count}\">{items}</PresetList>")
            }
            "RecordInfo" => {
                response_device_id = queried_id.as_str();
                let ch_name = self.channel_name(queried_id);
                let rec_type = match query.record_type.as_deref() {
                    Some(t) if !t.is_empty() && !t.eq_ignore_ascii_case("all") => xml_name(t),
                    _ => "time".into(),
                };
                let segments = build_simulated_records(
                    query.start_time.as_deref(),
                    query.end_time.as_deref(),
                    self.router.default_main().effective_bitrate_kbps(),
                );
                let count = segments.len();
                let mut items = String::new();
                for seg in &segments {
                    items.push_str(&format!(
                        "<Item><DeviceID>{queried_id}</DeviceID><Name>{ch_name}</Name><FilePath>{queried_id}/{}</FilePath><Address>Lab</Address><StartTime>{}</StartTime><EndTime>{}</EndTime><Secrecy>0</Secrecy><Type>{rec_type}</Type><RecorderID>{queried_id}</RecorderID><FileSize>{}</FileSize></Item>",
                        seg.file_name, seg.start_str, seg.end_str, seg.file_size
                    ));
                }
                format!(
                    "<Name>{ch_name}</Name><SumNum>{count}</SumNum><RecordList Num=\"{count}\">{items}</RecordList>"
                )
            }
            _ => {
                let _ = self.send(&reply(message, "501 Not Implemented")).await;
                return;
            }
        };
        let body = format!(
            "<Response><CmdType>{}</CmdType><SN>{}</SN><DeviceID>{response_device_id}</DeviceID>{data}</Response>",
            query.cmd_type, query.sn
        );
        let _ = self.send(&reply(message, "200 OK")).await;
        let cseq = self.next_cseq();
        let response = self.xml_message(cseq, &body);
        let _ = self.send(&response).await;
    }

    async fn handle_control(&mut self, message: &SipMessage, root: roxmltree::Node<'_, '_>) {
        let Some(control) = parse_control_node(root, &self.cfg.device_id, &self.channels) else {
            let _ = self.send(&reply(message, "400 Bad Request")).await;
            return;
        };
        if control.cmd_type != "DeviceControl" {
            let _ = self.send(&reply(message, "501 Not Implemented")).await;
            return;
        }
        if let Some(ptz_hex) = control.ptz_cmd.as_deref() {
            let Some(ptz) = parse_ptz_cmd(ptz_hex) else {
                let _ = self.send(&reply(message, "400 Bad Request")).await;
                return;
            };
            match ptz {
                PtzCommand::SetPreset(id) => {
                    self.presets.lock().unwrap().set_preset(
                        &control.device_id,
                        id,
                        control.preset_name.as_deref(),
                    );
                }
                PtzCommand::CallPreset(id) => {
                    self.presets
                        .lock()
                        .unwrap()
                        .goto_preset_sip(&control.device_id, id);
                }
                PtzCommand::DeletePreset(id) => {
                    self.presets
                        .lock()
                        .unwrap()
                        .delete_preset(&control.device_id, id);
                }
                PtzCommand::Other => {}
            }
        }
        let _ = self.send(&reply(message, "200 OK")).await;
        if let Some(sn) = control.sn {
            let body = format!(
                "<Response><CmdType>DeviceControl</CmdType><SN>{sn}</SN><DeviceID>{}</DeviceID><Result>OK</Result></Response>",
                control.device_id
            );
            let cseq = self.next_cseq();
            let response = self.xml_message(cseq, &body);
            let _ = self.send(&response).await;
        }
    }

    async fn send_alarm(&mut self, alarm: GbAlarm) -> Result<Value, DriverError> {
        if !self.registered {
            return Err(runtime("国标设备尚未注册到上级平台"));
        }
        let channel_id = self.channels[usize::from(alarm.channel) - 1].clone();
        if !self.is_channel_online(&channel_id) {
            return Err(runtime("所选通道已离线，请先将通道设为在线"));
        }
        let sn = self.next_cseq();
        let (alarm_method, alarm_type) = alarm.codes();
        let alarm_time = format_unix_gb_time(now_unix_ms() / 1000);
        let priority = alarm.priority;
        let description = alarm
            .description
            .as_deref()
            .map_or_else(String::new, |text| {
                let text = text
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;");
                format!("<AlarmDescription>{text}</AlarmDescription>")
            });
        let info = if matches!(alarm.event_type, GbAlarmEvent::Intrusion) {
            "<AlarmTypeParam><EventType>1</EventType></AlarmTypeParam>"
        } else {
            ""
        };
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"GB18030\"?>\r\n\
             <Notify><CmdType>Alarm</CmdType><SN>{sn}</SN><DeviceID>{channel_id}</DeviceID>\
             <AlarmPriority>{priority}</AlarmPriority><AlarmMethod>{alarm_method}</AlarmMethod>\
             <AlarmTime>{alarm_time}</AlarmTime>{description}<Info><AlarmType>{alarm_type}</AlarmType>{info}</Info></Notify>"
        );
        let (body, _, _) = encoding_rs::GB18030.encode(&xml);
        let message = self.xml_request(sn, String::new(), body.len());
        let mut bytes = message.serialize().into_bytes();
        bytes.extend_from_slice(&body);
        self.link
            .send(&bytes)
            .await
            .map_err(|err| runtime(format!("发送国标报警失败：{err}")))?;

        let report = AlarmReport {
            sn,
            channel: alarm.channel,
            channel_id,
            event_type: alarm.event_type,
            priority,
            alarm_method,
            alarm_type,
            alarm_time,
            sip_status: None,
            platform_result: None,
            transaction: Transaction::new(&message),
        };
        let result = json!(report);
        let mut state = self.status.lock().unwrap();
        state.alarms.push_front(report);
        state.alarms.truncate(MAX_ALARM_HISTORY);
        Ok(result)
    }

    fn xml_message(&self, cseq: u32, xml: &str) -> SipMessage {
        let body = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n{xml}");
        let len = body.len();
        self.xml_request(cseq, body, len)
    }

    fn in_dialog_xml_message(
        &self,
        cseq: u32,
        call_id: &str,
        channel_id: &str,
        local_tag: &str,
        remote_tag: &str,
        xml: &str,
    ) -> SipMessage {
        let body = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n{xml}");
        let len = body.len();
        let local = self.local;
        let domain = &self.operator.domain;
        let platform_id = &self.operator.platform_id;
        let uri = format!("sip:{platform_id}@{domain}");
        let headers = [
            (
                "Via",
                format!(
                    "SIP/2.0/{} {local};rport;branch={}",
                    self.operator.transport.via_proto(),
                    random_branch()
                ),
            ),
            (
                "From",
                format!("<sip:{channel_id}@{domain}>;tag={local_tag}"),
            ),
            ("To", format!("<{uri}>;tag={remote_tag}")),
            ("Call-ID", call_id.to_owned()),
            ("CSeq", format!("{cseq} MESSAGE")),
            ("Max-Forwards", "70".into()),
            ("Content-Type", "Application/MANSCDP+xml".into()),
            ("Content-Length", len.to_string()),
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

    fn xml_request(&self, cseq: u32, body: String, content_length: usize) -> SipMessage {
        let local = self.local;
        let id = &self.cfg.device_id;
        let domain = &self.operator.domain;
        let platform_id = &self.operator.platform_id;
        let uri = format!("sip:{platform_id}@{domain}");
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
            ("Content-Length", content_length.to_string()),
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
        let max_streams = (self.channels.len() * 4).clamp(4, 128);
        if self.streams.len() >= max_streams {
            let _ = self.send(&reply(message, "486 Busy Here")).await;
            return;
        }
        let Some(offer) = media_offer(message, self.operator.upstream) else {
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
        if offer.mode == StreamMode::Play && !self.is_channel_online(target_id) {
            let _ = self
                .send(&reply(message, "480 Temporarily Unavailable"))
                .await;
            return;
        }

        let channel_num = self
            .channels
            .iter()
            .position(|id| id == target_id)
            .map(|i| (i + 1) as u16)
            .unwrap_or(1);

        let (pending_sink, port, media_proto, mut extra_sdp) = if offer.is_tcp {
            if offer.tcp_passive {
                let Ok(listener) = self.operator.port_pool.bind_tcp(*self.local.ip()) else {
                    let _ = self
                        .send(&reply(message, "500 Server Internal Error"))
                        .await;
                    return;
                };
                let Ok(local_addr) = listener.local_addr() else {
                    return;
                };
                (
                    PendingMediaSink::TcpListener(listener),
                    local_addr.port(),
                    "TCP/RTP/AVP",
                    "a=setup:passive\r\na=connection:new\r\n".to_owned(),
                )
            } else {
                let Ok((socket, local_port)) = bind_tcp_client_socket(
                    *self.local.ip(),
                    self.operator.media_port_min,
                    self.operator.media_port_max,
                ) else {
                    let _ = self
                        .send(&reply(message, "500 Server Internal Error"))
                        .await;
                    return;
                };
                (
                    PendingMediaSink::TcpActive {
                        socket,
                        destination: offer.destination,
                    },
                    local_port,
                    "TCP/RTP/AVP",
                    "a=setup:active\r\na=connection:new\r\n".to_owned(),
                )
            }
        } else {
            let media = async {
                let media = self.operator.port_pool.bind_udp(*self.local.ip()).await?;
                media.connect(offer.destination).await?;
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
            (
                PendingMediaSink::Udp(socket),
                media_addr.port(),
                "RTP/AVP",
                String::new(),
            )
        };

        if offer.mode == StreamMode::Download {
            extra_sdp.push_str(&format!("a=downloadspeed:{}\r\n", offer.initial_speed));
        }

        let ip = self.local.ip();
        let tag = rand::random::<u32>();
        let bitrate = self
            .router
            .profile_for(channel_num, false)
            .effective_bitrate_kbps();
        let (t_start, t_end) = match (offer.start_secs, offer.end_secs) {
            (Some(s), Some(e)) => (s, e),
            _ => (0, 0),
        };
        let session_name = offer.mode.as_str();
        let ssrc = offer.ssrc;
        let sdp = format!(
            "v=0\r\no={target_id} 0 0 IN IP4 {ip}\r\ns={session_name}\r\nc=IN IP4 {ip}\r\nb=AS:{bitrate}\r\nt={t_start} {t_end}\r\nm=video {port} {media_proto} 96\r\na=sendonly\r\na=rtpmap:96 PS/90000\r\n{extra_sdp}y={ssrc:010}\r\n"
        );
        let mut response = build_invite_response(
            message,
            target_id,
            &sdp,
            tag,
            cseq,
            &ip.to_string(),
            self.local.port(),
        );
        if self.operator.transport == SipTransport::Tcp {
            let contact = format!("<sip:{target_id}@{};transport=tcp>", self.local);
            if let Some((_, value)) = response
                .headers
                .iter_mut()
                .find(|(k, _)| k.eq_ignore_ascii_case("Contact"))
            {
                *value = contact;
            } else {
                response.headers.push(("Contact".into(), contact));
            }
        }
        let total_duration_ms = match (offer.mode, offer.start_secs, offer.end_secs) {
            (StreamMode::Playback | StreamMode::Download, Some(s), Some(e)) if e > s => {
                Some((e - s) as f64 * 1000.0)
            }
            _ => None,
        };
        let start_time = offer.start_secs.map(format_unix_gb_time);
        let end_time = offer.end_secs.map(format_unix_gb_time);
        if self.send(&response).await.is_ok() {
            let now = Instant::now();
            let runtime = Arc::new(GbStreamRuntime {
                paused: AtomicBool::new(false),
                speed_bits: AtomicU64::new(offer.initial_speed.to_bits()),
                frames_sent: AtomicU64::new(0),
                bytes_sent: AtomicU64::new(0),
            });
            let (ctl_tx, ctl_rx) = watch::channel(GbPlaybackState {
                paused: false,
                speed: offer.initial_speed,
                seek_seq: 0,
                seek_target_ms: 0.0,
            });
            self.streams.insert(
                call_id,
                Stream {
                    invite,
                    invite_cseq: cseq,
                    from_tag: from_tag.to_owned(),
                    to_tag: tag.to_string(),
                    response,
                    channel_id: target_id.to_owned(),
                    channel_num,
                    mode: offer.mode,
                    destination: offer.destination,
                    local_port: port,
                    is_tcp: offer.is_tcp,
                    tcp_passive: offer.tcp_passive,
                    ssrc,
                    pending_sink: Some(pending_sink),
                    acked: false,
                    deadline: now + ACK_WINDOW,
                    total_duration_ms,
                    start_time,
                    end_time,
                    started_at_ms: now_unix_ms(),
                    runtime,
                    ctl_tx,
                    ctl_rx: Some(ctl_rx),
                    worker: None,
                },
            );
        }
    }

    async fn send(&mut self, message: &SipMessage) -> io::Result<()> {
        self.link.send(message.serialize().as_bytes()).await
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum StreamMode {
    Play,
    Playback,
    Download,
}

impl StreamMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Play => "Play",
            Self::Playback => "Playback",
            Self::Download => "Download",
        }
    }
}

struct MediaOffer {
    destination: SocketAddrV4,
    ssrc: u32,
    is_tcp: bool,
    tcp_passive: bool,
    mode: StreamMode,
    start_secs: Option<u64>,
    end_secs: Option<u64>,
    initial_speed: f64,
}

#[derive(Debug, Clone, PartialEq)]
enum PlaybackControl {
    Pause,
    Play {
        speed: Option<f64>,
        seek_secs: Option<f64>,
    },
    Teardown,
}

enum PendingMediaSink {
    Udp(UdpSocket),
    TcpActive {
        socket: TcpSocket,
        destination: SocketAddrV4,
    },
    TcpListener(TcpListener),
}

fn bind_tcp_client_socket(ip: Ipv4Addr, min: u16, max: u16) -> io::Result<(TcpSocket, u16)> {
    if min == 0 || max < min {
        let sock = TcpSocket::new_v4()?;
        #[cfg(unix)]
        sock.set_reuseaddr(true)?;
        sock.bind(std::net::SocketAddr::V4(SocketAddrV4::new(ip, 0)))?;
        let port = sock.local_addr()?.port();
        return Ok((sock, port));
    }
    let span = u32::from(max - min) + 1;
    let start = rand::random::<u32>() % span;
    let mut last_err = None;
    for step in 0..span {
        let port = min + ((start + step) % span) as u16;
        let sock = TcpSocket::new_v4()?;
        #[cfg(unix)]
        sock.set_reuseaddr(true)?;
        match sock.bind(std::net::SocketAddr::V4(SocketAddrV4::new(ip, port))) {
            Ok(()) => return Ok((sock, port)),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err
        .unwrap_or_else(|| io::Error::new(io::ErrorKind::AddrInUse, "TCP 媒体端口池已耗尽")))
}

enum MediaSink {
    Udp(UdpSocket),
    Tcp(TcpStream),
}

impl MediaSink {
    async fn send_packet(&mut self, packet: &[u8]) -> io::Result<usize> {
        match self {
            Self::Udp(socket) => socket.send(packet).await,
            Self::Tcp(stream) => {
                let len = u16::try_from(packet.len()).unwrap_or(u16::MAX);
                stream.write_all(&len.to_be_bytes()).await?;
                stream.write_all(&packet[..usize::from(len)]).await?;
                Ok(2 + usize::from(len))
            }
        }
    }
}

#[derive(Clone, Debug)]
struct GbPlaybackState {
    paused: bool,
    speed: f64,
    seek_seq: u64,
    seek_target_ms: f64,
}

struct GbStreamRuntime {
    paused: AtomicBool,
    speed_bits: AtomicU64,
    frames_sent: AtomicU64,
    bytes_sent: AtomicU64,
}

struct Stream {
    invite: Transaction,
    invite_cseq: u32,
    from_tag: String,
    to_tag: String,
    response: SipMessage,
    channel_id: String,
    channel_num: u16,
    mode: StreamMode,
    destination: SocketAddrV4,
    local_port: u16,
    is_tcp: bool,
    tcp_passive: bool,
    ssrc: u32,
    pending_sink: Option<PendingMediaSink>,
    acked: bool,
    deadline: Instant,
    total_duration_ms: Option<f64>,
    start_time: Option<String>,
    end_time: Option<String>,
    started_at_ms: u64,
    runtime: Arc<GbStreamRuntime>,
    ctl_tx: watch::Sender<GbPlaybackState>,
    ctl_rx: Option<watch::Receiver<GbPlaybackState>>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        if let Some(handle) = self.worker.take() {
            handle.abort();
        }
    }
}

impl Stream {
    fn matches(&self, message: &SipMessage) -> bool {
        message.get_header("Call-ID") == Some(self.invite.call_id.as_str())
            && message.get_header("From").and_then(|v| parameter(v, "tag"))
                == Some(self.from_tag.as_str())
            && message.get_header("To").and_then(|v| parameter(v, "tag"))
                == Some(self.to_tag.as_str())
    }

    fn apply_control(&self, ctl: PlaybackControl) {
        let mut next = self.ctl_tx.borrow().clone();
        match ctl {
            PlaybackControl::Pause => {
                next.paused = true;
                self.runtime.paused.store(true, Ordering::Relaxed);
            }
            PlaybackControl::Play { speed, seek_secs } => {
                next.paused = false;
                self.runtime.paused.store(false, Ordering::Relaxed);
                if let Some(s) = speed
                    && s.is_finite()
                    && s > 0.0
                {
                    let clamped = s.clamp(MIN_SPEED, MAX_SPEED);
                    next.speed = clamped;
                    self.runtime
                        .speed_bits
                        .store(clamped.to_bits(), Ordering::Relaxed);
                }
                if let Some(sec) = seek_secs {
                    let target_ms = (sec * 1000.0).max(0.0);
                    next.seek_target_ms = match self.total_duration_ms {
                        Some(total) => target_ms.min((total - 1.0).max(0.0)),
                        None => target_ms,
                    };
                    next.seek_seq = next.seek_seq.wrapping_add(1);
                }
            }
            PlaybackControl::Teardown => {}
        }
        let _ = self.ctl_tx.send(next);
    }

    fn snapshot(&self, profile: &StreamProfile, fault_active: bool) -> StreamSnapshot {
        StreamSnapshot {
            call_id: self.invite.call_id.clone(),
            channel: self.channel_num,
            channel_id: self.channel_id.clone(),
            stream_type: self.mode.as_str(),
            protocol: if self.is_tcp {
                if self.tcp_passive {
                    "TCP-Passive"
                } else {
                    "TCP"
                }
            } else {
                "UDP"
            },
            destination: self.destination.to_string(),
            local_port: self.local_port,
            ssrc: format!("{:010}", self.ssrc),
            codec: profile.ps_codec_label(),
            media_file: profile.clip.id.clone(),
            fps: profile.fps,
            bitrate_kbps: profile.effective_bitrate_kbps(),
            speed: f64::from_bits(self.runtime.speed_bits.load(Ordering::Relaxed)),
            paused: self.runtime.paused.load(Ordering::Relaxed),
            start_time: self.start_time.clone(),
            end_time: self.end_time.clone(),
            frames_sent: self.runtime.frames_sent.load(Ordering::Relaxed),
            bytes_sent: self.runtime.bytes_sent.load(Ordering::Relaxed),
            started_at_ms: self.started_at_ms,
            has_audio: profile.effective_audio().is_some(),
            fault_active,
        }
    }

    fn spawn_worker(
        &mut self,
        router: ChannelMediaRouter,
        fault: SharedFaultProfile,
        traffic: Arc<TrafficMeter>,
        event_tx: mpsc::UnboundedSender<MediaEvent>,
    ) {
        let Some(pending) = self.pending_sink.take() else {
            return;
        };
        let Some(ctl_rx) = self.ctl_rx.take() else {
            return;
        };
        let call_id = self.invite.call_id.clone();
        let channel_id = self.channel_id.clone();
        let channel_num = self.channel_num;
        let ssrc = self.ssrc;
        let total_duration_ms = self.total_duration_ms;
        let runtime = Arc::clone(&self.runtime);

        let handle = tokio::spawn(async move {
            let completed = gb_media_worker(
                pending,
                router,
                channel_num,
                ssrc,
                total_duration_ms,
                fault,
                traffic,
                runtime,
                ctl_rx,
            )
            .await;
            let _ = event_tx.send(MediaEvent::Ended {
                call_id,
                channel_id,
                completed,
            });
        });
        self.worker = Some(handle);
    }
}

#[allow(clippy::too_many_arguments)]
async fn gb_media_worker(
    pending: PendingMediaSink,
    router: ChannelMediaRouter,
    channel_num: u16,
    ssrc: u32,
    total_duration_ms: Option<f64>,
    fault_handle: SharedFaultProfile,
    traffic: Arc<TrafficMeter>,
    runtime: Arc<GbStreamRuntime>,
    mut ctl_rx: watch::Receiver<GbPlaybackState>,
) -> bool {
    let mut sink = match pending {
        PendingMediaSink::Udp(sock) => MediaSink::Udp(sock),
        PendingMediaSink::TcpActive {
            socket,
            destination,
        } => match timeout(
            CONNECT_WINDOW,
            socket.connect(std::net::SocketAddr::V4(destination)),
        )
        .await
        {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                MediaSink::Tcp(stream)
            }
            _ => return false,
        },
        PendingMediaSink::TcpListener(listener) => {
            match timeout(CONNECT_WINDOW, listener.accept()).await {
                Ok(Ok((stream, _))) => {
                    let _ = stream.set_nodelay(true);
                    MediaSink::Tcp(stream)
                }
                _ => return false,
            }
        }
    };

    let mut packetizer = RtpPacketizer::new(rand::random(), ssrc);
    let mut injector = FaultInjector::new(rand::random());
    let mut ps_buf = Vec::with_capacity(64 * 1024);
    let mut index: usize = 0;
    let mut audio_index: usize = 0;
    let mut timestamp: u64 = 0;
    let mut audio_timestamp_90k: u64 = 0;
    let mut elapsed_media_ms: f64 = 0.0;
    let mut last_seek_seq: u64 = 0;
    let mut next_video_at = Instant::now();
    let mut next_audio_at = Instant::now();

    loop {
        let state = ctl_rx.borrow().clone();
        if state.seek_seq != last_seek_seq {
            last_seek_seq = state.seek_seq;
            elapsed_media_ms = state.seek_target_ms;
            index = 0;
            audio_index = 0;
            next_video_at = Instant::now();
            next_audio_at = Instant::now();
        }
        if total_duration_ms.is_some_and(|total| elapsed_media_ms >= total) {
            return true;
        }
        if state.paused {
            if ctl_rx.changed().await.is_err() {
                return false;
            }
            next_video_at = Instant::now();
            next_audio_at = Instant::now();
            continue;
        }

        let profile = router.profile_for(channel_num, false);
        let has_audio = profile.effective_audio().is_some();
        let next_tick = if has_audio {
            next_video_at.min(next_audio_at)
        } else {
            next_video_at
        };

        tokio::select! {
            changed = ctl_rx.changed() => {
                if changed.is_err() {
                    return false;
                }
                continue;
            }
            _ = tokio::time::sleep_until(next_tick) => {}
        }

        let now = Instant::now();
        let fault = fault_handle.get();

        // Audio frame tick (when enabled)
        if has_audio
            && now >= next_audio_at
            && let Some(audio) = profile.effective_audio()
            && !audio.frames.is_empty()
        {
            let frame = &audio.frames[audio_index % audio.frames.len()];
            if !injector.is_frozen(&fault) {
                mux_audio_to_ps(
                    audio.codec,
                    &frame.data,
                    audio.sample_rate,
                    audio.channels,
                    audio_timestamp_90k,
                    &mut ps_buf,
                );
                let packets = packetizer.program_stream(&ps_buf, audio_timestamp_90k as u32);
                let send_res = timeout(SEND_WINDOW, async {
                    let mut total = 0usize;
                    for mut packet in packets {
                        if injector.should_drop_packet(&fault) {
                            continue;
                        }
                        injector.maybe_corrupt(&fault, &mut packet, RTP_HEADER_LEN);
                        total += sink.send_packet(&packet).await?;
                    }
                    Ok::<_, io::Error>(total)
                })
                .await;
                match send_res {
                    Ok(Ok(bytes)) => {
                        if bytes > 0 {
                            runtime
                                .bytes_sent
                                .fetch_add(bytes as u64, Ordering::Relaxed);
                            traffic.record(0, bytes as u64);
                        }
                    }
                    _ => return false,
                }
            }
            let delta_90k =
                (u64::from(frame.duration_ticks) * 90_000) / u64::from(audio.sample_rate.max(1));
            audio_timestamp_90k = audio_timestamp_90k.wrapping_add(delta_90k.max(1));
            let base_dur = audio.frame_duration(audio_index);
            audio_index = audio_index.wrapping_add(1);
            let scaled_ns = (base_dur.as_nanos() as f64 / state.speed.max(0.25))
                .clamp(2_000_000.0, 2_000_000_000.0);
            let step = Duration::from_nanos(scaled_ns as u64);
            next_audio_at = if next_audio_at + step < now {
                now + step
            } else {
                next_audio_at + step
            };
        }

        // Video frame tick
        if now >= next_video_at {
            if let Some(delay) = injector.extra_delay(&fault) {
                tokio::select! {
                    changed = ctl_rx.changed() => {
                        if changed.is_err() {
                            return false;
                        }
                    }
                    _ = tokio::time::sleep(delay) => {}
                }
            }
            let effective_fps = f64::from(profile.fps) * state.speed;
            let stride = if effective_fps > 120.0 {
                (effective_fps / 60.0).ceil() as usize
            } else {
                1
            };
            let unit_count = profile.clip.units.len().max(1);
            let (nalus, is_key_frame) = profile.frame_nalus(index);

            if !injector.is_frozen(&fault) && !injector.should_drop_frame(&fault, is_key_frame) {
                let audio_codec = profile.effective_audio().map(|a| a.codec);
                mux_video_to_ps(
                    profile.clip.video_codec,
                    audio_codec,
                    &nalus,
                    is_key_frame,
                    timestamp,
                    &mut ps_buf,
                );
                let packets = packetizer.program_stream(&ps_buf, timestamp as u32);
                let send_res = timeout(SEND_WINDOW, async {
                    let mut total = 0usize;
                    for mut packet in packets {
                        if injector.should_drop_packet(&fault) {
                            continue;
                        }
                        injector.maybe_corrupt(&fault, &mut packet, RTP_HEADER_LEN);
                        total += sink.send_packet(&packet).await?;
                    }
                    Ok::<_, io::Error>(total)
                })
                .await;
                match send_res {
                    Ok(Ok(bytes)) => {
                        runtime.frames_sent.fetch_add(1, Ordering::Relaxed);
                        runtime
                            .bytes_sent
                            .fetch_add(bytes as u64, Ordering::Relaxed);
                        traffic.record(1, bytes as u64);
                    }
                    _ => return false,
                }
            }

            index = (index + stride) % unit_count;
            timestamp =
                timestamp.wrapping_add(u64::from(profile.rtp_ticks_per_frame()) * (stride as u64));
            elapsed_media_ms += (1000.0 / f64::from(profile.fps)) * (stride as f64);

            let period_secs = (stride as f64) / effective_fps.max(0.1);
            let step = Duration::from_secs_f64(period_secs.clamp(0.002, 5.0));
            next_video_at = if next_video_at + step < now {
                now + step
            } else {
                next_video_at + step
            };
        }
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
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

fn reply_with_body(
    request: &SipMessage,
    status: &str,
    content_type: &str,
    body: String,
) -> SipMessage {
    let mut msg = reply(request, status);
    msg.headers
        .retain(|(k, _)| !k.eq_ignore_ascii_case("Content-Length"));
    msg.headers
        .push(("Content-Type".into(), content_type.into()));
    msg.headers
        .push(("Content-Length".into(), body.len().to_string()));
    msg.body = body;
    msg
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

fn media_offer(message: &SipMessage, upstream: SocketAddrV4) -> Option<MediaOffer> {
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
    let mode = if offer.session_name.eq_ignore_ascii_case("Play") {
        StreamMode::Play
    } else if offer.session_name.eq_ignore_ascii_case("Playback") {
        StreamMode::Playback
    } else if offer.session_name.eq_ignore_ascii_case("Download") {
        StreamMode::Download
    } else {
        return None;
    };
    if offer.media.len() != 1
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
    let is_tcp = media.proto.eq_ignore_ascii_case("TCP/RTP/AVP")
        || media.proto.eq_ignore_ascii_case("RTP/AVP/TCP");
    // In RFC 4145 / GB28181: if the platform sends `a=setup:active`, the device listens passively.
    let tcp_passive = is_tcp
        && media.attributes.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case("setup") && v.trim().eq_ignore_ascii_case("active")
        });
    let port_ok = if tcp_passive {
        media.port >= 1
    } else {
        media.port >= 1024
    };
    if media.media_type != "video"
        || (!media.proto.eq_ignore_ascii_case("RTP/AVP") && !is_tcp)
        || !media.payload_types.contains(&96)
        || !port_ok
        || media.attributes.iter().any(|(k, v)| {
            matches!(k.as_str(), "sendonly" | "inactive")
                || (k == "rtpmap"
                    && v.split_ascii_whitespace().next() == Some("96")
                    && !v.eq_ignore_ascii_case("96 PS/90000"))
        })
    {
        return None;
    }
    let initial_speed = if mode == StreamMode::Download {
        media
            .attributes
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("downloadspeed"))
            .and_then(|(_, v)| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| v.clamp(MIN_SPEED, MAX_SPEED))
            .unwrap_or(4.0)
    } else {
        1.0
    };
    Some(MediaOffer {
        destination: SocketAddrV4::new(*upstream.ip(), media.port),
        ssrc: offer.ssrc?,
        is_tcp,
        tcp_passive,
        mode,
        start_secs: offer.start_secs,
        end_secs: offer.end_secs,
        initial_speed,
    })
}

fn strip_xml_decl(body: &str) -> &str {
    let trimmed = body.trim_start();
    let Some(rest) = trimmed.strip_prefix("<?xml") else {
        return trimmed;
    };
    match rest.find("?>") {
        Some(end) => rest[end + 2..].trim_start(),
        None => trimmed,
    }
}

struct QueryRequest {
    cmd_type: String,
    sn: u32,
    device_id: String,
    start_time: Option<String>,
    end_time: Option<String>,
    record_type: Option<String>,
}

fn parse_query_node(
    root: roxmltree::Node<'_, '_>,
    device_id: &str,
    channels: &[String],
) -> Option<QueryRequest> {
    if !root.has_tag_name("Query") {
        return None;
    }
    let field = |key| {
        root.children()
            .find(|n| n.has_tag_name(key))
            .and_then(|n| n.text())
            .or_else(|| root.attribute(key))
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let req_id = field("DeviceID")?;
    if req_id != device_id && !channels.iter().any(|ch| ch == req_id) {
        return None;
    }
    Some(QueryRequest {
        cmd_type: field("CmdType")?.to_owned(),
        sn: field("SN")?.parse().ok()?,
        device_id: req_id.to_owned(),
        start_time: field("StartTime").map(str::to_owned),
        end_time: field("EndTime").map(str::to_owned),
        record_type: field("Type").map(str::to_owned),
    })
}

struct ControlRequest {
    cmd_type: String,
    sn: Option<u32>,
    device_id: String,
    ptz_cmd: Option<String>,
    preset_name: Option<String>,
}

fn parse_control_node(
    root: roxmltree::Node<'_, '_>,
    device_id: &str,
    channels: &[String],
) -> Option<ControlRequest> {
    if !root.has_tag_name("Control") {
        return None;
    }
    let req_id = xml_child_text(root, "DeviceID")?;
    if req_id != device_id && !channels.iter().any(|ch| ch == req_id) {
        return None;
    }
    let cmd_type = xml_child_text(root, "CmdType")?.to_owned();
    let sn = xml_child_text(root, "SN").and_then(|s| s.parse::<u32>().ok());
    let ptz_cmd = xml_child_text(root, "PTZCmd").map(str::to_owned);
    let preset_name = xml_child_text(root, "PresetName")
        .or_else(|| {
            root.children()
                .find(|n| n.has_tag_name("Info"))
                .and_then(|info| xml_child_text(info, "PresetName"))
        })
        .map(str::to_owned);
    Some(ControlRequest {
        cmd_type,
        sn,
        device_id: req_id.to_owned(),
        ptz_cmd,
        preset_name,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PtzCommand {
    SetPreset(u8),
    CallPreset(u8),
    DeletePreset(u8),
    Other,
}

fn parse_ptz_cmd(raw: &str) -> Option<PtzCommand> {
    let compact: String = raw.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if compact.len() != 16 || !compact.is_ascii() {
        return None;
    }
    let mut bytes = [0u8; 8];
    for (i, slot) in bytes.iter_mut().enumerate() {
        let hex = compact.get(i * 2..i * 2 + 2)?;
        *slot = u8::from_str_radix(hex, 16).ok()?;
    }
    if bytes[0] != 0xA5 {
        return None;
    }
    match bytes[3] {
        0x81 => (bytes[5] > 0).then_some(PtzCommand::SetPreset(bytes[5])),
        0x82 => (bytes[5] > 0).then_some(PtzCommand::CallPreset(bytes[5])),
        0x83 => (bytes[5] > 0).then_some(PtzCommand::DeletePreset(bytes[5])),
        _ => Some(PtzCommand::Other),
    }
}

fn parse_mansrtsp_control(body: &str) -> Option<(PlaybackControl, u32)> {
    let mut lines = body.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next()?;
    let method = first.split_ascii_whitespace().next()?;
    let mut cseq: u32 = 1;
    let mut scale: Option<f64> = None;
    let mut seek_secs: Option<f64> = None;

    for line in lines {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let k = k.trim();
        let v = v.trim();
        if k.eq_ignore_ascii_case("CSeq") {
            if let Ok(parsed) = v.parse::<u32>() {
                cseq = parsed;
            }
        } else if k.eq_ignore_ascii_case("Scale") {
            if let Ok(parsed) = v.parse::<f64>()
                && parsed.is_finite()
                && parsed > 0.0
            {
                scale = Some(parsed);
            }
        } else if k.eq_ignore_ascii_case("Range") {
            seek_secs = parse_npt_start(v);
        }
    }

    let control = if method.eq_ignore_ascii_case("PAUSE") {
        PlaybackControl::Pause
    } else if method.eq_ignore_ascii_case("PLAY") {
        PlaybackControl::Play {
            speed: scale,
            seek_secs,
        }
    } else if method.eq_ignore_ascii_case("TEARDOWN") {
        PlaybackControl::Teardown
    } else {
        return None;
    };
    Some((control, cseq))
}

fn parse_npt_start(range_val: &str) -> Option<f64> {
    let rest = range_val
        .trim()
        .strip_prefix("npt=")
        .or_else(|| range_val.trim().strip_prefix("NPT="))?;
    let start_part = rest.split('-').next()?.trim();
    if start_part.is_empty() || start_part.eq_ignore_ascii_case("now") {
        return None;
    }
    start_part
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

fn xml_child_text<'a>(node: roxmltree::Node<'a, 'a>, key: &str) -> Option<&'a str> {
    node.children()
        .find(|n| n.has_tag_name(key))
        .and_then(|n| n.text())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn parse_xml_playback_control(body: &str) -> Option<PlaybackControl> {
    let document = roxmltree::Document::parse(strip_xml_decl(body)).ok()?;
    let root = document.root_element();
    if !root.has_tag_name("Control") {
        return None;
    }
    if xml_child_text(root, "CmdType")? != "PlaybackControl" {
        return None;
    }
    let info = root.children().find(|n| n.has_tag_name("Info"))?;
    let value = xml_child_text(info, "ControlValue")?;
    let speed = xml_child_text(info, "Speed")
        .or_else(|| xml_child_text(info, "Scale"))
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0);
    if value.eq_ignore_ascii_case("PAUSE") {
        Some(PlaybackControl::Pause)
    } else if value.eq_ignore_ascii_case("PLAY") {
        Some(PlaybackControl::Play {
            speed,
            seek_secs: None,
        })
    } else {
        None
    }
}

struct SimulatedRecord {
    file_name: String,
    start_str: String,
    end_str: String,
    file_size: u64,
}

fn build_simulated_records(
    start_raw: Option<&str>,
    end_raw: Option<&str>,
    bitrate_kbps: u32,
) -> Vec<SimulatedRecord> {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let parsed_start = start_raw.and_then(parse_gb_datetime);
    let parsed_end = end_raw.and_then(parse_gb_datetime);
    let suffix = parsed_start
        .as_ref()
        .or(parsed_end.as_ref())
        .map(|(_, s)| s.as_str())
        .unwrap_or("");

    let (start_sec, end_sec) = match (&parsed_start, &parsed_end) {
        (Some((s, _)), Some((e, _))) => (*s, *e),
        (Some((s, _)), None) => (*s, *s + 3600),
        (None, Some((e, _))) => (*e - 3600, *e),
        (None, None) => (now_secs - 3600, now_secs),
    };
    if end_sec <= start_sec {
        return Vec::new();
    }

    let span = end_sec - start_sec;
    let seg_len = if span <= 600 {
        span
    } else if span <= 3600 {
        900
    } else {
        ((span + MAX_RECORD_ITEMS as i64 - 1) / MAX_RECORD_ITEMS as i64).max(600)
    };

    let mut out = Vec::new();
    let mut cursor = start_sec;
    while cursor < end_sec && out.len() < MAX_RECORD_ITEMS {
        let seg_end = if out.len() + 1 == MAX_RECORD_ITEMS {
            end_sec
        } else {
            (cursor + seg_len).min(end_sec)
        };
        let duration = (seg_end - cursor).max(1) as u64;
        let file_size = (u64::from(bitrate_kbps.max(64)) * 1000 / 8) * duration;
        let start_str = format_gb_datetime(cursor, suffix);
        let end_str = format_gb_datetime(seg_end, suffix);
        let file_name = format!(
            "{}_{}.mp4",
            format_compact_datetime(cursor),
            format_compact_datetime(seg_end)
        );
        out.push(SimulatedRecord {
            file_name,
            start_str,
            end_str,
            file_size,
        });
        cursor = seg_end;
    }
    out
}

fn parse_gb_datetime(raw: &str) -> Option<(i64, String)> {
    let s = raw.trim();
    if s.len() < 19 || !s.is_ascii() {
        return None;
    }
    let b = s.as_bytes();
    let sep = b[10];
    if sep != b'T' && sep != b't' && sep != b' ' {
        return None;
    }
    if b[4] != b'-' || b[7] != b'-' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: i64 = s.get(5..7)?.parse().ok()?;
    let day: i64 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let minute: i64 = s.get(14..16)?.parse().ok()?;
    let second: i64 = s.get(17..19)?.parse().ok()?;
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=59).contains(&second) {
        return None;
    }
    let days = days_from_civil(year, month, day)?;
    let secs = days * 86_400 + hour * 3600 + minute * 60 + second;
    let tail = s.get(19..)?;
    let suffix = if tail.ends_with('Z') || tail.ends_with('z') {
        "Z".to_owned()
    } else {
        String::new()
    };
    Some((secs, suffix))
}

fn days_from_civil(y: i64, m: i64, d: i64) -> Option<i64> {
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

fn format_gb_datetime(secs: i64, suffix: &str) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let h = rem / 3600;
    let min = (rem % 3600) / 60;
    let s = rem % 60;
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}{suffix}")
}

fn format_compact_datetime(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let h = rem / 3600;
    let min = (rem % 3600) / 60;
    let s = rem % 60;
    format!("{y:04}{m:02}{d:02}{h:02}{min:02}{s:02}")
}

fn format_unix_gb_time(secs: u64) -> String {
    format_gb_datetime(secs as i64, "")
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

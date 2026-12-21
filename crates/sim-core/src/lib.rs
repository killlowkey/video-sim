use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize)]
pub struct DriverDescriptor {
    pub id: String,
    pub name: String,
    pub description: String,
    pub config_schema: Value,
    pub actions: Vec<ActionDescriptor>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ActionDescriptor {
    pub id: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Clone, Debug, Serialize)]
pub struct DeviceSpec {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub config: Value,
}

pub fn empty_config() -> Value {
    Value::Object(Default::default())
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateDevice {
    pub name: String,
    pub driver: String,
    #[serde(default = "empty_config")]
    pub config: Value,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateDevice {
    pub name: Option<String>,
    pub config: Option<Value>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RuntimeSnapshot {
    pub status: String,
    pub details: Value,
}

#[derive(Clone, Debug, Serialize)]
pub struct DeviceWithState {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub config: Value,
    pub state: RuntimeSnapshot,
}

#[derive(Clone, Serialize)]
pub struct DeviceStreamEntry {
    pub device_id: String,
    pub device_name: String,
    pub driver: String,
    pub call_id: String,
    /// One-based channel number when reported by the driver.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<u16>,
    pub channel_id: String,
    pub stream_type: String,
    pub protocol: String,
    pub destination: String,
    pub ssrc: String,
    pub codec: String,
    pub media_file: String,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub speed: f64,
    pub paused: bool,
    pub frames_sent: u64,
    pub bytes_sent: u64,
    pub started_at_ms: u64,
    pub has_audio: bool,
    pub fault_active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_time: Option<String>,
}

pub fn extract_device_streams(device: &DeviceWithState) -> Vec<DeviceStreamEntry> {
    let Some(arr) = device
        .state
        .details
        .get("streams")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            let call_id = obj.get("call_id")?.as_str()?.to_owned();
            let destination = obj.get("destination")?.as_str()?.to_owned();
            Some(DeviceStreamEntry {
                device_id: device.id.clone(),
                device_name: device.name.clone(),
                driver: device.driver.clone(),
                call_id,
                channel: obj
                    .get("channel")
                    .and_then(Value::as_u64)
                    .and_then(|n| u16::try_from(n).ok())
                    .filter(|&n| n > 0),
                channel_id: obj
                    .get("channel_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                stream_type: obj
                    .get("stream_type")
                    .and_then(Value::as_str)
                    .unwrap_or("Play")
                    .to_owned(),
                protocol: obj
                    .get("protocol")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                destination,
                ssrc: obj
                    .get("ssrc")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                codec: obj
                    .get("codec")
                    .and_then(Value::as_str)
                    .unwrap_or("H264")
                    .to_owned(),
                media_file: obj
                    .get("media_file")
                    .and_then(Value::as_str)
                    .unwrap_or("builtin")
                    .to_owned(),
                fps: obj.get("fps").and_then(Value::as_u64).unwrap_or(0) as u32,
                bitrate_kbps: obj.get("bitrate_kbps").and_then(Value::as_u64).unwrap_or(0) as u32,
                speed: obj.get("speed").and_then(Value::as_f64).unwrap_or(1.0),
                paused: obj.get("paused").and_then(Value::as_bool).unwrap_or(false),
                frames_sent: obj.get("frames_sent").and_then(Value::as_u64).unwrap_or(0),
                bytes_sent: obj.get("bytes_sent").and_then(Value::as_u64).unwrap_or(0),
                started_at_ms: obj
                    .get("started_at_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                has_audio: obj
                    .get("has_audio")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                fault_active: obj
                    .get("fault_active")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                start_time: obj
                    .get("start_time")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                end_time: obj
                    .get("end_time")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            })
        })
        .collect()
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FaultActionInput {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub packet_loss_pct: Option<f32>,
    #[serde(default)]
    pub burst_loss_len: Option<u8>,
    #[serde(default)]
    pub delay_ms: Option<u32>,
    #[serde(default)]
    pub jitter_ms: Option<u32>,
    #[serde(default)]
    pub drop_keyframes: Option<bool>,
    #[serde(default)]
    pub corrupt_pct: Option<f32>,
    #[serde(default)]
    pub freeze_ms: Option<u64>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SwitchMediaInput {
    #[serde(default)]
    pub channel: Option<u16>,
    #[serde(default)]
    pub sub_stream: bool,
    #[serde(default)]
    pub media_file: Option<String>,
    #[serde(default)]
    pub fps: Option<u32>,
    #[serde(default)]
    pub bitrate_kbps: Option<u32>,
    #[serde(default)]
    pub audio_mode: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PagedDevices {
    pub items: Vec<DeviceWithState>,
    pub total: usize,
    pub page: usize,
    pub page_size: usize,
    pub total_pages: usize,
    pub counts_by_driver: BTreeMap<String, usize>,
    pub counts_by_status: BTreeMap<String, usize>,
    pub total_all: usize,
    pub running_count: usize,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BatchDevicesRequest {
    pub action: String,
    #[serde(default)]
    pub ids: Vec<String>,
    #[serde(default)]
    pub all: bool,
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub params: Option<Value>,
}

fn default_bulk_start_index() -> usize {
    1
}

fn default_port_step() -> u16 {
    1
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BulkCreateDevicesRequest {
    /// Base display name prefix (e.g. "GB相机" -> "GB相机-01", "GB相机-02").
    pub name_prefix: String,
    /// Protocol driver ID (rtsp, gb28181, onvif, itc_nettv, rtmp).
    pub driver: String,
    /// Number of devices to create (1–200).
    pub count: usize,
    /// Starting numeric suffix (default 1).
    #[serde(default = "default_bulk_start_index")]
    pub start_index: usize,
    /// Template configuration object cloned and incremented per device.
    #[serde(default = "empty_config")]
    pub config: Value,
    /// Increment for non-zero port fields per device (default 1; 0 keeps base port).
    #[serde(default = "default_port_step")]
    pub port_step: u16,
    /// Automatically start newly created devices after creation (default false).
    #[serde(default)]
    pub auto_start: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct BulkCreateResult {
    pub created: Vec<DeviceSpec>,
    pub started: usize,
    pub failed: Vec<BatchFailure>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExportDevice {
    pub name: String,
    pub driver: String,
    #[serde(default = "empty_config")]
    pub config: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConfigBundle {
    pub version: u32,
    #[serde(default)]
    pub exported_at_ms: u64,
    #[serde(default)]
    pub app_version: String,
    #[serde(default)]
    pub gb28181: Option<GbSettings>,
    #[serde(default)]
    pub platform: Option<PlatformSettings>,
    #[serde(default)]
    pub devices: Vec<ExportDevice>,
}

fn default_import_mode() -> String {
    "merge".into()
}

fn default_true_bool() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportConfigRequest {
    #[serde(default = "default_import_mode")]
    pub mode: String,
    #[serde(default = "default_true_bool")]
    pub include_settings: bool,
    pub bundle: ConfigBundle,
}

#[derive(Clone, Debug, Serialize)]
pub struct ImportConfigResult {
    pub created: usize,
    pub deleted: usize,
    pub settings_updated: bool,
    pub failed: Vec<BatchFailure>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BatchFailure {
    pub id: String,
    pub name: String,
    pub error: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct BatchResult {
    pub succeeded: usize,
    pub failed: Vec<BatchFailure>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GbAlarmEvent {
    ManualVideo,
    MotionDetection,
    ObjectLeft,
    ObjectRemoved,
    Tripwire,
    Intrusion,
    WrongWay,
    Loitering,
    FlowCount,
    CrowdDensity,
    VideoAnomaly,
    FastMovement,
    DiskFailure,
    FanFailure,
}

impl GbAlarmEvent {
    pub const ALL: [Self; 14] = [
        Self::ManualVideo,
        Self::MotionDetection,
        Self::ObjectLeft,
        Self::ObjectRemoved,
        Self::Tripwire,
        Self::Intrusion,
        Self::WrongWay,
        Self::Loitering,
        Self::FlowCount,
        Self::CrowdDensity,
        Self::VideoAnomaly,
        Self::FastMovement,
        Self::DiskFailure,
        Self::FanFailure,
    ];
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GbAlarmInput {
    /// Preset for the GB/T 28181 alarm method and type.
    pub event_type: GbAlarmEvent,
    /// Source channel number (1-based; defaults to 1).
    pub channel: Option<u16>,
    /// Alarm priority (1 highest to 4 lowest; defaults to 2).
    pub priority: Option<u8>,
    /// Optional alarm description (up to 128 characters).
    pub description: Option<String>,
}

pub const DEFAULT_GB_PLATFORM_ID: &str = "34020000002000000001";
pub const DEFAULT_GB_PORT: u16 = 5060;

pub fn default_gb_transport() -> String {
    "udp".into()
}

pub fn default_gb_port() -> u16 {
    DEFAULT_GB_PORT
}

pub fn default_gb_platform_id() -> String {
    DEFAULT_GB_PLATFORM_ID.into()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct GbSettings {
    #[serde(default)]
    pub upstream_host: String,
    #[serde(default = "default_gb_port")]
    pub upstream_port: u16,
    #[serde(default)]
    pub upstream: String,
    #[serde(default = "default_gb_platform_id")]
    pub platform_id: String,
    #[serde(default)]
    pub domain: String,
    #[serde(default)]
    pub password: String,
    #[serde(default = "default_gb_transport")]
    pub transport: String,
    #[serde(default)]
    pub media_port_min: u16,
    #[serde(default)]
    pub media_port_max: u16,
}

impl GbSettings {
    pub fn normalize(&mut self) {
        self.upstream_host = self.upstream_host.trim().to_owned();
        self.upstream = self.upstream.trim().to_owned();
        self.platform_id = self.platform_id.trim().to_owned();
        self.domain = self.domain.trim().to_owned();
        self.password = self.password.trim().to_owned();
        self.transport = if self.transport.trim().eq_ignore_ascii_case("tcp") {
            "tcp".into()
        } else {
            "udp".into()
        };

        if !self.upstream_host.is_empty() {
            if self.upstream_port == 0 {
                self.upstream_port = DEFAULT_GB_PORT;
            }
            self.upstream = format!("{}:{}", self.upstream_host, self.upstream_port);
        } else if !self.upstream.is_empty() {
            if let Some((host, port_str)) = self.upstream.rsplit_once(':')
                && !host.contains(':')
                && let Ok(port) = port_str.trim().parse::<u16>()
                && port > 0
            {
                self.upstream_host = host.trim().to_owned();
                self.upstream_port = port;
                self.upstream = format!("{}:{}", self.upstream_host, self.upstream_port);
            }
        } else if self.upstream_port == 0 {
            self.upstream_port = DEFAULT_GB_PORT;
        }

        if self.platform_id.is_empty() {
            self.platform_id = DEFAULT_GB_PLATFORM_ID.into();
        }
    }
}

impl Default for GbSettings {
    fn default() -> Self {
        Self {
            upstream_host: String::new(),
            upstream_port: DEFAULT_GB_PORT,
            upstream: String::new(),
            platform_id: default_gb_platform_id(),
            domain: String::new(),
            password: String::new(),
            transport: default_gb_transport(),
            media_port_min: 0,
            media_port_max: 0,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct MediaFileInfo {
    pub id: String,
    pub name: String,
    pub builtin: bool,
    pub size_bytes: u64,
    pub frames: usize,
    pub native_fps: u32,
    pub natural_bitrate_kbps: u32,
    pub video_codec: String,
    pub has_audio: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_codec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_sample_rate: Option<u32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlatformSettings {
    #[serde(default)]
    pub ip: String,
}

impl PlatformSettings {
    pub fn normalize(&mut self) {
        self.ip = self.ip.trim().to_owned();
    }

    pub fn validate(&self) -> Result<(), String> {
        let host = self.ip.trim();
        if host.is_empty() {
            return Ok(());
        }
        if host.len() > 253
            || host.chars().any(char::is_whitespace)
            || host.contains('/')
            || host.contains(':')
            || host.contains('?')
            || host.contains('#')
            || host.contains('@')
        {
            return Err(
                "请输入有效的 IP 地址或主机名（不含协议头和端口，例如 192.168.1.100）".into(),
            );
        }
        if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
            if ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast() {
                return Err("平台 IP 不能为 0.0.0.0、广播或组播地址".into());
            }
            return Ok(());
        }
        let valid_hostname = host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
        if !valid_hostname {
            return Err("请输入有效的 IP 地址或主机名（例如 192.168.1.100）".into());
        }
        Ok(())
    }

    pub fn display_host(&self) -> &str {
        let trimmed = self.ip.trim();
        if trimmed.is_empty() {
            "127.0.0.1"
        } else {
            trimmed
        }
    }

    pub fn configured_host(&self) -> Option<&str> {
        let trimmed = self.ip.trim();
        (!trimmed.is_empty()).then_some(trimmed)
    }
}

pub fn default_mcp_auth_enabled() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_mcp_auth_enabled")]
    pub auth_enabled: bool,
    #[serde(default)]
    pub token: String,
}

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            auth_enabled: true,
            token: String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrafficStats {
    #[serde(default)]
    pub total_bytes_sent: u64,
    #[serde(default)]
    pub total_frames_sent: u64,
}

#[derive(Debug, Default)]
pub struct TrafficMeter {
    bytes_sent: AtomicU64,
    frames_sent: AtomicU64,
}

impl TrafficMeter {
    pub fn new(initial: TrafficStats) -> Self {
        Self {
            bytes_sent: AtomicU64::new(initial.total_bytes_sent),
            frames_sent: AtomicU64::new(initial.total_frames_sent),
        }
    }

    pub fn record(&self, frames: u64, bytes: u64) {
        if frames > 0 {
            self.frames_sent.fetch_add(frames, Ordering::Relaxed);
        }
        if bytes > 0 {
            self.bytes_sent.fetch_add(bytes, Ordering::Relaxed);
        }
    }

    pub fn snapshot(&self) -> TrafficStats {
        TrafficStats {
            total_bytes_sent: self.bytes_sent.load(Ordering::Relaxed),
            total_frames_sent: self.frames_sent.load(Ordering::Relaxed),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConnectedPeer {
    pub ip: String,
    pub remote_addr: String,
    pub protocol: String,
    pub role: String,
    pub active: bool,
    pub connected_at_ms: u64,
    pub last_seen_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

use std::collections::BTreeMap;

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
}

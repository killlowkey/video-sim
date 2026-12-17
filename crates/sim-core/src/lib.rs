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

pub fn default_gb_transport() -> String {
    "udp".into()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct GbSettings {
    #[serde(default)]
    pub upstream: String,
    #[serde(default)]
    pub platform_id: String,
    #[serde(default)]
    pub domain: String,
    #[serde(default)]
    pub password: String,
    #[serde(default = "default_gb_transport")]
    pub transport: String,
}

impl Default for GbSettings {
    fn default() -> Self {
        Self {
            upstream: String::new(),
            platform_id: String::new(),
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

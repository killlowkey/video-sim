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

#[derive(Debug, Serialize)]
pub struct RuntimeSnapshot {
    pub status: String,
    pub details: Value,
}

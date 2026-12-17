use super::*;
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// An in-process reference driver. It performs no external I/O.
pub struct TemplateDriver;

struct TemplateDevice {
    since: Instant,
    pings: AtomicU64,
    label: String,
}

#[async_trait]
impl ProtocolDriver for TemplateDriver {
    fn descriptor(&self) -> DriverDescriptor {
        DriverDescriptor {
            id: "custom_sdk".into(),
            name: "自研 SDK 示例".into(),
            description: "本地参考驱动，用于验证驱动注册、设备生命周期和动作调用。".into(),
            config_schema: json!({
                "type": "object", "additionalProperties": false,
                "properties": {"label": {"type": "string", "maxLength": 80}}
            }),
            actions: vec![ActionDescriptor {
                id: "ping".into(),
                description: "记录一次本地模拟动作并返回当前计数。".into(),
                input_schema: json!({"type":"object", "additionalProperties":false}),
            }],
        }
    }

    fn validate(&self, config: &Value) -> Result<(), DriverError> {
        if config.as_object().is_some_and(|fields| {
            fields.iter().all(|(key, value)| {
                key == "label" && value.as_str().is_some_and(|s| s.chars().count() <= 80)
            })
        }) {
            Ok(())
        } else {
            Err(DriverError::Invalid(
                "配置仅接受可选的 label 字符串（最多 80 字符）".into(),
            ))
        }
    }

    async fn start(&self, spec: DeviceSpec) -> Result<Box<dyn DeviceInstance>, DriverError> {
        self.validate(&spec.config)?;
        Ok(Box::new(TemplateDevice {
            since: Instant::now(),
            pings: AtomicU64::new(0),
            label: spec.config["label"]
                .as_str()
                .unwrap_or(&spec.name)
                .to_owned(),
        }))
    }
}

#[async_trait]
impl DeviceInstance for TemplateDevice {
    async fn snapshot(&self) -> RuntimeSnapshot {
        RuntimeSnapshot {
            status: "running".into(),
            details: json!({"label": self.label, "pings": self.pings.load(Ordering::Relaxed), "uptime_ms": self.since.elapsed().as_millis() as u64}),
        }
    }

    async fn action(&self, action: &str, params: Value) -> Result<Value, DriverError> {
        if action != "ping" {
            return Err(DriverError::Unsupported("未声明的动作".into()));
        }
        if params.as_object().is_none_or(|fields| !fields.is_empty()) {
            return Err(DriverError::Invalid("ping 参数必须是空对象".into()));
        }
        Ok(json!({"pings": self.pings.fetch_add(1, Ordering::Relaxed) + 1}))
    }

    async fn stop(&self) -> Result<(), DriverError> {
        Ok(())
    }
}

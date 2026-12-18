//! Driver contract for trusted, statically linked simulator extensions.

mod template;

pub use async_trait::async_trait;
pub use sim_core::*;
pub use template::TemplateDriver;

use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};

#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Unsupported(String),
    #[error("{0}")]
    Runtime(String),
}

#[async_trait]
pub trait ProtocolDriver: Send + Sync {
    fn descriptor(&self) -> DriverDescriptor;
    fn validate(&self, config: &Value) -> Result<(), DriverError>;
    async fn start(&self, spec: DeviceSpec) -> Result<Box<dyn DeviceInstance>, DriverError>;

    /// Start a device with previously persisted per-channel online states (1-based order).
    /// Drivers supporting per-channel availability override this to apply states before
    /// accepting connections or publishing streams.
    async fn start_with_channel_online(
        &self,
        spec: DeviceSpec,
        _channel_online: Option<&[bool]>,
    ) -> Result<Box<dyn DeviceInstance>, DriverError> {
        self.start(spec).await
    }
}

/// A driver must release its resources on drop as well as on explicit shutdown.
#[async_trait]
pub trait DeviceInstance: Send + Sync {
    async fn snapshot(&self) -> RuntimeSnapshot;
    async fn action(&self, action: &str, params: Value) -> Result<Value, DriverError>;
    async fn stop(&self) -> Result<(), DriverError>;

    /// Stop a single active media stream (by call_id / session ID) without stopping the device.
    async fn stop_stream(&self, _call_id: &str) -> Result<bool, DriverError> {
        Ok(false)
    }

    /// Optional resolved runtime config fields (such as OS-allocated random ports)
    /// that the engine should persist when those fields were unset or zero.
    fn resolved_config_patch(&self) -> Option<Value> {
        None
    }
}

#[derive(Default)]
pub struct DriverRegistry(BTreeMap<String, (DriverDescriptor, Arc<dyn ProtocolDriver>)>);

impl DriverRegistry {
    pub fn register(&mut self, driver: Arc<dyn ProtocolDriver>) -> Result<(), DriverError> {
        let descriptor = driver.descriptor();
        let id = &descriptor.id;
        if id.is_empty()
            || id.len() > 48
            || !id
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
            || self.0.contains_key(id)
        {
            return Err(DriverError::Invalid(format!(
                "invalid or duplicate driver ID: {id}"
            )));
        }
        self.0.insert(id.clone(), (descriptor, driver));
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<&Arc<dyn ProtocolDriver>> {
        self.0.get(id).map(|(_, driver)| driver)
    }

    pub fn descriptors(&self) -> Vec<DriverDescriptor> {
        self.0
            .values()
            .map(|(descriptor, _)| descriptor.clone())
            .collect()
    }

    pub fn action_allowed(&self, driver: &str, action: &str) -> bool {
        self.0
            .get(driver)
            .is_some_and(|(descriptor, _)| descriptor.actions.iter().any(|item| item.id == action))
    }
}

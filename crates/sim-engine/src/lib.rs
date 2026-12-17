use serde_json::{Value, json};
use sim_db::Repository;
use sim_sdk::{
    CreateDevice, DeviceInstance, DeviceSpec, DriverDescriptor, DriverError, DriverRegistry,
    RuntimeSnapshot,
};
use std::collections::HashMap;
use tokio::sync::Mutex;

const MAX_RUNNING: usize = 32;
const MAX_DEVICES: usize = 256;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("设备不存在")]
    Missing,
    #[error("{0}")]
    Conflict(&'static str),
    #[error(transparent)]
    Driver(#[from] DriverError),
    #[error("数据库操作失败")]
    Storage(#[source] sea_orm::DbErr),
}

impl From<sea_orm::DbErr> for Error {
    fn from(err: sea_orm::DbErr) -> Self {
        tracing::error!(%err, "database operation failed");
        Self::Storage(err)
    }
}

type Instances = HashMap<String, Box<dyn DeviceInstance>>;

pub struct Engine {
    registry: DriverRegistry,
    repo: Repository,
    // Lifecycle transitions and actions share this lock so start/stop/delete cannot race.
    lifecycle: Mutex<Lifecycle>,
}

#[derive(Default)]
struct Lifecycle {
    closing: bool,
    running: Instances,
}

impl Engine {
    pub fn new(registry: DriverRegistry, repo: Repository) -> Self {
        Self {
            registry,
            repo,
            lifecycle: Mutex::new(Lifecycle::default()),
        }
    }

    pub fn drivers(&self) -> Vec<DriverDescriptor> {
        self.registry.descriptors()
    }

    pub async fn list(&self) -> Result<Vec<DeviceSpec>, Error> {
        Ok(self.repo.list().await?)
    }

    pub async fn create(&self, mut input: CreateDevice) -> Result<DeviceSpec, Error> {
        let lifecycle = self.lifecycle.lock().await;
        if lifecycle.closing {
            return Err(Error::Conflict("服务正在停止"));
        }
        input.name = input.name.trim().to_owned();
        if !(1..=80).contains(&input.name.chars().count())
            || input.name.chars().any(char::is_control)
        {
            return Err(DriverError::Invalid("设备名称须为 1–80 个可见字符".into()).into());
        }
        self.registry
            .get(&input.driver)
            .ok_or_else(|| DriverError::Invalid("未知设备驱动".into()))?
            .validate(&input.config)?;
        if self.repo.list().await?.len() >= MAX_DEVICES {
            return Err(Error::Conflict("已达到设备数量上限"));
        }
        let device = self.repo.create(input).await?;
        Ok(device)
    }

    pub async fn start(&self, id: &str) -> Result<RuntimeSnapshot, Error> {
        let mut lifecycle = self.lifecycle.lock().await;
        if lifecycle.closing {
            return Err(Error::Conflict("服务正在停止"));
        }
        if let Some(instance) = lifecycle.running.get(id) {
            return Ok(instance.snapshot().await);
        }
        if lifecycle.running.len() >= MAX_RUNNING {
            return Err(Error::Conflict("已达到运行设备数量上限"));
        }
        let spec = self.repo.get(id).await?.ok_or(Error::Missing)?;
        let driver = self
            .registry
            .get(&spec.driver)
            .ok_or_else(|| DriverError::Unsupported("设备驱动当前不可用".into()))?;
        let instance = driver.start(spec).await?;
        let result = instance.snapshot().await;
        lifecycle.running.insert(id.to_owned(), instance);
        Ok(result)
    }

    pub async fn snapshot(&self, id: &str) -> Result<RuntimeSnapshot, Error> {
        let lifecycle = self.lifecycle.lock().await;
        if let Some(instance) = lifecycle.running.get(id) {
            return Ok(instance.snapshot().await);
        }
        self.repo.get(id).await?.ok_or(Error::Missing)?;
        Ok(stopped())
    }

    pub async fn stop(&self, id: &str) -> Result<RuntimeSnapshot, Error> {
        let mut lifecycle = self.lifecycle.lock().await;
        self.repo.get(id).await?.ok_or(Error::Missing)?;
        stop_instance(&mut lifecycle.running, id).await?;
        Ok(stopped())
    }

    pub async fn delete(&self, id: &str) -> Result<(), Error> {
        let mut lifecycle = self.lifecycle.lock().await;
        stop_instance(&mut lifecycle.running, id).await?;
        if self.repo.delete(id).await? {
            Ok(())
        } else {
            Err(Error::Missing)
        }
    }

    pub async fn action(&self, id: &str, action: &str, params: Value) -> Result<Value, Error> {
        let lifecycle = self.lifecycle.lock().await;
        let spec = self.repo.get(id).await?.ok_or(Error::Missing)?;
        if !self.registry.action_allowed(&spec.driver, action) {
            return Err(DriverError::Unsupported("驱动没有声明该动作".into()).into());
        }
        let instance = lifecycle
            .running
            .get(id)
            .ok_or(Error::Conflict("设备尚未启动"))?;
        Ok(instance.action(action, params).await?)
    }

    pub async fn shutdown(&self) {
        let mut lifecycle = self.lifecycle.lock().await;
        lifecycle.closing = true;
        for (id, instance) in lifecycle.running.drain() {
            if let Err(err) = instance.stop().await {
                tracing::warn!(%id, %err, "device shutdown failed");
            }
        }
    }
}

async fn stop_instance(running: &mut Instances, id: &str) -> Result<(), DriverError> {
    if let Some(instance) = running.get(id) {
        instance.stop().await?;
        running.remove(id);
    }
    Ok(())
}

fn stopped() -> RuntimeSnapshot {
    RuntimeSnapshot {
        status: "stopped".into(),
        details: json!({}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sim_sdk::TemplateDriver;
    use std::sync::Arc;

    #[tokio::test]
    async fn model_lifecycle_and_action_share_state() {
        let mut registry = DriverRegistry::default();
        registry.register(Arc::new(TemplateDriver)).unwrap();
        let engine = Engine::new(registry, Repository::in_memory().await.unwrap());
        let d = engine
            .create(CreateDevice {
                name: "虚拟设备".into(),
                driver: "custom_sdk".into(),
                config: json!({}),
            })
            .await
            .unwrap();
        assert!(matches!(
            engine.action(&d.id, "ping", json!({})).await,
            Err(Error::Conflict(_))
        ));
        assert_eq!(engine.start(&d.id).await.unwrap().status, "running");
        assert_eq!(
            engine.action(&d.id, "ping", json!({})).await.unwrap()["pings"],
            1
        );
        assert_eq!(engine.start(&d.id).await.unwrap().details["pings"], 1);
        assert!(engine.action(&d.id, "unknown", json!({})).await.is_err());
        assert_eq!(engine.stop(&d.id).await.unwrap().status, "stopped");
        engine.delete(&d.id).await.unwrap();
        assert!(engine.list().await.unwrap().is_empty());
    }
}

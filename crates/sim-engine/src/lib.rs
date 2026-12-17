use serde_json::{Value, json};
use sim_db::Repository;
use sim_sdk::{
    CreateDevice, DeviceInstance, DeviceSpec, DeviceWithState, DriverDescriptor, DriverError,
    DriverRegistry, PagedDevices, RuntimeSnapshot, UpdateDevice,
};
use std::collections::{BTreeMap, HashMap};
use tokio::sync::Mutex;

const MAX_RUNNING: usize = 256;
const MAX_DEVICES: usize = 2000;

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

    pub async fn list_paged(
        &self,
        page: usize,
        page_size: usize,
        driver: Option<&str>,
        query: Option<&str>,
    ) -> Result<PagedDevices, Error> {
        let all = self.repo.list().await?;
        let total_all = all.len();
        let mut counts_by_driver: BTreeMap<String, usize> = BTreeMap::new();
        for d in &all {
            *counts_by_driver.entry(d.driver.clone()).or_insert(0) += 1;
        }

        let driver_filter = driver.map(str::trim).filter(|s| !s.is_empty());
        let term = query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);

        let filtered: Vec<DeviceSpec> = all
            .into_iter()
            .filter(|d| {
                if let Some(df) = driver_filter
                    && d.driver != df
                {
                    return false;
                }
                if let Some(ref q) = term {
                    let config_text = d.config.to_string().to_lowercase();
                    return d.name.to_lowercase().contains(q)
                        || d.id.to_lowercase().contains(q)
                        || d.driver.to_lowercase().contains(q)
                        || config_text.contains(q);
                }
                true
            })
            .collect();

        let page_size = page_size.clamp(1, 200);
        let total = filtered.len();
        let total_pages = total.div_ceil(page_size).max(1);
        let page = page.clamp(1, total_pages);
        let start = (page - 1) * page_size;
        let slice = if start < total {
            &filtered[start..(start + page_size).min(total)]
        } else {
            &[]
        };

        let lifecycle = self.lifecycle.lock().await;
        let running_count = lifecycle.running.len();
        let mut items = Vec::with_capacity(slice.len());
        for spec in slice {
            let state = if let Some(instance) = lifecycle.running.get(&spec.id) {
                instance.snapshot().await
            } else {
                stopped()
            };
            items.push(DeviceWithState {
                id: spec.id.clone(),
                name: spec.name.clone(),
                driver: spec.driver.clone(),
                config: spec.config.clone(),
                state,
            });
        }

        Ok(PagedDevices {
            items,
            total,
            page,
            page_size,
            total_pages,
            counts_by_driver,
            total_all,
            running_count,
        })
    }

    pub async fn create(&self, mut input: CreateDevice) -> Result<DeviceSpec, Error> {
        let lifecycle = self.lifecycle.lock().await;
        if lifecycle.closing {
            return Err(Error::Conflict("服务正在停止"));
        }
        input.name = validate_name(&input.name)?;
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

    pub async fn update(&self, id: &str, input: UpdateDevice) -> Result<DeviceSpec, Error> {
        let mut lifecycle = self.lifecycle.lock().await;
        if lifecycle.closing {
            return Err(Error::Conflict("服务正在停止"));
        }
        let existing = self.repo.get(id).await?.ok_or(Error::Missing)?;
        let next_name = match input.name {
            Some(name) => validate_name(&name)?,
            None => existing.name,
        };
        let next_config = input.config.unwrap_or(existing.config);
        let driver = self
            .registry
            .get(&existing.driver)
            .ok_or_else(|| DriverError::Invalid("未知设备驱动".into()))?;
        driver.validate(&next_config)?;

        let was_running = lifecycle.running.contains_key(id);
        if was_running {
            stop_instance(&mut lifecycle.running, id).await?;
        }
        let updated = self
            .repo
            .update(id, next_name, next_config)
            .await?
            .ok_or(Error::Missing)?;
        if was_running && let Ok(instance) = driver.start(updated.clone()).await {
            lifecycle.running.insert(id.to_owned(), instance);
        }
        Ok(updated)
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

    pub async fn get_setting(&self, key: &str) -> Result<Option<Value>, Error> {
        Ok(self.repo.get_setting(key).await?)
    }

    pub async fn set_setting(&self, key: &str, value: Value) -> Result<(), Error> {
        Ok(self.repo.set_setting(key, value).await?)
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

fn validate_name(raw: &str) -> Result<String, DriverError> {
    let trimmed = raw.trim().to_owned();
    if !(1..=80).contains(&trimmed.chars().count()) || trimmed.chars().any(char::is_control) {
        return Err(DriverError::Invalid("设备名称须为 1–80 个可见字符".into()));
    }
    Ok(trimmed)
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

        let updated = engine
            .update(
                &d.id,
                UpdateDevice {
                    name: Some("改名设备".into()),
                    config: Some(json!({"label": "v2"})),
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.name, "改名设备");
        assert_eq!(engine.snapshot(&d.id).await.unwrap().details["label"], "v2");

        let paged = engine.list_paged(1, 10, None, Some("改名")).await.unwrap();
        assert_eq!(paged.total, 1);
        assert_eq!(paged.items[0].name, "改名设备");

        assert_eq!(engine.stop(&d.id).await.unwrap().status, "stopped");
        engine.delete(&d.id).await.unwrap();
        assert!(engine.list().await.unwrap().is_empty());
    }
}

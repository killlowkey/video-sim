use serde_json::{Value, json};
use sim_db::Repository;
use sim_sdk::{
    BatchDevicesRequest, BatchFailure, BatchResult, BulkCreateDevicesRequest, BulkCreateResult,
    CreateDevice, DeviceInstance, DeviceSpec, DeviceWithState, DriverDescriptor, DriverError,
    DriverRegistry, PagedDevices, RuntimeSnapshot, UpdateDevice,
};
use std::collections::{BTreeMap, HashMap};
use tokio::sync::Mutex;

const MAX_RUNNING: usize = 256;
const MAX_DEVICES: usize = 2000;
const RUNNING_DEVICES_KEY: &str = "running_devices";
const CHANNEL_ONLINE_KEY: &str = "channel_online";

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
    channel_online: Option<BTreeMap<String, Vec<bool>>>,
}

fn normalized_status(raw: &str) -> &'static str {
    match raw.to_ascii_lowercase().as_str() {
        "running" => "running",
        "starting" | "stopping" => "starting",
        _ => "stopped",
    }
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

    pub async fn list_all_with_state(&self) -> Result<Vec<DeviceWithState>, Error> {
        let all = self.repo.list().await?;
        let lifecycle = self.lifecycle.lock().await;
        let mut out = Vec::with_capacity(all.len());
        for spec in all {
            let state = if let Some(instance) = lifecycle.running.get(&spec.id) {
                instance.snapshot().await
            } else {
                stopped()
            };
            out.push(DeviceWithState {
                id: spec.id,
                name: spec.name,
                driver: spec.driver,
                config: spec.config,
                state,
            });
        }
        Ok(out)
    }

    pub async fn get_with_state(&self, id: &str) -> Result<DeviceWithState, Error> {
        let spec = self.repo.get(id).await?.ok_or(Error::Missing)?;
        let lifecycle = self.lifecycle.lock().await;
        let state = if let Some(instance) = lifecycle.running.get(id) {
            instance.snapshot().await
        } else {
            stopped()
        };
        Ok(DeviceWithState {
            id: spec.id,
            name: spec.name,
            driver: spec.driver,
            config: spec.config,
            state,
        })
    }

    pub async fn list_paged(
        &self,
        page: usize,
        page_size: usize,
        driver: Option<&str>,
        status: Option<&str>,
        query: Option<&str>,
    ) -> Result<PagedDevices, Error> {
        let all = self.repo.list().await?;
        let total_all = all.len();
        let mut counts_by_driver: BTreeMap<String, usize> = BTreeMap::new();
        let mut counts_by_status: BTreeMap<String, usize> = BTreeMap::from([
            ("running".into(), 0),
            ("starting".into(), 0),
            ("stopped".into(), 0),
        ]);

        let lifecycle = self.lifecycle.lock().await;
        let mut enriched = Vec::with_capacity(all.len());
        let mut running_count = 0usize;

        for spec in all {
            *counts_by_driver.entry(spec.driver.clone()).or_insert(0) += 1;
            let state = if let Some(instance) = lifecycle.running.get(&spec.id) {
                instance.snapshot().await
            } else {
                stopped()
            };
            let bucket = normalized_status(&state.status);
            *counts_by_status.entry(bucket.into()).or_insert(0) += 1;
            if bucket == "running" || bucket == "starting" {
                running_count += 1;
            }
            enriched.push((spec, state, bucket));
        }
        drop(lifecycle);

        let driver_filter = driver.map(str::trim).filter(|s| !s.is_empty());
        let status_filter = status
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let term = query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);

        let filtered: Vec<DeviceWithState> = enriched
            .into_iter()
            .filter(|(d, _, bucket)| {
                if let Some(df) = driver_filter
                    && d.driver != df
                {
                    return false;
                }
                if let Some(ref sf) = status_filter
                    && bucket != sf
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
            .map(|(spec, state, _)| DeviceWithState {
                id: spec.id,
                name: spec.name,
                driver: spec.driver,
                config: spec.config,
                state,
            })
            .collect();

        let page_size = page_size.clamp(1, 200);
        let total = filtered.len();
        let total_pages = total.div_ceil(page_size).max(1);
        let page = page.clamp(1, total_pages);
        let start = (page - 1) * page_size;
        let items = if start < total {
            filtered[start..(start + page_size).min(total)].to_vec()
        } else {
            Vec::new()
        };

        Ok(PagedDevices {
            items,
            total,
            page,
            page_size,
            total_pages,
            counts_by_driver,
            counts_by_status,
            total_all,
            running_count,
        })
    }

    pub async fn batch(&self, req: BatchDevicesRequest) -> Result<BatchResult, Error> {
        let action = req.action.trim().to_ascii_lowercase();
        if !matches!(
            action.as_str(),
            "start" | "stop" | "delete" | "set_fault_profile"
        ) {
            return Err(DriverError::Invalid(
                "批量操作仅支持 start、stop、delete 或 set_fault_profile".into(),
            )
            .into());
        }

        let targets: Vec<DeviceSpec> = if req.all {
            let paged = self
                .list_paged(
                    1,
                    MAX_DEVICES,
                    req.driver.as_deref(),
                    req.status.as_deref(),
                    req.q.as_deref(),
                )
                .await?;
            paged
                .items
                .into_iter()
                .map(|d| DeviceSpec {
                    id: d.id,
                    name: d.name,
                    driver: d.driver,
                    config: d.config,
                })
                .collect()
        } else {
            let all = self.repo.list().await?;
            let id_set: std::collections::HashSet<&str> =
                req.ids.iter().map(String::as_str).collect();
            all.into_iter()
                .filter(|d| id_set.contains(d.id.as_str()))
                .collect()
        };

        let mut succeeded = 0usize;
        let mut failed = Vec::new();
        let fault_params = req.params.unwrap_or_else(|| json!({}));

        for dev in targets {
            let outcome = match action.as_str() {
                "start" => self.start(&dev.id).await.map(|_| ()),
                "stop" => self.stop(&dev.id).await.map(|_| ()),
                "delete" => self.delete(&dev.id).await,
                "set_fault_profile" => self
                    .action(&dev.id, "set_fault_profile", fault_params.clone())
                    .await
                    .map(|_| ()),
                _ => Ok(()),
            };
            match outcome {
                Ok(()) => succeeded += 1,
                Err(err) => failed.push(BatchFailure {
                    id: dev.id,
                    name: dev.name,
                    error: err.to_string(),
                }),
            }
        }

        Ok(BatchResult { succeeded, failed })
    }

    pub fn validate_create_input(
        &self,
        name: &str,
        driver: &str,
        config: &Value,
    ) -> Result<String, Error> {
        let valid_name = validate_name(name)?;
        self.registry
            .get(driver)
            .ok_or_else(|| DriverError::Invalid(format!("未知设备驱动: {driver}")))?
            .validate(config)?;
        Ok(valid_name)
    }

    pub async fn bulk_create(
        &self,
        req: BulkCreateDevicesRequest,
    ) -> Result<BulkCreateResult, Error> {
        const MAX_BULK_COUNT: usize = 200;
        let prefix = validate_name(&req.name_prefix)?;
        if req.count == 0 || req.count > MAX_BULK_COUNT {
            return Err(
                DriverError::Invalid(format!("批量创建数量须在 1–{MAX_BULK_COUNT} 之间")).into(),
            );
        }
        let driver = self
            .registry
            .get(&req.driver)
            .ok_or_else(|| DriverError::Invalid("未知设备驱动".into()))?;

        let existing = self.repo.list().await?;
        if existing.len().saturating_add(req.count) > MAX_DEVICES {
            return Err(Error::Conflict("批量创建将超过设备数量上限"));
        }

        let used_gb_ids: std::collections::HashSet<String> = existing
            .iter()
            .filter(|d| d.driver == "gb28181")
            .filter_map(|d| {
                d.config
                    .get("device_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .collect();

        let base_obj = match &req.config {
            Value::Object(map) => map.clone(),
            Value::Null => serde_json::Map::new(),
            _ => {
                return Err(DriverError::Invalid("设备配置模板必须为 JSON 对象".into()).into());
            }
        };

        let last_num = req.start_index.saturating_add(req.count.saturating_sub(1));
        let pad_width = if last_num >= 1000 {
            4
        } else if last_num >= 100 {
            3
        } else {
            2
        };

        // Pre-compute and validate all device specs before persisting anything
        let mut specs_to_create: Vec<CreateDevice> = Vec::with_capacity(req.count);
        let mut next_auto_gb_id: u128 = if req.driver == "gb28181" {
            if let Some(raw) = base_obj.get("device_id").and_then(Value::as_str)
                && raw.len() == 20
                && raw.bytes().all(|b| b.is_ascii_digit())
                && let Ok(parsed) = raw.parse::<u128>()
            {
                parsed
            } else {
                34020000001320000000u128.saturating_add(req.start_index as u128)
            }
        } else {
            0
        };
        let mut reserved_gb_ids = used_gb_ids;

        for i in 0..req.count {
            let num = req.start_index.saturating_add(i);
            let suffix = format!("{num:0pad_width$}");
            let mut name = format!("{prefix}-{suffix}");
            if name.chars().count() > 80 {
                let trim_len = 80usize.saturating_sub(suffix.len() + 1);
                let trimmed: String = prefix.chars().take(trim_len).collect();
                name = format!("{trimmed}-{suffix}");
            }
            let valid_name = validate_name(&name)?;

            let mut cfg = base_obj.clone();

            // Increment non-zero port fields when port_step > 0
            if req.port_step > 0 && i > 0 {
                let delta = u64::from(req.port_step).saturating_mul(i as u64);
                for key in ["port", "rtsp_port"] {
                    if let Some(base_port) = cfg.get(key).and_then(Value::as_u64)
                        && base_port > 0
                    {
                        let next_port = base_port.saturating_add(delta);
                        if next_port > 65535 {
                            return Err(DriverError::Invalid(format!(
                                "端口 {key} 递增后超出 65535（第 {} 台）",
                                i + 1
                            ))
                            .into());
                        }
                        cfg.insert(key.into(), json!(next_port));
                    }
                }
            }

            // Driver-specific smart auto-increment
            match req.driver.as_str() {
                "gb28181" => {
                    let mut candidate = next_auto_gb_id;
                    let mut formatted = format!("{candidate:020}");
                    while reserved_gb_ids.contains(&formatted) {
                        candidate = candidate.saturating_add(1);
                        formatted = format!("{candidate:020}");
                    }
                    reserved_gb_ids.insert(formatted.clone());
                    next_auto_gb_id = candidate.saturating_add(1);
                    cfg.insert("device_id".into(), json!(formatted));
                }
                "rtmp" => {
                    if req.count > 1
                        && let Some(base_key) = cfg.get("stream_key").and_then(Value::as_str)
                        && !base_key.trim().is_empty()
                    {
                        cfg.insert(
                            "stream_key".into(),
                            json!(format!("{}-{suffix}", base_key.trim())),
                        );
                    }
                }
                "itc_nettv" => {
                    if req.count > 1
                        && let Some(base_sn) = cfg.get("serial_number").and_then(Value::as_str)
                        && !base_sn.trim().is_empty()
                    {
                        cfg.insert(
                            "serial_number".into(),
                            json!(format!("{}-{suffix}", base_sn.trim())),
                        );
                    }
                }
                _ => {}
            }

            let cfg_val = Value::Object(cfg);
            driver.validate(&cfg_val)?;
            specs_to_create.push(CreateDevice {
                name: valid_name,
                driver: req.driver.clone(),
                config: cfg_val,
            });
        }

        let mut created = Vec::with_capacity(specs_to_create.len());
        {
            let lifecycle = self.lifecycle.lock().await;
            if lifecycle.closing {
                return Err(Error::Conflict("服务正在停止"));
            }
            for item in specs_to_create {
                let spec = self.repo.create(item).await?;
                created.push(spec);
            }
        }

        let mut started = 0usize;
        let mut failed = Vec::new();
        if req.auto_start {
            for dev in &created {
                match self.start(&dev.id).await {
                    Ok(_) => started += 1,
                    Err(err) => failed.push(BatchFailure {
                        id: dev.id.clone(),
                        name: dev.name.clone(),
                        error: err.to_string(),
                    }),
                }
            }
        }

        Ok(BulkCreateResult {
            created,
            started,
            failed,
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
        let next_config = match input.config {
            Some(cfg) => preserve_pinned_ports(&existing.config, cfg),
            None => existing.config.clone(),
        };
        let driver = self
            .registry
            .get(&existing.driver)
            .ok_or_else(|| DriverError::Invalid("未知设备驱动".into()))?;
        driver.validate(&next_config)?;

        let was_running = lifecycle.running.contains_key(id);
        if was_running {
            if let Some(instance) = lifecycle.running.get(id) {
                let snap = instance.snapshot().await;
                self.sync_channel_online(&mut lifecycle, id, &snap).await;
            }
            stop_instance(&mut lifecycle.running, id).await?;
        }
        let mut updated = self
            .repo
            .update(id, next_name, next_config)
            .await?
            .ok_or(Error::Missing)?;
        if was_running {
            let saved_online = self.saved_channel_online(&mut lifecycle, id).await;
            if let Ok(instance) = driver
                .start_with_channel_online(updated.clone(), saved_online.as_deref())
                .await
            {
                if let Some(pinned) =
                    merge_pinned_config(&updated.config, instance.resolved_config_patch())
                    && let Ok(Some(saved)) =
                        self.repo.update(id, updated.name.clone(), pinned).await
                {
                    updated = saved;
                }
                let snap = instance.snapshot().await;
                self.sync_channel_online(&mut lifecycle, id, &snap).await;
                lifecycle.running.insert(id.to_owned(), instance);
            } else {
                self.persist_running_ids(&lifecycle.running).await;
            }
        }
        Ok(updated)
    }

    pub async fn start(&self, id: &str) -> Result<RuntimeSnapshot, Error> {
        self.start_inner(id, true).await
    }

    async fn start_inner(&self, id: &str, persist: bool) -> Result<RuntimeSnapshot, Error> {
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
        let saved_online = self.saved_channel_online(&mut lifecycle, id).await;
        let instance = driver
            .start_with_channel_online(spec.clone(), saved_online.as_deref())
            .await?;
        if let Some(pinned) = merge_pinned_config(&spec.config, instance.resolved_config_patch()) {
            let _ = self.repo.update(&spec.id, spec.name, pinned).await;
        }
        let result = instance.snapshot().await;
        self.sync_channel_online(&mut lifecycle, id, &result).await;
        lifecycle.running.insert(id.to_owned(), instance);
        if persist {
            self.persist_running_ids(&lifecycle.running).await;
        }
        Ok(result)
    }

    pub async fn restore_running(&self) -> (usize, usize) {
        let saved: Vec<String> = match self.repo.get_setting(RUNNING_DEVICES_KEY).await {
            Ok(Some(val)) => serde_json::from_value(val).unwrap_or_default(),
            Ok(None) => return (0, 0),
            Err(err) => {
                tracing::warn!(%err, "failed to read saved running devices");
                return (0, 0);
            }
        };
        if saved.is_empty() {
            return (0, 0);
        }
        let total = saved.len();
        let mut restored = 0usize;
        for id in &saved {
            match self.start_inner(id, false).await {
                Ok(_) => restored += 1,
                Err(Error::Missing) => {
                    tracing::debug!(%id, "skipping deleted device during startup restore");
                }
                Err(err) => {
                    tracing::warn!(%id, %err, "failed to restore previously running device");
                }
            }
        }
        {
            let lifecycle = self.lifecycle.lock().await;
            self.persist_running_ids(&lifecycle.running).await;
        }
        tracing::info!(restored, total, "restored previously running devices");
        (restored, total)
    }

    async fn persist_running_ids(&self, running: &Instances) {
        let mut ids: Vec<String> = running.keys().cloned().collect();
        ids.sort();
        if let Err(err) = self.repo.set_setting(RUNNING_DEVICES_KEY, json!(ids)).await {
            tracing::warn!(%err, "failed to persist running devices state");
        }
    }

    async fn channel_online_map<'a>(
        &self,
        lifecycle: &'a mut Lifecycle,
    ) -> &'a mut BTreeMap<String, Vec<bool>> {
        if lifecycle.channel_online.is_none() {
            let loaded = match self.repo.get_setting(CHANNEL_ONLINE_KEY).await {
                Ok(Some(val)) => serde_json::from_value(val).unwrap_or_default(),
                Ok(None) => BTreeMap::new(),
                Err(err) => {
                    tracing::warn!(%err, "failed to read saved channel online states");
                    BTreeMap::new()
                }
            };
            lifecycle.channel_online = Some(loaded);
        }
        lifecycle.channel_online.as_mut().unwrap()
    }

    async fn saved_channel_online(&self, lifecycle: &mut Lifecycle, id: &str) -> Option<Vec<bool>> {
        self.channel_online_map(lifecycle).await.get(id).cloned()
    }

    async fn persist_channel_online_map(&self, map: &BTreeMap<String, Vec<bool>>) {
        if let Err(err) = self.repo.set_setting(CHANNEL_ONLINE_KEY, json!(map)).await {
            tracing::warn!(%err, "failed to persist channel online states");
        }
    }

    async fn sync_channel_online(
        &self,
        lifecycle: &mut Lifecycle,
        id: &str,
        snapshot: &RuntimeSnapshot,
    ) {
        let Some(states) = extract_channel_online(snapshot) else {
            return;
        };
        let map = self.channel_online_map(lifecycle).await;
        let changed = if states.iter().all(|&online| online) {
            map.remove(id).is_some()
        } else if map.get(id) != Some(&states) {
            map.insert(id.to_owned(), states);
            true
        } else {
            false
        };
        if changed {
            self.persist_channel_online_map(map).await;
        }
    }

    async fn remove_channel_online(&self, lifecycle: &mut Lifecycle, id: &str) {
        let map = self.channel_online_map(lifecycle).await;
        if map.remove(id).is_some() {
            self.persist_channel_online_map(map).await;
        }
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
        if let Some(instance) = lifecycle.running.get(id) {
            let snap = instance.snapshot().await;
            self.sync_channel_online(&mut lifecycle, id, &snap).await;
        }
        stop_instance(&mut lifecycle.running, id).await?;
        self.persist_running_ids(&lifecycle.running).await;
        Ok(stopped())
    }

    pub async fn stop_stream(&self, id: &str, call_id: &str) -> Result<bool, Error> {
        let call_id = call_id.trim();
        if call_id.is_empty() {
            return Err(DriverError::Invalid("推流标识 (call_id) 不能为空".into()).into());
        }
        let mut lifecycle = self.lifecycle.lock().await;
        self.repo.get(id).await?.ok_or(Error::Missing)?;
        let (stopped, snap) = {
            let instance = lifecycle
                .running
                .get(id)
                .ok_or(Error::Conflict("设备尚未启动"))?;
            let stopped = instance.stop_stream(call_id).await?;
            let snap = if stopped {
                Some(instance.snapshot().await)
            } else {
                None
            };
            (stopped, snap)
        };
        if let Some(snap) = snap {
            self.sync_channel_online(&mut lifecycle, id, &snap).await;
        }
        Ok(stopped)
    }

    pub async fn delete(&self, id: &str) -> Result<(), Error> {
        let mut lifecycle = self.lifecycle.lock().await;
        stop_instance(&mut lifecycle.running, id).await?;
        if self.repo.delete(id).await? {
            self.persist_running_ids(&lifecycle.running).await;
            self.remove_channel_online(&mut lifecycle, id).await;
            Ok(())
        } else {
            Err(Error::Missing)
        }
    }

    pub async fn action(&self, id: &str, action: &str, params: Value) -> Result<Value, Error> {
        let mut lifecycle = self.lifecycle.lock().await;
        let spec = self.repo.get(id).await?.ok_or(Error::Missing)?;
        if !self.registry.action_allowed(&spec.driver, action) {
            return Err(DriverError::Unsupported("驱动没有声明该动作".into()).into());
        }
        let (outcome, snap) = {
            let instance = lifecycle
                .running
                .get(id)
                .ok_or(Error::Conflict("设备尚未启动"))?;
            let outcome = instance.action(action, params).await?;
            let snap = instance.snapshot().await;
            (outcome, snap)
        };
        self.sync_channel_online(&mut lifecycle, id, &snap).await;
        Ok(outcome)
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
        let mut snapshots = Vec::with_capacity(lifecycle.running.len());
        for (id, instance) in &lifecycle.running {
            if let Some(states) = extract_channel_online(&instance.snapshot().await) {
                snapshots.push((id.clone(), states));
            }
        }
        if !snapshots.is_empty() {
            let map = self.channel_online_map(&mut lifecycle).await;
            let mut changed = false;
            for (id, states) in snapshots {
                if states.iter().all(|&online| online) {
                    changed |= map.remove(&id).is_some();
                } else if map.get(&id) != Some(&states) {
                    map.insert(id, states);
                    changed = true;
                }
            }
            if changed {
                self.persist_channel_online_map(map).await;
            }
        }
        for (id, instance) in lifecycle.running.drain() {
            if let Err(err) = instance.stop().await {
                tracing::warn!(%id, %err, "device shutdown failed");
            }
        }
    }
}

fn preserve_pinned_ports(existing: &Value, next: Value) -> Value {
    let (Value::Object(existing_map), Value::Object(mut next_map)) = (existing, next.clone())
    else {
        return next;
    };
    for key in ["port", "rtsp_port", "local_port"] {
        let Some(existing_port) = existing_map.get(key).and_then(Value::as_u64) else {
            continue;
        };
        if existing_port == 0 {
            continue;
        }
        let next_unset = match next_map.get(key) {
            None | Some(Value::Null) => true,
            Some(Value::Number(n)) => n.as_u64() == Some(0),
            _ => false,
        };
        if next_unset {
            next_map.insert(key.to_owned(), Value::from(existing_port));
        }
    }
    Value::Object(next_map)
}

fn merge_pinned_config(current: &Value, patch: Option<Value>) -> Option<Value> {
    let Value::Object(patch_map) = patch? else {
        return None;
    };
    let mut next = match current {
        Value::Object(map) => map.clone(),
        _ => serde_json::Map::new(),
    };
    let mut changed = false;
    for (key, value) in patch_map {
        let is_unset = match next.get(&key) {
            None | Some(Value::Null) => true,
            Some(Value::Number(n)) => n.as_u64() == Some(0),
            _ => false,
        };
        if is_unset && value.as_u64().is_some_and(|n| n > 0) {
            next.insert(key, value);
            changed = true;
        }
    }
    changed.then_some(Value::Object(next))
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

fn extract_channel_online(snapshot: &RuntimeSnapshot) -> Option<Vec<bool>> {
    let arr = snapshot.details.get("channel_online")?.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(item.as_bool()?);
    }
    Some(out)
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

        let single = engine.get_with_state(&d.id).await.unwrap();
        assert_eq!(single.state.status, "running");

        let paged = engine
            .list_paged(1, 10, None, Some("running"), Some("改名"))
            .await
            .unwrap();
        assert_eq!(paged.total, 1);
        assert_eq!(paged.counts_by_status["running"], 1);

        let batch_stop = engine
            .batch(BatchDevicesRequest {
                action: "stop".into(),
                ids: vec![d.id.clone()],
                all: false,
                driver: None,
                status: None,
                q: None,
                params: None,
            })
            .await
            .unwrap();
        assert_eq!(batch_stop.succeeded, 1);
        assert_eq!(engine.snapshot(&d.id).await.unwrap().status, "stopped");

        let batch_del = engine
            .batch(BatchDevicesRequest {
                action: "delete".into(),
                ids: vec![],
                all: true,
                driver: None,
                status: Some("stopped".into()),
                q: None,
                params: None,
            })
            .await
            .unwrap();
        assert_eq!(batch_del.succeeded, 1);
        assert!(engine.list().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn restore_running_preserves_previously_started_devices() {
        let repo = Repository::in_memory().await.unwrap();
        let make_engine = |repo: Repository| {
            let mut registry = DriverRegistry::default();
            registry.register(Arc::new(TemplateDriver)).unwrap();
            Engine::new(registry, repo)
        };

        let engine1 = make_engine(repo.clone());
        let d1 = engine1
            .create(CreateDevice {
                name: "dev-1".into(),
                driver: "custom_sdk".into(),
                config: json!({}),
            })
            .await
            .unwrap();
        let d2 = engine1
            .create(CreateDevice {
                name: "dev-2".into(),
                driver: "custom_sdk".into(),
                config: json!({}),
            })
            .await
            .unwrap();
        let d3 = engine1
            .create(CreateDevice {
                name: "dev-3".into(),
                driver: "custom_sdk".into(),
                config: json!({}),
            })
            .await
            .unwrap();

        engine1.start(&d1.id).await.unwrap();
        engine1.start(&d2.id).await.unwrap();
        engine1.start(&d3.id).await.unwrap();
        engine1.stop(&d2.id).await.unwrap();
        engine1.shutdown().await;

        let engine2 = make_engine(repo);
        let (restored, total) = engine2.restore_running().await;
        assert_eq!((restored, total), (2, 2));
        assert_eq!(engine2.snapshot(&d1.id).await.unwrap().status, "running");
        assert_eq!(engine2.snapshot(&d2.id).await.unwrap().status, "stopped");
        assert_eq!(engine2.snapshot(&d3.id).await.unwrap().status, "running");
        engine2.shutdown().await;
    }
}

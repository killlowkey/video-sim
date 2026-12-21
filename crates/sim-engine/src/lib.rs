use serde_json::{Value, json};
use sim_db::Repository;
use sim_sdk::{
    BatchDevicesRequest, BatchFailure, BatchResult, BulkCreateDevicesRequest, BulkCreateResult,
    CreateDevice, DeviceInstance, DeviceSpec, DeviceWithState, DriverDescriptor, DriverError,
    DriverRegistry, PagedDevices, RuntimeSnapshot, UpdateDevice,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinSet;

const MAX_RUNNING: usize = 256;
pub const MAX_DEVICES: usize = 2000;
const BATCH_START_CONCURRENCY: usize = 64;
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

type Instances = HashMap<String, Arc<dyn DeviceInstance>>;

struct FilteredDevices {
    items: Vec<DeviceWithState>,
    counts_by_driver: BTreeMap<String, usize>,
    counts_by_status: BTreeMap<String, usize>,
    total_all: usize,
    running_count: usize,
}

pub struct Engine {
    registry: DriverRegistry,
    repo: Repository,
    lifecycle: Mutex<Lifecycle>,
    /// Tracks devices currently starting/stopping outside the `lifecycle` lock.
    /// Guarded by a sync mutex that is never held across `.await` so Drop cleans up on cancellation.
    transitions: Arc<std::sync::Mutex<Transitions>>,
}

#[derive(Default)]
struct Lifecycle {
    closing: bool,
    running: Instances,
    channel_online: Option<BTreeMap<String, Vec<bool>>>,
}

#[derive(Default)]
struct Transitions {
    starting: HashSet<String>,
    stopping: HashSet<String>,
}

impl Transitions {
    fn is_busy(&self, id: &str) -> bool {
        self.starting.contains(id) || self.stopping.contains(id)
    }
}

#[derive(Clone, Copy)]
enum TransitionKind {
    Starting,
    Stopping,
}

struct TransitionGuard {
    state: Arc<std::sync::Mutex<Transitions>>,
    kind: TransitionKind,
    ids: HashSet<String>,
}

impl TransitionGuard {
    fn new(state: &Arc<std::sync::Mutex<Transitions>>, kind: TransitionKind) -> Self {
        Self {
            state: Arc::clone(state),
            kind,
            ids: HashSet::new(),
        }
    }

    fn try_acquire(&mut self, id: &str) -> bool {
        let mut t = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if t.is_busy(id) {
            return false;
        }
        match self.kind {
            TransitionKind::Starting => t.starting.insert(id.to_owned()),
            TransitionKind::Stopping => t.stopping.insert(id.to_owned()),
        };
        self.ids.insert(id.to_owned());
        true
    }

    fn release(&mut self, id: &str) {
        if self.ids.remove(id) {
            let mut t = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match self.kind {
                TransitionKind::Starting => t.starting.remove(id),
                TransitionKind::Stopping => t.stopping.remove(id),
            };
        }
    }
}

impl Drop for TransitionGuard {
    fn drop(&mut self) {
        if self.ids.is_empty() {
            return;
        }
        let mut t = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let set = match self.kind {
            TransitionKind::Starting => &mut t.starting,
            TransitionKind::Stopping => &mut t.stopping,
        };
        for id in self.ids.drain() {
            set.remove(&id);
        }
    }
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
            transitions: Arc::new(std::sync::Mutex::new(Transitions::default())),
        }
    }

    fn is_transitioning(&self, id: &str) -> bool {
        self.transitions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_busy(id)
    }

    fn starting_count(&self) -> usize {
        self.transitions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .starting
            .len()
    }

    pub fn drivers(&self) -> Vec<DriverDescriptor> {
        self.registry.descriptors()
    }

    pub async fn list(&self) -> Result<Vec<DeviceSpec>, Error> {
        Ok(self.repo.list().await?)
    }

    pub async fn list_all_with_state(&self) -> Result<Vec<DeviceWithState>, Error> {
        let all = self.repo.list().await?;
        let entries: Vec<(DeviceSpec, Option<Arc<dyn DeviceInstance>>)> = {
            let lifecycle = self.lifecycle.lock().await;
            all.into_iter()
                .map(|spec| {
                    let instance = lifecycle.running.get(&spec.id).map(Arc::clone);
                    (spec, instance)
                })
                .collect()
        };
        let mut out = Vec::with_capacity(entries.len());
        for (spec, instance) in entries {
            let state = match instance {
                Some(inst) => inst.snapshot().await,
                None => stopped(),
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
        let instance = {
            let lifecycle = self.lifecycle.lock().await;
            lifecycle.running.get(id).map(Arc::clone)
        };
        let state = match instance {
            Some(inst) => inst.snapshot().await,
            None => stopped(),
        };
        Ok(DeviceWithState {
            id: spec.id,
            name: spec.name,
            driver: spec.driver,
            config: spec.config,
            state,
        })
    }

    async fn list_filtered(
        &self,
        driver: Option<&str>,
        status: Option<&str>,
        query: Option<&str>,
    ) -> Result<FilteredDevices, Error> {
        let all = self.repo.list().await?;
        let total_all = all.len();
        let mut counts_by_driver: BTreeMap<String, usize> = BTreeMap::new();
        let mut counts_by_status: BTreeMap<String, usize> = BTreeMap::from([
            ("running".into(), 0),
            ("starting".into(), 0),
            ("stopped".into(), 0),
        ]);

        let entries: Vec<(DeviceSpec, Option<Arc<dyn DeviceInstance>>)> = {
            let lifecycle = self.lifecycle.lock().await;
            all.into_iter()
                .map(|spec| {
                    let instance = lifecycle.running.get(&spec.id).map(Arc::clone);
                    (spec, instance)
                })
                .collect()
        };

        let mut enriched = Vec::with_capacity(entries.len());
        let mut running_count = 0usize;

        for (spec, instance) in entries {
            *counts_by_driver.entry(spec.driver.clone()).or_insert(0) += 1;
            let state = match instance {
                Some(inst) => inst.snapshot().await,
                None => stopped(),
            };
            let bucket = normalized_status(&state.status);
            *counts_by_status.entry(bucket.into()).or_insert(0) += 1;
            if bucket == "running" || bucket == "starting" {
                running_count += 1;
            }
            enriched.push((spec, state, bucket));
        }

        let driver_filter = driver.map(str::trim).filter(|s| !s.is_empty());
        let status_filter = status
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let term = query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);

        let items: Vec<DeviceWithState> = enriched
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

        Ok(FilteredDevices {
            items,
            counts_by_driver,
            counts_by_status,
            total_all,
            running_count,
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
        let filtered = self.list_filtered(driver, status, query).await?;
        let page_size = page_size.clamp(1, 200);
        let total = filtered.items.len();
        let total_pages = total.div_ceil(page_size).max(1);
        let page = page.clamp(1, total_pages);
        let start = (page - 1) * page_size;
        let items = if start < total {
            filtered.items[start..(start + page_size).min(total)].to_vec()
        } else {
            Vec::new()
        };

        Ok(PagedDevices {
            items,
            total,
            page,
            page_size,
            total_pages,
            counts_by_driver: filtered.counts_by_driver,
            counts_by_status: filtered.counts_by_status,
            total_all: filtered.total_all,
            running_count: filtered.running_count,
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
            let filtered = self
                .list_filtered(
                    req.driver.as_deref(),
                    req.status.as_deref(),
                    req.q.as_deref(),
                )
                .await?;
            filtered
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

        if action == "start" {
            return Ok(self.start_many(targets).await);
        }
        if action == "stop" {
            return Ok(self.stop_many(targets).await);
        }

        let mut succeeded = 0usize;
        let mut failed = Vec::new();
        let fault_params = req.params.unwrap_or_else(|| json!({}));

        for dev in targets {
            let outcome = match action.as_str() {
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

    async fn stop_many(&self, targets: Vec<DeviceSpec>) -> BatchResult {
        let mut succeeded = 0usize;
        let mut failed = Vec::new();
        let mut to_stop: Vec<(DeviceSpec, Arc<dyn DeviceInstance>)> = Vec::new();
        let mut guard = TransitionGuard::new(&self.transitions, TransitionKind::Stopping);

        {
            let mut lifecycle = self.lifecycle.lock().await;
            for dev in targets {
                if self.is_transitioning(&dev.id) {
                    failed.push(BatchFailure {
                        id: dev.id,
                        name: dev.name,
                        error: Error::Conflict("设备正在启停中，请稍候").to_string(),
                    });
                    continue;
                }
                if let Some(instance) = lifecycle.running.remove(&dev.id) {
                    guard.try_acquire(&dev.id);
                    to_stop.push((dev, instance));
                } else {
                    succeeded += 1;
                }
            }
            if !to_stop.is_empty() {
                self.persist_running_ids(&lifecycle.running).await;
            }
        }

        if to_stop.is_empty() {
            return BatchResult { succeeded, failed };
        }

        let mut set = JoinSet::new();
        for (dev, instance) in to_stop {
            set.spawn(async move {
                let snap = instance.snapshot().await;
                let online = extract_channel_online(&snap);
                let res = instance.stop().await;
                (dev, online, res)
            });
        }

        let mut online_updates = Vec::new();
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok((dev, online, res)) => {
                    guard.release(&dev.id);
                    if let Some(states) = online {
                        online_updates.push((dev.id.clone(), states));
                    }
                    match res {
                        Ok(()) => succeeded += 1,
                        Err(err) => failed.push(BatchFailure {
                            id: dev.id,
                            name: dev.name,
                            error: err.to_string(),
                        }),
                    }
                }
                Err(err) => {
                    tracing::warn!(%err, "batch stop task panicked or was cancelled");
                }
            }
        }

        if !online_updates.is_empty() {
            let mut lifecycle = self.lifecycle.lock().await;
            self.apply_channel_online_updates(&mut lifecycle, online_updates)
                .await;
        }

        BatchResult { succeeded, failed }
    }

    async fn start_many(&self, targets: Vec<DeviceSpec>) -> BatchResult {
        let mut succeeded = 0usize;
        let mut failed = Vec::new();
        let mut already_present: Vec<(DeviceSpec, Arc<dyn DeviceInstance>)> = Vec::new();
        let mut candidates: Vec<DeviceSpec> = Vec::new();

        {
            let lifecycle = self.lifecycle.lock().await;
            if lifecycle.closing {
                for dev in targets {
                    failed.push(BatchFailure {
                        id: dev.id,
                        name: dev.name,
                        error: Error::Conflict("服务正在停止").to_string(),
                    });
                }
                return BatchResult { succeeded, failed };
            }
            for dev in targets {
                if self.is_transitioning(&dev.id) {
                    failed.push(BatchFailure {
                        id: dev.id,
                        name: dev.name,
                        error: Error::Conflict("设备正在启停中，请稍候").to_string(),
                    });
                    continue;
                }
                if let Some(instance) = lifecycle.running.get(&dev.id) {
                    already_present.push((dev, Arc::clone(instance)));
                } else {
                    candidates.push(dev);
                }
            }
        }

        let mut zombies = Vec::new();
        if !already_present.is_empty() {
            let mut snap_set = JoinSet::new();
            for (dev, instance) in already_present {
                snap_set.spawn(async move {
                    let snap = instance.snapshot().await;
                    (dev, instance, snap)
                });
            }
            while let Some(joined) = snap_set.join_next().await {
                if let Ok((dev, instance, snap)) = joined {
                    if normalized_status(&snap.status) != "stopped" {
                        succeeded += 1;
                    } else {
                        zombies.push((dev, instance, extract_channel_online(&snap)));
                    }
                }
            }
        }

        let mut running_dirty = false;
        if !zombies.is_empty() {
            let mut zombie_guard =
                TransitionGuard::new(&self.transitions, TransitionKind::Stopping);
            let mut stale_to_stop = Vec::new();
            let mut zombie_online = Vec::new();
            {
                let mut lifecycle = self.lifecycle.lock().await;
                for (dev, instance, online) in zombies {
                    if self.is_transitioning(&dev.id) {
                        failed.push(BatchFailure {
                            id: dev.id,
                            name: dev.name,
                            error: Error::Conflict("设备正在启停中，请稍候").to_string(),
                        });
                        continue;
                    }
                    let removed = if lifecycle
                        .running
                        .get(&dev.id)
                        .is_some_and(|cur| Arc::ptr_eq(cur, &instance))
                    {
                        lifecycle.running.remove(&dev.id)
                    } else {
                        None
                    };
                    if let Some(stale) = removed {
                        zombie_guard.try_acquire(&dev.id);
                        running_dirty = true;
                        if let Some(states) = online {
                            zombie_online.push((dev.id.clone(), states));
                        }
                        stale_to_stop.push((dev, stale));
                    } else {
                        candidates.push(dev);
                    }
                }
                if !zombie_online.is_empty() {
                    self.apply_channel_online_updates(&mut lifecycle, zombie_online)
                        .await;
                }
            }

            let mut stop_set = JoinSet::new();
            for (dev, stale) in stale_to_stop {
                stop_set.spawn(async move {
                    if let Err(err) = stale.stop().await {
                        tracing::warn!(id = %dev.id, %err, "failed to clean up stopped zombie instance before restart");
                    }
                    dev
                });
            }
            while let Some(joined) = stop_set.join_next().await {
                if let Ok(dev) = joined {
                    zombie_guard.release(&dev.id);
                    candidates.push(dev);
                }
            }
        }

        let mut start_guard = TransitionGuard::new(&self.transitions, TransitionKind::Starting);
        let mut to_start = Vec::new();
        {
            let mut lifecycle = self.lifecycle.lock().await;
            if lifecycle.closing {
                for dev in candidates {
                    failed.push(BatchFailure {
                        id: dev.id,
                        name: dev.name,
                        error: Error::Conflict("服务正在停止").to_string(),
                    });
                }
                if running_dirty {
                    self.persist_running_ids(&lifecycle.running).await;
                }
                return BatchResult { succeeded, failed };
            }
            let online_map = self.channel_online_map(&mut lifecycle).await.ok().cloned();
            for dev in candidates {
                if lifecycle.running.contains_key(&dev.id) {
                    succeeded += 1;
                    continue;
                }
                if !start_guard.try_acquire(&dev.id) {
                    failed.push(BatchFailure {
                        id: dev.id,
                        name: dev.name,
                        error: Error::Conflict("设备正在启停中，请稍候").to_string(),
                    });
                    continue;
                }
                if lifecycle.running.len() + self.starting_count() > MAX_RUNNING {
                    start_guard.release(&dev.id);
                    failed.push(BatchFailure {
                        id: dev.id,
                        name: dev.name,
                        error: Error::Conflict("已达到运行设备数量上限").to_string(),
                    });
                    continue;
                }
                let Some(driver) = self.registry.get(&dev.driver) else {
                    start_guard.release(&dev.id);
                    failed.push(BatchFailure {
                        id: dev.id,
                        name: dev.name,
                        error: DriverError::Unsupported("设备驱动当前不可用".into()).to_string(),
                    });
                    continue;
                };
                let saved_online = online_map
                    .as_ref()
                    .and_then(|map| map.get(&dev.id).cloned());
                to_start.push((dev, Arc::clone(driver), saved_online));
            }
        }

        let sem = Arc::new(Semaphore::new(BATCH_START_CONCURRENCY));
        let mut start_set = JoinSet::new();
        for (dev, driver, saved_online) in to_start {
            let sem = Arc::clone(&sem);
            start_set.spawn(async move {
                let Ok(permit) = sem.acquire_owned().await else {
                    return (dev, Err(DriverError::Runtime("启动任务已取消".into())));
                };
                let started = driver
                    .start_with_channel_online(dev.clone(), saved_online.as_deref())
                    .await;
                let outcome = match started {
                    Ok(instance) => {
                        let pinned =
                            merge_pinned_config(&dev.config, instance.resolved_config_patch());
                        let snap = instance.snapshot().await;
                        let instance: Arc<dyn DeviceInstance> = Arc::from(instance);
                        Ok((instance, snap, pinned))
                    }
                    Err(err) => Err(err),
                };
                drop(permit);
                (dev, outcome)
            });
        }

        let mut pinned_updates = Vec::new();
        let mut online_updates = Vec::new();
        while let Some(joined) = start_set.join_next().await {
            let Ok((dev, outcome)) = joined else {
                tracing::warn!("batch start task panicked or was cancelled");
                continue;
            };
            match outcome {
                Ok((instance, snap, pinned)) => {
                    let closing = {
                        let mut lifecycle = self.lifecycle.lock().await;
                        if lifecycle.closing {
                            true
                        } else {
                            if let Some(states) = extract_channel_online(&snap) {
                                online_updates.push((dev.id.clone(), states));
                            }
                            lifecycle
                                .running
                                .insert(dev.id.clone(), Arc::clone(&instance));
                            running_dirty = true;
                            false
                        }
                    };
                    start_guard.release(&dev.id);
                    if closing {
                        let _ = instance.stop().await;
                        failed.push(BatchFailure {
                            id: dev.id,
                            name: dev.name,
                            error: Error::Conflict("服务正在停止").to_string(),
                        });
                    } else {
                        if let Some(pinned_cfg) = pinned {
                            pinned_updates.push((dev.id, dev.name, pinned_cfg));
                        }
                        succeeded += 1;
                    }
                }
                Err(err) => {
                    start_guard.release(&dev.id);
                    failed.push(BatchFailure {
                        id: dev.id,
                        name: dev.name,
                        error: err.to_string(),
                    });
                }
            }
        }

        for (id, name, pinned_cfg) in pinned_updates {
            let _ = self.repo.update(&id, name, pinned_cfg).await;
        }

        if running_dirty || !online_updates.is_empty() {
            let mut lifecycle = self.lifecycle.lock().await;
            if !online_updates.is_empty() {
                self.apply_channel_online_updates(&mut lifecycle, online_updates)
                    .await;
            }
            if running_dirty {
                self.persist_running_ids(&lifecycle.running).await;
            }
        }

        BatchResult { succeeded, failed }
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

        let mut created = Vec::with_capacity(req.count);
        {
            let lifecycle = self.lifecycle.lock().await;
            if lifecycle.closing {
                return Err(Error::Conflict("服务正在停止"));
            }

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
                    for key in ["port", "rtsp_port", "local_port"] {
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
                            && let Some(base_url) = cfg.get("target_url").and_then(Value::as_str)
                            && !base_url.trim().is_empty()
                        {
                            let trimmed = base_url.trim();
                            let next_url = match trimmed.split_once('?') {
                                Some((before, query)) => {
                                    format!("{}-{suffix}?{query}", before.trim_end_matches('/'))
                                }
                                None => format!("{}-{suffix}", trimmed.trim_end_matches('/')),
                            };
                            cfg.insert("target_url".into(), json!(next_url));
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

            for item in specs_to_create {
                match self.repo.create(item).await {
                    Ok(spec) => created.push(spec),
                    Err(err) => {
                        for spec in &created {
                            if let Err(rollback_err) = self.repo.delete(&spec.id).await {
                                tracing::warn!(
                                    id = %spec.id,
                                    %rollback_err,
                                    "failed to rollback bulk-created device"
                                );
                            }
                        }
                        return Err(err.into());
                    }
                }
            }
        }

        let (started, failed) = if req.auto_start {
            let res = self.start_many(created.clone()).await;
            (res.succeeded, res.failed)
        } else {
            (0, Vec::new())
        };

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
        if self.is_transitioning(id) {
            return Err(Error::Conflict("设备正在启停中，请稍候"));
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
            if let Err(err) = stop_instance(&mut lifecycle.running, id).await {
                self.persist_running_ids(&lifecycle.running).await;
                return Err(err.into());
            }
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
                lifecycle.running.insert(id.to_owned(), Arc::from(instance));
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
        if self.is_transitioning(id) {
            return Err(Error::Conflict("设备正在启停中，请稍候"));
        }
        if let Some(instance) = lifecycle.running.get(id) {
            let snap = instance.snapshot().await;
            if normalized_status(&snap.status) != "stopped" {
                return Ok(snap);
            }
            self.sync_channel_online(&mut lifecycle, id, &snap).await;
            if let Some(stale) = lifecycle.running.remove(id)
                && let Err(err) = stale.stop().await
            {
                tracing::warn!(%id, %err, "failed to clean up stopped zombie instance before restart");
            }
            if persist {
                self.persist_running_ids(&lifecycle.running).await;
            }
        }
        if lifecycle.running.len() + self.starting_count() >= MAX_RUNNING {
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
        lifecycle.running.insert(id.to_owned(), Arc::from(instance));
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
        let all_devices = match self.repo.list().await {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!(%err, "failed to list devices during startup restore");
                return (0, 0);
            }
        };
        let by_id: HashMap<String, DeviceSpec> = all_devices
            .into_iter()
            .map(|dev| (dev.id.clone(), dev))
            .collect();
        let mut targets = Vec::with_capacity(saved.len());
        for id in &saved {
            match by_id.get(id) {
                Some(spec) => targets.push(spec.clone()),
                None => tracing::debug!(%id, "skipping deleted device during startup restore"),
            }
        }
        let batch = self.start_many(targets).await;
        for failure in &batch.failed {
            tracing::warn!(id = %failure.id, err = %failure.error, "failed to restore previously running device");
        }
        let restored = batch.succeeded;
        if restored != total {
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
    ) -> Result<&'a mut BTreeMap<String, Vec<bool>>, sea_orm::DbErr> {
        if lifecycle.channel_online.is_none() {
            let loaded = match self.repo.get_setting(CHANNEL_ONLINE_KEY).await? {
                Some(val) => serde_json::from_value(val).unwrap_or_default(),
                None => BTreeMap::new(),
            };
            lifecycle.channel_online = Some(loaded);
        }
        Ok(lifecycle.channel_online.as_mut().unwrap())
    }

    async fn saved_channel_online(&self, lifecycle: &mut Lifecycle, id: &str) -> Option<Vec<bool>> {
        match self.channel_online_map(lifecycle).await {
            Ok(map) => map.get(id).cloned(),
            Err(err) => {
                tracing::warn!(%err, "failed to read saved channel online states");
                None
            }
        }
    }

    async fn persist_channel_online_map(&self, map: &BTreeMap<String, Vec<bool>>) {
        if let Err(err) = self.repo.set_setting(CHANNEL_ONLINE_KEY, json!(map)).await {
            tracing::warn!(%err, "failed to persist channel online states");
        }
    }

    async fn apply_channel_online_updates(
        &self,
        lifecycle: &mut Lifecycle,
        updates: Vec<(String, Vec<bool>)>,
    ) {
        if updates.is_empty() {
            return;
        }
        let map = match self.channel_online_map(lifecycle).await {
            Ok(map) => map,
            Err(err) => {
                tracing::warn!(%err, "failed to read saved channel online states; skipping sync");
                return;
            }
        };
        let mut changed = false;
        for (id, states) in updates {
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

    async fn sync_channel_online(
        &self,
        lifecycle: &mut Lifecycle,
        id: &str,
        snapshot: &RuntimeSnapshot,
    ) {
        let Some(states) = extract_channel_online(snapshot) else {
            return;
        };
        self.apply_channel_online_updates(lifecycle, vec![(id.to_owned(), states)])
            .await;
    }

    async fn remove_channel_online(&self, lifecycle: &mut Lifecycle, id: &str) {
        let map = match self.channel_online_map(lifecycle).await {
            Ok(map) => map,
            Err(err) => {
                tracing::warn!(%err, "failed to read saved channel online states; skipping cleanup");
                return;
            }
        };
        if map.remove(id).is_some() {
            self.persist_channel_online_map(map).await;
        }
    }

    pub async fn snapshot(&self, id: &str) -> Result<RuntimeSnapshot, Error> {
        let instance = {
            let lifecycle = self.lifecycle.lock().await;
            lifecycle.running.get(id).map(Arc::clone)
        };
        if let Some(instance) = instance {
            return Ok(instance.snapshot().await);
        }
        self.repo.get(id).await?.ok_or(Error::Missing)?;
        Ok(stopped())
    }

    pub async fn stop(&self, id: &str) -> Result<RuntimeSnapshot, Error> {
        let mut lifecycle = self.lifecycle.lock().await;
        if self.is_transitioning(id) {
            return Err(Error::Conflict("设备正在启停中，请稍候"));
        }
        self.repo.get(id).await?.ok_or(Error::Missing)?;
        if let Some(instance) = lifecycle.running.get(id) {
            let snap = instance.snapshot().await;
            self.sync_channel_online(&mut lifecycle, id, &snap).await;
        }
        let stop_res = stop_instance(&mut lifecycle.running, id).await;
        self.persist_running_ids(&lifecycle.running).await;
        stop_res?;
        Ok(stopped())
    }

    pub async fn stop_stream(&self, id: &str, call_id: &str) -> Result<bool, Error> {
        let call_id = call_id.trim();
        if call_id.is_empty() {
            return Err(DriverError::Invalid("推流标识 (call_id) 不能为空".into()).into());
        }
        self.repo.get(id).await?.ok_or(Error::Missing)?;
        let instance = {
            let lifecycle = self.lifecycle.lock().await;
            lifecycle
                .running
                .get(id)
                .map(Arc::clone)
                .ok_or(Error::Conflict("设备尚未启动"))?
        };
        let stopped = instance.stop_stream(call_id).await?;
        if stopped {
            self.sync_instance_channels(id, &instance).await;
        }
        Ok(stopped)
    }

    pub async fn delete(&self, id: &str) -> Result<(), Error> {
        let mut lifecycle = self.lifecycle.lock().await;
        if self.is_transitioning(id) {
            return Err(Error::Conflict("设备正在启停中，请稍候"));
        }
        let was_running = lifecycle.running.contains_key(id);
        let stop_res = stop_instance(&mut lifecycle.running, id).await;
        if was_running {
            self.persist_running_ids(&lifecycle.running).await;
        }
        stop_res?;
        if self.repo.delete(id).await? {
            if !was_running {
                self.persist_running_ids(&lifecycle.running).await;
            }
            self.remove_channel_online(&mut lifecycle, id).await;
            Ok(())
        } else {
            Err(Error::Missing)
        }
    }

    async fn action_instance(
        &self,
        id: &str,
        action: &str,
    ) -> Result<Arc<dyn DeviceInstance>, Error> {
        let spec = self.repo.get(id).await?.ok_or(Error::Missing)?;
        if !self.registry.action_allowed(&spec.driver, action) {
            return Err(DriverError::Unsupported("驱动没有声明该动作".into()).into());
        }
        self.lifecycle
            .lock()
            .await
            .running
            .get(id)
            .cloned()
            .ok_or(Error::Conflict("设备尚未启动"))
    }

    async fn sync_instance_channels(&self, id: &str, instance: &Arc<dyn DeviceInstance>) {
        let snap = instance.snapshot().await;
        let mut lifecycle = self.lifecycle.lock().await;
        if lifecycle
            .running
            .get(id)
            .is_some_and(|current| Arc::ptr_eq(current, instance))
        {
            self.sync_channel_online(&mut lifecycle, id, &snap).await;
        }
    }

    pub async fn action(&self, id: &str, action: &str, params: Value) -> Result<Value, Error> {
        let instance = self.action_instance(id, action).await?;
        let outcome = instance.action(action, params).await?;
        if matches!(action, "toggle_channel_status" | "trigger_event") {
            self.sync_instance_channels(id, &instance).await;
        }
        Ok(outcome)
    }

    /// Validate the whole selection before dispatch. Keep one instance throughout
    /// the batch so a concurrent restart cannot redirect actions to a new device.
    pub async fn set_channels_online(
        &self,
        id: &str,
        channels: &[u16],
        online: bool,
    ) -> Result<Value, Error> {
        const ACTION: &str = "toggle_channel_status";
        let instance = self.action_instance(id, ACTION).await?;
        let states = extract_channel_online(&instance.snapshot().await)
            .ok_or_else(|| DriverError::Unsupported("设备没有通道状态".into()))?;
        let mut seen = HashSet::new();
        if channels.is_empty()
            || channels
                .iter()
                .any(|&ch| ch == 0 || usize::from(ch) > states.len() || !seen.insert(ch))
        {
            return Err(DriverError::Invalid(format!(
                "请选择不重复的通道，范围为 1–{}",
                states.len()
            ))
            .into());
        }
        let mut succeeded = Vec::new();
        let mut failed = Vec::new();
        for &channel in channels {
            let params = json!({"channel":channel, "online":online});
            match instance.action(ACTION, params).await {
                Ok(_) => succeeded.push(channel),
                Err(error) => failed.push(json!({"channel":channel, "error":error.to_string()})),
            }
        }
        self.sync_instance_channels(id, &instance).await;
        Ok(json!({"id":id, "online":online, "succeeded":succeeded, "failed":failed}))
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
        let drained: Vec<(String, Arc<dyn DeviceInstance>)> = lifecycle.running.drain().collect();
        drop(lifecycle);

        let mut snapshots = Vec::with_capacity(drained.len());
        let mut snap_set = JoinSet::new();
        for (id, instance) in &drained {
            let id = id.clone();
            let instance = Arc::clone(instance);
            snap_set.spawn(async move {
                let online = extract_channel_online(&instance.snapshot().await);
                (id, online)
            });
        }
        while let Some(joined) = snap_set.join_next().await {
            if let Ok((id, Some(states))) = joined {
                snapshots.push((id, states));
            }
        }
        if !snapshots.is_empty() {
            let mut lifecycle = self.lifecycle.lock().await;
            self.apply_channel_online_updates(&mut lifecycle, snapshots)
                .await;
        }

        let mut stop_set = JoinSet::new();
        for (id, instance) in drained {
            stop_set.spawn(async move {
                if let Err(err) = instance.stop().await {
                    tracing::warn!(%id, %err, "device shutdown failed");
                }
            });
        }
        while stop_set.join_next().await.is_some() {}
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
    if let Some(instance) = running.remove(id) {
        instance.stop().await?;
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

    #[tokio::test]
    async fn slow_action_does_not_block_concurrent_snapshot_and_list() {
        use sim_sdk::{ActionDescriptor, ProtocolDriver, async_trait};
        use tokio::sync::Notify;

        struct BlockingDriver {
            entered: Arc<Notify>,
            release: Arc<Notify>,
        }

        struct BlockingInstance {
            entered: Arc<Notify>,
            release: Arc<Notify>,
        }

        #[async_trait]
        impl ProtocolDriver for BlockingDriver {
            fn descriptor(&self) -> DriverDescriptor {
                DriverDescriptor {
                    id: "blocking_test".into(),
                    name: "Blocking".into(),
                    description: "test".into(),
                    config_schema: json!({"type": "object"}),
                    actions: vec![ActionDescriptor {
                        id: "slow".into(),
                        description: "slow".into(),
                        input_schema: json!({"type": "object"}),
                    }],
                }
            }

            fn validate(&self, _config: &Value) -> Result<(), DriverError> {
                Ok(())
            }

            async fn start(
                &self,
                _spec: DeviceSpec,
            ) -> Result<Box<dyn DeviceInstance>, DriverError> {
                Ok(Box::new(BlockingInstance {
                    entered: Arc::clone(&self.entered),
                    release: Arc::clone(&self.release),
                }))
            }
        }

        #[async_trait]
        impl DeviceInstance for BlockingInstance {
            async fn snapshot(&self) -> RuntimeSnapshot {
                RuntimeSnapshot {
                    status: "running".into(),
                    details: json!({}),
                }
            }

            async fn action(&self, _action: &str, _params: Value) -> Result<Value, DriverError> {
                self.entered.notify_one();
                self.release.notified().await;
                Ok(json!({"done": true}))
            }

            async fn stop(&self) -> Result<(), DriverError> {
                Ok(())
            }
        }

        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let mut registry = DriverRegistry::default();
        registry
            .register(Arc::new(BlockingDriver {
                entered: Arc::clone(&entered),
                release: Arc::clone(&release),
            }))
            .unwrap();
        let engine = Arc::new(Engine::new(
            registry,
            Repository::in_memory().await.unwrap(),
        ));
        let dev = engine
            .create(CreateDevice {
                name: "blk".into(),
                driver: "blocking_test".into(),
                config: json!({}),
            })
            .await
            .unwrap();
        engine.start(&dev.id).await.unwrap();

        let action_engine = Arc::clone(&engine);
        let dev_id = dev.id.clone();
        let action_task =
            tokio::spawn(async move { action_engine.action(&dev_id, "slow", json!({})).await });

        entered.notified().await;

        let snap =
            tokio::time::timeout(std::time::Duration::from_secs(2), engine.snapshot(&dev.id))
                .await
                .expect("snapshot must not deadlock while action is running")
                .unwrap();
        assert_eq!(snap.status, "running");

        let listed = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            engine.list_all_with_state(),
        )
        .await
        .expect("list_all_with_state must not deadlock while action is running")
        .unwrap();
        assert_eq!(listed.len(), 1);

        release.notify_one();
        let outcome = action_task.await.unwrap().unwrap();
        assert_eq!(outcome["done"], true);
        engine.shutdown().await;
    }

    #[tokio::test]
    async fn stop_error_evicts_instance_and_start_replaces_stopped_zombie() {
        use sim_sdk::{ProtocolDriver, async_trait};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        struct FlakyDriver {
            starts: Arc<AtomicUsize>,
            fail_stop: Arc<AtomicBool>,
            zombie: Arc<AtomicBool>,
        }

        struct FlakyInstance {
            gen_id: usize,
            fail_stop: Arc<AtomicBool>,
            zombie: Arc<AtomicBool>,
        }

        #[async_trait]
        impl ProtocolDriver for FlakyDriver {
            fn descriptor(&self) -> DriverDescriptor {
                DriverDescriptor {
                    id: "flaky_test".into(),
                    name: "Flaky".into(),
                    description: "test".into(),
                    config_schema: json!({"type": "object"}),
                    actions: vec![],
                }
            }

            fn validate(&self, _config: &Value) -> Result<(), DriverError> {
                Ok(())
            }

            async fn start(
                &self,
                _spec: DeviceSpec,
            ) -> Result<Box<dyn DeviceInstance>, DriverError> {
                let gen_id = self.starts.fetch_add(1, Ordering::Relaxed) + 1;
                Ok(Box::new(FlakyInstance {
                    gen_id,
                    fail_stop: Arc::clone(&self.fail_stop),
                    zombie: Arc::clone(&self.zombie),
                }))
            }
        }

        #[async_trait]
        impl DeviceInstance for FlakyInstance {
            async fn snapshot(&self) -> RuntimeSnapshot {
                let is_zombie = self.gen_id == 1 && self.zombie.load(Ordering::Relaxed);
                RuntimeSnapshot {
                    status: if is_zombie { "stopped" } else { "running" }.into(),
                    details: json!({"gen": self.gen_id}),
                }
            }

            async fn action(&self, _action: &str, _params: Value) -> Result<Value, DriverError> {
                Err(DriverError::Unsupported("none".into()))
            }

            async fn stop(&self) -> Result<(), DriverError> {
                if self.fail_stop.load(Ordering::Relaxed) {
                    Err(DriverError::Runtime("stop failed".into()))
                } else {
                    Ok(())
                }
            }
        }

        let starts = Arc::new(AtomicUsize::new(0));
        let fail_stop = Arc::new(AtomicBool::new(false));
        let zombie = Arc::new(AtomicBool::new(false));
        let mut registry = DriverRegistry::default();
        registry
            .register(Arc::new(FlakyDriver {
                starts: Arc::clone(&starts),
                fail_stop: Arc::clone(&fail_stop),
                zombie: Arc::clone(&zombie),
            }))
            .unwrap();
        let repo = Repository::in_memory().await.unwrap();
        let engine = Engine::new(registry, repo.clone());
        let dev = engine
            .create(CreateDevice {
                name: "flaky".into(),
                driver: "flaky_test".into(),
                config: json!({}),
            })
            .await
            .unwrap();

        let snap1 = engine.start(&dev.id).await.unwrap();
        assert_eq!(snap1.details["gen"], 1);

        // First instance turns into a stopped zombie; start() must evict and restart it
        zombie.store(true, Ordering::Relaxed);
        let snap2 = engine.start(&dev.id).await.unwrap();
        assert_eq!(snap2.status, "running");
        assert_eq!(snap2.details["gen"], 2);

        // Even if stop() fails, instance must be removed from running and running_devices updated
        fail_stop.store(true, Ordering::Relaxed);
        assert!(engine.stop(&dev.id).await.is_err());
        assert_eq!(engine.snapshot(&dev.id).await.unwrap().status, "stopped");
        let saved: Vec<String> = serde_json::from_value(
            repo.get_setting(RUNNING_DEVICES_KEY)
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(saved.is_empty());

        // Restart succeeds after failed stop
        fail_stop.store(false, Ordering::Relaxed);
        let snap3 = engine.start(&dev.id).await.unwrap();
        assert_eq!(snap3.details["gen"], 3);
        engine.shutdown().await;
    }

    #[tokio::test]
    async fn batch_all_operates_beyond_200_devices_and_bulk_create_increments_rtmp_and_local_port()
    {
        use sim_sdk::{ProtocolDriver, async_trait};

        struct AcceptAllDriver(&'static str);
        struct DummyInstance;

        #[async_trait]
        impl ProtocolDriver for AcceptAllDriver {
            fn descriptor(&self) -> DriverDescriptor {
                DriverDescriptor {
                    id: self.0.into(),
                    name: self.0.into(),
                    description: "test".into(),
                    config_schema: json!({"type": "object"}),
                    actions: vec![],
                }
            }

            fn validate(&self, _config: &Value) -> Result<(), DriverError> {
                Ok(())
            }

            async fn start(
                &self,
                _spec: DeviceSpec,
            ) -> Result<Box<dyn DeviceInstance>, DriverError> {
                Ok(Box::new(DummyInstance))
            }
        }

        #[async_trait]
        impl DeviceInstance for DummyInstance {
            async fn snapshot(&self) -> RuntimeSnapshot {
                RuntimeSnapshot {
                    status: "running".into(),
                    details: json!({}),
                }
            }

            async fn action(&self, _action: &str, _params: Value) -> Result<Value, DriverError> {
                Ok(json!({}))
            }

            async fn stop(&self) -> Result<(), DriverError> {
                Ok(())
            }
        }

        let mut registry = DriverRegistry::default();
        registry.register(Arc::new(TemplateDriver)).unwrap();
        registry
            .register(Arc::new(AcceptAllDriver("rtmp")))
            .unwrap();
        registry
            .register(Arc::new(AcceptAllDriver("gb28181")))
            .unwrap();
        let engine = Engine::new(registry, Repository::in_memory().await.unwrap());

        // RTMP target_url appends -{suffix} before ?query
        let rtmp_res = engine
            .bulk_create(BulkCreateDevicesRequest {
                name_prefix: "rtmp".into(),
                driver: "rtmp".into(),
                count: 2,
                start_index: 1,
                port_step: 0,
                auto_start: false,
                config: json!({"target_url": "rtmp://127.0.0.1:1935/live/cam?token=abc"}),
            })
            .await
            .unwrap();
        assert_eq!(
            rtmp_res.created[0].config["target_url"],
            "rtmp://127.0.0.1:1935/live/cam-01?token=abc"
        );
        assert_eq!(
            rtmp_res.created[1].config["target_url"],
            "rtmp://127.0.0.1:1935/live/cam-02?token=abc"
        );

        // GB28181 local_port increments with port_step
        let gb_res = engine
            .bulk_create(BulkCreateDevicesRequest {
                name_prefix: "gb".into(),
                driver: "gb28181".into(),
                count: 2,
                start_index: 1,
                port_step: 2,
                auto_start: false,
                config: json!({"device_id": "34020000001320000001", "local_port": 5070}),
            })
            .await
            .unwrap();
        assert_eq!(gb_res.created[0].config["local_port"], 5070);
        assert_eq!(gb_res.created[1].config["local_port"], 5072);

        // Create 205 custom_sdk devices and delete all via batch(all: true)
        for batch_idx in 0..2 {
            let count = if batch_idx == 0 { 200 } else { 5 };
            engine
                .bulk_create(BulkCreateDevicesRequest {
                    name_prefix: format!("bulk{batch_idx}"),
                    driver: "custom_sdk".into(),
                    count,
                    start_index: 1,
                    port_step: 0,
                    auto_start: false,
                    config: json!({}),
                })
                .await
                .unwrap();
        }
        let del = engine
            .batch(BatchDevicesRequest {
                action: "delete".into(),
                ids: vec![],
                all: true,
                driver: Some("custom_sdk".into()),
                status: None,
                q: None,
                params: None,
            })
            .await
            .unwrap();
        assert_eq!(del.succeeded, 205);
        assert!(del.failed.is_empty());
        assert_eq!(engine.list().await.unwrap().len(), 4);
    }

    #[tokio::test]
    async fn batch_start_and_stop_run_concurrently_without_blocking_snapshots() {
        use sim_sdk::{ProtocolDriver, async_trait};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};
        use tokio::sync::Notify;

        struct SlowDriver {
            delay: Duration,
            stop_entered: Arc<Notify>,
            stop_release: Arc<Notify>,
            gate_stop: Arc<AtomicBool>,
        }

        struct SlowInstance {
            delay: Duration,
            stop_entered: Arc<Notify>,
            stop_release: Arc<Notify>,
            gate_stop: Arc<AtomicBool>,
        }

        #[async_trait]
        impl ProtocolDriver for SlowDriver {
            fn descriptor(&self) -> DriverDescriptor {
                DriverDescriptor {
                    id: "slow_batch".into(),
                    name: "SlowBatch".into(),
                    description: "test".into(),
                    config_schema: json!({"type": "object"}),
                    actions: vec![],
                }
            }

            fn validate(&self, _config: &Value) -> Result<(), DriverError> {
                Ok(())
            }

            async fn start(
                &self,
                _spec: DeviceSpec,
            ) -> Result<Box<dyn DeviceInstance>, DriverError> {
                tokio::time::sleep(self.delay).await;
                Ok(Box::new(SlowInstance {
                    delay: self.delay,
                    stop_entered: Arc::clone(&self.stop_entered),
                    stop_release: Arc::clone(&self.stop_release),
                    gate_stop: Arc::clone(&self.gate_stop),
                }))
            }
        }

        #[async_trait]
        impl DeviceInstance for SlowInstance {
            async fn snapshot(&self) -> RuntimeSnapshot {
                RuntimeSnapshot {
                    status: "running".into(),
                    details: json!({"channel_online": [true, false]}),
                }
            }

            async fn action(&self, _action: &str, _params: Value) -> Result<Value, DriverError> {
                Ok(json!({}))
            }

            async fn stop(&self) -> Result<(), DriverError> {
                if self.gate_stop.load(Ordering::SeqCst) {
                    self.stop_entered.notify_one();
                    self.stop_release.notified().await;
                } else {
                    tokio::time::sleep(self.delay).await;
                }
                Ok(())
            }
        }

        let delay = Duration::from_millis(120);
        let stop_entered = Arc::new(Notify::new());
        let stop_release = Arc::new(Notify::new());
        let gate_stop = Arc::new(AtomicBool::new(false));
        let mut registry = DriverRegistry::default();
        registry
            .register(Arc::new(SlowDriver {
                delay,
                stop_entered: Arc::clone(&stop_entered),
                stop_release: Arc::clone(&stop_release),
                gate_stop: Arc::clone(&gate_stop),
            }))
            .unwrap();
        let repo = Repository::in_memory().await.unwrap();
        let engine = Arc::new(Engine::new(registry, repo.clone()));

        let created = engine
            .bulk_create(BulkCreateDevicesRequest {
                name_prefix: "slow".into(),
                driver: "slow_batch".into(),
                count: 8,
                start_index: 1,
                port_step: 0,
                auto_start: false,
                config: json!({}),
            })
            .await
            .unwrap()
            .created;
        let ids: Vec<String> = created.iter().map(|d| d.id.clone()).collect();

        // 8 * 120ms = 960ms if sequential; concurrent must finish far below 600ms.
        let t0 = Instant::now();
        let start_res = engine
            .batch(BatchDevicesRequest {
                action: "start".into(),
                ids: ids.clone(),
                all: false,
                driver: None,
                status: None,
                q: None,
                params: None,
            })
            .await
            .unwrap();
        let start_elapsed = t0.elapsed();
        assert_eq!(start_res.succeeded, 8);
        assert!(start_res.failed.is_empty());
        assert!(
            start_elapsed < Duration::from_millis(600),
            "batch start took {start_elapsed:?}, expected concurrent execution"
        );

        let saved_running: Vec<String> = serde_json::from_value(
            repo.get_setting(RUNNING_DEVICES_KEY)
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(saved_running.len(), 8);

        let saved_online: BTreeMap<String, Vec<bool>> =
            serde_json::from_value(repo.get_setting(CHANNEL_ONLINE_KEY).await.unwrap().unwrap())
                .unwrap();
        assert_eq!(saved_online.len(), 8);

        // Concurrent batch stop
        let t1 = Instant::now();
        let stop_res = engine
            .batch(BatchDevicesRequest {
                action: "stop".into(),
                ids: ids.clone(),
                all: false,
                driver: None,
                status: None,
                q: None,
                params: None,
            })
            .await
            .unwrap();
        let stop_elapsed = t1.elapsed();
        assert_eq!(stop_res.succeeded, 8);
        assert!(stop_res.failed.is_empty());
        assert!(
            stop_elapsed < Duration::from_millis(600),
            "batch stop took {stop_elapsed:?}, expected concurrent execution"
        );

        let saved_running: Vec<String> = serde_json::from_value(
            repo.get_setting(RUNNING_DEVICES_KEY)
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(saved_running.is_empty());

        // Start one device and verify snapshot/list stay responsive and conflicting start is rejected during stop.
        let one_id = ids[0].clone();
        engine.start(&one_id).await.unwrap();
        gate_stop.store(true, Ordering::SeqCst);

        let stop_engine = Arc::clone(&engine);
        let stop_id = one_id.clone();
        let stop_task = tokio::spawn(async move {
            stop_engine
                .batch(BatchDevicesRequest {
                    action: "stop".into(),
                    ids: vec![stop_id],
                    all: false,
                    driver: None,
                    status: None,
                    q: None,
                    params: None,
                })
                .await
        });

        stop_entered.notified().await;

        let snap = tokio::time::timeout(Duration::from_secs(2), engine.snapshot(&one_id))
            .await
            .expect("snapshot must not block while batch stop is running")
            .unwrap();
        assert_eq!(snap.status, "stopped");

        assert!(matches!(
            engine.start(&one_id).await,
            Err(Error::Conflict(_))
        ));

        stop_release.notify_one();
        let res = stop_task.await.unwrap().unwrap();
        assert_eq!(res.succeeded, 1);
        assert!(res.failed.is_empty());

        // Restarting after stop completes must succeed.
        assert_eq!(engine.start(&one_id).await.unwrap().status, "running");
        gate_stop.store(false, Ordering::SeqCst);
        engine.shutdown().await;
    }
}

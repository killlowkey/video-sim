use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sim_engine::{Engine, Error};
use sim_media::MediaLibrary;
use sim_sdk::{
    BatchDevicesRequest, BatchFailure, BatchResult, BulkCreateDevicesRequest, BulkCreateResult,
    ConfigBundle, CreateDevice, DeviceSpec, DeviceWithState, DriverDescriptor, DriverError,
    ExportDevice, GbSettings, ImportConfigRequest, ImportConfigResult, McpSettings, MediaFileInfo,
    PlatformSettings, RuntimeSnapshot, TrafficMeter, UpdateDevice,
};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, RwLock};

pub const GB_SETTINGS_KEY: &str = "gb28181_global";
pub const PLATFORM_SETTINGS_KEY: &str = "platform_settings";
pub const MCP_SETTINGS_KEY: &str = "mcp_settings";
pub const TRAFFIC_STATS_KEY: &str = "traffic_stats";
const MAX_MEDIA_UPLOAD_BYTES: usize = 512 * 1024 * 1024;
const MAX_ACTION_BODY_BYTES: usize = 20 * 1024 * 1024;
const MAX_BULK_BODY_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone)]
pub struct ApiState {
    pub engine: Arc<Engine>,
    pub gb_settings: Arc<RwLock<GbSettings>>,
    pub platform_settings: Arc<RwLock<PlatformSettings>>,
    pub mcp_settings: Arc<RwLock<McpSettings>>,
    pub media: Arc<MediaLibrary>,
    pub traffic: Arc<TrafficMeter>,
    pub settings_lock: Arc<tokio::sync::Mutex<()>>,
}

pub fn validate_mcp_token(value: &str) -> Result<(), String> {
    if (24..=256).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_graphic()) {
        Ok(())
    } else {
        Err("MCP 令牌须为 24–256 位可见非空格 ASCII 字符".into())
    }
}

fn generate_mcp_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn mcp_info_payload(settings: &McpSettings) -> Value {
    json!({
        "enabled": settings.enabled,
        "auth_enabled": settings.auth_enabled,
        "endpoint": "/mcp",
        "token": if settings.enabled && settings.auth_enabled { settings.token.as_str() } else { "" },
        "token_configured": !settings.token.is_empty(),
    })
}

pub fn routes(state: ApiState) -> Router {
    let media_upload = Router::new()
        .route("/api/v1/media", get(list_media).post(upload_media))
        .route("/api/v1/media/{id}", delete(delete_media))
        .layer(DefaultBodyLimit::disable());

    let device_actions = Router::new()
        .route("/api/v1/devices/{id}/actions/{action}", post(action))
        .layer(DefaultBodyLimit::max(MAX_ACTION_BODY_BYTES));

    let bulk_routes = Router::new()
        .route("/api/v1/devices/batch", post(batch))
        .route("/api/v1/import", post(import_config))
        .layer(DefaultBodyLimit::max(MAX_BULK_BODY_BYTES));

    Router::new()
        .route(
            "/api/v1/health",
            get(|| async {
                Json(json!({
                    "status": "ok",
                    "version": env!("CARGO_PKG_VERSION"),
                }))
            }),
        )
        .route("/api/v1/sdk/itc/events", get(sdk_itc_events))
        .route("/api/v1/sdk/uniview/events", get(sdk_uniview_events))
        .route("/api/v1/mcp/info", get(get_mcp_info))
        .route("/api/v1/mcp/settings", put(put_mcp_settings))
        .route("/api/v1/drivers", get(drivers))
        .route("/api/v1/overview", get(overview))
        .route("/api/v1/streams", get(streams_handler))
        .route("/api/v1/devices", get(list).post(create))
        .route("/api/v1/devices/bulk-create", post(bulk_create))
        .route("/api/v1/export", get(export_config))
        .route(
            "/api/v1/devices/{id}",
            get(get_one).put(update).delete(remove),
        )
        .route("/api/v1/devices/{id}/state", get(state_handler))
        .route("/api/v1/devices/{id}/start", post(start))
        .route("/api/v1/devices/{id}/stop", post(stop))
        .route("/api/v1/devices/{id}/streams/stop", post(stop_stream))
        .route(
            "/api/v1/settings/gb28181",
            get(get_gb_settings).put(put_gb_settings),
        )
        .route(
            "/api/v1/settings/platform",
            get(get_platform_settings).put(put_platform_settings),
        )
        .route("/api/v1/network/interfaces", get(network_interfaces))
        .merge(bulk_routes)
        .merge(device_actions)
        .merge(media_upload)
        .with_state(state)
}

struct ApiError(Error);
impl From<Error> for ApiError {
    fn from(error: Error) -> Self {
        Self(error)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            Error::Missing => StatusCode::NOT_FOUND,
            Error::Conflict(_) => StatusCode::CONFLICT,
            Error::Driver(DriverError::Invalid(_) | DriverError::Unsupported(_)) => {
                StatusCode::UNPROCESSABLE_ENTITY
            }
            Error::Driver(DriverError::Runtime(_)) => StatusCode::SERVICE_UNAVAILABLE,
            Error::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (status, Json(json!({ "error": self.0.to_string() }))).into_response()
    }
}

#[derive(Deserialize)]
struct ListParams {
    page: Option<usize>,
    page_size: Option<usize>,
    driver: Option<String>,
    status: Option<String>,
    q: Option<String>,
}

#[derive(Deserialize)]
struct UploadParams {
    filename: Option<String>,
}

#[derive(Deserialize)]
struct UpdateMcpSettings {
    enabled: bool,
    #[serde(default)]
    auth_enabled: Option<bool>,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    regenerate_token: bool,
}

async fn drivers(State(state): State<ApiState>) -> Json<Vec<DriverDescriptor>> {
    Json(state.engine.drivers())
}

async fn sdk_itc_events() -> Json<Value> {
    Json(sim_proto::itc_sdk_event_catalog())
}

async fn sdk_uniview_events() -> Json<Value> {
    Json(sim_proto::uniview_event_catalog())
}

async fn list(
    State(state): State<ApiState>,
    Query(params): Query<ListParams>,
) -> Result<Response, ApiError> {
    if params.page.is_some()
        || params.page_size.is_some()
        || params.driver.is_some()
        || params.status.is_some()
        || params.q.is_some()
    {
        let paged = state
            .engine
            .list_paged(
                params.page.unwrap_or(1),
                params.page_size.unwrap_or(20),
                params.driver.as_deref(),
                params.status.as_deref(),
                params.q.as_deref(),
            )
            .await?;
        Ok(Json(paged).into_response())
    } else {
        Ok(Json(state.engine.list().await?).into_response())
    }
}

async fn get_one(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<Json<DeviceWithState>, ApiError> {
    Ok(Json(state.engine.get_with_state(&id).await?))
}

async fn batch(
    State(state): State<ApiState>,
    Json(input): Json<BatchDevicesRequest>,
) -> Result<Json<BatchResult>, ApiError> {
    Ok(Json(state.engine.batch(input).await?))
}

async fn bulk_create(
    State(state): State<ApiState>,
    Json(input): Json<BulkCreateDevicesRequest>,
) -> Result<(StatusCode, Json<BulkCreateResult>), ApiError> {
    Ok((
        StatusCode::CREATED,
        Json(state.engine.bulk_create(input).await?),
    ))
}

async fn export_config(State(state): State<ApiState>) -> Result<Json<ConfigBundle>, ApiError> {
    let devices = state
        .engine
        .list()
        .await?
        .into_iter()
        .map(|d| ExportDevice {
            name: d.name,
            driver: d.driver,
            config: d.config,
        })
        .collect();
    let gb28181 = Some(state.gb_settings.read().unwrap().clone());
    let platform = Some(state.platform_settings.read().unwrap().clone());
    let exported_at_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Ok(Json(ConfigBundle {
        version: 1,
        exported_at_ms,
        app_version: env!("CARGO_PKG_VERSION").into(),
        gb28181,
        platform,
        devices,
    }))
}

async fn import_config(
    State(state): State<ApiState>,
    Json(req): Json<ImportConfigRequest>,
) -> Result<Json<ImportConfigResult>, ApiError> {
    let mode = req.mode.trim().to_ascii_lowercase();
    if !matches!(mode.as_str(), "merge" | "replace") {
        return Err(ApiError(Error::Driver(DriverError::Invalid(
            "导入模式仅支持 merge 或 replace".into(),
        ))));
    }
    if req.bundle.version != 1 {
        return Err(ApiError(Error::Driver(DriverError::Invalid(format!(
            "不支持的配置包版本: {}",
            req.bundle.version
        )))));
    }

    // Validate settings before making any mutations
    let mut next_gb = req.bundle.gb28181.clone();
    if req.include_settings
        && let Some(ref mut gb) = next_gb
    {
        gb.normalize();
        sim_proto::validate_gb_settings(gb)
            .map_err(|msg| ApiError(Error::Driver(DriverError::Invalid(msg))))?;
    }
    let mut next_platform = req.bundle.platform.clone();
    if req.include_settings
        && let Some(ref mut pf) = next_platform
    {
        pf.normalize();
        pf.validate()
            .map_err(|msg| ApiError(Error::Driver(DriverError::Invalid(msg))))?;
    }

    // In replace mode, validate capacity and all devices first so a broken bundle never wipes existing data
    if mode == "replace" {
        if req.bundle.devices.len() > sim_engine::MAX_DEVICES {
            return Err(ApiError(Error::Conflict("导入配置超过设备数量上限")));
        }
        for (idx, item) in req.bundle.devices.iter().enumerate() {
            state
                .engine
                .validate_create_input(&item.name, &item.driver, &item.config)
                .map_err(|err| {
                    ApiError(Error::Driver(DriverError::Invalid(format!(
                        "第 {} 台设备「{}」校验失败: {}",
                        idx + 1,
                        item.name,
                        err
                    ))))
                })?;
        }
    }

    let mut deleted = 0usize;
    if mode == "replace" {
        let existing = state.engine.list().await?;
        for dev in existing {
            match state.engine.delete(&dev.id).await {
                Ok(()) => deleted += 1,
                Err(Error::Missing) => {}
                Err(err) => return Err(err.into()),
            }
        }
    }

    let mut settings_updated = false;
    if req.include_settings && (next_gb.is_some() || next_platform.is_some()) {
        let _guard = state.settings_lock.lock().await;
        if let Some(gb) = next_gb {
            let serialized = serde_json::to_value(&gb)
                .map_err(|e| ApiError(Error::Driver(DriverError::Invalid(e.to_string()))))?;
            state
                .engine
                .set_setting(GB_SETTINGS_KEY, serialized)
                .await?;
            *state.gb_settings.write().unwrap() = gb;
            settings_updated = true;
        }
        if let Some(pf) = next_platform {
            let serialized = serde_json::to_value(&pf)
                .map_err(|e| ApiError(Error::Driver(DriverError::Invalid(e.to_string()))))?;
            state
                .engine
                .set_setting(PLATFORM_SETTINGS_KEY, serialized)
                .await?;
            *state.platform_settings.write().unwrap() = pf;
            settings_updated = true;
        }
    }

    let mut created = 0usize;
    let mut failed = Vec::new();
    for (idx, item) in req.bundle.devices.into_iter().enumerate() {
        let name = item.name.clone();
        match state
            .engine
            .create(CreateDevice {
                name: item.name,
                driver: item.driver,
                config: item.config,
            })
            .await
        {
            Ok(_) => created += 1,
            Err(err) => failed.push(BatchFailure {
                id: format!("#{}", idx + 1),
                name,
                error: err.to_string(),
            }),
        }
    }

    Ok(Json(ImportConfigResult {
        created,
        deleted,
        settings_updated,
        failed,
    }))
}

async fn create(
    State(state): State<ApiState>,
    Json(input): Json<CreateDevice>,
) -> Result<(StatusCode, Json<DeviceSpec>), ApiError> {
    Ok((StatusCode::CREATED, Json(state.engine.create(input).await?)))
}

async fn update(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(input): Json<UpdateDevice>,
) -> Result<Json<DeviceSpec>, ApiError> {
    Ok(Json(state.engine.update(&id, input).await?))
}

async fn remove(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.engine.delete(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn state_handler(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<Json<RuntimeSnapshot>, ApiError> {
    Ok(Json(state.engine.snapshot(&id).await?))
}

async fn start(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<Json<RuntimeSnapshot>, ApiError> {
    Ok(Json(state.engine.start(&id).await?))
}

#[derive(Deserialize)]
struct StopStreamRequest {
    call_id: String,
}

async fn stop(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<Json<RuntimeSnapshot>, ApiError> {
    Ok(Json(state.engine.stop(&id).await?))
}

async fn stop_stream(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(input): Json<StopStreamRequest>,
) -> Result<Json<Value>, ApiError> {
    let stopped = state.engine.stop_stream(&id, &input.call_id).await?;
    Ok(Json(json!({ "stopped": stopped })))
}

async fn action(
    State(state): State<ApiState>,
    Path((id, action)): Path<(String, String)>,
    Json(input): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(state.engine.action(&id, &action, input).await?))
}

async fn get_gb_settings(State(state): State<ApiState>) -> Json<GbSettings> {
    Json(state.gb_settings.read().unwrap().clone())
}

async fn put_gb_settings(
    State(state): State<ApiState>,
    Json(mut input): Json<GbSettings>,
) -> Result<Json<GbSettings>, ApiError> {
    input.normalize();
    sim_proto::validate_gb_settings(&input)
        .map_err(|msg| ApiError(Error::Driver(DriverError::Invalid(msg))))?;
    let serialized = serde_json::to_value(&input)
        .map_err(|e| ApiError(Error::Driver(DriverError::Invalid(e.to_string()))))?;
    let _guard = state.settings_lock.lock().await;
    state
        .engine
        .set_setting(GB_SETTINGS_KEY, serialized)
        .await?;
    *state.gb_settings.write().unwrap() = input.clone();
    Ok(Json(input))
}

async fn get_platform_settings(State(state): State<ApiState>) -> Json<PlatformSettings> {
    Json(state.platform_settings.read().unwrap().clone())
}

async fn network_interfaces() -> Json<Vec<crate::net::NetworkInterface>> {
    Json(crate::net::list_ipv4_interfaces())
}

async fn put_platform_settings(
    State(state): State<ApiState>,
    Json(mut input): Json<PlatformSettings>,
) -> Result<Json<PlatformSettings>, ApiError> {
    input.normalize();
    input
        .validate()
        .map_err(|msg| ApiError(Error::Driver(DriverError::Invalid(msg))))?;
    let serialized = serde_json::to_value(&input)
        .map_err(|e| ApiError(Error::Driver(DriverError::Invalid(e.to_string()))))?;
    let _guard = state.settings_lock.lock().await;
    state
        .engine
        .set_setting(PLATFORM_SETTINGS_KEY, serialized)
        .await?;
    *state.platform_settings.write().unwrap() = input.clone();
    Ok(Json(input))
}

async fn get_mcp_info(State(state): State<ApiState>) -> Json<Value> {
    let settings = state.mcp_settings.read().unwrap().clone();
    Json(mcp_info_payload(&settings))
}

async fn put_mcp_settings(
    State(state): State<ApiState>,
    Json(input): Json<UpdateMcpSettings>,
) -> Result<Json<Value>, ApiError> {
    let _guard = state.settings_lock.lock().await;
    let current = state.mcp_settings.read().unwrap().clone();
    let next_auth_enabled = input.auth_enabled.unwrap_or(current.auth_enabled);
    let next_token = if input.regenerate_token {
        generate_mcp_token()
    } else if let Some(raw) = input
        .token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        validate_mcp_token(raw)
            .map_err(|msg| ApiError(Error::Driver(DriverError::Invalid(msg))))?;
        raw.to_owned()
    } else if !current.token.is_empty() && validate_mcp_token(&current.token).is_ok() {
        current.token.clone()
    } else if input.enabled && next_auth_enabled {
        generate_mcp_token()
    } else {
        current.token.clone()
    };

    let next = McpSettings {
        enabled: input.enabled,
        auth_enabled: next_auth_enabled,
        token: next_token,
    };
    let serialized = serde_json::to_value(&next)
        .map_err(|e| ApiError(Error::Driver(DriverError::Invalid(e.to_string()))))?;
    state
        .engine
        .set_setting(MCP_SETTINGS_KEY, serialized)
        .await?;
    *state.mcp_settings.write().unwrap() = next.clone();
    tracing::info!(
        mcp_enabled = next.enabled,
        mcp_auth_enabled = next.auth_enabled,
        "MCP settings updated"
    );
    Ok(Json(mcp_info_payload(&next)))
}

async fn list_media(State(state): State<ApiState>) -> Json<Vec<MediaFileInfo>> {
    let items = state
        .media
        .list()
        .into_iter()
        .map(|m| MediaFileInfo {
            id: m.id,
            name: m.name,
            builtin: m.builtin,
            size_bytes: m.size_bytes,
            frames: m.frames,
            native_fps: m.native_fps,
            natural_bitrate_kbps: m.natural_bitrate_kbps,
            video_codec: m.video_codec.as_str().to_owned(),
            has_audio: m.has_audio,
            audio_codec: m.audio_codec.map(|c| c.as_str().to_owned()),
            audio_sample_rate: m.audio_sample_rate,
        })
        .collect();
    Json(items)
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((h << 4) | l) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

async fn upload_media(
    State(state): State<ApiState>,
    Query(params): Query<UploadParams>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let filename = params
        .filename
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            headers
                .get("x-filename")
                .and_then(|v| v.to_str().ok())
                .map(percent_decode)
        })
        .unwrap_or_default();

    let bytes = match to_bytes(body, MAX_MEDIA_UPLOAD_BYTES).await {
        Ok(b) => b,
        Err(err) => {
            let msg = if err.to_string().contains("length limit") {
                format!(
                    "视频文件过大，最大支持 {} MB",
                    MAX_MEDIA_UPLOAD_BYTES / (1024 * 1024)
                )
            } else {
                format!("读取上传文件失败: {err}")
            };
            let status = if err.to_string().contains("length limit") {
                StatusCode::PAYLOAD_TOO_LARGE
            } else {
                StatusCode::BAD_REQUEST
            };
            return (status, Json(json!({ "error": msg }))).into_response();
        }
    };

    let media = Arc::clone(&state.media);
    let saved = match tokio::task::spawn_blocking(move || media.save(&filename, &bytes)).await {
        Ok(Ok(entry)) => entry,
        Ok(Err(msg)) => {
            return ApiError(Error::Driver(DriverError::Invalid(msg))).into_response();
        }
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": format!("媒体解析任务异常: {err}") })),
            )
                .into_response();
        }
    };

    (
        StatusCode::CREATED,
        Json(MediaFileInfo {
            id: saved.id,
            name: saved.name,
            builtin: saved.builtin,
            size_bytes: saved.size_bytes,
            frames: saved.frames,
            native_fps: saved.native_fps,
            natural_bitrate_kbps: saved.natural_bitrate_kbps,
            video_codec: saved.video_codec.as_str().to_owned(),
            has_audio: saved.has_audio,
            audio_codec: saved.audio_codec.map(|c| c.as_str().to_owned()),
            audio_sample_rate: saved.audio_sample_rate,
        }),
    )
        .into_response()
}

async fn delete_media(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let media = Arc::clone(&state.media);
    match tokio::task::spawn_blocking(move || media.delete(&id)).await {
        Ok(Ok(true)) => StatusCode::NO_CONTENT.into_response(),
        Ok(Ok(false)) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "媒体文件不存在" })),
        )
            .into_response(),
        Ok(Err(msg)) => ApiError(Error::Driver(DriverError::Invalid(msg))).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("删除媒体任务异常: {err}") })),
        )
            .into_response(),
    }
}

#[derive(Clone, Serialize)]
struct DeviceStreamEntry {
    device_id: String,
    device_name: String,
    driver: String,
    call_id: String,
    channel_id: String,
    stream_type: String,
    protocol: String,
    destination: String,
    ssrc: String,
    codec: String,
    media_file: String,
    fps: u32,
    bitrate_kbps: u32,
    speed: f64,
    paused: bool,
    frames_sent: u64,
    bytes_sent: u64,
    started_at_ms: u64,
    has_audio: bool,
    fault_active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    start_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_time: Option<String>,
}

#[derive(Clone, Serialize)]
struct DeviceChannelStream {
    device_id: String,
    device_name: String,
    driver: String,
    status: String,
    channel_index: usize,
    channel_label: String,
    endpoint: String,
    protocol: String,
    media_file: String,
    fps: u32,
    bitrate_kbps: u32,
    codec: String,
    active_count: usize,
}

fn extract_device_streams(device: &DeviceWithState) -> Vec<DeviceStreamEntry> {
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

fn extract_device_channels(
    device: &DeviceWithState,
    active_streams: &[DeviceStreamEntry],
    gb_global: &GbSettings,
    platform_host: &str,
) -> Vec<DeviceChannelStream> {
    let details = &device.state.details;
    let cfg = &device.config;
    let status = device.state.status.to_ascii_lowercase();
    let media_file = details
        .get("media_file")
        .or_else(|| cfg.get("media_file"))
        .and_then(Value::as_str)
        .unwrap_or("builtin")
        .to_owned();
    let fps = details
        .get("fps")
        .or_else(|| cfg.get("fps"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    let bitrate_kbps = details
        .get("bitrate_kbps")
        .or_else(|| cfg.get("bitrate_kbps"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    let codec = details
        .get("codec")
        .and_then(Value::as_str)
        .unwrap_or(if device.driver == "gb28181" {
            "H264/PS"
        } else {
            "H264"
        })
        .to_owned();

    if device.driver == "gb28181" {
        let transport = details
            .get("transport")
            .or_else(|| cfg.get("transport"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(gb_global.transport.as_str())
            .to_ascii_uppercase();
        let protocol = format!("GB28181/{transport}");
        let mut channel_ids: Vec<String> = details
            .get("channel_ids")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if channel_ids.is_empty() {
            let count = cfg
                .get("channels")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .clamp(1, 64) as usize;
            let base_id = cfg
                .get("device_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !base_id.is_empty() {
                if count == 1 {
                    channel_ids.push(base_id.to_owned());
                } else if base_id.len() == 20 && base_id.is_ascii() {
                    let prefix = &base_id[..10];
                    let base_seq: u64 = base_id[13..].parse().unwrap_or(1);
                    for i in 0..count {
                        let seq = (base_seq + i as u64) % 10_000_000;
                        channel_ids.push(format!("{prefix}132{seq:07}"));
                    }
                } else {
                    for i in 0..count {
                        channel_ids.push(format!("{base_id}#{}", i + 1));
                    }
                }
            }
        }
        return channel_ids
            .into_iter()
            .enumerate()
            .map(|(idx, ch_id)| {
                let active_count = active_streams
                    .iter()
                    .filter(|s| s.channel_id == ch_id)
                    .count();
                DeviceChannelStream {
                    device_id: device.id.clone(),
                    device_name: device.name.clone(),
                    driver: device.driver.clone(),
                    status: status.clone(),
                    channel_index: idx + 1,
                    channel_label: format!("CH{:02}", idx + 1),
                    endpoint: ch_id,
                    protocol: protocol.clone(),
                    media_file: media_file.clone(),
                    fps,
                    bitrate_kbps,
                    codec: codec.clone(),
                    active_count,
                }
            })
            .collect();
    }

    if device.driver == "rtmp" {
        let mut urls: Vec<String> = details
            .get("stream_urls")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if urls.is_empty() {
            let count = cfg
                .get("channels")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .clamp(1, 64) as usize;
            let base_url = cfg
                .get("target_url")
                .and_then(Value::as_str)
                .unwrap_or("rtmp://")
                .trim();
            for i in 1..=count {
                if count == 1 {
                    urls.push(base_url.to_owned());
                } else if let Some((before, query)) = base_url.split_once('?') {
                    urls.push(format!("{before}_ch{i}?{query}"));
                } else {
                    urls.push(format!("{base_url}_ch{i}"));
                }
            }
        }
        return urls
            .into_iter()
            .enumerate()
            .map(|(idx, ep)| {
                let label = format!("CH{:02}", idx + 1);
                let active_count = active_streams
                    .iter()
                    .filter(|s| s.channel_id == label)
                    .count();
                DeviceChannelStream {
                    device_id: device.id.clone(),
                    device_name: device.name.clone(),
                    driver: device.driver.clone(),
                    status: status.clone(),
                    channel_index: idx + 1,
                    channel_label: label,
                    endpoint: ep,
                    protocol: "RTMP".into(),
                    media_file: media_file.clone(),
                    fps,
                    bitrate_kbps,
                    codec: codec.clone(),
                    active_count,
                }
            })
            .collect();
    }

    let mut urls: Vec<String> = details
        .get("stream_urls")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if urls.is_empty()
        && let Some(single) = details
            .get("url")
            .or_else(|| details.get("rtsp_url"))
            .and_then(Value::as_str)
    {
        urls.push(single.to_owned());
    }
    if urls.is_empty() {
        let count = cfg
            .get("channels")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .clamp(1, 64) as usize;
        let port = if device.driver == "rtsp" {
            cfg.get("port")
        } else {
            cfg.get("rtsp_port")
        }
        .and_then(Value::as_u64)
        .unwrap_or(0);
        for i in 1..=count {
            let ep = if port > 0 {
                if count == 1 {
                    format!("rtsp://{platform_host}:{port}/live")
                } else {
                    format!("rtsp://{platform_host}:{port}/live/ch{i}")
                }
            } else {
                String::from("待启动分配")
            };
            urls.push(ep);
        }
    }

    urls.into_iter()
        .enumerate()
        .map(|(idx, ep)| {
            let active_count = active_streams
                .iter()
                .filter(|s| rtsp_stream_matches_channel(&ep, idx, &s.channel_id))
                .count();
            DeviceChannelStream {
                device_id: device.id.clone(),
                device_name: device.name.clone(),
                driver: device.driver.clone(),
                status: status.clone(),
                channel_index: idx + 1,
                channel_label: format!("CH{:02}", idx + 1),
                endpoint: ep,
                protocol: "RTSP".into(),
                media_file: media_file.clone(),
                fps,
                bitrate_kbps,
                codec: codec.clone(),
                active_count,
            }
        })
        .collect()
}

fn endpoint_path(endpoint: &str) -> Option<&str> {
    let after_scheme = endpoint.split_once("://")?.1;
    let slash = after_scheme.find('/')?;
    let path = after_scheme[slash..]
        .split('?')
        .next()?
        .trim_end_matches('/');
    (!path.is_empty()).then_some(path)
}

fn path_matches_prefix(stream_path: &str, prefix: &str) -> bool {
    stream_path == prefix
        || stream_path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

pub(crate) fn rtsp_stream_matches_channel(endpoint: &str, idx: usize, channel_id: &str) -> bool {
    let stream_path = channel_id
        .trim()
        .split('?')
        .next()
        .unwrap_or("")
        .trim_end_matches('/');
    if stream_path.is_empty() {
        return false;
    }
    let Some(ep_path) = endpoint_path(endpoint) else {
        return false;
    };
    if path_matches_prefix(stream_path, ep_path) {
        return true;
    }
    if let Some(uniview_prefix) = ep_path.strip_suffix("/s0/live")
        && path_matches_prefix(stream_path, uniview_prefix)
    {
        return true;
    }
    idx == 0
        && path_matches_prefix(ep_path, "/live")
        && matches!(stream_path, "/live" | "/live/main" | "/live/sub")
}

async fn streams_handler(State(state): State<ApiState>) -> Result<Json<Value>, ApiError> {
    let devices = state.engine.list_all_with_state().await?;
    let gb_global = state.gb_settings.read().unwrap().clone();
    let platform_host = state
        .platform_settings
        .read()
        .unwrap()
        .display_host()
        .to_owned();

    let mut active = Vec::new();
    let mut channels = Vec::new();
    let mut streaming_devices = 0usize;
    let mut by_driver: BTreeMap<String, usize> = BTreeMap::new();
    let mut total_bitrate_kbps = 0u64;
    let mut active_bytes_sent = 0u64;
    let mut active_frames_sent = 0u64;

    for dev in &devices {
        let dev_streams = extract_device_streams(dev);
        if !dev_streams.is_empty() {
            streaming_devices += 1;
            *by_driver.entry(dev.driver.clone()).or_insert(0) += dev_streams.len();
            for s in &dev_streams {
                total_bitrate_kbps += u64::from(s.bitrate_kbps);
                active_bytes_sent += s.bytes_sent;
                active_frames_sent += s.frames_sent;
            }
        }
        channels.extend(extract_device_channels(
            dev,
            &dev_streams,
            &gb_global,
            &platform_host,
        ));
        active.extend(dev_streams);
    }

    let traffic = state.traffic.snapshot();
    let total_bytes_sent = traffic.total_bytes_sent.max(active_bytes_sent);
    let total_frames_sent = traffic.total_frames_sent.max(active_frames_sent);

    active.sort_by_key(|a| std::cmp::Reverse(a.started_at_ms));
    channels.sort_by(|a, b| {
        b.active_count
            .cmp(&a.active_count)
            .then_with(|| (a.status != "running").cmp(&(b.status != "running")))
            .then_with(|| a.device_name.cmp(&b.device_name))
            .then_with(|| a.channel_index.cmp(&b.channel_index))
    });

    Ok(Json(json!({
        "active": active,
        "channels": channels,
        "summary": {
            "active_count": active.len(),
            "streaming_devices": streaming_devices,
            "total_channels": channels.len(),
            "total_bitrate_kbps": total_bitrate_kbps,
            "total_bytes_sent": total_bytes_sent,
            "total_frames_sent": total_frames_sent,
            "active_bytes_sent": active_bytes_sent,
            "active_frames_sent": active_frames_sent,
            "by_driver": by_driver,
        }
    })))
}

async fn overview(State(state): State<ApiState>) -> Result<Json<Value>, ApiError> {
    let devices = state.engine.list_all_with_state().await?;
    let media_items = state.media.list();
    let media_total_bytes: u64 = media_items.iter().map(|m| m.size_bytes).sum();

    let mut counts_by_driver: BTreeMap<String, usize> = BTreeMap::new();
    let mut running_by_driver: BTreeMap<String, usize> = BTreeMap::new();
    let mut streams_by_driver: BTreeMap<String, usize> = BTreeMap::new();
    let mut running = 0usize;
    let mut starting = 0usize;
    let mut stopped = 0usize;
    let mut streaming = 0usize;
    let mut total_connections = 0usize;
    let mut unique_ips: HashSet<String> = HashSet::new();
    let mut all_streams = Vec::new();
    let mut total_bitrate_kbps = 0u64;
    let mut active_bytes_sent = 0u64;
    let mut active_frames_sent = 0u64;

    let mut device_summaries = Vec::with_capacity(devices.len());

    for dev in &devices {
        *counts_by_driver.entry(dev.driver.clone()).or_insert(0) += 1;
        let status_lower = dev.state.status.to_ascii_lowercase();
        match status_lower.as_str() {
            "running" => {
                running += 1;
                *running_by_driver.entry(dev.driver.clone()).or_insert(0) += 1;
            }
            "starting" | "stopping" => {
                starting += 1;
            }
            _ => {
                stopped += 1;
            }
        }

        let dev_streams = extract_device_streams(dev);
        let dev_stream_count = dev_streams.len();
        if dev_stream_count > 0 {
            streaming += 1;
            *streams_by_driver.entry(dev.driver.clone()).or_insert(0) += dev_stream_count;
            for s in &dev_streams {
                total_bitrate_kbps += u64::from(s.bitrate_kbps);
                active_bytes_sent += s.bytes_sent;
                active_frames_sent += s.frames_sent;
            }
            all_streams.extend(dev_streams);
        }

        let mut dev_peer_count = 0usize;
        if let Some(conns) = dev
            .state
            .details
            .get("connections")
            .and_then(Value::as_array)
        {
            for conn in conns {
                dev_peer_count += 1;
                total_connections += 1;
                if let Some(ip) = conn.get("ip").and_then(Value::as_str)
                    && !ip.is_empty()
                {
                    unique_ips.insert(ip.to_owned());
                }
            }
        }

        device_summaries.push((
            dev_stream_count,
            status_lower == "running",
            json!({
                "id": dev.id,
                "name": dev.name,
                "driver": dev.driver,
                "status": dev.state.status,
                "active_streams": dev_stream_count,
                "connections": dev_peer_count,
                "details": dev.state.details,
                "config": dev.config,
            }),
        ));
    }

    let traffic = state.traffic.snapshot();
    let total_bytes_sent = traffic.total_bytes_sent.max(active_bytes_sent);
    let total_frames_sent = traffic.total_frames_sent.max(active_frames_sent);

    all_streams.sort_by_key(|a| std::cmp::Reverse(a.started_at_ms));
    let active_count = all_streams.len();
    all_streams.truncate(8);

    device_summaries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let devices_preview: Vec<Value> = device_summaries.into_iter().take(8).map(|t| t.2).collect();

    Ok(Json(json!({
        "devices": {
            "total": devices.len(),
            "running": running,
            "starting": starting,
            "stopped": stopped,
            "streaming": streaming,
        },
        "counts_by_driver": counts_by_driver,
        "running_by_driver": running_by_driver,
        "streams_by_driver": streams_by_driver,
        "streams": {
            "active_count": active_count,
            "total_bitrate_kbps": total_bitrate_kbps,
            "total_bytes_sent": total_bytes_sent,
            "total_frames_sent": total_frames_sent,
            "active_bytes_sent": active_bytes_sent,
            "active_frames_sent": active_frames_sent,
        },
        "peers": {
            "total_connections": total_connections,
            "unique_ips": unique_ips.len(),
        },
        "media": {
            "count": media_items.len(),
            "total_bytes": media_total_bytes,
        },
        "active_streams": all_streams,
        "devices_preview": devices_preview,
    })))
}

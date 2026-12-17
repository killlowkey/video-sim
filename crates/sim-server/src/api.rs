use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sim_engine::{Engine, Error};
use sim_media::MediaLibrary;
use sim_sdk::{
    BatchDevicesRequest, BatchResult, CreateDevice, DeviceSpec, DeviceWithState, DriverDescriptor,
    DriverError, GbSettings, McpSettings, MediaFileInfo, PlatformSettings, RuntimeSnapshot,
    UpdateDevice,
};
use std::sync::{Arc, RwLock};

pub const GB_SETTINGS_KEY: &str = "gb28181_global";
pub const PLATFORM_SETTINGS_KEY: &str = "platform_settings";
pub const MCP_SETTINGS_KEY: &str = "mcp_settings";
const MAX_MEDIA_UPLOAD_BYTES: usize = 512 * 1024 * 1024;

#[derive(Clone)]
pub struct ApiState {
    pub engine: Arc<Engine>,
    pub gb_settings: Arc<RwLock<GbSettings>>,
    pub platform_settings: Arc<RwLock<PlatformSettings>>,
    pub mcp_settings: Arc<RwLock<McpSettings>>,
    pub media: Arc<MediaLibrary>,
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
        "endpoint": "/mcp",
        "token": if settings.enabled { settings.token.as_str() } else { "" },
        "token_configured": !settings.token.is_empty(),
    })
}

pub fn routes(state: ApiState) -> Router {
    let media_upload = Router::new()
        .route("/api/v1/media", get(list_media).post(upload_media))
        .route("/api/v1/media/{id}", delete(delete_media))
        .layer(DefaultBodyLimit::disable());

    Router::new()
        .route(
            "/api/v1/health",
            get(|| async { Json(json!({"status":"ok"})) }),
        )
        .route("/api/v1/mcp/info", get(get_mcp_info))
        .route("/api/v1/mcp/settings", put(put_mcp_settings))
        .route("/api/v1/drivers", get(drivers))
        .route("/api/v1/devices", get(list).post(create))
        .route("/api/v1/devices/batch", post(batch))
        .route(
            "/api/v1/devices/{id}",
            get(get_one).put(update).delete(remove),
        )
        .route("/api/v1/devices/{id}/state", get(state_handler))
        .route("/api/v1/devices/{id}/start", post(start))
        .route("/api/v1/devices/{id}/stop", post(stop))
        .route("/api/v1/devices/{id}/actions/{action}", post(action))
        .route(
            "/api/v1/settings/gb28181",
            get(get_gb_settings).put(put_gb_settings),
        )
        .route(
            "/api/v1/settings/platform",
            get(get_platform_settings).put(put_platform_settings),
        )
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
    token: Option<String>,
    #[serde(default)]
    regenerate_token: bool,
}

async fn drivers(State(state): State<ApiState>) -> Json<Vec<DriverDescriptor>> {
    Json(state.engine.drivers())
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

async fn stop(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<Json<RuntimeSnapshot>, ApiError> {
    Ok(Json(state.engine.stop(&id).await?))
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
    let current = state.mcp_settings.read().unwrap().clone();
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
    } else if input.enabled {
        generate_mcp_token()
    } else {
        current.token.clone()
    };

    let next = McpSettings {
        enabled: input.enabled,
        token: next_token,
    };
    let serialized = serde_json::to_value(&next)
        .map_err(|e| ApiError(Error::Driver(DriverError::Invalid(e.to_string()))))?;
    state
        .engine
        .set_setting(MCP_SETTINGS_KEY, serialized)
        .await?;
    *state.mcp_settings.write().unwrap() = next.clone();
    tracing::info!(mcp_enabled = next.enabled, "MCP settings updated");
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
        }),
    )
        .into_response()
}

async fn delete_media(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let removed = state
        .media
        .delete(&id)
        .map_err(|msg| ApiError(Error::Driver(DriverError::Invalid(msg))))?;
    if removed {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError(Error::Missing))
    }
}

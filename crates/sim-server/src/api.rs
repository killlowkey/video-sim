use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sim_engine::{Engine, Error};
use sim_media::MediaLibrary;
use sim_sdk::{
    BatchDevicesRequest, BatchResult, CreateDevice, DeviceSpec, DeviceWithState, DriverDescriptor,
    DriverError, GbSettings, MediaFileInfo, RuntimeSnapshot, UpdateDevice,
};
use std::sync::{Arc, RwLock};

pub const GB_SETTINGS_KEY: &str = "gb28181_global";
const MAX_MEDIA_UPLOAD_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone)]
pub struct ApiState {
    pub engine: Arc<Engine>,
    pub gb_settings: Arc<RwLock<GbSettings>>,
    pub media: Arc<MediaLibrary>,
}

pub fn routes(state: ApiState) -> Router {
    let media_upload = Router::new()
        .route("/api/v1/media", get(list_media).post(upload_media))
        .route("/api/v1/media/{id}", delete(delete_media))
        .layer(DefaultBodyLimit::max(MAX_MEDIA_UPLOAD_BYTES));

    Router::new()
        .route(
            "/api/v1/health",
            get(|| async { Json(json!({"status":"ok"})) }),
        )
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
    input.upstream = input.upstream.trim().to_owned();
    input.platform_id = input.platform_id.trim().to_owned();
    input.domain = input.domain.trim().to_owned();
    input.password = input.password.trim().to_owned();
    input.transport = if input.transport.trim().eq_ignore_ascii_case("tcp") {
        "tcp".into()
    } else {
        "udp".into()
    };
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

async fn upload_media(
    State(state): State<ApiState>,
    Query(params): Query<UploadParams>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<MediaFileInfo>), ApiError> {
    let filename = params
        .filename
        .or_else(|| {
            headers
                .get("x-filename")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        })
        .unwrap_or_default();
    let saved = state
        .media
        .save(&filename, &body)
        .map_err(|msg| ApiError(Error::Driver(DriverError::Invalid(msg))))?;
    Ok((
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
    ))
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

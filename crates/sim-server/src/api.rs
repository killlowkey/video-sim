use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use sim_engine::{Engine, Error};
use sim_sdk::{CreateDevice, DeviceSpec, DriverDescriptor, DriverError, RuntimeSnapshot};
use std::sync::Arc;

pub fn routes(engine: Arc<Engine>) -> Router {
    Router::new()
        .route(
            "/api/v1/health",
            get(|| async { Json(json!({"status":"ok"})) }),
        )
        .route("/api/v1/drivers", get(drivers))
        .route("/api/v1/devices", get(list).post(create))
        .route("/api/v1/devices/{id}", axum::routing::delete(delete))
        .route("/api/v1/devices/{id}/state", get(state))
        .route("/api/v1/devices/{id}/start", post(start))
        .route("/api/v1/devices/{id}/stop", post(stop))
        .route("/api/v1/devices/{id}/actions/{action}", post(action))
        .with_state(engine)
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

async fn drivers(State(engine): State<Arc<Engine>>) -> Json<Vec<DriverDescriptor>> {
    Json(engine.drivers())
}
async fn list(State(engine): State<Arc<Engine>>) -> Result<Json<Vec<DeviceSpec>>, ApiError> {
    Ok(Json(engine.list().await?))
}
async fn create(
    State(engine): State<Arc<Engine>>,
    Json(input): Json<CreateDevice>,
) -> Result<(StatusCode, Json<DeviceSpec>), ApiError> {
    Ok((StatusCode::CREATED, Json(engine.create(input).await?)))
}
async fn delete(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    engine.delete(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn state(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
) -> Result<Json<RuntimeSnapshot>, ApiError> {
    Ok(Json(engine.snapshot(&id).await?))
}
async fn start(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
) -> Result<Json<RuntimeSnapshot>, ApiError> {
    Ok(Json(engine.start(&id).await?))
}
async fn stop(
    State(engine): State<Arc<Engine>>,
    Path(id): Path<String>,
) -> Result<Json<RuntimeSnapshot>, ApiError> {
    Ok(Json(engine.stop(&id).await?))
}
async fn action(
    State(engine): State<Arc<Engine>>,
    Path((id, action)): Path<(String, String)>,
    Json(input): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(engine.action(&id, &action, input).await?))
}

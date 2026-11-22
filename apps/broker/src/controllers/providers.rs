//! HTTP endpoints for provider registration and work exchange.

use crate::{
    services::{blobs, providers, work},
    state::AppState,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    routing::{get, post},
};
use protocol::{BlobRef, WorkResult, WorkUnit, WorkerInfo, WorkerRegistration};
use uuid::Uuid;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/providers/status", get(list_providers))
        .route("/providers/register", post(register))
        .route("/providers/{id}/heartbeat", post(heartbeat))
        .route("/providers/{id}/work", get(claim))
        .route(
            "/providers/{worker}/work/{work}/outputs/{stream}",
            post(upload_output)
                .layer(DefaultBodyLimit::max(blobs::MAX_BLOB_SIZE)),
        )
        .route("/results", post(complete))
}

pub async fn list_providers(
    State(state): State<AppState>,
) -> Json<Vec<WorkerInfo>> {
    Json(providers::list(&state).await)
}

async fn register(
    State(state): State<AppState>,
    Json(request): Json<WorkerRegistration>,
) -> Json<WorkerInfo> {
    Json(providers::register(&state, request).await)
}

async fn heartbeat(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, (StatusCode, String)> {
    providers::heartbeat(&state, id)
        .await
        .map(|()| StatusCode::NO_CONTENT)
        .map_err(super::routes::service_error)
}

async fn claim(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Option<WorkUnit>>, (StatusCode, String)> {
    work::claim(&state, id)
        .await
        .map(Json)
        .map_err(super::routes::service_error)
}

async fn complete(
    State(state): State<AppState>,
    Json(result): Json<WorkResult>,
) -> Result<StatusCode, (StatusCode, String)> {
    work::complete(&state, result)
        .await
        .map(|()| StatusCode::NO_CONTENT)
        .map_err(super::routes::service_error)
}

async fn upload_output(
    State(state): State<AppState>,
    Path((worker, work_id, stream)): Path<(Uuid, Uuid, String)>,
    bytes: Bytes,
) -> Result<(StatusCode, Json<BlobRef>), (StatusCode, String)> {
    work::upload_output(&state, worker, work_id, &stream, &bytes)
        .await
        .map(|blob| (StatusCode::CREATED, Json(blob)))
        .map_err(super::routes::service_error)
}

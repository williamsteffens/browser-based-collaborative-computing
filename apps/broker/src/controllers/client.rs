//! HTTP endpoints for job submission and WASM module storage.

use crate::{
    services::{ServiceError, job, modules},
    state::AppState,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use protocol::{
    Job, JobRequest, JobStatus, WasmModule, Workflow, WorkflowRequest,
};
use std::collections::HashMap;
use uuid::Uuid;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/modules",
            post(upload_module)
                .layer(DefaultBodyLimit::max(modules::MAX_MODULE_SIZE)),
        )
        .route("/modules/{hash}", get(download_module))
        .route("/jobs", post(submit_job))
        .route("/workflows", post(submit_workflow))
        .route("/jobs/status", get(list_jobs))
        .route("/jobs/{id}", get(get_job))
}

pub async fn list_jobs(
    State(state): State<AppState>,
) -> Json<HashMap<Uuid, JobStatus>> {
    Json(job::list(&state).await)
}

pub async fn get_job(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<JobStatus>, StatusCode> {
    job::get(&state, id)
        .await
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}

async fn submit_job(
    State(state): State<AppState>,
    Json(request): Json<JobRequest>,
) -> Result<(StatusCode, Json<Job>), (StatusCode, String)> {
    job::submit(&state, request)
        .await
        .map(|job| (StatusCode::CREATED, Json(job)))
        .map_err(super::routes::service_error)
}

async fn submit_workflow(
    State(state): State<AppState>,
    Json(request): Json<WorkflowRequest>,
) -> Result<(StatusCode, Json<Workflow>), (StatusCode, String)> {
    job::submit_workflow(&state, request)
        .await
        .map(|workflow| (StatusCode::CREATED, Json(workflow)))
        .map_err(super::routes::service_error)
}

async fn upload_module(
    State(state): State<AppState>,
    bytes: Bytes,
) -> Result<(StatusCode, Json<WasmModule>), (StatusCode, String)> {
    modules::store(&state, &bytes)
        .await
        .map(|module| (StatusCode::CREATED, Json(module)))
        .map_err(super::routes::service_error)
}

async fn download_module(
    State(state): State<AppState>,
    Path(hash): Path<String>,
) -> Response {
    match modules::get(&state, &hash).await {
        Ok(Some(bytes)) => {
            ([(header::CONTENT_TYPE, "application/wasm")], bytes.to_vec())
                .into_response()
        }
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(ServiceError::Internal) => {
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
        Err(error) => super::routes::service_error(error).into_response(),
    }
}

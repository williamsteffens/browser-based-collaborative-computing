//! HTTP endpoints for job submission and WASM module storage.

use crate::{
    services::{ServiceError, job, modules},
    state::AppState,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use protocol::{Job, JobRequest, JobStatus, WasmModule};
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
        .route("/jobs/status", get(list_jobs))
        .route("/jobs/{id}", get(get_job))
        .route("/jobs/{id}/attempts", get(get_attempts))
}

async fn get_attempts(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<crate::state::AttemptTiming>>, StatusCode> {
    let inner = state.inner.read().await;
    if !inner.jobs.contains_key(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Json(inner.attempts.get(&id).cloned().unwrap_or_default()))
}

pub async fn list_jobs(
    State(state): State<AppState>,
) -> Json<HashMap<Uuid, JobStatus>> {
    Json(job::list(&state).await)
}

pub async fn get_job(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Response, StatusCode> {
    let status = job::get(&state, id).await.ok_or(StatusCode::NOT_FOUND)?;

    let mut response = Json(status).into_response();

    // Add scheduling time once the job has first been assigned
    // Later retries do not change this measurement
    if let Some(seconds) = job::scheduling_latency(&state, id).await {
        response.headers_mut().insert(
            "x-scheduling-latency-seconds",
            HeaderValue::from_str(&seconds.to_string()).unwrap(),
        );
    }
    if let Some(attempt) = state.inner.read().await.attempts
        .get(&id).and_then(|attempts| attempts.last())
    {
        for (name, value) in [
            ("x-provider-id", attempt.worker_id.to_string()),
            ("x-work-id", attempt.work_id.to_string()),
        ] {
            response.headers_mut().insert(
                name, HeaderValue::from_str(&value).unwrap(),
            );
        }
    }
    Ok(response)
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

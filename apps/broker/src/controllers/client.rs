//! HTTP endpoints for job submission and WASM module storage.

use crate::{
    services::{blobs, job, modules},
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
use protocol::{BlobRef, Job, JobRequest, JobStatus, WasmModule};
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
        .route("/blobs", post(upload_blob).layer(
            DefaultBodyLimit::max(blobs::MAX_BLOB_SIZE),
        ))
        .route("/blobs/{id}", get(download_blob))
        .route(
            "/providers/{worker}/work/{work}/outputs/{stream}",
            post(upload_output).layer(
                DefaultBodyLimit::max(blobs::MAX_BLOB_SIZE),
            ),
        )
        .route("/jobs", post(submit_job))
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
) -> Result<Response, StatusCode> {
    let status = job::get(&state, id).await.ok_or(StatusCode::NOT_FOUND)?;
    let mut response = Json(status).into_response();
    if let Some(seconds) = job::scheduling_latency(&state, id).await {
        response.headers_mut().insert(
            "x-scheduling-latency-seconds",
            HeaderValue::from_str(&seconds.to_string()).unwrap(),
        );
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
        Some(bytes) => {
            ([(header::CONTENT_TYPE, "application/wasm")], bytes.to_vec())
                .into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn upload_blob(
    State(state): State<AppState>, bytes: Bytes,
) -> Result<(StatusCode, Json<BlobRef>), (StatusCode, String)> {
    blobs::store(&state, &bytes).await
        .map(|blob| (StatusCode::CREATED, Json(blob)))
        .map_err(super::routes::service_error)
}

async fn download_blob(
    State(state): State<AppState>, Path(id): Path<String>,
) -> Response {
    match blobs::get(&state, &id).await {
        Some(bytes) => (
            [(header::CONTENT_TYPE, "application/octet-stream")],
            bytes.to_vec(),
        ).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn upload_output(
    State(state): State<AppState>,
    Path((worker, work, stream)): Path<(Uuid, Uuid, String)>,
    bytes: Bytes,
) -> Result<(StatusCode, Json<BlobRef>), (StatusCode, String)> {
    let limit = {
        let inner = state.inner.read().await;
        let assignment = inner.scheduler.assignment(work, worker)
            .ok_or_else(|| super::routes::service_error(
                crate::services::ServiceError::Conflict,
            ))?;
        match stream.as_str() {
            "stdout" => assignment.limits.stdout_bytes,
            "stderr" => assignment.limits.stderr_bytes,
            _ => return Err((StatusCode::BAD_REQUEST, "unknown stream".into())),
        }
    };
    if bytes.len() as u64 > limit {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, "output limit".into()));
    }
    let blob = blobs::store(&state, &bytes).await
        .map_err(super::routes::service_error)?;
    let mut inner = state.inner.write().await;
    if inner.scheduler.assignment(work, worker).is_none() {
        return Err(super::routes::service_error(
            crate::services::ServiceError::Conflict,
        ));
    }
    inner.output_blobs.insert((work, worker, blob.blob_id.clone()));
    Ok((StatusCode::CREATED, Json(blob)))
}

use crate::{services::job, state::AppState};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
};
use protocol::{Job, JobRequest, JobStatus};
use std::collections::HashMap;
use uuid::Uuid;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/jobs", post(submit_job))
        .route("/status/jobs", get(list_jobs))
        .route("/jobs/{id}", get(get_job))
}

pub async fn list_jobs(State(state): State<AppState>) -> Json<HashMap<Uuid, JobStatus>> {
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

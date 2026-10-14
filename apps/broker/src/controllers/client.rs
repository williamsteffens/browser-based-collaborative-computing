use crate::{services::job, state::AppState};
use axum::{
    Router,
    routing::get,
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use protocol::JobStatus;
use std::collections::HashMap;
use uuid::Uuid;

pub fn router() -> Router<AppState> {
    Router::new()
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

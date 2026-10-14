use crate::state::AppState;
use protocol::JobStatus;
use std::collections::HashMap;
use uuid::Uuid;

pub async fn list(state: &AppState) -> HashMap<Uuid, JobStatus> {
    state.inner
        .read()
        .await
        .jobs
        .clone()
}

pub async fn get(state: &AppState, id: Uuid) -> Option<JobStatus> {
    state
        .inner
        .read()
        .await
        .jobs
        .get(&id)
        .cloned()
}

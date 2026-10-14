use crate::state::AppState;
use protocol::WorkerInfo;

pub async fn list(state: &AppState) -> Vec<WorkerInfo> {
    state
        .inner
        .read()
        .await
        .providers
        .values()
        .cloned()
        .collect()
}

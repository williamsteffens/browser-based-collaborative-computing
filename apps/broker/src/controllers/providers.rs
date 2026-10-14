use crate::{services::providers, state::AppState};
use axum::{
    Router,
    routing::get,
    Json,
    extract::State
};
use protocol::WorkerInfo;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/status/providers", get(list_providers))
}

pub async fn list_providers(State(state): State<AppState>) -> Json<Vec<WorkerInfo>> {
    Json(providers::list(&state).await)
}

use super::{client, providers};
use crate::state::AppState;
use axum::{Router, routing::get};

/// HTTP paths live here; services do not know about URLs or status codes.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .merge(client::router())
        .merge(providers::router())
}

async fn health() -> &'static str {
    "ok"
}

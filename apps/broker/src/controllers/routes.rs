use super::{blobs, client, programs, providers};
use crate::services::ServiceError;
use crate::state::AppState;
use axum::{Router, routing::get};

/// HTTP paths
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .merge(client::router())
        .merge(programs::router())
        .merge(blobs::router())
        .merge(providers::router())
}

async fn health() -> &'static str {
    "ok"
}

pub(super) fn service_error(
    error: ServiceError,
) -> (axum::http::StatusCode, String) {
    tracing::warn!(?error, "request rejected by broker service");
    use axum::http::StatusCode;
    match error {
        ServiceError::InvalidRequest(message) => {
            (StatusCode::BAD_REQUEST, message.into())
        }
        ServiceError::PayloadTooLarge(message) => {
            (StatusCode::PAYLOAD_TOO_LARGE, message.into())
        }
        ServiceError::NotFound => {
            (StatusCode::NOT_FOUND, "unknown provider".into())
        }
        ServiceError::Conflict => (
            StatusCode::CONFLICT,
            "unknown or mismatched assignment".into(),
        ),
        ServiceError::Internal => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "broker persistence failed".into(),
        ),
    }
}

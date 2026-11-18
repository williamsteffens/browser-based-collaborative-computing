//! HTTP endpoints for uploading and downloading data blobs.

use crate::{
    services::{ServiceError, blobs},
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
use protocol::Blob;
use uuid::Uuid;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/blobs",
            post(upload_blob)
                .layer(DefaultBodyLimit::max(blobs::MAX_BLOB_SIZE)),
        )
        .route("/blobs/{id}", get(download_blob))
}

async fn upload_blob(
    State(state): State<AppState>,
    bytes: Bytes,
) -> Result<(StatusCode, Json<Blob>), (StatusCode, String)> {
    blobs::store(&state, &bytes)
        .await
        .map(|blob| (StatusCode::CREATED, Json(blob)))
        .map_err(super::routes::service_error)
}

async fn download_blob(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Response {
    match blobs::get(&state, id).await {
        Ok(Some(bytes)) => (
            [(header::CONTENT_TYPE, "application/octet-stream")],
            bytes.to_vec(),
        )
            .into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(ServiceError::Internal) => {
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
        Err(error) => super::routes::service_error(error).into_response(),
    }
}

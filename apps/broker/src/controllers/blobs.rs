//! HTTP endpoints for uploading and downloading data blobs.

use crate::{services::blobs, state::AppState};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Multipart, Path, State},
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
            // Leave room for the multipart boundary and part headers.
            post(upload_blob)
                .layer(DefaultBodyLimit::max(blobs::MAX_BLOB_SIZE + 64 * 1024)),
        )
        .route("/blobs/{id}", get(download_blob))
}

async fn upload_blob(
    State(state): State<AppState>,
    mut form: Multipart,
) -> Result<(StatusCode, Json<Blob>), (StatusCode, String)> {
    let Some(field) = form
        .next_field()
        .await
        .map_err(|error| (error.status(), error.body_text()))?
    else {
        return Err((StatusCode::BAD_REQUEST, "expected a file field".into()));
    };
    let bytes = field
        .bytes()
        .await
        .map_err(|error| (error.status(), error.body_text()))?;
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
        Some(bytes) => (
            [(header::CONTENT_TYPE, "application/octet-stream")],
            bytes.to_vec(),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

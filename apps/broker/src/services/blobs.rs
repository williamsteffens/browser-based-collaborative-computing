//! Data blobs addressed by a generated ID.
use super::ServiceError;
use crate::state::AppState;
use protocol::Blob;
use std::sync::Arc;
use uuid::Uuid;

pub const MAX_BLOB_SIZE: usize = 16 * 1024 * 1024;

/// Store bytes under a new ID.
pub async fn store(
    state: &AppState,
    bytes: &[u8],
) -> Result<Blob, ServiceError> {
    if bytes.len() > MAX_BLOB_SIZE {
        return Err(ServiceError::InvalidRequest(
            "expected a blob up to 16 MiB",
        ));
    }
    let id = Uuid::new_v4();
    if let Err(error) = state.store_blob(id, bytes).await {
        tracing::error!(%error, %id, "failed to persist blob");
        return Err(ServiceError::Internal);
    }
    tracing::info!(%id, size = bytes.len(), "blob stored");
    Ok(Blob {
        id,
        size: bytes.len(),
    })
}

pub async fn get(
    state: &AppState,
    id: Uuid,
) -> Result<Option<Arc<[u8]>>, ServiceError> {
    state.get_blob(id).await.map_err(|error| {
        tracing::error!(%error, %id, "failed to load blob");
        ServiceError::Internal
    })
}

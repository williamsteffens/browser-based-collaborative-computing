//! Persistent binary data addressed by its SHA-256 hash.
use super::ServiceError;
use crate::state::AppState;
use protocol::BlobRef;
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub const MAX_BLOB_SIZE: usize = 64 * 1024 * 1024;

/// Store bytes under their content hash.
pub async fn store(
    state: &AppState,
    bytes: &[u8],
) -> Result<BlobRef, ServiceError> {
    if bytes.len() > MAX_BLOB_SIZE {
        return Err(ServiceError::InvalidRequest(
            "expected a blob up to 64 MiB",
        ));
    }

    let blob_id = hex::encode(Sha256::digest(bytes));
    if let Err(error) = state.store_blob(&blob_id, bytes).await {
        tracing::error!(%error, %blob_id, "failed to persist blob");
        return Err(ServiceError::Internal);
    }

    tracing::info!(%blob_id, size = bytes.len(), "blob stored");
    Ok(BlobRef {
        blob_id,
        size: bytes.len() as u64,
    })
}

pub async fn get(
    state: &AppState,
    id: &str,
) -> Result<Option<Arc<[u8]>>, ServiceError> {
    state.get_blob(id).await.map_err(|error| {
        tracing::error!(%error, %id, "failed to load blob");
        ServiceError::Internal
    })
}

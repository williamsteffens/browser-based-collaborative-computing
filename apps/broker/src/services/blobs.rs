//! Bounded, content-addressed binary storage. Ephemeral like broker jobs.
use super::ServiceError;
use crate::state::AppState;
use protocol::BlobRef;
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub const MAX_BLOB_SIZE: usize = 64 * 1024 * 1024;
const MAX_STORAGE_BYTES: usize = 512 * 1024 * 1024;

pub async fn store(
    state: &AppState, bytes: &[u8],
) -> Result<BlobRef, ServiceError> {
    if bytes.len() > MAX_BLOB_SIZE {
        return Err(ServiceError::InvalidRequest("blob exceeds 64 MiB"));
    }
    let blob_id = hex::encode(Sha256::digest(bytes));
    let mut inner = state.inner.write().await;
    if !inner.blobs.contains_key(&blob_id) {
        let used: usize = inner.blobs.values().map(|blob| blob.len()).sum();
        if used + bytes.len() > MAX_STORAGE_BYTES {
            return Err(ServiceError::InvalidRequest("blob storage full"));
        }
        inner.blobs.insert(blob_id.clone(), Arc::from(bytes));
    }
    Ok(BlobRef { blob_id, size: bytes.len() as u64 })
}

pub async fn get(state: &AppState, id: &str) -> Option<Arc<[u8]>> {
    state.inner.read().await.blobs.get(id).cloned()
}

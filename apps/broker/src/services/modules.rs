//! In-memory WASM binaries addressed by their SHA-256 hash.
use super::ServiceError;
use crate::state::AppState;
use protocol::WasmModule;
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub const MAX_MODULE_SIZE: usize = 16 * 1024 * 1024;

/// Check the WASM header and store bytes under their content hash.
pub async fn store(
    state: &AppState,
    bytes: &[u8],
) -> Result<WasmModule, ServiceError> {
    if bytes.len() > MAX_MODULE_SIZE || !bytes.starts_with(b"\0asm\x01\0\0\0") {
        return Err(ServiceError::InvalidRequest(
            "expected a WASM v1 binary up to 16 MiB",
        ));
    }
    // The execution runtime performs full compilation and import validation.
    let hash = hex::encode(Sha256::digest(bytes));
    if let Some(database) = &state.database
        && let Err(error) = database.store_module(&hash, bytes).await
    {
        tracing::error!(%error, %hash, "failed to persist WASM module");
        return Err(ServiceError::Internal);
    }
    state
        .inner
        .write()
        .await
        .modules
        .insert(hash.clone(), Arc::from(bytes));
    tracing::info!(%hash, size = bytes.len(), "WASM module stored");
    Ok(WasmModule {
        hash,
        size: bytes.len(),
    })
}

pub async fn get(
    state: &AppState,
    hash: &str,
) -> Result<Option<Arc<[u8]>>, ServiceError> {
    if let Some(bytes) = state.inner.read().await.modules.get(hash).cloned() {
        return Ok(Some(bytes));
    }
    if let Some(database) = &state.database {
        return database.get_module(hash).await.map_err(|error| {
            tracing::error!(%error, %hash, "failed to load WASM module");
            ServiceError::Internal
        });
    }
    Ok(None)
}

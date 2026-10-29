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
    if bytes.len() > MAX_MODULE_SIZE || !is_wasm_binary(bytes) {
        return Err(ServiceError::InvalidRequest(
            "expected a WASM v1 binary up to 16 MiB",
        ));
    }
    // The execution runtime performs full compilation and import validation.
    let hash = hex::encode(Sha256::digest(bytes));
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

pub fn is_wasm_binary(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\0asm\x01\0\0\0")
}

pub async fn get(state: &AppState, hash: &str) -> Option<Arc<[u8]>> {
    state.inner.read().await.modules.get(hash).cloned()
}

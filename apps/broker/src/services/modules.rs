//! WASM binaries addressed by their SHA-256 hash.
use super::ServiceError;
use crate::state::AppState;
use protocol::{WasmModule, wasm::WasmFormat};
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
            "expected a core WASM module or component up to 16 MiB",
        ));
    }
    // The execution runtime performs full compilation and import validation.
    let hash = hex::encode(Sha256::digest(bytes));
    if let Err(error) = state.store_module(&hash, bytes).await {
        tracing::error!(%error, %hash, "failed to persist WASM module");
        return Err(ServiceError::Internal);
    }
    tracing::info!(%hash, size = bytes.len(), "WASM module stored");
    Ok(WasmModule {
        hash,
        size: bytes.len(),
        format: if bytes.starts_with(b"\0asm\x01\0\0\0") {
            WasmFormat::CoreModule
        } else {
            WasmFormat::Component
        },
    })
}

pub fn is_wasm_binary(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\0asm\x01\0\0\0")
        || bytes.starts_with(b"\0asm\x0d\0\x01\0")
}

pub async fn get(
    state: &AppState,
    hash: &str,
) -> Result<Option<Arc<[u8]>>, ServiceError> {
    state.get_module(hash).await.map_err(|error| {
        tracing::error!(%error, %hash, "failed to load WASM module");
        ServiceError::Internal
    })
}

//! Provider registration and heartbeat timestamps.

use crate::state::AppState;
use protocol::{WorkerInfo, WorkerRegistration, WorkerStatus};

pub async fn list(state: &AppState) -> Vec<WorkerInfo> {
    state
        .inner
        .read()
        .await
        .providers
        .values()
        .cloned()
        .collect()
}

pub async fn register(
    state: &AppState,
    request: WorkerRegistration,
) -> WorkerInfo {
    let provider = WorkerInfo {
        worker_id: request.worker_id,
        hostname: request.hostname,
        supports_wasm: request.supports_wasm,
        status: WorkerStatus::Online,
        last_heartbeat: now(),
    };
    state
        .inner
        .write()
        .await
        .providers
        .insert(provider.worker_id, provider.clone());
    tracing::info!(
        worker_id = %provider.worker_id,
        hostname = %provider.hostname,
        supports_wasm = provider.supports_wasm,
        "provider registered"
    );
    provider
}

pub(super) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

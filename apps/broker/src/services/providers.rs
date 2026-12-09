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
        capabilities: request.capabilities,
        status: WorkerStatus::Online,
        last_heartbeat: now(),
        resources: request.resources,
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
        wasi_versions = ?provider.capabilities.wasi_versions,
        "provider registered"
    );

    provider
}

pub async fn heartbeat(
    state: &AppState,
    worker_id: uuid::Uuid,
) -> Result<(), super::ServiceError> {
    let mut inner = state.inner.write().await;
    let provider = inner
        .providers
        .get_mut(&worker_id)
        .ok_or(super::ServiceError::NotFound)?;
    provider.last_heartbeat = now();
    provider.status = WorkerStatus::Online;
    // POST /providers/{id}/heartbeat renews the provider's active work leases.
    inner.scheduler.heartbeat(worker_id);
    Ok(())
}

/// Sets a provider to Offline when its connection closes.
pub async fn disconnect(state: &AppState, worker_id: uuid::Uuid) {
    let mut inner = state.inner.write().await;
    if let Some(provider) = inner.providers.get_mut(&worker_id) {
        provider.status = WorkerStatus::Offline;
        tracing::info!(%worker_id, "provider disconnected");
    }
}

pub(super) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

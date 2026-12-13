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
    let mut inner = state.inner.write().await;
    let provider = WorkerInfo {
        worker_id: request.worker_id,
        hostname: request.hostname,
        capabilities: request.capabilities,
        status: WorkerStatus::Online,
        last_heartbeat: now(),
        resources: request.resources,
    };
    inner.providers.insert(provider.worker_id, provider.clone());
    tracing::info!(worker_id = %provider.worker_id, hostname = %provider.hostname,
        supports_wasm = provider.capabilities.supports_wasm,
        cpu_cores = provider.resources.as_ref().map(|resources| resources.cpu_cores),
        "provider registered");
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
    inner.scheduler.release_worker(worker_id);
}

pub(super) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::Resources;

    #[tokio::test]
    async fn stores_registered_worker_resources() {
        let state = AppState::default();
        let resources = Resources {
            platform: "linux".into(),
            cpu_cores: 8,
            memory_bytes: Some(16_000_000_000),
            gpu: None,
        };
        let registration = WorkerRegistration {
            worker_id: uuid::Uuid::new_v4(),
            hostname: "test-provider".into(),
            capabilities: Default::default(),
            resources: Some(resources.clone()),
        };

        let first = register(&state, registration).await;
        let reconnected = register(
            &state,
            WorkerRegistration {
                worker_id: first.worker_id,
                hostname: "test-provider".into(),
                capabilities: Default::default(),
                resources: Some(resources.clone()),
            },
        )
        .await;

        assert_eq!(first.resources, Some(resources.clone()));
        assert_eq!(reconnected.resources, Some(resources));
    }
}

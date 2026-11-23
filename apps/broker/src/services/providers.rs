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
    let processing_power = inner
        .providers
        .get(&request.worker_id)
        .map(|provider| provider.processing_power)
        .unwrap_or_else(|| synthetic_processing_power(request.worker_id));
    let provider = WorkerInfo {
        worker_id: request.worker_id,
        hostname: request.hostname,
        capabilities: request.capabilities,
        processing_power,
        status: WorkerStatus::Online,
        last_heartbeat: now(),
    };
    inner.providers.insert(provider.worker_id, provider.clone());
    tracing::info!(worker_id = %provider.worker_id, hostname = %provider.hostname,
        supports_wasm = provider.capabilities.supports_wasm,
        processing_power = provider.processing_power, "provider registered");
    provider
}

fn synthetic_processing_power(worker_id: uuid::Uuid) -> u64 {
    worker_id.as_u128() as u64 % 100 + 1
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn assigns_stable_synthetic_processing_power_to_provider() {
        let state = AppState::default();
        let registration = WorkerRegistration {
            worker_id: uuid::Uuid::new_v4(),
            hostname: "test-provider".into(),
            capabilities: Default::default(),
        };

        let first = register(&state, registration).await;
        let reconnected = register(
            &state,
            WorkerRegistration {
                worker_id: first.worker_id,
                hostname: "test-provider".into(),
                capabilities: Default::default(),
            },
        )
        .await;

        assert!((1..=100).contains(&first.processing_power));
        assert_eq!(first.processing_power, reconnected.processing_power);
    }
}

//! Capability-aware work assignment and result acceptance.

use super::{ServiceError, providers};
use crate::state::AppState;
use protocol::{JobStatus, WorkResult, WorkUnit};
use uuid::Uuid;

/// Return an existing assignment or claim compatible queued work.
pub async fn claim(
    state: &AppState,
    worker_id: Uuid,
) -> Result<Option<WorkUnit>, ServiceError> {
    let mut inner = state.inner.write().await;
    let provider = inner
        .providers
        .get_mut(&worker_id)
        .ok_or(ServiceError::NotFound)?;
    provider.last_heartbeat = providers::now();
    let supports_wasm = provider.supports_wasm;
    tracing::debug!(%worker_id, "provider requesting work");
    // Repeat polls return the same assignment; each worker holds at most one.
    if let Some(work) = inner
        .assigned
        .values()
        .find(|work| work.assigned_worker == Some(worker_id))
    {
        tracing::debug!(%worker_id, work_id = %work.id, job_id = %work.job_id,
            "returning existing assignment");
        return Ok(Some(work.clone()));
    }
    // Skip unsupported modules so built-in work can still reach this worker.
    let position = inner
        .queue
        .iter()
        .position(|work| work.module_hash.is_none() || supports_wasm);
    let Some(mut work) = position.and_then(|index| inner.queue.remove(index))
    else {
        tracing::debug!(%worker_id, "no queued work available");
        return Ok(None);
    };
    work.assigned_worker = Some(worker_id);
    work.attempts += 1;
    inner.jobs.insert(work.job_id, JobStatus::Running);
    inner.assigned.insert(work.job_id, work.clone());
    tracing::info!(%worker_id, work_id = %work.id, job_id = %work.job_id,
        queued = inner.queue.len(), "work assigned");
    Ok(Some(work))
}

/// Accept results only from the worker holding the exact assignment.
pub async fn complete(
    state: &AppState,
    result: WorkResult,
) -> Result<(), ServiceError> {
    let mut inner = state.inner.write().await;
    let job_id = result.output.job_id;
    tracing::debug!(
        %job_id,
        worker_id = %result.worker_id,
        work_id = %result.work_id,
        "result received"
    );
    let assignment =
        inner.assigned.get(&job_id).ok_or(ServiceError::Conflict)?;
    // Reject stale or mismatched results before changing job state.
    if assignment.id != result.work_id
        || assignment.assigned_worker != Some(result.worker_id)
    {
        return Err(ServiceError::Conflict);
    }
    inner.assigned.remove(&job_id);
    if result.output.success {
        tracing::info!(%job_id, worker_id = %result.worker_id, "job completed");
    } else {
        tracing::warn!(%job_id, worker_id = %result.worker_id,
            "job failed during provider execution");
    }
    let status = if result.output.success {
        JobStatus::Completed(result.output)
    } else {
        JobStatus::Failed(result.output)
    };
    inner.jobs.insert(job_id, status);
    Ok(())
}

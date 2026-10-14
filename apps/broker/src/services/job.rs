use crate::state::AppState;
use protocol::{Job, JobRequest, JobStatus, WorkUnit, Workload};
use std::collections::HashMap;
use uuid::Uuid;

pub async fn list(state: &AppState) -> HashMap<Uuid, JobStatus> {
    state.inner.read().await.jobs.clone()
}

pub async fn get(state: &AppState, id: Uuid) -> Option<JobStatus> {
    state.inner.read().await.jobs.get(&id).cloned()
}

use super::ServiceError;

pub async fn submit(state: &AppState, request: JobRequest) -> Result<Job, ServiceError> {
    if request.module_hash.is_some()
        || request.rpc.is_some()
        || !matches!(request.workload, Some(Workload::VectorAdd))
    {
        return Err(ServiceError::InvalidRequest(
            "only vector_add jobs are supported",
        ));
    }
    let job = Job {
        id: Uuid::new_v4(),
        module_hash: None,
        workload: request.workload,
        rpc: None,
        parameters: request.parameters,
    };
    let work = WorkUnit {
        id: Uuid::new_v4(),
        job_id: job.id,
        module_hash: None,
        workload: job.workload,
        rpc: None,
        parameters: job.parameters.clone(),
        assigned_worker: None,
        lease_expires_at: None,
        attempts: 0,
    };
    let mut inner = state.inner.write().await;
    inner.jobs.insert(job.id, JobStatus::Queued);
    inner.queue.push_back(work);
    tracing::info!(job_id = %job.id, workload = ?job.workload,
        queued = inner.queue.len(), "job queued");
    Ok(job)
}

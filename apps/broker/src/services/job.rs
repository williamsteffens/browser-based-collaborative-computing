//! Job validation and atomic creation of queued work.

use crate::state::AppState;
use protocol::{Job, JobRequest, JobStatus, WorkUnit};
use std::collections::HashMap;
use uuid::Uuid;

pub async fn list(state: &AppState) -> HashMap<Uuid, JobStatus> {
    state.inner.read().await.jobs.clone()
}

pub async fn get(state: &AppState, id: Uuid) -> Option<JobStatus> {
    state.inner.read().await.jobs.get(&id).cloned()
}

use super::ServiceError;

pub async fn submit(
    state: &AppState,
    request: JobRequest,
) -> Result<Job, ServiceError> {
    validate_submission(&request)?;

    if let Some(hash) = &request.module_hash {
        match state.module_exists(hash).await {
            Ok(true) => {}
            Ok(false) => {
                return Err(ServiceError::InvalidRequest(
                    "upload the referenced WASM module first",
                ));
            }
            Err(error) => {
                tracing::error!(%error, %hash, "failed to verify referenced WASM module");
                return Err(ServiceError::Internal);
            }
        }
    }
    if let Some(id) = request.input_blob {
        match state.blob_exists(id).await {
            Ok(true) => {}
            Ok(false) => {
                return Err(ServiceError::InvalidRequest(
                    "upload the referenced input blob first",
                ));
            }
            Err(error) => {
                tracing::error!(%error, %id, "failed to verify referenced input blob");
                return Err(ServiceError::Internal);
            }
        }
    }

    let job = Job {
        id: Uuid::new_v4(),
        module_hash: request.module_hash,
        workload: request.workload,
        rpc: request.rpc,
        parameters: request.parameters,
        input_blob: request.input_blob,
    };

    let work = WorkUnit {
        id: Uuid::new_v4(),
        job_id: job.id,
        module_hash: job.module_hash.clone(),
        workload: job.workload,
        rpc: job.rpc.clone(),
        parameters: job.parameters.clone(),
        input_blob: job.input_blob,
        assigned_worker: None,
        lease_expires_at: None,
        attempts: 0,
    };

    if let Err(error) = state.storage.create_job(&job, &work).await {
        tracing::error!(%error, job_id = %job.id, "failed to persist submitted job");
        return Err(ServiceError::Internal);
    }

    let mut inner = state.inner.write().await;
    inner.jobs.insert(job.id, JobStatus::Queued);
    // POST /jobs queues work for a compatible provider to claim.
    inner.scheduler.submit(work);
    tracing::info!(job_id = %job.id, workload = ?job.workload, module_hash = ?job.module_hash,
        "job queued");
    Ok(job)
}

/// A job is either a built-in workload or a module invocation, never both.
fn validate_submission(request: &JobRequest) -> Result<(), ServiceError> {
    match (&request.workload, &request.module_hash, &request.rpc) {
        (Some(_), None, None) => Ok(()),
        (None, Some(hash), Some(rpc)) => {
            if hash.trim().is_empty() {
                return Err(ServiceError::InvalidRequest(
                    "module_hash must not be empty",
                ));
            }
            if rpc.function.trim().is_empty() {
                return Err(ServiceError::InvalidRequest(
                    "rpc.function must not be empty",
                ));
            }
            Ok(())
        }
        _ => Err(ServiceError::InvalidRequest(
            "specify either workload, or module_hash and rpc; do not mix them",
        )),
    }
}

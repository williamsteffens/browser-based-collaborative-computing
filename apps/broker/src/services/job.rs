use crate::state::AppState;
use protocol::{BytecodeParameters, Job, JobRequest, JobStatus, WorkUnit, Workload};
use serde::Deserialize;
use std::collections::HashMap;
use uuid::Uuid;

pub async fn list(state: &AppState) -> HashMap<Uuid, JobStatus> {
    state.inner.read().await.jobs.clone()
}

pub async fn get(state: &AppState, id: Uuid) -> Option<JobStatus> {
    state.inner.read().await.jobs.get(&id).cloned()
}

use super::{ServiceError, modules};

pub async fn submit(state: &AppState, request: JobRequest) -> Result<Job, ServiceError> {
    validate_submission(&request)?;

    let mut inner = state.inner.write().await;
    if let Some(hash) = &request.module_hash {
        if !inner.modules.contains_key(hash) {
            return Err(ServiceError::InvalidRequest(
                "upload the referenced WASM module first",
            ));
        }
    }

    let job = Job {
        id: Uuid::new_v4(),
        module_hash: request.module_hash,
        workload: request.workload,
        rpc: request.rpc,
        parameters: request.parameters,
    };

    let work = WorkUnit {
        id: Uuid::new_v4(),
        job_id: job.id,
        module_hash: job.module_hash.clone(),
        workload: job.workload,
        rpc: job.rpc.clone(),
        parameters: job.parameters.clone(),
        assigned_worker: None,
        lease_expires_at: None,
        attempts: 0,
    };

    inner.jobs.insert(job.id, JobStatus::Queued);
    inner.queue.push_back(work);
    tracing::info!(job_id = %job.id, workload = ?job.workload, module_hash = ?job.module_hash,
        queued = inner.queue.len(), "job queued");
    Ok(job)
}

/// A job is either a built-in workload or a module invocation, never both.
fn validate_submission(request: &JobRequest) -> Result<(), ServiceError> {
    match (&request.workload, &request.module_hash, &request.rpc) {
        (Some(Workload::Bytecode), None, None) => validate_bytecode(&request.parameters),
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

fn validate_bytecode(parameters: &serde_json::Value) -> Result<(), ServiceError> {
    let parameters = BytecodeParameters::deserialize(parameters).map_err(|_| {
        ServiceError::InvalidRequest(
            "bytecode parameters require a base64 module and an optional base64 payload",
        )
    })?;
    if !modules::is_wasm_binary(&parameters.module) {
        return Err(ServiceError::InvalidRequest(
            "bytecode module must be a WASM v1 binary",
        ));
    }
    Ok(())
}

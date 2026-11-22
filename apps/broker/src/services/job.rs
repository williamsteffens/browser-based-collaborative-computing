//! Validate execution contracts and atomically enqueue compatible work.
use super::ServiceError;
use crate::state::{AppState, JobTiming};
use protocol::{Execution, Job, JobRequest, JobStatus, WasiVersion, WorkUnit};
use std::{collections::HashMap, time::Instant};
use uuid::Uuid;

pub async fn list(state: &AppState) -> HashMap<Uuid, JobStatus> {
    state.inner.read().await.jobs.clone()
}

pub async fn get(state: &AppState, id: Uuid) -> Option<JobStatus> {
    state.inner.read().await.jobs.get(&id).cloned()
}

/// Seconds from broker acceptance to the first assignment, excluding retries.
pub async fn scheduling_latency(state: &AppState, id: Uuid) -> Option<f64> {
    state
        .inner
        .read()
        .await
        .job_timings
        .get(&id)
        .and_then(|timing| timing.scheduling_latency_seconds)
}

pub async fn submit(
    state: &AppState,
    request: JobRequest,
) -> Result<Job, ServiceError> {
    let accepted_at = Instant::now();
    if !request.limits.valid() {
        return Err(ServiceError::InvalidRequest("invalid execution limits"));
    }
    if let Some(hash) = request.execution.module_hash() {
        let module = state
            .get_module(hash)
            .await
            .map_err(|error| {
                tracing::error!(%error, "failed to load module");
                ServiceError::Internal
            })?
            .ok_or(ServiceError::InvalidRequest("upload the module first"))?;
        let component = module.starts_with(b"\0asm\x0d\0\x01\0");
        let needs_component = matches!(
            request.execution,
            Execution::WasiCommand {
                wasi_version: WasiVersion::Preview2,
                ..
            }
        );
        if component != needs_component {
            return Err(ServiceError::InvalidRequest(
                "module format does not match the execution kind",
            ));
        }
    }
    match &request.execution {
        Execution::WasiCommand { args, stdin, .. } => {
            if args.len() > 128
                || args.iter().any(|arg| arg.contains('\0'))
                || args.iter().map(String::len).sum::<usize>() > 32_768
            {
                return Err(ServiceError::InvalidRequest("invalid arguments"));
            }
            if let Some(input) = stdin {
                let bytes = state
                    .get_blob(&input.blob_id)
                    .await
                    .map_err(|error| {
                        tracing::error!(%error, "failed to load stdin");
                        ServiceError::Internal
                    })?
                    .ok_or(ServiceError::InvalidRequest(
                        "upload stdin first",
                    ))?;
                if bytes.len() as u64 != input.size {
                    return Err(ServiceError::InvalidRequest(
                        "stdin size does not match stored bytes",
                    ));
                }
            }
        }
        Execution::NumericRpc { rpc, .. } if rpc.function.trim().is_empty() => {
            return Err(ServiceError::InvalidRequest("empty RPC function"));
        }
        _ => {}
    }
    let job = Job {
        id: Uuid::new_v4(),
        execution: request.execution,
        limits: request.limits,
    };
    let work = WorkUnit {
        id: Uuid::new_v4(),
        job_id: job.id,
        execution: job.execution.clone(),
        limits: job.limits.clone(),
        assigned_worker: None,
        lease_expires_at: None,
        attempts: 0,
    };
    state
        .storage
        .create_job(&job, &work)
        .await
        .map_err(|error| {
            tracing::error!(%error, "failed to persist submitted job");
            ServiceError::Internal
        })?;
    let mut inner = state.inner.write().await;
    inner.scheduler.submit(work);
    inner.jobs.insert(job.id, JobStatus::Queued);
    inner.job_timings.insert(
        job.id,
        JobTiming {
            accepted_at,
            scheduling_latency_seconds: None,
        },
    );
    Ok(job)
}

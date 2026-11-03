//! Capability-aware work assignment and result acceptance.

use super::{ServiceError, providers};
use crate::state::AppState;
use protocol::{JobResult, JobStatus, WorkResult, WorkUnit, WorkerStatus};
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
    provider.status = WorkerStatus::Online;
    let capabilities = provider.capabilities.clone();
    tracing::debug!(%worker_id, "provider requesting work");
    // Provider polling claims compatible work or returns its current assignment.
    let Some(work) = inner.scheduler.assign(worker_id, &capabilities) else {
        tracing::debug!(%worker_id, "no queued work available");
        return Ok(None);
    };
    if let Some(timing) = inner.job_timings.get_mut(&work.job_id) {
        let elapsed = timing.accepted_at.elapsed().as_secs_f64();
        timing.scheduling_latency_seconds.get_or_insert(elapsed);
    }
    inner.jobs.insert(work.job_id, JobStatus::Running);
    tracing::info!(%worker_id, work_id = %work.id, job_id = %work.job_id,
        "work assigned");
    Ok(Some(work))
}

/// Accept results only from the worker holding the exact assignment.
pub async fn complete(
    state: &AppState,
    result: WorkResult,
) -> Result<(), ServiceError> {
    if result.output.computation_seconds.is_some_and(|seconds| {
        !seconds.is_finite() || seconds < 0.0
    }) {
        return Err(ServiceError::InvalidRequest("invalid computation time"));
    }
    let mut inner = state.inner.write().await;
    let job_id = result.output.job_id;
    tracing::debug!(%job_id, worker_id = %result.worker_id, work_id = %result.work_id,
        "result received");
    let assignment = inner.scheduler.assignment(result.work_id, result.worker_id)
        .ok_or(ServiceError::Conflict)?.clone();
    if matches!(assignment.execution, protocol::Execution::WasiCommand { .. })
        && matches!(result.output.outcome, protocol::Outcome::Value { .. })
    {
        return Err(ServiceError::InvalidRequest("expected command outcome"));
    }
    if let protocol::Outcome::Exited { stdout, stderr, .. } =
        &result.output.outcome
    {
        if !matches!(assignment.execution, protocol::Execution::WasiCommand { .. }) {
            return Err(ServiceError::InvalidRequest("unexpected command result"));
        }
        for (blob, limit) in [(stdout, assignment.limits.stdout_bytes),
            (stderr, assignment.limits.stderr_bytes)]
        {
            if blob.size > limit || !inner.output_blobs.contains(&(
                result.work_id, result.worker_id, blob.blob_id.clone(),
            )) || inner.blobs.get(&blob.blob_id)
                .is_none_or(|bytes| bytes.len() as u64 != blob.size)
            {
                return Err(ServiceError::InvalidRequest("invalid output blob"));
            }
        }
    }
    if !result.output.outcome.retryable() {
        // Accept results only from the worker holding the unexpired assignment.
        inner
            .scheduler
            .complete(result.work_id, result.worker_id, job_id)
            .ok_or(ServiceError::Conflict)?;
        tracing::info!(%job_id, worker_id = %result.worker_id, "job execution finished");
        let status = if result.output.outcome.successful() {
            JobStatus::Completed(result.output)
        } else {
            JobStatus::Failed(result.output)
        };
        inner.jobs.insert(job_id, status);
        inner.output_blobs.retain(|(id, _, _)| *id != result.work_id);
    } else {
        // Failed results are retried until the scheduler's attempt limit is reached.
        match inner
            .scheduler
            .fail(result.work_id, result.worker_id, job_id)
            .ok_or(ServiceError::Conflict)?
        {
            scheduler::FailureDisposition::Retrying(work) => {
                tracing::warn!(%job_id, worker_id = %result.worker_id,
                    attempt = work.attempts, "provider failed; work requeued");
                inner.jobs.insert(job_id, JobStatus::Queued);
            }
            scheduler::FailureDisposition::Exhausted(_) => {
                tracing::warn!(%job_id, worker_id = %result.worker_id,
                    "job failed after exhausting attempts");
                inner.jobs.insert(job_id, JobStatus::Failed(result.output));
            }
        }
    }
    Ok(())
}

pub async fn reap_expired(state: &AppState) {
    let mut inner = state.inner.write().await;
    // Expired leases are retried or marked exhausted; the broker runs this periodically.
    let reaped = inner.scheduler.reap_expired();
    for work in reaped.retried {
        tracing::warn!(job_id = %work.job_id, attempt = work.attempts,
            "work lease expired; requeued");
        inner.jobs.insert(work.job_id, JobStatus::Queued);
    }
    for work in reaped.exhausted {
        tracing::error!(job_id = %work.job_id, attempts = work.attempts,
            "work lease expired; job exhausted its attempts");
        inner.jobs.insert(
            work.job_id,
            JobStatus::Failed(JobResult {
                job_id: work.job_id,
                computation_seconds: None,
                outcome: protocol::Outcome::HostError {
                    message: format!("lease expired after {} attempts", work.attempts),
                    retryable: false,
                },
            }),
        );
    }

    let now = providers::now();
    for provider in inner.providers.values_mut() {
        if now.saturating_sub(provider.last_heartbeat) > 20 {
            provider.status = WorkerStatus::Offline;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::providers;
    use protocol::{Capabilities, JobResult, WorkerRegistration};
    use std::time::Duration;

    async fn registered_worker(state: &AppState) -> Uuid {
        let worker_id = Uuid::new_v4();
        providers::register(
            state,
            WorkerRegistration {
                worker_id,
                hostname: "test".into(),
                capabilities: Capabilities::default(),
            },
        )
        .await;
        worker_id
    }

    fn work(job_id: Uuid) -> WorkUnit {
        WorkUnit {
            id: Uuid::new_v4(),
            job_id,
            execution: protocol::Execution::Builtin {
                workload: protocol::Workload::VectorAdd,
                parameters: serde_json::json!({}),
            },
            limits: protocol::ExecutionLimits::default(),
            assigned_worker: None,
            lease_expires_at: None,
            attempts: 0,
        }
    }

    fn failed_result(worker_id: Uuid, work: &WorkUnit) -> WorkResult {
        WorkResult {
            worker_id,
            work_id: work.id,
            output: JobResult {
                job_id: work.job_id,
                computation_seconds: None,
                outcome: protocol::Outcome::HostError {
                    message: "test failure".into(), retryable: true,
                },
            },
        }
    }

    #[tokio::test]
    async fn explicit_failures_retry_and_final_attempt_marks_job_failed() {
        let state = AppState::default();
        let worker_id = registered_worker(&state).await;
        let job_id = Uuid::new_v4();
        {
            let mut inner = state.inner.write().await;
            inner.jobs.insert(job_id, JobStatus::Queued);
            inner.scheduler.submit(work(job_id));
        }

        let first = claim(&state, worker_id).await.unwrap().unwrap();
        complete(&state, failed_result(worker_id, &first))
            .await
            .unwrap();
        assert!(matches!(
            super::super::job::get(&state, job_id).await,
            Some(JobStatus::Queued)
        ));

        let second = claim(&state, worker_id).await.unwrap().unwrap();
        let repeated = claim(&state, worker_id).await.unwrap().unwrap();
        assert_eq!(
            second.id, repeated.id,
            "repeat polls should retain the lease"
        );
        complete(&state, failed_result(worker_id, &second))
            .await
            .unwrap();

        let third = claim(&state, worker_id).await.unwrap().unwrap();
        complete(&state, failed_result(worker_id, &third))
            .await
            .unwrap();
        assert!(matches!(
            super::super::job::get(&state, job_id).await,
            Some(JobStatus::Failed(_))
        ));
    }

    #[tokio::test]
    async fn reaper_fails_work_after_the_attempt_limit() {
        let state = AppState::default();
        let worker_id = registered_worker(&state).await;
        let job_id = Uuid::new_v4();
        {
            let mut inner = state.inner.write().await;
            inner.scheduler =
                scheduler::Scheduler::new(Duration::ZERO, 1).unwrap();
            inner.jobs.insert(job_id, JobStatus::Queued);
            inner.scheduler.submit(work(job_id));
        }

        claim(&state, worker_id).await.unwrap().unwrap();
        reap_expired(&state).await;

        assert!(matches!(
            super::super::job::get(&state, job_id).await,
            Some(JobStatus::Failed(_))
        ));
    }
}

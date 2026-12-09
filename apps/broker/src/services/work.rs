//! Capability-aware work assignment and result acceptance.

use super::{ServiceError, blobs, providers};
use crate::state::AppState;
use protocol::{
    BlobRef, JobResult, JobStatus, WorkResult, WorkUnit, WorkerStatus,
};
use uuid::Uuid;

/// Return an existing assignment or claim compatible queued work.
pub async fn claim(
    state: &AppState,
    worker_id: Uuid,
) -> Result<Option<WorkUnit>, ServiceError> {
    let work = {
        let mut inner = state.inner.write().await;
        let provider = inner
            .providers
            .get_mut(&worker_id)
            .ok_or(ServiceError::NotFound)?;
        provider.last_heartbeat = providers::now();
        provider.status = WorkerStatus::Online;
        let capabilities = provider.capabilities.clone();
        let blocked_jobs = inner.reaping_jobs.clone();
        tracing::debug!(%worker_id, "provider requesting work");
        let Some(work) = inner.scheduler.assign_excluding(
            worker_id,
            &capabilities,
            &blocked_jobs,
        ) else {
            tracing::debug!(%worker_id, "no queued work available");
            return Ok(None);
        };
        if !inner.pending_work.insert(work.id) {
            return Ok(None);
        }
        work
    };

    if let Err(error) = state.storage.assign_work(&work).await {
        state.inner.write().await.pending_work.remove(&work.id);
        tracing::error!(%error, work_id = %work.id, "failed to persist work assignment");
        return Err(ServiceError::Internal);
    }

    let mut inner = state.inner.write().await;
    inner.pending_work.remove(&work.id);
    if let Some(timing) = inner.job_timings.get_mut(&work.job_id) {
        let elapsed = timing.accepted_at.elapsed().as_secs_f64();
        timing.scheduling_latency_seconds.get_or_insert(elapsed);
    }
    inner.jobs.insert(work.job_id, JobStatus::Running);
    let attempts = inner.attempts.entry(work.job_id).or_default();
    if !attempts.iter().any(|attempt| attempt.work_id == work.id) {
        attempts.push(crate::state::AttemptTiming {
            work_id: work.id,
            job_id: work.job_id,
            worker_id,
            attempt: work.attempts,
            assigned_at: crate::state::timestamp(),
            finished_at: None,
            status: "running".into(),
            computation_seconds: None,
            phase_timings: None,
        });
    }
    tracing::info!(%worker_id, work_id = %work.id, job_id = %work.job_id,
        "work assigned");
    Ok(Some(work))
}

/// Store stdout or stderr for a live assignment and record output ownership.
pub async fn upload_output(
    state: &AppState,
    worker: Uuid,
    work_id: Uuid,
    stream: &str,
    bytes: &[u8],
) -> Result<BlobRef, ServiceError> {
    let limit = {
        let inner = state.inner.read().await;
        let assignment = inner
            .scheduler
            .worker_assignment(work_id, worker)
            .ok_or(ServiceError::Conflict)?;
        match stream {
            "stdout" => assignment.limits.stdout_bytes,
            "stderr" => assignment.limits.stderr_bytes,
            _ => return Err(ServiceError::InvalidRequest("unknown stream")),
        }
    };
    if bytes.len() as u64 > limit {
        return Err(ServiceError::PayloadTooLarge("output limit"));
    }
    let blob = blobs::store(state, bytes).await?;
    let mut inner = state.inner.write().await;
    // The lease may have expired while the blob was being stored.
    inner
        .scheduler
        .worker_assignment(work_id, worker)
        .ok_or(ServiceError::Conflict)?;
    inner
        .output_blobs
        .insert((work_id, worker, blob.blob_id.clone()));
    Ok(blob)
}

/// Accept results only from the worker holding the exact assignment.
pub async fn complete(
    state: &AppState,
    result: WorkResult,
) -> Result<(), ServiceError> {
    if result
        .output
        .computation_seconds
        .is_some_and(|seconds| !seconds.is_finite() || seconds < 0.0)
    {
        return Err(ServiceError::InvalidRequest("invalid computation time"));
    }
    if result.output.phase_timings.as_ref().is_some_and(|time| !time.valid()) {
        return Err(ServiceError::InvalidRequest("invalid phase timings"));
    }
    let job_id = result.output.job_id;
    tracing::debug!(%job_id, worker_id = %result.worker_id, work_id = %result.work_id,
        "result received");
    let (work, status, task_status) = {
        let mut inner = state.inner.write().await;
        let work = inner
            .scheduler
            .assignment(result.work_id, result.worker_id, job_id)
            .ok_or(ServiceError::Conflict)?;
        let command =
            matches!(work.execution, protocol::Execution::WasiCommand { .. });
        if command
            && matches!(result.output.outcome, protocol::Outcome::Value { .. })
        {
            return Err(ServiceError::InvalidRequest(
                "expected command outcome",
            ));
        }
        if let protocol::Outcome::Exited { stdout, stderr, .. } =
            &result.output.outcome
        {
            if !command {
                return Err(ServiceError::InvalidRequest(
                    "unexpected command result",
                ));
            }
            for (blob, limit) in [
                (stdout, work.limits.stdout_bytes),
                (stderr, work.limits.stderr_bytes),
            ] {
                if blob.size > limit
                    || !inner.output_blobs.contains(&(
                        result.work_id,
                        result.worker_id,
                        blob.blob_id.clone(),
                    ))
                    || inner
                        .blobs
                        .get(&blob.blob_id)
                        .is_none_or(|bytes| bytes.len() as u64 != blob.size)
                {
                    return Err(ServiceError::InvalidRequest(
                        "invalid output blob",
                    ));
                }
            }
        }
        if !inner.pending_work.insert(work.id) {
            return Err(ServiceError::Conflict);
        }
        let exhausts_attempts = inner.scheduler.will_exhaust(&work);
        let (status, task_status) = if result.output.outcome.successful() {
            (JobStatus::Completed(result.output.clone()), "completed")
        } else if !result.output.outcome.retryable() || exhausts_attempts {
            (JobStatus::Failed(result.output.clone()), "failed")
        } else {
            (JobStatus::Queued, "queued")
        };
        (work, status, task_status)
    };

    if let Err(error) = state
        .storage
        .save_result(
            &work,
            result.worker_id,
            &result.output,
            &status,
            task_status,
        )
        .await
    {
        state.inner.write().await.pending_work.remove(&work.id);
        tracing::error!(%error, work_id = %result.work_id, "failed to persist work result");
        return Err(ServiceError::Internal);
    }

    let mut inner = state.inner.write().await;
    inner.pending_work.remove(&work.id);
    if !result.output.outcome.retryable() {
        inner
            .scheduler
            .complete_validated(result.work_id, result.worker_id, job_id)
            .ok_or(ServiceError::Conflict)?;
        tracing::info!(%job_id, worker_id = %result.worker_id, "job completed");
    } else {
        let disposition = inner
            .scheduler
            .fail_validated(result.work_id, result.worker_id, job_id)
            .ok_or(ServiceError::Conflict)?;
        match disposition {
            scheduler::FailureDisposition::Retrying(ref work) => {
                tracing::warn!(%job_id, worker_id = %result.worker_id,
                    attempt = work.attempts, "provider failed; work requeued");
            }
            scheduler::FailureDisposition::Exhausted(_) => {
                tracing::warn!(%job_id, worker_id = %result.worker_id,
                    "job failed after exhausting attempts");
            }
        }
    }
    inner
        .output_blobs
        .retain(|(id, _, _)| *id != result.work_id);
    inner.jobs.insert(job_id, status);
    if let Some(attempt) = inner.attempts.get_mut(&job_id)
        .and_then(|attempts| attempts.iter_mut()
            .find(|attempt| attempt.work_id == result.work_id))
    {
        attempt.finished_at = Some(crate::state::timestamp());
        attempt.status = task_status.into();
        attempt.computation_seconds = result.output.computation_seconds;
        attempt.phase_timings = result.output.phase_timings.clone();
    }
    Ok(())
}

pub async fn reap_expired(state: &AppState) -> Result<(), ServiceError> {
    let reaped = {
        let mut inner = state.inner.write().await;
        let pending_work = inner.pending_work.clone();
        let reaped = inner.scheduler.reap_expired_excluding(&pending_work);
        for work in reaped.retried.iter().chain(reaped.exhausted.iter()) {
            inner.reaping_jobs.insert(work.job_id);
            if let Some(attempt) = inner.attempts.get_mut(&work.job_id)
                .and_then(|attempts| attempts.iter_mut()
                    .find(|attempt| attempt.work_id == work.id))
            {
                attempt.finished_at = Some(crate::state::timestamp());
                attempt.status = "lease_expired".into();
            }
        }
        for work in &reaped.retried {
            tracing::warn!(job_id = %work.job_id, attempt = work.attempts,
                "work lease expired; requeued");
            inner.jobs.insert(work.job_id, JobStatus::Queued);
        }
        for work in &reaped.exhausted {
            tracing::error!(job_id = %work.job_id, attempts = work.attempts,
                "work lease expired; job exhausted its attempts");
            let status = JobStatus::Failed(JobResult {
                job_id: work.job_id,
                computation_seconds: None,
                phase_timings: None,
                outcome: protocol::Outcome::HostError {
                    message: format!(
                        "lease expired after {} attempts",
                        work.attempts
                    ),
                    retryable: false,
                },
            });
            inner.jobs.insert(work.job_id, status);
        }

        let now = providers::now();
        for provider in inner.providers.values_mut() {
            if now.saturating_sub(provider.last_heartbeat) > 20
                && !matches!(provider.status, WorkerStatus::Offline)
            {
                tracing::warn!(worker_id = %provider.worker_id, "provider timed out");
                provider.status = WorkerStatus::Offline;
            }
        }
        reaped
    };

    let blocked_jobs: Vec<_> = reaped
        .retried
        .iter()
        .chain(reaped.exhausted.iter())
        .map(|work| work.job_id)
        .collect();
    for work in reaped.retried {
        if let Err(error) = state
            .storage
            .save_reaped_work(&work, &JobStatus::Queued, "queued")
            .await
        {
            clear_reaping_jobs(state, &blocked_jobs).await;
            tracing::error!(%error, job_id = %work.job_id, "failed to persist requeued task");
            return Err(ServiceError::Internal);
        }
        state.inner.write().await.reaping_jobs.remove(&work.job_id);
    }
    for work in reaped.exhausted {
        let status = JobStatus::Failed(JobResult {
            job_id: work.job_id,
            computation_seconds: None,
            phase_timings: None,
            outcome: protocol::Outcome::HostError {
                message: format!(
                    "lease expired after {} attempts",
                    work.attempts
                ),
                retryable: false,
            },
        });
        if let Err(error) = state
            .storage
            .save_reaped_work(&work, &status, "failed")
            .await
        {
            clear_reaping_jobs(state, &blocked_jobs).await;
            tracing::error!(%error, job_id = %work.job_id, "failed to persist exhausted task");
            return Err(ServiceError::Internal);
        }
        state.inner.write().await.reaping_jobs.remove(&work.job_id);
    }
    Ok(())
}

async fn clear_reaping_jobs(state: &AppState, job_ids: &[Uuid]) {
    let mut inner = state.inner.write().await;
    for job_id in job_ids {
        inner.reaping_jobs.remove(job_id);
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
                resources: None,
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
                phase_timings: None,
                outcome: protocol::Outcome::HostError {
                    message: "test failure".into(),
                    retryable: true,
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
        assert_eq!(state.inner.read().await.attempts[&job_id].len(), 2);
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
        let inner = state.inner.read().await;
        let attempts = &inner.attempts[&job_id];
        assert_eq!(attempts.len(), 3);
        assert_eq!(attempts[0].worker_id, worker_id);
        assert_eq!(attempts[0].status, "queued");
        assert_eq!(attempts[2].status, "failed");
        assert!(attempts.iter().all(|attempt| {
            attempt.finished_at.unwrap() >= attempt.assigned_at
        }));
    }

    #[tokio::test]
    async fn terminal_outcomes_are_not_retried() {
        use protocol::Outcome;
        for outcome in [
            Outcome::TimedOut,
            Outcome::Trapped {
                message: "trap".into(),
            },
            Outcome::ResourceLimit {
                message: "limit".into(),
            },
            Outcome::HostError {
                message: "permanent".into(),
                retryable: false,
            },
        ] {
            let state = AppState::default();
            let worker = registered_worker(&state).await;
            let job_id = Uuid::new_v4();
            state.inner.write().await.scheduler.submit(work(job_id));
            let assigned = claim(&state, worker).await.unwrap().unwrap();
            let mut result = failed_result(worker, &assigned);
            result.output.outcome = outcome;
            complete(&state, result).await.unwrap();
            assert!(matches!(
                super::super::job::get(&state, job_id).await,
                Some(JobStatus::Failed(_)),
            ));
            assert!(claim(&state, worker).await.unwrap().is_none());
        }
    }

    #[tokio::test]
    async fn rejects_result_for_a_different_job() {
        let state = AppState::default();
        let worker = registered_worker(&state).await;
        state
            .inner
            .write()
            .await
            .scheduler
            .submit(work(Uuid::new_v4()));
        let assigned = claim(&state, worker).await.unwrap().unwrap();
        let mut result = failed_result(worker, &assigned);
        result.output.job_id = Uuid::new_v4();
        assert!(matches!(
            complete(&state, result).await,
            Err(ServiceError::Conflict),
        ));
        assert_eq!(
            claim(&state, worker).await.unwrap().unwrap().id,
            assigned.id
        );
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
        reap_expired(&state).await.unwrap();

        let attempts = state.inner.read().await.attempts[&job_id].clone();
        assert_eq!(attempts[0].status, "lease_expired");
        assert!(attempts[0].finished_at.is_some());

        assert!(matches!(
            super::super::job::get(&state, job_id).await,
            Some(JobStatus::Failed(_))
        ));
    }
}

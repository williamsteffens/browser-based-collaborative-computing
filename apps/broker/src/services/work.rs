//! Capability-aware work assignment and result acceptance.

use super::{ServiceError, providers};
use crate::state::{AppState, BrokerState};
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
    let mut inner = state.inner.write().await;
    let job_id = result.output.job_id;
    tracing::debug!(%job_id, worker_id = %result.worker_id, work_id = %result.work_id,
        "result received");
    if result.output.success {
        let completion = inner.scheduler.complete(
            result.work_id,
            result.worker_id,
            job_id,
            &result.output.result,
        );
        match completion {
            Ok(Some(_)) => (),
            Ok(None) => return Err(ServiceError::Conflict),
            Err(error) => {
                tracing::warn!(%job_id, worker_id = %result.worker_id, %error,
                    "successful result did not satisfy dependent task mappings");
                record_failure(
                    &mut inner,
                    result.work_id,
                    result.worker_id,
                    JobResult {
                        job_id,
                        success: false,
                        result: serde_json::json!({"error": error}),
                    },
                )?;
                return Ok(());
            }
        }
        tracing::info!(%job_id, worker_id = %result.worker_id, "job completed");
        inner
            .jobs
            .insert(job_id, JobStatus::Completed(result.output));
    } else {
        record_failure(
            &mut inner,
            result.work_id,
            result.worker_id,
            result.output,
        )?;
    }
    Ok(())
}

fn record_failure(
    inner: &mut BrokerState,
    work_id: Uuid,
    worker_id: Uuid,
    failure: JobResult,
) -> Result<(), ServiceError> {
    let job_id = failure.job_id;
    match inner
        .scheduler
        .fail(work_id, worker_id, job_id)
        .ok_or(ServiceError::Conflict)?
    {
        scheduler::FailureDisposition::Retrying(work) => {
            tracing::warn!(%job_id, worker_id = %worker_id,
                attempt = work.attempts, "provider failed; work requeued");
            inner.jobs.insert(job_id, JobStatus::Queued);
        }
        scheduler::FailureDisposition::Exhausted { work, blocked } => {
            tracing::warn!(%job_id, worker_id = %worker_id,
                "job failed after exhausting attempts");
            inner.jobs.insert(job_id, JobStatus::Failed(failure));
            for blocked_work in blocked {
                tracing::warn!(job_id = %blocked_work.job_id,
                    "workflow task blocked by an exhausted dependency");
                inner.jobs.insert(
                    blocked_work.job_id,
                    JobStatus::Failed(JobResult {
                        job_id: blocked_work.job_id,
                        success: false,
                        result: serde_json::json!({
                            "error": format!(
                                "workflow dependency {} failed",
                                work.job_id
                            )
                        }),
                    }),
                );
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
                success: false,
                result: serde_json::json!({
                    "error": format!("work lease expired after {} attempts", work.attempts)
                }),
            }),
        );
    }
    for work in reaped.blocked {
        tracing::warn!(job_id = %work.job_id,
            "workflow task blocked by an exhausted dependency");
        inner.jobs.insert(
            work.job_id,
            JobStatus::Failed(JobResult {
                job_id: work.job_id,
                success: false,
                result: serde_json::json!({
                    "error": "workflow dependency failed"
                }),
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
            module_hash: None,
            workload: None,
            rpc: None,
            parameters: None,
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
                success: false,
                result: serde_json::json!({"error": "test failure"}),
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

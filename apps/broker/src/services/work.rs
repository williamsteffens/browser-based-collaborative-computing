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
    let job_id = result.output.job_id;
    tracing::debug!(%job_id, worker_id = %result.worker_id, work_id = %result.work_id,
        "result received");
    let (work, status, task_status) = {
        let mut inner = state.inner.write().await;
        let work = inner
            .scheduler
            .assignment(result.work_id, result.worker_id, job_id)
            .ok_or(ServiceError::Conflict)?;
        if !inner.pending_work.insert(work.id) {
            return Err(ServiceError::Conflict);
        }
        let exhausts_attempts =
            !result.output.success && inner.scheduler.will_exhaust(&work);
        let (status, task_status) = if result.output.success {
            (JobStatus::Completed(result.output.clone()), "completed")
        } else if exhausts_attempts {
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
    if result.output.success {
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
    inner.jobs.insert(job_id, status);
    Ok(())
}

pub async fn reap_expired(state: &AppState) -> Result<(), ServiceError> {
    let reaped = {
        let mut inner = state.inner.write().await;
        let pending_work = inner.pending_work.clone();
        let reaped = inner.scheduler.reap_expired_excluding(&pending_work);
        for work in reaped.retried.iter().chain(reaped.exhausted.iter()) {
            inner.reaping_jobs.insert(work.job_id);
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
                success: false,
                result: serde_json::json!({
                    "error": format!("work lease expired after {} attempts", work.attempts)
                }),
                output_blob: None,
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
            success: false,
            result: serde_json::json!({
                "error": format!("work lease expired after {} attempts", work.attempts)
            }),
            output_blob: None,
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
            module_hash: None,
            workload: None,
            rpc: None,
            parameters: None,
            input_blob: None,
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
                output_blob: None,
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
        reap_expired(&state).await.unwrap();

        assert!(matches!(
            super::super::job::get(&state, job_id).await,
            Some(JobStatus::Failed(_))
        ));
    }
}

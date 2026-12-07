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
        if result.output.success {
            inner
                .scheduler
                .validate_completion(
                    result.work_id,
                    result.worker_id,
                    job_id,
                    &result.output.result,
                )
                .map_err(ServiceError::InvalidRequest)?;
        }
        let exhausts_attempts =
            !result.output.success && inner.scheduler.will_exhaust(&work);
        if !inner.pending_work.insert(work.id) {
            return Err(ServiceError::Conflict);
        }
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
        let completion = inner.scheduler.complete(
            result.work_id,
            result.worker_id,
            job_id,
            &result.output.result,
        );
        match completion {
            Ok(Some(_)) => {}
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
                        output_blob: None,
                    },
                )?;
                return Ok(());
            }
        }
        inner.jobs.insert(job_id, status);
        tracing::info!(%job_id, worker_id = %result.worker_id, "job completed");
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
                        output_blob: None,
                    }),
                );
            }
        }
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
        for work in &reaped.blocked {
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
                    output_blob: None,
                }),
            );
        }

        let now = providers::now();
        let mut timed_out_workers = Vec::new();
        for provider in inner.providers.values_mut() {
            if now.saturating_sub(provider.last_heartbeat) > 20
                && !matches!(provider.status, WorkerStatus::Offline)
            {
                tracing::warn!(worker_id = %provider.worker_id, "provider timed out");
                provider.status = WorkerStatus::Offline;
                timed_out_workers.push(provider.worker_id);
            }
        }
        for worker_id in timed_out_workers {
            inner.scheduler.release_worker(worker_id);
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
    for work in reaped.blocked {
        let status = JobStatus::Failed(JobResult {
            job_id: work.job_id,
            success: false,
            result: serde_json::json!({"error": "workflow dependency failed"}),
            output_blob: None,
        });
        if let Err(error) = state
            .storage
            .save_reaped_work(&work, &status, "failed")
            .await
        {
            tracing::error!(%error, job_id = %work.job_id,
                "failed to persist blocked workflow task");
            return Err(ServiceError::Internal);
        }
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
    use crate::services::{job, providers};
    use protocol::{
        Capabilities, JobRequest, JobResult, WorkerRegistration,
        WorkflowRequest, WorkflowTask, Workload,
    };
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

    #[tokio::test]
    async fn disconnect_and_heartbeat_timeout_release_unclaimed_targets() {
        for timed_out in [false, true] {
            let state = AppState::default();
            let planned_worker = Uuid::from_u128(1);
            let available_worker = Uuid::from_u128(2);
            providers::register(
                &state,
                WorkerRegistration {
                    worker_id: planned_worker,
                    hostname: "planned".into(),
                    capabilities: Capabilities::default(),
                    resources: Some(protocol::Resources {
                        platform: "test".into(),
                        cpu_cores: 8,
                        memory_bytes: None,
                        gpu: None,
                    }),
                },
            )
            .await;
            providers::register(
                &state,
                WorkerRegistration {
                    worker_id: available_worker,
                    hostname: "available".into(),
                    capabilities: Capabilities::default(),
                    resources: Some(protocol::Resources {
                        platform: "test".into(),
                        cpu_cores: 1,
                        memory_bytes: None,
                        gpu: None,
                    }),
                },
            )
            .await;
            let workflow = job::submit_workflow(
                &state,
                WorkflowRequest {
                    tasks: vec![WorkflowTask {
                        id: "task".into(),
                        job: JobRequest {
                            module_hash: None,
                            workload: Some(Workload::VectorAdd),
                            rpc: None,
                            parameters: Some(serde_json::json!({"value": 1})),
                            input_blob: None,
                        },
                    }],
                    dependencies: Vec::new(),
                },
            )
            .await
            .unwrap();
            assert_eq!(workflow.schedule[0].worker_id, planned_worker);

            if timed_out {
                state
                    .inner
                    .write()
                    .await
                    .providers
                    .get_mut(&planned_worker)
                    .unwrap()
                    .last_heartbeat = providers::now().saturating_sub(21);
                reap_expired(&state).await.unwrap();
            } else {
                providers::disconnect(&state, planned_worker).await;
            }

            let assigned = claim(&state, available_worker)
                .await
                .unwrap()
                .expect("another compatible worker can claim the task");
            assert_eq!(assigned.job_id, workflow.tasks["task"].id);
            assert_eq!(assigned.assigned_worker, Some(available_worker));
        }
    }
}

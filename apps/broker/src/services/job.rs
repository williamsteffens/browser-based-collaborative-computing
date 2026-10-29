//! Job validation and atomic creation of queued work.

use crate::state::AppState;
use protocol::{
    HeftWorkflow, HeftWorkflowRequest, Job, JobRequest, JobStatus,
    ProcessorExecutionTime, WorkUnit,
};
use scheduler::HeftTask;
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

    // Validate module availability and enqueue under the same lock.
    let mut inner = state.inner.write().await;
    if let Some(hash) = &request.module_hash
        && !inner.modules.contains_key(hash)
    {
        return Err(ServiceError::InvalidRequest(
            "upload the referenced WASM module first",
        ));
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

    let compatible_providers: Vec<_> = inner
        .providers
        .values()
        .filter(|provider| {
            provider.status == protocol::WorkerStatus::Online
                && provider.capabilities.can_run(&work)
        })
        .collect();

    if compatible_providers.is_empty() {
        inner.scheduler.submit(work);
        tracing::info!(job_id = %job.id, "job queued without provider target");
    } else {
        let estimated_work = synthetic_work_size(&work.parameters);
        let task = HeftTask {
            task_id: job.id.to_string(),
            work,
            execution_times: compatible_providers
                .iter()
                .map(|provider| ProcessorExecutionTime {
                    worker_id: provider.worker_id,
                    duration: synthetic_execution_time(
                        estimated_work,
                        provider.processing_power,
                    ),
                })
                .collect(),
        };
        let schedule = inner
            .scheduler
            .submit_heft(vec![task], Vec::new())
            .map_err(ServiceError::InvalidRequest)?;
        let assignment = &schedule[0];
        tracing::info!(
            job_id = %job.id,
            worker_id = %assignment.worker_id,
            estimated_duration = assignment.end_time.saturating_sub(assignment.start_time),
            "job queued using HEFT assignment"
        );
    }
    inner.jobs.insert(job.id, JobStatus::Queued);
    Ok(job)
}

pub async fn submit_heft_workflow(
    state: &AppState,
    request: HeftWorkflowRequest,
) -> Result<HeftWorkflow, ServiceError> {
    if request.tasks.is_empty() {
        return Err(ServiceError::InvalidRequest(
            "workflow must contain at least one task",
        ));
    }

    for task in &request.tasks {
        validate_submission(&task.job)?;
    }

    let mut inner = state.inner.write().await;
    let mut task_jobs = HashMap::new();
    let mut jobs_by_task = HashMap::new();
    let mut heft_tasks = Vec::with_capacity(request.tasks.len());

    let online_providers: Vec<_> = inner
        .providers
        .values()
        .filter(|provider| provider.status == protocol::WorkerStatus::Online)
        .collect();

    for task in request.tasks {
        if let Some(hash) = &task.job.module_hash
            && !inner.modules.contains_key(hash)
        {
            return Err(ServiceError::InvalidRequest(
                "upload the referenced WASM module first",
            ));
        }
        let job = Job {
            id: Uuid::new_v4(),
            module_hash: task.job.module_hash,
            workload: task.job.workload,
            rpc: task.job.rpc,
            parameters: task.job.parameters,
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
        task_jobs.insert(task.id.clone(), job.id);
        jobs_by_task.insert(task.id.clone(), job);
        heft_tasks.push(HeftTask {
            task_id: task.id,
            work,
            execution_times: Vec::new(),
        });
    }

    let compatible_providers: Vec<_> = online_providers
        .into_iter()
        .filter(|provider| {
            heft_tasks
                .iter()
                .all(|task| provider.capabilities.can_run(&task.work))
        })
        .collect();
    if compatible_providers.is_empty() {
        return Err(ServiceError::InvalidRequest(
            "no online compatible providers are available for workflow",
        ));
    }

    for task in &mut heft_tasks {
        task.execution_times = compatible_providers
            .iter()
            .map(|provider| ProcessorExecutionTime {
                worker_id: provider.worker_id,
                duration: synthetic_execution_time(
                    synthetic_work_size(&task.work.parameters),
                    provider.processing_power,
                ),
            })
            .collect();
    }

    let schedule = inner
        .scheduler
        .submit_heft(heft_tasks, request.dependencies)
        .map_err(ServiceError::InvalidRequest)?;

    for job_id in task_jobs.values() {
        inner.jobs.insert(*job_id, JobStatus::Queued);
    }

    Ok(HeftWorkflow {
        tasks: jobs_by_task,
        schedule,
    })
}

fn synthetic_execution_time(estimated_work: u64, processing_power: u64) -> u64 {
    estimated_work.div_ceil(processing_power.max(1))
}

fn synthetic_work_size(parameters: &serde_json::Value) -> u64 {
    (parameters.to_string().len() as u64)
        .saturating_mul(1_000)
        .max(1)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::providers;
    use protocol::{
        Capabilities, HeftDependency, HeftResultMapping, HeftWorkflowTask,
        JobRequest, JobResult, WorkResult, WorkerRegistration,
    };

    fn task(id: &str) -> HeftWorkflowTask {
        HeftWorkflowTask {
            id: id.into(),
            job: JobRequest {
                module_hash: None,
                workload: Some(protocol::Workload::VectorAdd),
                rpc: None,
                parameters: serde_json::json!({
                    "a": [1.0],
                    "b": [2.0]
                }),
            },
        }
    }

    #[tokio::test]
    async fn accepts_a_workflow_and_returns_heft_assignments() {
        let state = AppState::default();
        let worker_id = Uuid::new_v4();
        providers::register(
            &state,
            WorkerRegistration {
                worker_id,
                hostname: "test-worker".into(),
                capabilities: Capabilities::default(),
            },
        )
        .await;

        let workflow = submit_heft_workflow(
            &state,
            HeftWorkflowRequest {
                tasks: vec![task("prepare"), task("finish")],
                dependencies: vec![HeftDependency {
                    from: "prepare".into(),
                    to: "finish".into(),
                    communication_cost: 1,
                    result_mapping: None,
                }],
            },
        )
        .await
        .unwrap();

        assert_eq!(workflow.tasks.len(), 2);
        assert_eq!(workflow.schedule.len(), 2);
        assert_eq!(workflow.schedule[0].task_id, "prepare");
        assert_eq!(workflow.schedule[1].task_id, "finish");
        assert_eq!(workflow.schedule[0].start_time, 0);
        assert!(workflow.schedule[0].end_time > 0);
        assert_eq!(
            workflow.schedule[1].start_time,
            workflow.schedule[0].end_time
        );
        assert!(
            workflow.schedule[1].end_time > workflow.schedule[1].start_time
        );
        let inner = state.inner.read().await;
        assert!(workflow.tasks.values().all(|job| matches!(
            inner.jobs.get(&job.id),
            Some(JobStatus::Queued)
        )));
    }

    #[tokio::test]
    async fn passes_parent_result_into_dependent_job_parameters() {
        let state = AppState::default();
        let worker_id = Uuid::new_v4();
        providers::register(
            &state,
            WorkerRegistration {
                worker_id,
                hostname: "test-worker".into(),
                capabilities: Capabilities::default(),
            },
        )
        .await;

        let mut child = task("finish");
        child.job.workload = Some(protocol::Workload::VectorScale);
        child.job.parameters = serde_json::json!({
            "values": [0.0],
            "scalar": 2.0
        });
        submit_heft_workflow(
            &state,
            HeftWorkflowRequest {
                tasks: vec![task("prepare"), child],
                dependencies: vec![HeftDependency {
                    from: "prepare".into(),
                    to: "finish".into(),
                    communication_cost: 1,
                    result_mapping: Some(HeftResultMapping {
                        source: "/values".into(),
                        target: "/values".into(),
                    }),
                }],
            },
        )
        .await
        .unwrap();

        let first = super::super::work::claim(&state, worker_id)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            first.workload,
            Some(protocol::Workload::VectorAdd)
        ));
        super::super::work::complete(
            &state,
            WorkResult {
                worker_id,
                work_id: first.id,
                output: JobResult {
                    job_id: first.job_id,
                    success: true,
                    result: serde_json::json!({"values": [3.0]}),
                },
            },
        )
        .await
        .unwrap();

        let second = super::super::work::claim(&state, worker_id)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            second.workload,
            Some(protocol::Workload::VectorScale)
        ));
        assert_eq!(
            second.parameters,
            serde_json::json!({"values": [3.0], "scalar": 2.0})
        );
        super::super::work::complete(
            &state,
            WorkResult {
                worker_id,
                work_id: second.id,
                output: JobResult {
                    job_id: second.job_id,
                    success: false,
                    result: serde_json::json!({"error": "retry"}),
                },
            },
        )
        .await
        .unwrap();
        let retried = super::super::work::claim(&state, worker_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            retried.parameters,
            serde_json::json!({"values": [3.0], "scalar": 2.0})
        );
    }

    #[tokio::test]
    async fn heft_places_work_on_provider_with_higher_synthetic_power() {
        let state = AppState::default();
        let slower_id = Uuid::from_u128(1);
        let faster_id = Uuid::from_u128(99);
        let slower = providers::register(
            &state,
            WorkerRegistration {
                worker_id: slower_id,
                hostname: "slower".into(),
                capabilities: Capabilities::default(),
            },
        )
        .await;
        let faster = providers::register(
            &state,
            WorkerRegistration {
                worker_id: faster_id,
                hostname: "faster".into(),
                capabilities: Capabilities::default(),
            },
        )
        .await;

        let workflow = submit_heft_workflow(
            &state,
            HeftWorkflowRequest {
                tasks: vec![task("work")],
                dependencies: vec![],
            },
        )
        .await
        .unwrap();

        assert!(faster.processing_power > slower.processing_power);
        assert_eq!(workflow.schedule[0].worker_id, faster_id);
    }

    #[tokio::test]
    async fn ordinary_job_targets_highest_power_provider_when_idle() {
        let state = AppState::default();
        let slower_id = Uuid::from_u128(1);
        let faster_id = Uuid::from_u128(99);

        for (worker_id, hostname) in
            [(slower_id, "slower"), (faster_id, "faster")]
        {
            providers::register(
                &state,
                WorkerRegistration {
                    worker_id,
                    hostname: hostname.into(),
                    capabilities: Capabilities::default(),
                },
            )
            .await;
        }

        let job = submit(
            &state,
            JobRequest {
                module_hash: None,
                workload: Some(protocol::Workload::VectorAdd),
                rpc: None,
                parameters: serde_json::json!({"values": [1, 2, 3]}),
            },
        )
        .await
        .unwrap();

        assert!(
            super::super::work::claim(&state, slower_id)
                .await
                .unwrap()
                .is_none()
        );
        let assigned = super::super::work::claim(&state, faster_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(assigned.job_id, job.id);
        assert_eq!(assigned.assigned_worker, Some(faster_id));
    }

    #[tokio::test]
    async fn queued_jobs_are_weighted_by_estimated_provider_capacity() {
        let state = AppState::default();
        let slower_id = Uuid::from_u128(1);
        let faster_id = Uuid::from_u128(99);

        for (worker_id, hostname) in
            [(slower_id, "slower"), (faster_id, "faster")]
        {
            providers::register(
                &state,
                WorkerRegistration {
                    worker_id,
                    hostname: hostname.into(),
                    capabilities: Capabilities::default(),
                },
            )
            .await;
        }

        let request = || JobRequest {
            module_hash: None,
            workload: Some(protocol::Workload::VectorAdd),
            rpc: None,
            parameters: serde_json::json!({"values": [1, 2, 3]}),
        };
        let mut jobs = Vec::new();
        for _ in 0..5 {
            jobs.push(submit(&state, request()).await.unwrap());
        }

        assert!(
            super::super::work::claim(&state, slower_id)
                .await
                .unwrap()
                .is_none()
        );
        for job in jobs {
            let assigned = super::super::work::claim(&state, faster_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(assigned.job_id, job.id);
            super::super::work::complete(
                &state,
                WorkResult {
                    worker_id: faster_id,
                    work_id: assigned.id,
                    output: JobResult {
                        job_id: job.id,
                        success: true,
                        result: serde_json::Value::Null,
                    },
                },
            )
            .await
            .unwrap();
        }
    }
}

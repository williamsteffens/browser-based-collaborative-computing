//! Job validation and atomic creation of queued work.

use crate::state::AppState;
use protocol::{
    Job, JobRequest, JobStatus, WorkUnit, Workflow, WorkflowRequest,
};
use scheduler::{WorkerExecutionEstimate, WorkflowTask};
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

    let mut inner = state.inner.write().await;
    let compatible_providers: Vec<_> = inner
        .providers
        .values()
        .filter(|provider| {
            provider.status == protocol::WorkerStatus::Online
                && provider.capabilities.can_run(&work)
        })
        .collect();

    let estimated_work = synthetic_work_size(work.parameters.as_ref());
    let estimates = compatible_providers
        .iter()
        .map(|provider| WorkerExecutionEstimate {
            worker_id: provider.worker_id,
            duration: synthetic_execution_time(
                estimated_work,
                provider.resources.as_ref(),
            ),
        })
        .collect();

    if let Err(error) = state.storage.create_job(&job, &work).await {
        tracing::error!(%error, job_id = %job.id, "failed to persist submitted job");
        return Err(ServiceError::Internal);
    }

    inner
        .scheduler
        .submit_work(work, estimates)
        .map_err(ServiceError::InvalidRequest)?;
    tracing::info!(job_id = %job.id, "job queued using selected scheduler");
    inner.jobs.insert(job.id, JobStatus::Queued);
    Ok(job)
}

pub async fn submit_workflow(
    state: &AppState,
    request: WorkflowRequest,
) -> Result<Workflow, ServiceError> {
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
    let mut workflow_tasks = Vec::with_capacity(request.tasks.len());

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
            input_blob: task.job.input_blob,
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
        task_jobs.insert(task.id.clone(), job.id);
        jobs_by_task.insert(task.id.clone(), job);
        workflow_tasks.push(WorkflowTask {
            task_id: task.id,
            work,
            estimates: Vec::new(),
        });
    }

    let compatible_providers: Vec<_> = online_providers
        .into_iter()
        .filter(|provider| {
            workflow_tasks
                .iter()
                .all(|task| provider.capabilities.can_run(&task.work))
        })
        .collect();
    if compatible_providers.is_empty() {
        return Err(ServiceError::InvalidRequest(
            "no online compatible providers are available for workflow",
        ));
    }

    for task in &mut workflow_tasks {
        task.estimates = compatible_providers
            .iter()
            .map(|provider| WorkerExecutionEstimate {
                worker_id: provider.worker_id,
                duration: synthetic_execution_time(
                    synthetic_work_size(task.work.parameters.as_ref()),
                    provider.resources.as_ref(),
                ),
            })
            .collect();
    }

    let jobs_by_id: HashMap<_, _> =
        jobs_by_task.values().map(|job| (job.id, job)).collect();
    let persisted_jobs: Vec<_> = workflow_tasks
        .iter()
        .map(|task| {
            (
                *jobs_by_id
                    .get(&task.work.job_id)
                    .expect("workflow task has a corresponding job"),
                &task.work,
            )
        })
        .collect();
    let persisted_job_ids: Vec<_> = task_jobs.values().copied().collect();
    if let Err(error) = state.storage.create_jobs(&persisted_jobs).await {
        tracing::error!(%error, task_count = persisted_jobs.len(),
            "failed to persist submitted workflow");
        return Err(ServiceError::Internal);
    }
    drop(persisted_jobs);

    let schedule = match inner
        .scheduler
        .submit_workflow(workflow_tasks, request.dependencies)
    {
        Ok(schedule) => schedule,
        Err(error) => {
            if let Err(storage_error) =
                state.storage.delete_jobs(&persisted_job_ids).await
            {
                tracing::error!(%storage_error,
                    "failed to roll back rejected workflow persistence");
            }
            return Err(ServiceError::InvalidRequest(error));
        }
    };

    for job_id in task_jobs.values() {
        inner.jobs.insert(*job_id, JobStatus::Queued);
    }

    Ok(Workflow {
        tasks: jobs_by_task,
        schedule,
    })
}

fn synthetic_execution_time(
    estimated_work: u64,
    resources: Option<&protocol::Resources>,
) -> u64 {
    let cpu_cores = resources
        .map(|resources| u64::from(resources.cpu_cores))
        .unwrap_or(1)
        .max(1);
    estimated_work.div_ceil(cpu_cores)
}

fn synthetic_work_size(parameters: Option<&serde_json::Value>) -> u64 {
    parameters
        .map(|parameters| parameters.to_string().len() as u64)
        .unwrap_or_default()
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
        Capabilities, JobRequest, JobResult, ResultMapping, WorkResult,
        WorkerRegistration, WorkflowDependency, WorkflowRequest, WorkflowTask,
    };

    fn test_resources(cpu_cores: u32) -> protocol::Resources {
        protocol::Resources {
            platform: "test".into(),
            cpu_cores,
            memory_bytes: None,
            gpu: None,
        }
    }

    fn task(id: &str) -> WorkflowTask {
        WorkflowTask {
            id: id.into(),
            job: JobRequest {
                module_hash: None,
                workload: Some(protocol::Workload::VectorAdd),
                rpc: None,
                parameters: Some(serde_json::json!({
                    "a": [1.0],
                    "b": [2.0]
                })),
                input_blob: None,
            },
        }
    }

    #[tokio::test]
    async fn accepts_a_workflow_and_returns_scheduler_assignments() {
<<<<<<< HEAD
        let state = AppState::default();
        let worker_id = Uuid::new_v4();
        providers::register(
            &state,
            WorkerRegistration {
                worker_id,
                hostname: "test-worker".into(),
                capabilities: Capabilities::default(),
                resources: None,
            },
        )
        .await;
=======
        for state in [
            AppState::default(),
            AppState::new(scheduler::Scheduler::Fifo(Default::default())),
        ] {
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
>>>>>>> f30cb29286b24571019dd87854f19236b30924fe

            let workflow = submit_workflow(
                &state,
                WorkflowRequest {
                    tasks: vec![task("prepare"), task("finish")],
                    dependencies: vec![WorkflowDependency {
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
    }

    #[tokio::test]
    async fn passes_parent_result_into_dependent_job_parameters() {
<<<<<<< HEAD
        let state = AppState::default();
        let worker_id = Uuid::new_v4();
        providers::register(
            &state,
            WorkerRegistration {
                worker_id,
                hostname: "test-worker".into(),
                capabilities: Capabilities::default(),
                resources: None,
            },
        )
        .await;

        let mut child = task("finish");
        child.job.workload = Some(protocol::Workload::VectorScale);
        child.job.parameters = Some(serde_json::json!({
            "values": [0.0],
            "scalar": 2.0
        }));
        submit_workflow(
            &state,
            WorkflowRequest {
                tasks: vec![child, task("prepare")],
                dependencies: vec![WorkflowDependency {
                    from: "prepare".into(),
                    to: "finish".into(),
                    communication_cost: 1,
                    result_mapping: Some(ResultMapping {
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
                    output_blob: None,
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
            Some(serde_json::json!({"values": [3.0], "scalar": 2.0}))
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
                    output_blob: None,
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
            Some(serde_json::json!({"values": [3.0], "scalar": 2.0}))
        );
    }

    #[tokio::test]
    async fn selected_scheduler_returns_a_compatible_worker() {
        let state = AppState::default();
        let slower_id = Uuid::from_u128(1);
        let faster_id = Uuid::from_u128(99);
        let slower = providers::register(
            &state,
            WorkerRegistration {
                worker_id: slower_id,
                hostname: "slower".into(),
                capabilities: Capabilities::default(),
                resources: Some(test_resources(1)),
            },
        )
        .await;
        let faster = providers::register(
            &state,
            WorkerRegistration {
                worker_id: faster_id,
                hostname: "faster".into(),
                capabilities: Capabilities::default(),
                resources: Some(test_resources(8)),
            },
        )
        .await;

        let workflow = submit_workflow(
            &state,
            WorkflowRequest {
                tasks: vec![task("work")],
                dependencies: vec![],
            },
        )
        .await
        .unwrap();

        assert!(
            faster.resources.as_ref().unwrap().cpu_cores
                > slower.resources.as_ref().unwrap().cpu_cores
        );
        if scheduler::STRATEGY == "heft" {
            assert_eq!(workflow.schedule[0].worker_id, faster_id);
        } else {
            assert!(
                [slower_id, faster_id]
                    .contains(&workflow.schedule[0].worker_id)
            );
        }
    }

    #[tokio::test]
    async fn ordinary_job_uses_the_selected_scheduler_strategy() {
        let state = AppState::default();
        let slower_id = Uuid::from_u128(1);
        let faster_id = Uuid::from_u128(99);

        for (worker_id, hostname) in
            [(slower_id, "slower"), (faster_id, "faster")]
        {
=======
        for state in [
            AppState::default(),
            AppState::new(scheduler::Scheduler::Fifo(Default::default())),
        ] {
            let worker_id = Uuid::new_v4();
>>>>>>> f30cb29286b24571019dd87854f19236b30924fe
            providers::register(
                &state,
                WorkerRegistration {
                    worker_id,
                    hostname: "test-worker".into(),
                    capabilities: Capabilities::default(),
                    resources: Some(test_resources(
                        if worker_id == slower_id { 1 } else { 8 },
                    )),
                },
            )
            .await;

            let mut child = task("finish");
            child.job.workload = Some(protocol::Workload::VectorScale);
            child.job.parameters = Some(serde_json::json!({
                "values": [0.0],
                "scalar": 2.0
            }));
            submit_workflow(
                &state,
<<<<<<< HEAD
                WorkerRegistration {
                    worker_id,
                    hostname: hostname.into(),
                    capabilities: Capabilities::default(),
                    resources: Some(test_resources(
                        if worker_id == slower_id { 1 } else { 8 },
                    )),
=======
                WorkflowRequest {
                    tasks: vec![child, task("prepare")],
                    dependencies: vec![WorkflowDependency {
                        from: "prepare".into(),
                        to: "finish".into(),
                        communication_cost: 1,
                        result_mapping: Some(ResultMapping {
                            source: "/values".into(),
                            target: "/values".into(),
                        }),
                    }],
>>>>>>> f30cb29286b24571019dd87854f19236b30924fe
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
                        output_blob: None,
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
                Some(serde_json::json!({"values": [3.0], "scalar": 2.0}))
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
                        output_blob: None,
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
                Some(serde_json::json!({"values": [3.0], "scalar": 2.0}))
            );
        }
    }

    #[tokio::test]
    async fn selected_scheduler_returns_a_compatible_worker() {
        for state in [
            AppState::default(),
            AppState::new(scheduler::Scheduler::Fifo(Default::default())),
        ] {
            let is_heft =
                state.inner.read().await.scheduler.strategy() == "heft";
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

            let workflow = submit_workflow(
                &state,
                WorkflowRequest {
                    tasks: vec![task("work")],
                    dependencies: vec![],
                },
            )
            .await
            .unwrap();

            assert!(faster.processing_power > slower.processing_power);
            if is_heft {
                assert_eq!(workflow.schedule[0].worker_id, faster_id);
            } else {
                assert!(
                    [slower_id, faster_id]
                        .contains(&workflow.schedule[0].worker_id)
                );
            }
        }
    }

    #[tokio::test]
    async fn ordinary_job_uses_the_selected_scheduler_strategy() {
        for state in [
            AppState::default(),
            AppState::new(scheduler::Scheduler::Fifo(Default::default())),
        ] {
            let is_heft =
                state.inner.read().await.scheduler.strategy() == "heft";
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
                    parameters: Some(serde_json::json!({"values": [1, 2, 3]})),
                    input_blob: None,
                },
            )
            .await
            .unwrap();

            let assigned = if is_heft {
                assert!(
                    super::super::work::claim(&state, slower_id)
                        .await
                        .unwrap()
                        .is_none()
                );
                super::super::work::claim(&state, faster_id)
                    .await
                    .unwrap()
                    .unwrap()
            } else {
                super::super::work::claim(&state, slower_id)
                    .await
                    .unwrap()
                    .unwrap()
            };
            assert_eq!(assigned.job_id, job.id);
            let expected_worker = if is_heft { faster_id } else { slower_id };
            assert_eq!(assigned.assigned_worker, Some(expected_worker));
        }
    }

    #[tokio::test]
    async fn queued_jobs_follow_the_selected_scheduler_strategy() {
        for state in [
            AppState::default(),
            AppState::new(scheduler::Scheduler::Fifo(Default::default())),
        ] {
            let is_heft =
                state.inner.read().await.scheduler.strategy() == "heft";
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
                parameters: Some(serde_json::json!({"values": [1, 2, 3]})),
                input_blob: None,
            };
            let mut jobs = Vec::new();
            for _ in 0..5 {
                jobs.push(submit(&state, request()).await.unwrap());
            }

            let worker_id = if is_heft {
                assert!(
                    super::super::work::claim(&state, slower_id)
                        .await
                        .unwrap()
                        .is_none()
                );
                faster_id
            } else {
                slower_id
            };
            for job in jobs {
                let assigned = super::super::work::claim(&state, worker_id)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(assigned.job_id, job.id);
                super::super::work::complete(
                    &state,
                    WorkResult {
                        worker_id,
                        work_id: assigned.id,
                        output: JobResult {
                            job_id: job.id,
                            success: true,
                            result: serde_json::Value::Null,
                            output_blob: None,
                        },
                    },
                )
                .await
                .unwrap();
            }
        }
    }
}

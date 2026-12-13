use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use crate::interface::{
    FailureDisposition, ReapedWork, ScheduleEntry, WorkerExecutionEstimate,
    WorkflowDependency, WorkflowTask,
};

use protocol::{Capabilities, WorkUnit};
use uuid::Uuid;

use crate::shared::{
    SchedulerState, TaskDependency, WorkflowDependencyInfo, WorkflowTaskInfo,
    WorkflowValidationErrors, validate_workflow,
};

pub const DEFAULT_LEASE: Duration = Duration::from_secs(30);
pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;
pub const STRATEGY: &str = "heft";

#[derive(Clone)]
pub struct Scheduler {
    state: SchedulerState,
    estimated_durations: HashMap<Uuid, u64>,
}

pub struct HeftTask {
    pub task_id: String,
    pub work: WorkUnit,
    pub execution_times: Vec<WorkerExecutionEstimate>,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self::new(DEFAULT_LEASE, DEFAULT_MAX_ATTEMPTS)
            .expect("default scheduler configuration is valid")
    }
}

impl Scheduler {
    pub fn new(
        lease: Duration,
        max_attempts: u32,
    ) -> Result<Self, &'static str> {
        Ok(Self {
            state: SchedulerState::new(lease, max_attempts)?,
            estimated_durations: HashMap::new(),
        })
    }

    /// Queues work for a compatible worker to claim.
    pub fn submit(&mut self, work: WorkUnit) {
        self.state.submit(work);
    }

    /// Queues a single job using HEFT when estimates are available.
    pub fn submit_work(
        &mut self,
        work: WorkUnit,
        estimates: Vec<WorkerExecutionEstimate>,
    ) -> Result<(), &'static str> {
        if estimates.is_empty() {
            self.submit(work);
            return Ok(());
        }
        let task_id = work.job_id.to_string();
        self.submit_heft(
            vec![HeftTask {
                task_id,
                work,
                execution_times: estimates,
            }],
            Vec::new(),
        )?;
        Ok(())
    }

    /// Plans and queues a workflow using the selected scheduler strategy.
    pub fn submit_workflow(
        &mut self,
        tasks: Vec<WorkflowTask>,
        dependencies: Vec<WorkflowDependency>,
    ) -> Result<Vec<ScheduleEntry>, &'static str> {
        self.submit_heft(
            tasks
                .into_iter()
                .map(|task| HeftTask {
                    task_id: task.task_id,
                    work: task.work,
                    execution_times: task.estimates,
                })
                .collect(),
            dependencies,
        )
    }

    fn worker_load(&self, worker: Uuid) -> Result<u64, &'static str> {
        self.state
            .queue
            .iter()
            .filter(|work| {
                self.state.target_workers.get(&work.job_id) == Some(&worker)
            })
            .chain(
                self.state
                    .in_flight
                    .values()
                    .filter(|active| active.worker == worker)
                    .map(|active| &active.work),
            )
            .try_fold(0_u64, |load, work| {
                load.checked_add(
                    self.estimated_durations
                        .get(&work.job_id)
                        .copied()
                        .unwrap_or(0),
                )
                .ok_or("HEFT processor load exceeds the supported time range")
            })
    }

    /// Plans and queues a dependency graph using HEFT, returning the planned
    /// processor and time slot for each task.
    pub fn submit_heft(
        &mut self,
        tasks: Vec<HeftTask>,
        dependencies: Vec<WorkflowDependency>,
    ) -> Result<Vec<ScheduleEntry>, &'static str> {
        let mut worker_loads = HashMap::new();
        if let Some(task) = tasks.first() {
            for cost in &task.execution_times {
                worker_loads
                    .insert(cost.worker_id, self.worker_load(cost.worker_id)?);
            }
        }
        let plan = plan_heft(&tasks, &dependencies, &worker_loads)?;
        if tasks.iter().any(|task| {
            self.state.target_workers.contains_key(&task.work.job_id)
                || self.state.completed_tasks.contains(&task.work.job_id)
                || self
                    .state
                    .queue
                    .iter()
                    .any(|queued| queued.job_id == task.work.job_id)
                || self
                    .state
                    .in_flight
                    .values()
                    .any(|active| active.work.job_id == task.work.job_id)
        }) {
            return Err("HEFT task job IDs must not already be scheduled");
        }
        let task_by_name: HashMap<_, _> = tasks
            .iter()
            .map(|task| (task.task_id.as_str(), task))
            .collect();
        let task_jobs: HashMap<_, _> = tasks
            .iter()
            .map(|task| (task.task_id.as_str(), task.work.job_id))
            .collect();

        let mut task_parents = HashMap::<Uuid, Vec<TaskDependency>>::new();
        for dependency in &dependencies {
            let child = task_jobs[dependency.to.as_str()];
            let parent = task_jobs[dependency.from.as_str()];
            task_parents.entry(child).or_default().push(TaskDependency {
                parent,
                result_mapping: dependency.result_mapping.clone(),
            });
            if dependency.result_mapping.is_some() {
                *self
                    .state
                    .pending_result_consumers
                    .entry(parent)
                    .or_default() += 1;
            }
        }

        for assignment in &plan {
            self.state
                .target_workers
                .insert(assignment.job_id, assignment.worker_id);
            self.estimated_durations.insert(
                assignment.job_id,
                assignment.end_time.saturating_sub(assignment.start_time),
            );
            self.state.task_parents.insert(
                assignment.job_id,
                task_parents.remove(&assignment.job_id).unwrap_or_default(),
            );
        }

        let mut rank_order: Vec<_> = plan
            .iter()
            .map(|assignment| {
                (
                    assignment.rank,
                    assignment.job_id,
                    task_by_name[assignment.task_id.as_str()].work.clone(),
                )
            })
            .collect();
        rank_order.sort_by(|left, right| {
            right
                .0
                .total_cmp(&left.0)
                .then_with(|| left.1.cmp(&right.1))
        });
        self.state
            .queue
            .extend(rank_order.into_iter().map(|(_, _, work)| work));

        Ok(plan)
    }

    /// Assigns the oldest compatible and ready work item and starts its lease.
    /// Repeated polls from an assigned worker return its current assignment.
    pub fn assign(
        &mut self,
        worker: Uuid,
        capabilities: &Capabilities,
    ) -> Option<WorkUnit> {
        self.state.assign(worker, capabilities)
    }

    /// Assigns compatible work while excluding jobs being persisted.
    pub fn assign_excluding(
        &mut self,
        worker: Uuid,
        capabilities: &Capabilities,
        blocked_jobs: &HashSet<Uuid>,
    ) -> Option<WorkUnit> {
        self.state
            .assign_excluding(worker, capabilities, blocked_jobs)
    }

    /// Renews all active assignments belonging to this worker.
    pub fn heartbeat(&mut self, worker: Uuid) -> bool {
        self.state.heartbeat(worker)
    }

    /// Releases worker targets so queued work can be claimed by other workers.
    pub fn release_worker(&mut self, worker: Uuid) {
        self.state.release_worker(worker);
    }

    /// Removes an assignment only if the submitting worker still owns it.
    /// Completes an assignment and retains its output for dependent tasks.
    pub fn complete(
        &mut self,
        work_id: Uuid,
        worker: Uuid,
        job_id: Uuid,
        result: &serde_json::Value,
    ) -> Result<Option<WorkUnit>, &'static str> {
        let completed = self.state.complete(
            work_id,
            worker,
            job_id,
            result,
            "HEFT result mapping source pointer was not found",
        )?;
        if completed.is_some() {
            self.estimated_durations.remove(&job_id);
        }
        Ok(completed)
    }

    /// Gets a live assignment without changing scheduler state.
    pub fn assignment(
        &self,
        work_id: Uuid,
        worker: Uuid,
        job_id: Uuid,
    ) -> Option<WorkUnit> {
        self.state.assignment(work_id, worker, job_id)
    }

    /// Whether a failed attempt would exhaust this scheduler's retry limit.
    pub fn will_exhaust(&self, work: &WorkUnit) -> bool {
        self.state.will_exhaust(work)
    }

    /// Returns failed work to the queue, or exhausts it after the attempt limit.
    pub fn fail(
        &mut self,
        work_id: Uuid,
        worker: Uuid,
        job_id: Uuid,
    ) -> Option<FailureDisposition> {
        let disposition = self.state.fail(work_id, worker, job_id)?;
        if let FailureDisposition::Exhausted { work, blocked } = &disposition {
            self.estimated_durations.remove(&work.job_id);
            for work in blocked {
                self.estimated_durations.remove(&work.job_id);
            }
        }
        Some(disposition)
    }

    /// Requeues expired assignments and returns work that exceeded its attempts.
    pub fn reap_expired(&mut self) -> ReapedWork {
        let reaped = self.state.reap_expired();
        self.clear_terminal_estimates(&reaped);
        reaped
    }

    /// Reaps expired assignments except those currently being persisted.
    pub fn reap_expired_excluding(
        &mut self,
        pending_work: &HashSet<Uuid>,
    ) -> ReapedWork {
        let reaped = self.state.reap_expired_excluding(pending_work);
        self.clear_terminal_estimates(&reaped);
        reaped
    }

    fn clear_terminal_estimates(&mut self, reaped: &ReapedWork) {
        for work in reaped.exhausted.iter().chain(reaped.blocked.iter()) {
            self.estimated_durations.remove(&work.job_id);
        }
    }
}

fn plan_heft(
    tasks: &[HeftTask],
    dependencies: &[WorkflowDependency],
    worker_loads: &HashMap<Uuid, u64>,
) -> Result<Vec<ScheduleEntry>, &'static str> {
    let task_info: Vec<_> = tasks
        .iter()
        .map(|task| WorkflowTaskInfo {
            task_id: &task.task_id,
            job_id: task.work.job_id,
            estimates: task
                .execution_times
                .iter()
                .map(|cost| (cost.worker_id, cost.duration))
                .collect(),
            parameters: task.work.parameters.as_ref(),
        })
        .collect();
    let dependency_info: Vec<_> = dependencies
        .iter()
        .map(|dependency| WorkflowDependencyInfo {
            from: &dependency.from,
            to: &dependency.to,
            communication_cost: dependency.communication_cost,
            result_mapping: dependency.result_mapping.as_ref().map(|mapping| {
                (mapping.source.as_str(), mapping.target.as_str())
            }),
        })
        .collect();
    let validated = validate_workflow(
        &task_info,
        &dependency_info,
        &WorkflowValidationErrors {
            empty: "HEFT workflow must contain at least one task",
            task_ids: "HEFT task IDs must be nonempty and unique",
            job_ids: "HEFT task job IDs must be unique",
            no_estimates: "every HEFT task needs execution times for each processor",
            invalid_estimates: "HEFT execution times must be positive and unique per processor",
            mismatched_workers: "every HEFT task must have costs for the same processors",
            unknown_parent: "HEFT dependency references an unknown parent task",
            unknown_child: "HEFT dependency references an unknown child task",
            invalid_dependencies: "HEFT dependencies must not be self-referential or duplicated",
            invalid_mapping: "HEFT result mappings must use valid JSON Pointers",
            missing_mapping_target: "HEFT result mapping target must exist in child parameters",
            overlapping_mapping_target: "HEFT result mapping targets must not overlap",
            cycle: "HEFT dependencies must form a directed acyclic graph",
        },
    )?;
    let mut processor_ids: Vec<_> = tasks[0]
        .execution_times
        .iter()
        .map(|cost| cost.worker_id)
        .collect();
    processor_ids.sort_unstable();
    let edges = validated.edges;
    let parents = validated.parents;
    let topological = validated.topological;
    let mut topological_positions = vec![0; tasks.len()];
    for (position, task_index) in topological.iter().enumerate() {
        topological_positions[*task_index] = position;
    }

    let execution_cost = |task_index: usize, worker_id: Uuid| {
        tasks[task_index]
            .execution_times
            .iter()
            .find(|cost| cost.worker_id == worker_id)
            .map(|cost| cost.duration)
            .expect("validated processor execution time")
    };
    let mut ranks = vec![0.0_f64; tasks.len()];
    for &task_index in topological.iter().rev() {
        let average_cost = processor_ids
            .iter()
            .map(|worker_id| execution_cost(task_index, *worker_id) as f64)
            .sum::<f64>()
            / processor_ids.len() as f64;
        let max_successor = edges[task_index]
            .iter()
            .map(|(child, communication)| *communication as f64 + ranks[*child])
            .fold(0.0_f64, f64::max);
        ranks[task_index] = average_cost + max_successor;
        if !ranks[task_index].is_finite() {
            return Err("HEFT workflow rank exceeds the supported range");
        }
    }

    let mut priority: Vec<_> = (0..tasks.len()).collect();
    priority.sort_by(|left, right| {
        ranks[*right].total_cmp(&ranks[*left]).then_with(|| {
            topological_positions[*left].cmp(&topological_positions[*right])
        })
    });

    let mut processor_slots = HashMap::<Uuid, Vec<(u64, u64)>>::new();
    for worker_id in &processor_ids {
        let load = worker_loads.get(worker_id).copied().unwrap_or(0);
        if load > 0 {
            processor_slots.insert(*worker_id, vec![(0, load)]);
        }
    }
    let mut placements = vec![None::<(Uuid, u64)>; tasks.len()];
    let mut schedule = Vec::with_capacity(tasks.len());
    for task_index in priority {
        let mut best: Option<(u64, Uuid, u64)> = None;
        for worker_id in &processor_ids {
            let mut earliest_start = 0;
            for (parent, communication) in &parents[task_index] {
                let Some((parent_worker, parent_end)) = placements[*parent]
                else {
                    return Err("HEFT parent placement must precede its child");
                };
                let dependency_start = if parent_worker == *worker_id {
                    parent_end
                } else {
                    parent_end.checked_add(*communication).ok_or(
                        "HEFT workflow schedule exceeds the supported time range",
                    )?
                };
                earliest_start = earliest_start.max(dependency_start);
            }
            let duration = execution_cost(task_index, *worker_id);
            let slots = processor_slots.entry(*worker_id).or_default();
            let mut start = earliest_start;
            for (slot_start, slot_end) in slots.iter().copied() {
                let finish = start.checked_add(duration).ok_or(
                    "HEFT workflow schedule exceeds the supported time range",
                )?;
                if finish <= slot_start {
                    break;
                }
                if start < slot_end && finish > slot_start {
                    start = slot_end;
                }
            }
            let finish = start.checked_add(duration).ok_or(
                "HEFT workflow schedule exceeds the supported time range",
            )?;
            if best.is_none_or(|(best_finish, best_worker, _)| {
                finish < best_finish
                    || (finish == best_finish && *worker_id < best_worker)
            }) {
                best = Some((finish, *worker_id, start));
            }
        }

        let (finish, worker_id, start) =
            best.expect("workflow has at least one processor");
        let slots = processor_slots.entry(worker_id).or_default();
        slots.push((start, finish));
        slots.sort_unstable();
        placements[task_index] = Some((worker_id, finish));
        schedule.push(ScheduleEntry {
            task_id: tasks[task_index].task_id.clone(),
            job_id: tasks[task_index].work.job_id,
            worker_id,
            rank: ranks[task_index],
            start_time: start,
            end_time: finish,
        });
    }
    Ok(schedule)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interface::ResultMapping;
    use protocol::WorkUnit;

    fn work(module_hash: Option<&str>) -> WorkUnit {
        WorkUnit {
            id: Uuid::new_v4(),
            job_id: Uuid::new_v4(),
            module_hash: module_hash.map(str::to_owned),
            workload: None,
            rpc: None,
            parameters: None,
            input_blob: None,
            assigned_worker: None,
            lease_expires_at: None,
            attempts: 0,
        }
    }

    fn capabilities(
        supports_wasm: bool,
        supports_builtins: bool,
    ) -> Capabilities {
        Capabilities {
            supports_wasm,
            supports_builtins,
        }
    }

    fn heft_task(task_id: &str, worker_costs: &[(Uuid, u64)]) -> HeftTask {
        HeftTask {
            task_id: task_id.to_owned(),
            work: work(None),
            execution_times: worker_costs
                .iter()
                .map(|(worker_id, duration)| WorkerExecutionEstimate {
                    worker_id: *worker_id,
                    duration: *duration,
                })
                .collect(),
        }
    }

    fn workflow_task(
        task_id: &str,
        worker_id: Uuid,
        duration: u64,
        parameters: Option<serde_json::Value>,
    ) -> HeftTask {
        let mut work = work(None);
        work.parameters = parameters;
        HeftTask {
            task_id: task_id.to_owned(),
            work,
            execution_times: vec![WorkerExecutionEstimate {
                worker_id,
                duration,
            }],
        }
    }

    #[test]
    fn rejects_zero_max_attempts() {
        assert!(Scheduler::new(Duration::from_secs(30), 0).is_err());
    }

    #[test]
    fn assigns_oldest_compatible_work_and_keeps_incompatible_work_queued() {
        let wasm = work(Some("module"));
        let built_in = work(None);
        let mut scheduler = Scheduler::default();
        scheduler.submit(wasm.clone());
        scheduler.submit(built_in.clone());

        let assigned = scheduler
            .assign(Uuid::new_v4(), &capabilities(false, true))
            .unwrap();

        assert_eq!(assigned.job_id, built_in.job_id);
        assert_eq!(scheduler.state.queue.front().unwrap().job_id, wasm.job_id);
    }

    #[test]
    fn heft_plans_critical_path_and_waits_for_dependencies() {
        let first_worker = Uuid::new_v4();
        let second_worker = Uuid::new_v4();
        let first =
            heft_task("first", &[(first_worker, 2), (second_worker, 10)]);
        let second =
            heft_task("second", &[(first_worker, 10), (second_worker, 2)]);
        let first_job = first.work.job_id;
        let second_job = second.work.job_id;
        let dependency = WorkflowDependency {
            from: "first".into(),
            to: "second".into(),
            communication_cost: 1,
            result_mapping: None,
        };
        let mut scheduler = Scheduler::default();

        let schedule = scheduler
            .submit_heft(vec![first, second], vec![dependency])
            .unwrap();

        assert_eq!(schedule[0].task_id, "first");
        assert_eq!(schedule[0].job_id, first_job);
        assert_eq!(schedule[0].worker_id, first_worker);
        assert_eq!(schedule[0].start_time, 0);
        assert_eq!(schedule[0].end_time, 2);
        assert_eq!(schedule[1].job_id, second_job);
        assert_eq!(schedule[1].worker_id, second_worker);
        assert_eq!(schedule[1].start_time, 3);
        assert_eq!(schedule[1].end_time, 5);

        assert!(
            scheduler
                .assign(second_worker, &capabilities(false, true))
                .is_none()
        );
        let assigned = scheduler
            .assign(first_worker, &capabilities(false, true))
            .unwrap();
        scheduler
            .complete(
                assigned.id,
                first_worker,
                first_job,
                &serde_json::Value::Null,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            scheduler
                .assign(second_worker, &capabilities(false, true))
                .unwrap()
                .job_id,
            second_job
        );
    }

    #[test]
    fn exhausted_heft_task_blocks_its_dependents() {
        let worker = Uuid::new_v4();
        let first = heft_task("first", &[(worker, 1)]);
        let second = heft_task("second", &[(worker, 1)]);
        let second_job = second.work.job_id;
        let mut scheduler = Scheduler::new(Duration::from_secs(30), 1).unwrap();
        scheduler
            .submit_heft(
                vec![first, second],
                vec![WorkflowDependency {
                    from: "first".into(),
                    to: "second".into(),
                    communication_cost: 0,
                    result_mapping: None,
                }],
            )
            .unwrap();

        let assigned = scheduler
            .assign(worker, &capabilities(false, true))
            .unwrap();
        let FailureDisposition::Exhausted { blocked, .. } = scheduler
            .fail(assigned.id, worker, assigned.job_id)
            .unwrap()
        else {
            panic!("task should exhaust after one attempt");
        };

        assert_eq!(blocked.len(), 1);
        assert_eq!(blocked[0].job_id, second_job);
        assert!(
            scheduler
                .assign(worker, &capabilities(false, true))
                .is_none()
        );
    }

    #[test]
    fn rejects_cyclic_heft_workflows_without_queueing_tasks() {
        let worker = Uuid::new_v4();
        let mut scheduler = Scheduler::default();

        assert!(
            scheduler
                .submit_heft(
                    vec![
                        heft_task("first", &[(worker, 1)]),
                        heft_task("second", &[(worker, 1)]),
                    ],
                    vec![
                        WorkflowDependency {
                            from: "first".into(),
                            to: "second".into(),
                            communication_cost: 0,
                            result_mapping: None,
                        },
                        WorkflowDependency {
                            from: "second".into(),
                            to: "first".into(),
                            communication_cost: 0,
                            result_mapping: None,
                        },
                    ],
                )
                .is_err()
        );
        assert!(
            scheduler
                .assign(worker, &capabilities(false, true))
                .is_none()
        );
    }

    #[test]
    fn rank_ties_preserve_parent_before_child_topology() {
        let worker = Uuid::new_v4();
        let parent = workflow_task("z-parent", worker, u64::MAX - 10, None);
        let child = workflow_task("a-child", worker, 1, None);
        let mut scheduler = Scheduler::default();

        let schedule = scheduler
            .submit_heft(
                vec![parent, child],
                vec![WorkflowDependency {
                    from: "z-parent".into(),
                    to: "a-child".into(),
                    communication_cost: 0,
                    result_mapping: None,
                }],
            )
            .unwrap();

        assert_eq!(schedule[0].task_id, "z-parent");
        assert_eq!(schedule[1].task_id, "a-child");
    }

    #[test]
    fn rejects_heft_schedules_that_overflow_u64_time() {
        let worker = Uuid::new_v4();
        let parent = workflow_task("parent", worker, u64::MAX, None);
        let child = workflow_task("child", worker, 1, None);
        let mut scheduler = Scheduler::default();

        let result = scheduler.submit_heft(
            vec![parent, child],
            vec![WorkflowDependency {
                from: "parent".into(),
                to: "child".into(),
                communication_cost: 0,
                result_mapping: None,
            }],
        );

        assert!(result.is_err());
        assert!(scheduler.state.queue.is_empty());
    }

    #[test]
    fn rejects_overlapping_decoded_mapping_targets_but_allows_siblings() {
        let worker = Uuid::new_v4();
        let submit_with_targets = |targets: &[&str], parameters| {
            let mut tasks = Vec::new();
            let mut dependencies = Vec::new();
            for (index, target) in targets.iter().enumerate() {
                let parent_id = format!("parent-{index}");
                tasks.push(workflow_task(&parent_id, worker, 1, None));
                dependencies.push(WorkflowDependency {
                    from: parent_id,
                    to: "child".into(),
                    communication_cost: 0,
                    result_mapping: Some(ResultMapping {
                        source: String::new(),
                        target: (*target).into(),
                    }),
                });
            }
            tasks.push(workflow_task("child", worker, 1, Some(parameters)));
            Scheduler::default().submit_heft(tasks, dependencies)
        };
        let parameters = serde_json::json!({
            "nested": {"value": 0},
            "nested/part": {"value": 0},
            "left": 0,
            "right": 0
        });

        assert!(
            submit_with_targets(
                &["/nested", "/nested/value"],
                parameters.clone()
            )
            .is_err()
        );
        assert!(
            submit_with_targets(
                &["/nested~1part", "/nested~1part/value"],
                parameters.clone()
            )
            .is_err()
        );
        assert!(
            submit_with_targets(&["", "/nested"], parameters.clone()).is_err()
        );
        assert!(submit_with_targets(&["/left", "/right"], parameters).is_ok());
    }

    #[test]
    fn planned_and_expired_work_can_be_claimed_by_another_worker() {
        let planned_worker = Uuid::from_u128(1);
        let replacement_worker = Uuid::from_u128(2);
        let task = workflow_task("task", planned_worker, 1, None);
        let job_id = task.work.job_id;
        let mut scheduler = Scheduler::new(Duration::ZERO, 2).unwrap();
        scheduler.submit_heft(vec![task], vec![]).unwrap();

        scheduler.release_worker(planned_worker);
        let first = scheduler
            .assign(replacement_worker, &capabilities(false, true))
            .unwrap();
        assert_eq!(first.job_id, job_id);
        assert_eq!(first.assigned_worker, Some(replacement_worker));

        let reaped = scheduler.reap_expired();
        assert_eq!(reaped.retried.len(), 1);
        assert!(!scheduler.state.target_workers.contains_key(&job_id));
        let retry = scheduler
            .assign(replacement_worker, &capabilities(false, true))
            .unwrap();
        assert_eq!(retry.job_id, job_id);
    }

    #[test]
    fn workflow_metadata_is_released_after_the_last_mapped_child_finishes() {
        let worker = Uuid::new_v4();
        let parent = workflow_task("parent", worker, 1, None);
        let parent_id = parent.work.job_id;
        let child_parameters = || Some(serde_json::json!({"value": 0}));
        let first = workflow_task("first", worker, 1, child_parameters());
        let first_id = first.work.job_id;
        let second = workflow_task("second", worker, 1, child_parameters());
        let second_id = second.work.job_id;
        let dependencies = ["first", "second"]
            .into_iter()
            .map(|child| WorkflowDependency {
                from: "parent".into(),
                to: child.into(),
                communication_cost: 0,
                result_mapping: Some(ResultMapping {
                    source: "/value".into(),
                    target: "/value".into(),
                }),
            })
            .collect();
        let mut scheduler = Scheduler::default();
        scheduler
            .submit_heft(vec![parent, first, second], dependencies)
            .unwrap();

        let assigned_parent = scheduler
            .assign(worker, &capabilities(false, true))
            .unwrap();
        scheduler
            .complete(
                assigned_parent.id,
                worker,
                parent_id,
                &serde_json::json!({"value": 7}),
            )
            .unwrap();
        assert_eq!(
            scheduler.state.pending_result_consumers.get(&parent_id),
            Some(&2)
        );

        let assigned_first = scheduler
            .assign(worker, &capabilities(false, true))
            .unwrap();
        let remaining_child_id = if assigned_first.job_id == first_id {
            second_id
        } else {
            assert_eq!(assigned_first.job_id, second_id);
            first_id
        };
        assert!(matches!(
            scheduler.fail(assigned_first.id, worker, assigned_first.job_id),
            Some(FailureDisposition::Retrying(_))
        ));
        assert!(scheduler.state.completed_results.contains_key(&parent_id));

        let retried_first = scheduler
            .assign(worker, &capabilities(false, true))
            .unwrap();
        assert_eq!(retried_first.job_id, assigned_first.job_id);
        scheduler
            .complete(
                retried_first.id,
                worker,
                retried_first.job_id,
                &serde_json::Value::Null,
            )
            .unwrap();
        assert!(scheduler.state.completed_results.contains_key(&parent_id));

        let assigned_second = scheduler
            .assign(worker, &capabilities(false, true))
            .unwrap();
        assert_eq!(assigned_second.job_id, remaining_child_id);
        assert_eq!(
            assigned_second.parameters,
            Some(serde_json::json!({"value": 7}))
        );
        scheduler
            .complete(
                assigned_second.id,
                worker,
                remaining_child_id,
                &serde_json::Value::Null,
            )
            .unwrap();

        assert!(scheduler.state.completed_results.is_empty());
        assert!(scheduler.state.completed_tasks.is_empty());
        assert!(scheduler.state.pending_result_consumers.is_empty());
        assert!(scheduler.state.task_parents.is_empty());
        assert!(scheduler.state.target_workers.is_empty());
        assert!(scheduler.estimated_durations.is_empty());
    }

    #[test]
    fn repeated_polls_return_the_same_assignment() {
        let mut scheduler = Scheduler::default();
        scheduler.submit(work(None));
        let worker = Uuid::new_v4();

        let first =
            scheduler.assign(worker, &capabilities(true, true)).unwrap();
        let second =
            scheduler.assign(worker, &capabilities(true, true)).unwrap();

        assert_eq!(first.id, second.id);
        assert_eq!(first.attempts, 1);
    }

    #[test]
    fn explicit_failure_retries_then_exhausts() {
        let mut scheduler = Scheduler::new(Duration::from_secs(30), 2).unwrap();
        let original = work(None);
        let job_id = original.job_id;
        scheduler.submit(original);
        let worker = Uuid::new_v4();

        let first =
            scheduler.assign(worker, &capabilities(true, true)).unwrap();
        assert!(matches!(
            scheduler.fail(first.id, worker, first.job_id),
            Some(FailureDisposition::Retrying(_))
        ));

        let second =
            scheduler.assign(worker, &capabilities(true, true)).unwrap();
        assert_eq!(second.job_id, job_id);
        assert!(matches!(
            scheduler.fail(second.id, worker, second.job_id),
            Some(FailureDisposition::Exhausted { .. })
        ));
    }

    #[test]
    fn expired_work_is_retried_and_then_exhausted() {
        let mut scheduler = Scheduler::new(Duration::ZERO, 2).unwrap();
        scheduler.submit(work(None));
        let worker = Uuid::new_v4();

        scheduler.assign(worker, &capabilities(true, true)).unwrap();
        let reaped = scheduler.reap_expired();
        assert_eq!(reaped.retried.len(), 1);
        assert!(reaped.exhausted.is_empty());

        scheduler.assign(worker, &capabilities(true, true)).unwrap();
        let reaped = scheduler.reap_expired();
        assert!(reaped.retried.is_empty());
        assert_eq!(reaped.exhausted.len(), 1);
    }

    #[test]
    fn rejects_completion_by_another_worker() {
        let mut scheduler = Scheduler::default();
        scheduler.submit(work(None));
        let worker = Uuid::new_v4();
        let other_worker = Uuid::new_v4();
        let assigned =
            scheduler.assign(worker, &capabilities(true, true)).unwrap();

        assert!(
            scheduler
                .complete(
                    assigned.id,
                    other_worker,
                    assigned.job_id,
                    &serde_json::Value::Null,
                )
                .unwrap()
                .is_none()
        );
        assert!(
            scheduler
                .complete(
                    assigned.id,
                    worker,
                    assigned.job_id,
                    &serde_json::Value::Null,
                )
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn rejects_results_after_the_lease_expires() {
        let mut scheduler = Scheduler::new(Duration::ZERO, 1).unwrap();
        scheduler.submit(work(None));
        let worker = Uuid::new_v4();
        let assigned =
            scheduler.assign(worker, &capabilities(true, true)).unwrap();

        assert!(
            scheduler
                .complete(
                    assigned.id,
                    worker,
                    assigned.job_id,
                    &serde_json::Value::Null,
                )
                .unwrap()
                .is_none()
        );
        assert!(!scheduler.heartbeat(worker));
        assert_eq!(scheduler.reap_expired().exhausted.len(), 1);
    }

    #[test]
    fn heartbeat_renews_only_active_worker_leases() {
        let mut scheduler = Scheduler::new(Duration::from_secs(60), 2).unwrap();
        scheduler.submit(work(None));
        let worker = Uuid::new_v4();
        scheduler.assign(worker, &capabilities(true, true)).unwrap();

        assert!(scheduler.heartbeat(worker));
        assert!(scheduler.reap_expired().retried.is_empty());
    }
}

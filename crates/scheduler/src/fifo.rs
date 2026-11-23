use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::Duration,
};

#[path = "interface.rs"]
mod interface;
pub use interface::{
    FailureDisposition, ReapedWork, ResultMapping, ScheduleEntry,
    WorkerEstimate, WorkflowDependency, WorkflowTask,
};

use protocol::{Capabilities, WorkUnit};
use uuid::Uuid;

mod shared;
use shared::{SchedulerState, TaskDependency, is_valid_json_pointer};

pub const DEFAULT_LEASE: Duration = Duration::from_secs(30);
pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;
pub const STRATEGY: &str = "fifo";

pub struct Scheduler {
    state: SchedulerState,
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
        })
    }

    /// Queues work for a compatible worker to claim.
    pub fn submit(&mut self, work: WorkUnit) {
        self.state.submit(work);
    }

    /// Queues a single job using FIFO order; processor estimates are ignored.
    pub fn submit_work(
        &mut self,
        work: WorkUnit,
        _estimates: Vec<WorkerEstimate>,
    ) -> Result<(), &'static str> {
        self.submit(work);
        Ok(())
    }

    /// Queues workflow work in request order and gates tasks on their dependencies.
    pub fn submit_workflow(
        &mut self,
        tasks: Vec<WorkflowTask>,
        dependencies: Vec<WorkflowDependency>,
    ) -> Result<Vec<ScheduleEntry>, &'static str> {
        let (task_indices, topological) =
            validate_workflow(&tasks, &dependencies)?;
        if tasks.iter().any(|task| {
            self.state.target_workers.contains_key(&task.work.job_id)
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
            return Err("workflow task job IDs must not already be scheduled");
        }

        let task_jobs: HashMap<_, _> = tasks
            .iter()
            .map(|task| (task.task_id.as_str(), task.work.job_id))
            .collect();
        let mut task_parents = HashMap::<Uuid, Vec<TaskDependency>>::new();
        let mut pending_consumers = HashMap::<Uuid, usize>::new();
        for dependency in &dependencies {
            let parent = task_jobs[dependency.from.as_str()];
            let child = task_jobs[dependency.to.as_str()];
            task_parents.entry(child).or_default().push(TaskDependency {
                parent,
                result_mapping: dependency.result_mapping.clone(),
            });
            if dependency.result_mapping.is_some() {
                *pending_consumers.entry(parent).or_default() += 1;
            }
        }

        let mut end_times = vec![0_u64; tasks.len()];
        let mut processor_available = HashMap::<Uuid, u64>::new();
        let mut schedule = Vec::with_capacity(tasks.len());
        for index in topological {
            let task = &tasks[index];
            let worker_id = task.estimates[0].worker_id;
            let duration = task.estimates[0].duration;
            let mut start =
                processor_available.get(&worker_id).copied().unwrap_or(0);
            for dependency in dependencies
                .iter()
                .filter(|dependency| dependency.to == task.task_id)
            {
                let parent_index = task_indices[dependency.from.as_str()];
                let parent_worker = self
                    .state
                    .target_workers
                    .get(&tasks[parent_index].work.job_id);
                let communication_cost = if parent_worker == Some(&worker_id) {
                    0
                } else {
                    dependency.communication_cost
                };
                start = start.max(
                    end_times[parent_index].saturating_add(communication_cost),
                );
            }
            let end = start.saturating_add(duration);
            end_times[index] = end;
            processor_available.insert(worker_id, end);
            schedule.push(ScheduleEntry {
                task_id: task.task_id.clone(),
                job_id: task.work.job_id,
                worker_id,
                rank: 0.0,
                start_time: start,
                end_time: end,
            });
            self.state
                .target_workers
                .insert(task.work.job_id, worker_id);
        }
        schedule.sort_by_key(|entry| task_indices[entry.task_id.as_str()]);

        for task in tasks {
            self.state.task_parents.insert(
                task.work.job_id,
                task_parents.remove(&task.work.job_id).unwrap_or_default(),
            );
            self.state.queue.push_back(task.work);
        }
        self.state
            .pending_result_consumers
            .extend(pending_consumers);
        Ok(schedule)
    }

    /// Assigns the oldest compatible work item and starts its lease.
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

    /// Removes an assignment only if the submitting worker still owns it.
    pub fn complete(
        &mut self,
        work_id: Uuid,
        worker: Uuid,
        job_id: Uuid,
        result: &serde_json::Value,
    ) -> Result<Option<WorkUnit>, &'static str> {
        self.state.complete(
            work_id,
            worker,
            job_id,
            result,
            "workflow result mapping source pointer was not found",
        )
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
        self.state.fail(work_id, worker, job_id)
    }

    /// Requeues expired assignments and returns work that exceeded its attempts.
    pub fn reap_expired(&mut self) -> ReapedWork {
        self.state.reap_expired()
    }

    /// Reaps expired assignments except those currently being persisted.
    pub fn reap_expired_excluding(
        &mut self,
        pending_work: &HashSet<Uuid>,
    ) -> ReapedWork {
        self.state.reap_expired_excluding(pending_work)
    }
}

fn validate_workflow<'a>(
    tasks: &'a [WorkflowTask],
    dependencies: &[WorkflowDependency],
) -> Result<(HashMap<&'a str, usize>, Vec<usize>), &'static str> {
    if tasks.is_empty() {
        return Err("workflow must contain at least one task");
    }
    let mut task_indices = HashMap::new();
    let mut job_ids = HashSet::new();
    let mut processors = None;
    for (index, task) in tasks.iter().enumerate() {
        if task.task_id.trim().is_empty()
            || task_indices.insert(task.task_id.as_str(), index).is_some()
        {
            return Err("workflow task IDs must be nonempty and unique");
        }
        if !job_ids.insert(task.work.job_id) {
            return Err("workflow task job IDs must be unique");
        }
        if task.estimates.is_empty() {
            return Err(
                "every workflow task needs at least one processor estimate",
            );
        }
        let mut task_processors = HashSet::new();
        for estimate in &task.estimates {
            if estimate.duration == 0
                || !task_processors.insert(estimate.worker_id)
            {
                return Err(
                    "processor estimates must be positive and unique per worker",
                );
            }
        }
        if processors
            .as_ref()
            .is_some_and(|expected| *expected != task_processors)
        {
            return Err(
                "every workflow task must have estimates for the same workers",
            );
        }
        processors = Some(task_processors);
    }

    let mut edges = vec![Vec::new(); tasks.len()];
    let mut indegrees = vec![0; tasks.len()];
    let mut edge_set = HashSet::new();
    let mut mapping_targets = HashSet::new();
    for dependency in dependencies {
        let Some(&from) = task_indices.get(dependency.from.as_str()) else {
            return Err(
                "workflow dependency references an unknown parent task",
            );
        };
        let Some(&to) = task_indices.get(dependency.to.as_str()) else {
            return Err("workflow dependency references an unknown child task");
        };
        if from == to || !edge_set.insert((from, to)) {
            return Err(
                "workflow dependencies must not be self-referential or duplicated",
            );
        }
        if let Some(mapping) = &dependency.result_mapping {
            if !is_valid_json_pointer(&mapping.source)
                || !is_valid_json_pointer(&mapping.target)
            {
                return Err(
                    "workflow result mappings must use valid JSON Pointers",
                );
            }
            if tasks[to]
                .work
                .parameters
                .as_ref()
                .and_then(|parameters| parameters.pointer(&mapping.target))
                .is_none()
            {
                return Err(
                    "workflow result mapping target must exist in child parameters",
                );
            }
            if !mapping_targets.insert((to, mapping.target.as_str())) {
                return Err(
                    "workflow result mapping targets must be unique per task",
                );
            }
        }
        edges[from].push(to);
        indegrees[to] += 1;
    }

    let mut ready: VecDeque<_> = indegrees
        .iter()
        .enumerate()
        .filter_map(|(index, degree)| (*degree == 0).then_some(index))
        .collect();
    let mut topological = Vec::with_capacity(tasks.len());
    while let Some(parent) = ready.pop_front() {
        topological.push(parent);
        for &child in &edges[parent] {
            indegrees[child] -= 1;
            if indegrees[child] == 0 {
                ready.push_back(child);
            }
        }
    }
    if topological.len() != tasks.len() {
        return Err("workflow dependencies must form a directed acyclic graph");
    }
    Ok((task_indices, topological))
}

#[cfg(test)]
mod tests {
    use super::*;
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

    fn capabilities(supports_wasm: bool) -> Capabilities {
        Capabilities {
            supports_wasm,
            supports_builtins: true,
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
            .assign(Uuid::new_v4(), &capabilities(false))
            .unwrap();

        assert_eq!(assigned.job_id, built_in.job_id);
        assert_eq!(scheduler.state.queue.front().unwrap().job_id, wasm.job_id);
    }

    #[test]
    fn repeated_polls_return_the_same_assignment() {
        let mut scheduler = Scheduler::default();
        scheduler.submit(work(None));
        let worker = Uuid::new_v4();

        let first = scheduler.assign(worker, &capabilities(false)).unwrap();
        let second = scheduler.assign(worker, &capabilities(false)).unwrap();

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

        let first = scheduler.assign(worker, &capabilities(false)).unwrap();
        assert!(matches!(
            scheduler.fail(first.id, worker, first.job_id),
            Some(FailureDisposition::Retrying(_))
        ));

        let second = scheduler.assign(worker, &capabilities(false)).unwrap();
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

        scheduler.assign(worker, &capabilities(false)).unwrap();
        let reaped = scheduler.reap_expired();
        assert_eq!(reaped.retried.len(), 1);
        assert!(reaped.exhausted.is_empty());

        scheduler.assign(worker, &capabilities(false)).unwrap();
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
        let assigned = scheduler.assign(worker, &capabilities(false)).unwrap();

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
        let assigned = scheduler.assign(worker, &capabilities(false)).unwrap();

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
        scheduler.assign(worker, &capabilities(false)).unwrap();

        assert!(scheduler.heartbeat(worker));
        assert!(scheduler.reap_expired().retried.is_empty());
    }
}

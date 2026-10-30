use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[path = "interface.rs"]
mod interface;
pub use interface::{
    FailureDisposition, ReapedWork, ResultMapping, ScheduleEntry,
    WorkerEstimate, WorkflowDependency, WorkflowTask,
};

use protocol::{Capabilities, WorkUnit};
use uuid::Uuid;

pub const DEFAULT_LEASE: Duration = Duration::from_secs(30);
pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;
pub const STRATEGY: &str = "fifo";

pub struct Scheduler {
    queue: VecDeque<WorkUnit>,
    in_flight: HashMap<Uuid, InFlight>,
    target_workers: HashMap<Uuid, Uuid>,
    task_parents: HashMap<Uuid, Vec<TaskDependency>>,
    completed_tasks: HashSet<Uuid>,
    completed_results: HashMap<Uuid, serde_json::Value>,
    pending_result_consumers: HashMap<Uuid, usize>,
    blocked_tasks: HashSet<Uuid>,
    lease: Duration,
    max_attempts: u32,
}

struct InFlight {
    work: WorkUnit,
    worker: Uuid,
    expires_at: Instant,
}

struct TaskDependency {
    parent: Uuid,
    result_mapping: Option<ResultMapping>,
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
        if max_attempts == 0 {
            return Err("max_attempts must be greater than zero");
        }
        Ok(Self {
            queue: VecDeque::new(),
            in_flight: HashMap::new(),
            target_workers: HashMap::new(),
            task_parents: HashMap::new(),
            completed_tasks: HashSet::new(),
            completed_results: HashMap::new(),
            pending_result_consumers: HashMap::new(),
            blocked_tasks: HashSet::new(),
            lease,
            max_attempts,
        })
    }

    /// Queues work for a compatible worker to claim.
    pub fn submit(&mut self, work: WorkUnit) {
        self.queue.push_back(work);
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
            self.target_workers.contains_key(&task.work.job_id)
                || self
                    .queue
                    .iter()
                    .any(|queued| queued.job_id == task.work.job_id)
                || self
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
                let parent_worker =
                    self.target_workers.get(&tasks[parent_index].work.job_id);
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
            self.target_workers.insert(task.work.job_id, worker_id);
        }
        schedule.sort_by_key(|entry| task_indices[entry.task_id.as_str()]);

        for task in tasks {
            self.task_parents.insert(
                task.work.job_id,
                task_parents.remove(&task.work.job_id).unwrap_or_default(),
            );
            self.queue.push_back(task.work);
        }
        self.pending_result_consumers.extend(pending_consumers);
        Ok(schedule)
    }

    /// Assigns the oldest compatible work item and starts its lease.
    /// Repeated polls from an assigned worker return its current assignment.
    pub fn assign(
        &mut self,
        worker: Uuid,
        capabilities: &Capabilities,
    ) -> Option<WorkUnit> {
        if let Some(assignment) =
            self.in_flight.values().find(|item| item.worker == worker)
        {
            return (assignment.expires_at > Instant::now())
                .then(|| assignment.work.clone());
        }

        let position = self.queue.iter().position(|work| {
            capabilities.can_run(work)
                && self
                    .target_workers
                    .get(&work.job_id)
                    .is_none_or(|target| *target == worker)
                && self.task_parents.get(&work.job_id).is_none_or(|parents| {
                    parents.iter().all(|dependency| {
                        self.completed_tasks.contains(&dependency.parent)
                    })
                })
        })?;
        let mut work = self.queue.get(position)?.clone();
        if let Some(parents) = self.task_parents.get(&work.job_id) {
            for dependency in parents {
                let Some(mapping) = &dependency.result_mapping else {
                    continue;
                };
                let Some(result) =
                    self.completed_results.get(&dependency.parent)
                else {
                    return None;
                };
                let Some(value) = result.pointer(&mapping.source) else {
                    return None;
                };
                let Some(target) =
                    work.parameters.as_mut().and_then(|parameters| {
                        parameters.pointer_mut(&mapping.target)
                    })
                else {
                    return None;
                };
                *target = value.clone();
            }
        }
        self.queue.remove(position);
        work.id = Uuid::new_v4();
        work.attempts += 1;
        work.assigned_worker = Some(worker);
        work.lease_expires_at =
            Some(unix_seconds().saturating_add(self.lease.as_secs()));
        let expires_at = Instant::now() + self.lease;
        self.in_flight.insert(
            work.id,
            InFlight {
                work: work.clone(),
                worker,
                expires_at,
            },
        );
        Some(work)
    }

    /// Renews all active assignments belonging to this worker.
    pub fn heartbeat(&mut self, worker: Uuid) -> bool {
        let now = Instant::now();
        let expires_at = Instant::now() + self.lease;
        let lease_expires_at =
            unix_seconds().saturating_add(self.lease.as_secs());
        let mut renewed = false;
        for assignment in self.in_flight.values_mut() {
            if assignment.worker == worker && assignment.expires_at > now {
                assignment.expires_at = expires_at;
                assignment.work.lease_expires_at = Some(lease_expires_at);
                renewed = true;
            }
        }
        renewed
    }

    /// Removes an assignment only if the submitting worker still owns it.
    pub fn complete(
        &mut self,
        work_id: Uuid,
        worker: Uuid,
        job_id: Uuid,
        result: &serde_json::Value,
    ) -> Result<Option<WorkUnit>, &'static str> {
        let Some(assignment) = self.in_flight.get(&work_id) else {
            return Ok(None);
        };
        if assignment.worker != worker
            || assignment.work.job_id != job_id
            || assignment.expires_at <= Instant::now()
        {
            return Ok(None);
        }
        if self.task_parents.values().flatten().any(|dependency| {
            dependency.parent == job_id
                && dependency.result_mapping.as_ref().is_some_and(|mapping| {
                    result.pointer(&mapping.source).is_none()
                })
        }) {
            return Err("workflow result mapping source pointer was not found");
        }
        let Some(work) = self.take_assignment(work_id, worker, job_id) else {
            return Ok(None);
        };
        self.release_result_consumers(work.job_id);
        if self.task_parents.contains_key(&work.job_id) {
            self.completed_tasks.insert(work.job_id);
        }
        if self.pending_result_consumers.contains_key(&job_id) {
            self.completed_results.insert(job_id, result.clone());
        }
        Ok(Some(work))
    }

    /// Returns failed work to the queue, or exhausts it after the attempt limit.
    pub fn fail(
        &mut self,
        work_id: Uuid,
        worker: Uuid,
        job_id: Uuid,
    ) -> Option<FailureDisposition> {
        let mut work = self.take_assignment(work_id, worker, job_id)?;
        work.assigned_worker = None;
        work.lease_expires_at = None;
        if work.attempts >= self.max_attempts {
            self.release_result_consumers(work.job_id);
            let blocked = self.block_dependents(work.job_id);
            Some(FailureDisposition::Exhausted { work, blocked })
        } else {
            self.queue.push_front(work.clone());
            Some(FailureDisposition::Retrying(work))
        }
    }

    /// Requeues expired assignments and returns work that exceeded its attempts.
    pub fn reap_expired(&mut self) -> ReapedWork {
        let now = Instant::now();
        let mut expired: Vec<_> = self
            .in_flight
            .iter()
            .filter(|(_, item)| item.expires_at <= now)
            .map(|(id, item)| (*id, item.expires_at))
            .collect();
        expired.sort_by_key(|(_, expires_at)| std::cmp::Reverse(*expires_at));

        let mut reaped = ReapedWork {
            retried: Vec::new(),
            exhausted: Vec::new(),
            blocked: Vec::new(),
        };
        for (id, _) in expired {
            let Some(mut work) =
                self.in_flight.remove(&id).map(|item| item.work)
            else {
                continue;
            };
            work.assigned_worker = None;
            work.lease_expires_at = None;
            if work.attempts >= self.max_attempts {
                self.release_result_consumers(work.job_id);
                reaped.blocked.extend(self.block_dependents(work.job_id));
                reaped.exhausted.push(work);
            } else {
                self.queue.push_front(work.clone());
                reaped.retried.push(work);
            }
        }
        reaped
    }

    fn take_assignment(
        &mut self,
        work_id: Uuid,
        worker: Uuid,
        job_id: Uuid,
    ) -> Option<WorkUnit> {
        let assignment = self.in_flight.get(&work_id)?;
        if assignment.worker != worker
            || assignment.work.job_id != job_id
            || assignment.expires_at <= Instant::now()
        {
            return None;
        }
        self.in_flight.remove(&work_id).map(|item| item.work)
    }

    fn block_dependents(&mut self, task_id: Uuid) -> Vec<WorkUnit> {
        let mut blocked = Vec::new();
        let mut frontier = vec![task_id];
        while let Some(parent) = frontier.pop() {
            let children: Vec<_> = self
                .task_parents
                .iter()
                .filter(|(_, parents)| {
                    parents.iter().any(|dependency| dependency.parent == parent)
                })
                .map(|(child, _)| *child)
                .collect();
            for child in children {
                if !self.blocked_tasks.insert(child) {
                    continue;
                }
                self.release_result_consumers(child);
                if let Some(position) =
                    self.queue.iter().position(|work| work.job_id == child)
                    && let Some(work) = self.queue.remove(position)
                {
                    blocked.push(work);
                }
                frontier.push(child);
            }
        }
        blocked
    }

    fn release_result_consumers(&mut self, task_id: Uuid) {
        let parents: Vec<_> = self
            .task_parents
            .get(&task_id)
            .into_iter()
            .flatten()
            .filter(|dependency| dependency.result_mapping.is_some())
            .map(|dependency| dependency.parent)
            .collect();
        for parent in parents {
            let Some(remaining) =
                self.pending_result_consumers.get_mut(&parent)
            else {
                continue;
            };
            *remaining -= 1;
            if *remaining == 0 {
                self.pending_result_consumers.remove(&parent);
                self.completed_results.remove(&parent);
            }
        }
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

fn is_valid_json_pointer(pointer: &str) -> bool {
    if pointer.is_empty() {
        return true;
    }
    if !pointer.starts_with('/') {
        return false;
    }
    pointer.split('/').skip(1).all(|token| {
        let mut chars = token.chars();
        while let Some(ch) = chars.next() {
            if ch == '~' && !matches!(chars.next(), Some('0' | '1')) {
                return false;
            }
        }
        true
    })
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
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
        assert_eq!(scheduler.queue.front().unwrap().job_id, wasm.job_id);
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

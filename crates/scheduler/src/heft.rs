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

use protocol::{
    Capabilities, HeftDependency, HeftResultMapping, HeftScheduleEntry,
    ProcessorExecutionTime, WorkUnit,
};
use uuid::Uuid;

pub const DEFAULT_LEASE: Duration = Duration::from_secs(30);
pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;
pub const STRATEGY: &str = "heft";

pub struct Scheduler {
    queue: VecDeque<WorkUnit>,
    in_flight: HashMap<Uuid, InFlight>,
    target_workers: HashMap<Uuid, Uuid>,
    estimated_durations: HashMap<Uuid, u64>,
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
    result_mapping: Option<HeftResultMapping>,
}

pub struct HeftTask {
    pub task_id: String,
    pub work: WorkUnit,
    pub execution_times: Vec<ProcessorExecutionTime>,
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
            estimated_durations: HashMap::new(),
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

    /// Queues a single job using HEFT when estimates are available.
    pub fn submit_work(
        &mut self,
        work: WorkUnit,
        estimates: Vec<WorkerEstimate>,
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
                execution_times: estimates
                    .into_iter()
                    .map(|estimate| ProcessorExecutionTime {
                        worker_id: estimate.worker_id,
                        duration: estimate.duration,
                    })
                    .collect(),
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
        let schedule = self.submit_heft(
            tasks
                .into_iter()
                .map(|task| HeftTask {
                    task_id: task.task_id,
                    work: task.work,
                    execution_times: task
                        .estimates
                        .into_iter()
                        .map(|estimate| ProcessorExecutionTime {
                            worker_id: estimate.worker_id,
                            duration: estimate.duration,
                        })
                        .collect(),
                })
                .collect(),
            dependencies
                .into_iter()
                .map(|dependency| HeftDependency {
                    from: dependency.from,
                    to: dependency.to,
                    communication_cost: dependency.communication_cost,
                    result_mapping: dependency.result_mapping.map(|mapping| {
                        HeftResultMapping {
                            source: mapping.source,
                            target: mapping.target,
                        }
                    }),
                })
                .collect(),
        )?;
        Ok(schedule
            .into_iter()
            .map(|entry| ScheduleEntry {
                task_id: entry.task_id,
                job_id: entry.job_id,
                worker_id: entry.worker_id,
                rank: entry.rank,
                start_time: entry.start_time,
                end_time: entry.end_time,
            })
            .collect())
    }

    fn worker_load(&self, worker: Uuid) -> u64 {
        self.queue
            .iter()
            .filter(|work| {
                self.target_workers.get(&work.job_id) == Some(&worker)
            })
            .chain(
                self.in_flight
                    .values()
                    .filter(|active| active.worker == worker)
                    .map(|active| &active.work),
            )
            .map(|work| {
                self.estimated_durations
                    .get(&work.job_id)
                    .copied()
                    .unwrap_or(0)
            })
            .fold(0, u64::saturating_add)
    }

    /// Plans and queues a dependency graph using HEFT, returning the planned
    /// processor and time slot for each task.
    pub fn submit_heft(
        &mut self,
        tasks: Vec<HeftTask>,
        dependencies: Vec<HeftDependency>,
    ) -> Result<Vec<HeftScheduleEntry>, &'static str> {
        let worker_loads: HashMap<_, _> = tasks
            .first()
            .into_iter()
            .flat_map(|task| &task.execution_times)
            .map(|cost| (cost.worker_id, self.worker_load(cost.worker_id)))
            .collect();
        let plan = plan_heft(&tasks, &dependencies, &worker_loads)?;
        if tasks.iter().any(|task| {
            self.target_workers.contains_key(&task.work.job_id)
                || self.completed_tasks.contains(&task.work.job_id)
                || self
                    .queue
                    .iter()
                    .any(|queued| queued.job_id == task.work.job_id)
                || self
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
                *self.pending_result_consumers.entry(parent).or_default() += 1;
            }
        }

        for assignment in &plan {
            self.target_workers
                .insert(assignment.job_id, assignment.worker_id);
            self.estimated_durations.insert(
                assignment.job_id,
                assignment.end_time.saturating_sub(assignment.start_time),
            );
            self.task_parents.insert(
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
        self.queue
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
        let mut work = self.queue.remove(position)?;
        if let Some(parents) = self.task_parents.get(&work.job_id) {
            for dependency in parents {
                let Some(mapping) = &dependency.result_mapping else {
                    continue;
                };
                let result =
                    self.completed_results.get(&dependency.parent).expect(
                        "mapped parent result is retained until assignment",
                    );
                let value = result
                    .pointer(&mapping.source)
                    .expect("mapped parent result pointer was validated");
                *work
                    .parameters
                    .as_mut()
                    .and_then(|parameters| {
                        parameters.pointer_mut(&mapping.target)
                    })
                    .expect("mapped child parameter pointer was validated") =
                    value.clone();
            }
        }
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
    /// Completes an assignment and retains its output for dependent tasks.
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
            return Err("HEFT result mapping source pointer was not found");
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
            let remaining = self
                .pending_result_consumers
                .get_mut(&parent)
                .expect("mapped parent has pending result consumers");
            *remaining -= 1;
            if *remaining == 0 {
                self.pending_result_consumers.remove(&parent);
                self.completed_results.remove(&parent);
            }
        }
    }
}

fn plan_heft(
    tasks: &[HeftTask],
    dependencies: &[HeftDependency],
    worker_loads: &HashMap<Uuid, u64>,
) -> Result<Vec<HeftScheduleEntry>, &'static str> {
    if tasks.is_empty() {
        return Err("HEFT workflow must contain at least one task");
    }

    let mut task_indices = HashMap::new();
    let mut job_ids = HashSet::new();
    let mut processor_ids = None;
    for (index, task) in tasks.iter().enumerate() {
        if task.task_id.trim().is_empty()
            || task_indices.insert(task.task_id.as_str(), index).is_some()
        {
            return Err("HEFT task IDs must be nonempty and unique");
        }
        if !job_ids.insert(task.work.job_id) {
            return Err("HEFT task job IDs must be unique");
        }
        if task.execution_times.is_empty() {
            return Err(
                "every HEFT task needs execution times for each processor",
            );
        }
        let mut task_processors = HashSet::new();
        for cost in &task.execution_times {
            if cost.duration == 0 || !task_processors.insert(cost.worker_id) {
                return Err(
                    "HEFT execution times must be positive and unique per processor",
                );
            }
        }
        if processor_ids
            .as_ref()
            .is_some_and(|expected| *expected != task_processors)
        {
            return Err(
                "every HEFT task must have costs for the same processors",
            );
        }
        processor_ids = Some(task_processors);
    }

    let mut processor_ids: Vec<_> =
        processor_ids.unwrap_or_default().into_iter().collect();
    processor_ids.sort_unstable();
    let mut edges = vec![Vec::<(usize, u64)>::new(); tasks.len()];
    let mut parents = vec![Vec::<(usize, u64)>::new(); tasks.len()];
    let mut edge_set = HashSet::new();
    let mut mapping_targets = HashSet::new();
    for dependency in dependencies {
        let Some(&from) = task_indices.get(dependency.from.as_str()) else {
            return Err("HEFT dependency references an unknown parent task");
        };
        let Some(&to) = task_indices.get(dependency.to.as_str()) else {
            return Err("HEFT dependency references an unknown child task");
        };
        if from == to || !edge_set.insert((from, to)) {
            return Err(
                "HEFT dependencies must not be self-referential or duplicated",
            );
        }
        if let Some(mapping) = &dependency.result_mapping {
            if !is_valid_json_pointer(&mapping.source)
                || !is_valid_json_pointer(&mapping.target)
            {
                return Err(
                    "HEFT result mappings must use valid JSON Pointers",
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
                    "HEFT result mapping target must exist in child parameters",
                );
            }
            if !mapping_targets.insert((to, mapping.target.as_str())) {
                return Err(
                    "HEFT result mapping targets must be unique per task",
                );
            }
        }
        edges[from].push((to, dependency.communication_cost));
        parents[to].push((from, dependency.communication_cost));
    }

    let mut indegrees: Vec<_> = parents.iter().map(Vec::len).collect();
    let mut ready: VecDeque<_> = indegrees
        .iter()
        .enumerate()
        .filter_map(|(index, degree)| (*degree == 0).then_some(index))
        .collect();
    let mut topological = Vec::with_capacity(tasks.len());
    while let Some(task) = ready.pop_front() {
        topological.push(task);
        for (child, _) in &edges[task] {
            indegrees[*child] -= 1;
            if indegrees[*child] == 0 {
                ready.push_back(*child);
            }
        }
    }
    if topological.len() != tasks.len() {
        return Err("HEFT dependencies must form a directed acyclic graph");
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
    }

    let mut priority: Vec<_> = (0..tasks.len()).collect();
    priority.sort_by(|left, right| {
        ranks[*right]
            .total_cmp(&ranks[*left])
            .then_with(|| tasks[*left].task_id.cmp(&tasks[*right].task_id))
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
            let earliest_start = parents[task_index]
                .iter()
                .map(|(parent, communication)| {
                    let (parent_worker, parent_end) =
                        placements[*parent].expect("parent ranks before child");
                    parent_end.saturating_add(if parent_worker == *worker_id {
                        0
                    } else {
                        *communication
                    })
                })
                .max()
                .unwrap_or(0);
            let duration = execution_cost(task_index, *worker_id);
            let slots = processor_slots.entry(*worker_id).or_default();
            let mut start = earliest_start;
            for (slot_start, slot_end) in slots.iter().copied() {
                if start.saturating_add(duration) <= slot_start {
                    break;
                }
                if start < slot_end
                    && start.saturating_add(duration) > slot_start
                {
                    start = slot_end;
                }
            }
            let finish = start.saturating_add(duration);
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
        schedule.push(HeftScheduleEntry {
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

fn is_valid_json_pointer(pointer: &str) -> bool {
    if pointer.is_empty() {
        return true;
    }
    if !pointer.starts_with('/') {
        return false;
    }
    pointer.split('/').skip(1).all(|token| {
        let mut chars = token.chars();
        while let Some(character) = chars.next() {
            if character == '~' && !matches!(chars.next(), Some('0' | '1')) {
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
                .map(|(worker_id, duration)| ProcessorExecutionTime {
                    worker_id: *worker_id,
                    duration: *duration,
                })
                .collect(),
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
        assert_eq!(scheduler.queue.front().unwrap().job_id, wasm.job_id);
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
        let dependency = HeftDependency {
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
                vec![HeftDependency {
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
                        HeftDependency {
                            from: "first".into(),
                            to: "second".into(),
                            communication_cost: 0,
                            result_mapping: None,
                        },
                        HeftDependency {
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

use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use protocol::{Capabilities, WorkUnit};
use uuid::Uuid;

use super::interface::{FailureDisposition, ReapedWork, ResultMapping};

pub(super) struct WorkflowTaskInfo<'a> {
    pub(super) task_id: &'a str,
    pub(super) job_id: Uuid,
    pub(super) estimates: Vec<(Uuid, u64)>,
    pub(super) parameters: Option<&'a serde_json::Value>,
}

pub(super) struct WorkflowDependencyInfo<'a> {
    pub(super) from: &'a str,
    pub(super) to: &'a str,
    pub(super) communication_cost: u64,
    pub(super) result_mapping: Option<(&'a str, &'a str)>,
}

pub(super) struct WorkflowValidationErrors {
    pub(super) empty: &'static str,
    pub(super) task_ids: &'static str,
    pub(super) job_ids: &'static str,
    pub(super) no_estimates: &'static str,
    pub(super) invalid_estimates: &'static str,
    pub(super) mismatched_workers: &'static str,
    pub(super) unknown_parent: &'static str,
    pub(super) unknown_child: &'static str,
    pub(super) invalid_dependencies: &'static str,
    pub(super) invalid_mapping: &'static str,
    pub(super) missing_mapping_target: &'static str,
    pub(super) overlapping_mapping_target: &'static str,
    pub(super) cycle: &'static str,
}

pub(super) struct ValidatedWorkflow {
    pub(super) edges: Vec<Vec<(usize, u64)>>,
    pub(super) parents: Vec<Vec<(usize, u64)>>,
    pub(super) topological: Vec<usize>,
}

#[derive(Clone)]
pub(super) struct SchedulerState {
    pub(super) queue: VecDeque<WorkUnit>,
    pub(super) in_flight: HashMap<Uuid, InFlight>,
    pub(super) target_workers: HashMap<Uuid, Uuid>,
    pub(super) task_parents: HashMap<Uuid, Vec<TaskDependency>>,
    pub(super) completed_tasks: HashSet<Uuid>,
    pub(super) completed_results: HashMap<Uuid, serde_json::Value>,
    pub(super) pending_result_consumers: HashMap<Uuid, usize>,
    pub(super) lease: Duration,
    pub(super) max_attempts: u32,
}

pub(super) fn validate_workflow<'a>(
    tasks: &[WorkflowTaskInfo<'a>],
    dependencies: &[WorkflowDependencyInfo<'_>],
    errors: &WorkflowValidationErrors,
) -> Result<ValidatedWorkflow, &'static str> {
    if tasks.is_empty() {
        return Err(errors.empty);
    }

    let mut task_indices = HashMap::new();
    let mut job_ids = HashSet::new();
    let mut workers = None;
    for (index, task) in tasks.iter().enumerate() {
        if task.task_id.trim().is_empty()
            || task_indices.insert(task.task_id, index).is_some()
        {
            return Err(errors.task_ids);
        }
        if !job_ids.insert(task.job_id) {
            return Err(errors.job_ids);
        }
        if task.estimates.is_empty() {
            return Err(errors.no_estimates);
        }
        let mut task_workers = HashSet::new();
        for (worker_id, duration) in &task.estimates {
            if *duration == 0 || !task_workers.insert(*worker_id) {
                return Err(errors.invalid_estimates);
            }
        }
        if workers
            .as_ref()
            .is_some_and(|expected| *expected != task_workers)
        {
            return Err(errors.mismatched_workers);
        }
        workers = Some(task_workers);
    }

    let mut edges = vec![Vec::new(); tasks.len()];
    let mut parents = vec![Vec::new(); tasks.len()];
    let mut edge_set = HashSet::new();
    let mut mapping_targets = Vec::<(usize, Vec<String>)>::new();
    for dependency in dependencies {
        let Some(&from) = task_indices.get(dependency.from) else {
            return Err(errors.unknown_parent);
        };
        let Some(&to) = task_indices.get(dependency.to) else {
            return Err(errors.unknown_child);
        };
        if from == to || !edge_set.insert((from, to)) {
            return Err(errors.invalid_dependencies);
        }
        if let Some((source, target)) = dependency.result_mapping {
            if !is_valid_json_pointer(source) || !is_valid_json_pointer(target)
            {
                return Err(errors.invalid_mapping);
            }
            if tasks[to]
                .parameters
                .and_then(|parameters| parameters.pointer(target))
                .is_none()
            {
                return Err(errors.missing_mapping_target);
            }
            let target_path = json_pointer_tokens(target)
                .expect("validated JSON Pointer has valid tokens");
            if mapping_targets.iter().any(|(task, path)| {
                *task == to
                    && (path.starts_with(&target_path)
                        || target_path.starts_with(path))
            }) {
                return Err(errors.overlapping_mapping_target);
            }
            mapping_targets.push((to, target_path));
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
        return Err(errors.cycle);
    }

    Ok(ValidatedWorkflow {
        edges,
        parents,
        topological,
    })
}

#[derive(Clone)]
pub(super) struct InFlight {
    pub(super) work: WorkUnit,
    pub(super) worker: Uuid,
    expires_at: Instant,
}

#[derive(Clone)]
pub(super) struct TaskDependency {
    pub(super) parent: Uuid,
    pub(super) result_mapping: Option<ResultMapping>,
}

impl SchedulerState {
    pub(super) fn new(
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
            lease,
            max_attempts,
        })
    }

    pub(super) fn submit(&mut self, work: WorkUnit) {
        self.queue.push_back(work);
    }

    pub(super) fn release_worker(&mut self, worker: Uuid) {
        self.target_workers.retain(|_, target| *target != worker);
    }

    pub(super) fn assign(
        &mut self,
        worker: Uuid,
        capabilities: &Capabilities,
    ) -> Option<WorkUnit> {
        self.assign_excluding(worker, capabilities, &HashSet::new())
    }

    pub(super) fn assign_excluding(
        &mut self,
        worker: Uuid,
        capabilities: &Capabilities,
        blocked_jobs: &HashSet<Uuid>,
    ) -> Option<WorkUnit> {
        if let Some(assignment) =
            self.in_flight.values().find(|item| item.worker == worker)
        {
            return (assignment.expires_at > Instant::now())
                .then(|| assignment.work.clone());
        }

        let position = self.queue.iter().position(|work| {
            !blocked_jobs.contains(&work.job_id)
                && capabilities.can_run(work)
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
                let result = self.completed_results.get(&dependency.parent)?;
                let value = result.pointer(&mapping.source)?;
                let target =
                    work.parameters.as_mut().and_then(|parameters| {
                        parameters.pointer_mut(&mapping.target)
                    })?;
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

    pub(super) fn assignment(
        &self,
        work_id: Uuid,
        worker: Uuid,
        job_id: Uuid,
    ) -> Option<WorkUnit> {
        let assignment = self.in_flight.get(&work_id)?;
        (assignment.worker == worker
            && assignment.work.job_id == job_id
            && assignment.expires_at > Instant::now())
        .then(|| assignment.work.clone())
    }

    pub(super) fn heartbeat(&mut self, worker: Uuid) -> bool {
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

    pub(super) fn complete(
        &mut self,
        work_id: Uuid,
        worker: Uuid,
        job_id: Uuid,
        result: &serde_json::Value,
        invalid_mapping_error: &'static str,
    ) -> Result<Option<WorkUnit>, &'static str> {
        self.complete_inner(
            work_id,
            worker,
            job_id,
            result,
            invalid_mapping_error,
        )
    }

    fn complete_inner(
        &mut self,
        work_id: Uuid,
        worker: Uuid,
        job_id: Uuid,
        result: &serde_json::Value,
        invalid_mapping_error: &'static str,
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
            return Err(invalid_mapping_error);
        }
        let Some(work) = self.take_assignment(work_id, worker, job_id) else {
            return Ok(None);
        };
        if self.task_parents.contains_key(&work.job_id) {
            self.completed_tasks.insert(work.job_id);
        }
        if self.pending_result_consumers.contains_key(&job_id) {
            self.completed_results.insert(job_id, result.clone());
        }
        self.finish_task(work.job_id);
        Ok(Some(work))
    }

    pub(super) fn fail(
        &mut self,
        work_id: Uuid,
        worker: Uuid,
        job_id: Uuid,
    ) -> Option<FailureDisposition> {
        let mut work = self.take_assignment(work_id, worker, job_id)?;
        work.assigned_worker = None;
        work.lease_expires_at = None;
        if work.attempts >= self.max_attempts {
            let blocked = self.block_dependents(work.job_id);
            self.finish_task(work.job_id);
            Some(FailureDisposition::Exhausted { work, blocked })
        } else {
            self.target_workers.remove(&work.job_id);
            self.queue.push_front(work.clone());
            Some(FailureDisposition::Retrying(work))
        }
    }

    pub(super) fn will_exhaust(&self, work: &WorkUnit) -> bool {
        work.attempts >= self.max_attempts
    }

    pub(super) fn reap_expired(&mut self) -> ReapedWork {
        self.reap_expired_excluding(&HashSet::new())
    }

    pub(super) fn reap_expired_excluding(
        &mut self,
        pending_work: &HashSet<Uuid>,
    ) -> ReapedWork {
        let now = Instant::now();
        let mut expired: Vec<_> = self
            .in_flight
            .iter()
            .filter(|(id, item)| {
                item.expires_at <= now && !pending_work.contains(id)
            })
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
                reaped.blocked.extend(self.block_dependents(work.job_id));
                self.finish_task(work.job_id);
                reaped.exhausted.push(work);
            } else {
                self.target_workers.remove(&work.job_id);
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
        let mut visited = HashSet::new();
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
                if !visited.insert(child) {
                    continue;
                }
                if let Some(position) =
                    self.queue.iter().position(|work| work.job_id == child)
                    && let Some(work) = self.queue.remove(position)
                {
                    blocked.push(work);
                }
                frontier.push(child);
                self.finish_task(child);
            }
        }
        blocked
    }

    fn finish_task(&mut self, task_id: Uuid) {
        self.target_workers.remove(&task_id);
        let parents = self.task_parents.remove(&task_id).unwrap_or_default();
        for dependency in &parents {
            if dependency.result_mapping.is_none() {
                continue;
            }
            let parent = dependency.parent;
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

        for parent in parents.iter().map(|dependency| dependency.parent) {
            if !self.has_unfinished_children(parent) {
                self.completed_tasks.remove(&parent);
            }
        }
        if !self.has_unfinished_children(task_id) {
            self.completed_tasks.remove(&task_id);
            self.pending_result_consumers.remove(&task_id);
            self.completed_results.remove(&task_id);
        }
    }

    fn has_unfinished_children(&self, parent: Uuid) -> bool {
        self.task_parents
            .values()
            .flatten()
            .any(|dependency| dependency.parent == parent)
    }
}

pub(super) fn is_valid_json_pointer(pointer: &str) -> bool {
    json_pointer_tokens(pointer).is_some()
}

fn json_pointer_tokens(pointer: &str) -> Option<Vec<String>> {
    if pointer.is_empty() {
        return Some(Vec::new());
    }
    if !pointer.starts_with('/') {
        return None;
    }

    let mut tokens = Vec::new();
    for token in pointer.split('/').skip(1) {
        let mut decoded = String::new();
        let mut chars = token.chars();
        while let Some(ch) = chars.next() {
            if ch == '~' {
                match chars.next()? {
                    '0' => decoded.push('~'),
                    '1' => decoded.push('/'),
                    _ => return None,
                }
            } else {
                decoded.push(ch);
            }
        }
        tokens.push(decoded);
    }
    Some(tokens)
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

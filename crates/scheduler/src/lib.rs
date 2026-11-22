use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use protocol::{Capabilities, WorkUnit};
use uuid::Uuid;

pub const DEFAULT_LEASE: Duration = Duration::from_secs(30);
pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;

pub struct Scheduler {
    queue: VecDeque<WorkUnit>,
    in_flight: HashMap<Uuid, InFlight>,
    lease: Duration,
    max_attempts: u32,
}

struct InFlight {
    work: WorkUnit,
    worker: Uuid,
    expires_at: Instant,
}

pub struct ReapedWork {
    pub retried: Vec<WorkUnit>,
    pub exhausted: Vec<WorkUnit>,
}

pub enum FailureDisposition {
    Retrying(WorkUnit),
    Exhausted(WorkUnit),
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
            lease,
            max_attempts,
        })
    }

    /// Queues work for a compatible worker to claim.
    pub fn submit(&mut self, work: WorkUnit) {
        self.queue.push_back(work);
    }

    /// Assigns the oldest compatible work item and starts its lease.
    /// Repeated polls from an assigned worker return its current assignment.
    pub fn assign(
        &mut self,
        worker: Uuid,
        capabilities: &Capabilities,
    ) -> Option<WorkUnit> {
        self.assign_excluding(worker, capabilities, &HashSet::new())
    }

    /// Assigns the oldest compatible work item that is not temporarily blocked.
    pub fn assign_excluding(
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
            !blocked_jobs.contains(&work.job_id) && capabilities.can_run(work)
        })?;
        let mut work = self.queue.remove(position)?;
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

    pub fn worker_assignment(
        &self,
        id: Uuid,
        worker: Uuid,
    ) -> Option<&WorkUnit> {
        self.in_flight
            .get(&id)
            .filter(|item| {
                item.worker == worker && item.expires_at > Instant::now()
            })
            .map(|item| &item.work)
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
    ) -> Option<WorkUnit> {
        self.assignment(work_id, worker, job_id)?;
        self.complete_validated(work_id, worker, job_id)
    }

    /// Gets a live assignment without changing scheduler state.
    pub fn assignment(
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

    /// Whether a failed attempt would exhaust this scheduler's retry limit.
    pub fn will_exhaust(&self, work: &WorkUnit) -> bool {
        work.attempts >= self.max_attempts
    }

    /// Removes an assignment that was already validated while holding the
    /// scheduler lock, allowing persistence to complete before state changes.
    pub fn complete_validated(
        &mut self,
        work_id: Uuid,
        worker: Uuid,
        job_id: Uuid,
    ) -> Option<WorkUnit> {
        let assignment = self.in_flight.get(&work_id)?;
        if assignment.worker != worker || assignment.work.job_id != job_id {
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
        self.assignment(work_id, worker, job_id)?;
        self.fail_validated(work_id, worker, job_id)
    }

    /// Fails an assignment that was already validated while holding the
    /// scheduler lock.
    pub fn fail_validated(
        &mut self,
        work_id: Uuid,
        worker: Uuid,
        job_id: Uuid,
    ) -> Option<FailureDisposition> {
        let mut work = self.complete_validated(work_id, worker, job_id)?;
        work.assigned_worker = None;
        work.lease_expires_at = None;
        if self.will_exhaust(&work) {
            Some(FailureDisposition::Exhausted(work))
        } else {
            self.queue.push_front(work.clone());
            Some(FailureDisposition::Retrying(work))
        }
    }

    /// Requeues expired assignments and returns work that exceeded its attempts.
    pub fn reap_expired(&mut self) -> ReapedWork {
        self.reap_expired_excluding(&HashSet::new())
    }

    /// Reaps expired assignments except those currently being persisted.
    pub fn reap_expired_excluding(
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
                reaped.exhausted.push(work);
            } else {
                self.queue.push_front(work.clone());
                reaped.retried.push(work);
            }
        }
        reaped
    }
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
            execution: match module_hash {
                Some(hash) => protocol::Execution::WasiCommand {
                    module_hash: hash.into(),
                    wasi_version: protocol::WasiVersion::Preview1,
                    args: vec![],
                    stdin: None,
                },
                None => protocol::Execution::Builtin {
                    workload: protocol::Workload::VectorAdd,
                    parameters: Default::default(),
                },
            },
            limits: protocol::ExecutionLimits::default(),
            assigned_worker: None,
            lease_expires_at: None,
            attempts: 0,
        }
    }

    fn capabilities(
        supports_wasi: bool,
        supports_builtins: bool,
    ) -> Capabilities {
        Capabilities {
            supports_builtins,
            wasi_versions: if supports_wasi {
                vec![protocol::WasiVersion::Preview1]
            } else {
                vec![]
            },
            ..Capabilities::default()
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
    fn assignment_lookups_validate_worker_and_job_without_removing_work() {
        let mut scheduler = Scheduler::default();
        scheduler.submit(work(None));
        let worker = Uuid::new_v4();
        let assigned =
            scheduler.assign(worker, &capabilities(true, true)).unwrap();

        assert!(scheduler.worker_assignment(assigned.id, worker).is_some());
        assert!(
            scheduler
                .worker_assignment(assigned.id, Uuid::new_v4())
                .is_none()
        );
        assert!(
            scheduler
                .assignment(assigned.id, worker, Uuid::new_v4())
                .is_none()
        );
        assert!(
            scheduler
                .assignment(assigned.id, worker, assigned.job_id)
                .is_some()
        );
        assert!(
            scheduler
                .complete(assigned.id, worker, assigned.job_id)
                .is_some()
        );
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
            Some(FailureDisposition::Exhausted(_))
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
                .complete(assigned.id, other_worker, assigned.job_id)
                .is_none()
        );
        assert!(
            scheduler
                .complete(assigned.id, worker, assigned.job_id)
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
                .complete(assigned.id, worker, assigned.job_id)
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

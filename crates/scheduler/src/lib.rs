//! Shared scheduling types and runtime-selectable scheduling algorithms.

use protocol::{Capabilities, WorkUnit};
use std::{collections::HashSet, time::Duration};
use uuid::Uuid;

pub mod fifo;
pub mod heft;
mod interface;
mod shared;

pub use heft::{DEFAULT_LEASE, DEFAULT_MAX_ATTEMPTS, HeftTask};
pub use interface::{
    FailureDisposition, ReapedWork, ResultMapping, ScheduleEntry,
    WorkerExecutionEstimate, WorkflowDependency, WorkflowTask,
};

/// The scheduling algorithm selected when the broker starts.
#[derive(Clone)]
pub enum Scheduler {
    Heft(heft::Scheduler),
    Fifo(fifo::Scheduler),
}

impl Default for Scheduler {
    fn default() -> Self {
        Self::Heft(heft::Scheduler::default())
    }
}

impl Scheduler {
    pub fn new(
        lease: Duration,
        max_attempts: u32,
    ) -> Result<Self, &'static str> {
        heft::Scheduler::new(lease, max_attempts).map(Self::Heft)
    }

    pub fn strategy(&self) -> &'static str {
        match self {
            Self::Heft(_) => heft::STRATEGY,
            Self::Fifo(_) => fifo::STRATEGY,
        }
    }

    pub fn submit(&mut self, work: WorkUnit) {
        match self {
            Self::Heft(scheduler) => scheduler.submit(work),
            Self::Fifo(scheduler) => scheduler.submit(work),
        }
    }

    pub fn submit_work(
        &mut self,
        work: WorkUnit,
        estimates: Vec<WorkerExecutionEstimate>,
    ) -> Result<(), &'static str> {
        match self {
            Self::Heft(scheduler) => scheduler.submit_work(work, estimates),
            Self::Fifo(scheduler) => scheduler.submit_work(work, estimates),
        }
    }

    pub fn submit_workflow(
        &mut self,
        tasks: Vec<WorkflowTask>,
        dependencies: Vec<WorkflowDependency>,
    ) -> Result<Vec<ScheduleEntry>, &'static str> {
        match self {
            Self::Heft(scheduler) => {
                scheduler.submit_workflow(tasks, dependencies)
            }
            Self::Fifo(scheduler) => {
                scheduler.submit_workflow(tasks, dependencies)
            }
        }
    }

    pub fn validate_workflow(
        &self,
        tasks: &[WorkflowTask],
        dependencies: &[WorkflowDependency],
    ) -> Result<(), &'static str> {
        let mut candidate = self.clone();
        candidate
            .submit_workflow(tasks.to_vec(), dependencies.to_vec())
            .map(|_| ())
    }

    pub fn assign(
        &mut self,
        worker: Uuid,
        capabilities: &Capabilities,
    ) -> Option<WorkUnit> {
        match self {
            Self::Heft(scheduler) => scheduler.assign(worker, capabilities),
            Self::Fifo(scheduler) => scheduler.assign(worker, capabilities),
        }
    }

    pub fn assign_excluding(
        &mut self,
        worker: Uuid,
        capabilities: &Capabilities,
        blocked_jobs: &HashSet<Uuid>,
    ) -> Option<WorkUnit> {
        match self {
            Self::Heft(scheduler) => {
                scheduler.assign_excluding(worker, capabilities, blocked_jobs)
            }
            Self::Fifo(scheduler) => {
                scheduler.assign_excluding(worker, capabilities, blocked_jobs)
            }
        }
    }

    pub fn heartbeat(&mut self, worker: Uuid) -> bool {
        match self {
            Self::Heft(scheduler) => scheduler.heartbeat(worker),
            Self::Fifo(scheduler) => scheduler.heartbeat(worker),
        }
    }

    pub fn release_worker(&mut self, worker: Uuid) {
        match self {
            Self::Heft(scheduler) => scheduler.release_worker(worker),
            Self::Fifo(scheduler) => scheduler.release_worker(worker),
        }
    }

    pub fn complete(
        &mut self,
        work_id: Uuid,
        worker: Uuid,
        job_id: Uuid,
        result: &serde_json::Value,
    ) -> Result<Option<WorkUnit>, &'static str> {
        match self {
            Self::Heft(scheduler) => {
                scheduler.complete(work_id, worker, job_id, result)
            }
            Self::Fifo(scheduler) => {
                scheduler.complete(work_id, worker, job_id, result)
            }
        }
    }

    pub fn validate_completion(
        &self,
        work_id: Uuid,
        worker: Uuid,
        job_id: Uuid,
        result: &serde_json::Value,
    ) -> Result<(), &'static str> {
        let mut candidate = self.clone();
        match candidate.complete(work_id, worker, job_id, result)? {
            Some(_) => Ok(()),
            None => Err("assignment is no longer active"),
        }
    }

    pub fn assignment(
        &self,
        work_id: Uuid,
        worker: Uuid,
        job_id: Uuid,
    ) -> Option<WorkUnit> {
        match self {
            Self::Heft(scheduler) => {
                scheduler.assignment(work_id, worker, job_id)
            }
            Self::Fifo(scheduler) => {
                scheduler.assignment(work_id, worker, job_id)
            }
        }
    }

    pub fn will_exhaust(&self, work: &WorkUnit) -> bool {
        match self {
            Self::Heft(scheduler) => scheduler.will_exhaust(work),
            Self::Fifo(scheduler) => scheduler.will_exhaust(work),
        }
    }

    pub fn fail(
        &mut self,
        work_id: Uuid,
        worker: Uuid,
        job_id: Uuid,
    ) -> Option<FailureDisposition> {
        match self {
            Self::Heft(scheduler) => scheduler.fail(work_id, worker, job_id),
            Self::Fifo(scheduler) => scheduler.fail(work_id, worker, job_id),
        }
    }

    pub fn reap_expired(&mut self) -> ReapedWork {
        match self {
            Self::Heft(scheduler) => scheduler.reap_expired(),
            Self::Fifo(scheduler) => scheduler.reap_expired(),
        }
    }

    pub fn reap_expired_excluding(
        &mut self,
        pending_work: &HashSet<Uuid>,
    ) -> ReapedWork {
        match self {
            Self::Heft(scheduler) => {
                scheduler.reap_expired_excluding(pending_work)
            }
            Self::Fifo(scheduler) => {
                scheduler.reap_expired_excluding(pending_work)
            }
        }
    }
}

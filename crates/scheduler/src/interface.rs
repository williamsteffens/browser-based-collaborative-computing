use protocol::WorkUnit;

pub use protocol::{
    ResultMapping, ScheduleEntry, WorkerExecutionEstimate, WorkflowDependency,
};

#[derive(Clone)]
pub struct WorkflowTask {
    pub task_id: String,
    pub work: WorkUnit,
    pub estimates: Vec<WorkerExecutionEstimate>,
}

pub struct ReapedWork {
    pub retried: Vec<WorkUnit>,
    pub exhausted: Vec<WorkUnit>,
    pub blocked: Vec<WorkUnit>,
}

pub enum FailureDisposition {
    Retrying(WorkUnit),
    Exhausted {
        work: WorkUnit,
        blocked: Vec<WorkUnit>,
    },
}

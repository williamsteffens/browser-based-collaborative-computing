use protocol::WorkUnit;
use uuid::Uuid;

pub struct WorkerEstimate {
    pub worker_id: Uuid,
    pub duration: u64,
}

pub struct WorkflowTask {
    pub task_id: String,
    pub work: WorkUnit,
    pub estimates: Vec<WorkerEstimate>,
}

pub struct WorkflowDependency {
    pub from: String,
    pub to: String,
    pub communication_cost: u64,
    pub result_mapping: Option<ResultMapping>,
}

#[derive(Clone)]
pub struct ResultMapping {
    pub source: String,
    pub target: String,
}

pub struct ScheduleEntry {
    pub task_id: String,
    pub job_id: Uuid,
    pub worker_id: Uuid,
    pub rank: f64,
    pub start_time: u64,
    pub end_time: u64,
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

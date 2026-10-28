//! Work assignments and assignment-specific results.
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use crate::{Execution, ExecutionLimits, JobResult};

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WorkUnit {
    pub id: Uuid,
    pub job_id: Uuid,
    pub execution: Execution,
    pub limits: ExecutionLimits,
    pub assigned_worker: Option<Uuid>,
    pub lease_expires_at: Option<u64>,
    pub attempts: u32,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WorkResult {
    pub worker_id: Uuid,
    pub work_id: Uuid,
    #[serde(flatten)]
    pub output: JobResult,
}

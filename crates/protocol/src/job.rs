//! Job submission, status, and results.
use crate::{BlobRef, Execution, ExecutionLimits, Outcome};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Serialize, Deserialize)]
pub struct Job {
    pub id: Uuid,
    pub execution: Execution,
    pub limits: ExecutionLimits,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobRequest {
    pub module_hash: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub stdin: Option<BlobRef>,
    #[serde(default)]
    pub limits: ExecutionLimits,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub enum JobStatus {
    Queued,
    Running,
    Completed(JobResult),
    Failed(JobResult),
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct JobResult {
    pub job_id: Uuid,
    pub outcome: Outcome,
    /// Provider-measured entry-point elapsed time, excluding initialization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computation_seconds: Option<f64>,
}

//! Workflow submission, dependencies, and scheduling plans.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::job::{Job, JobRequest};

#[derive(Debug, Serialize, Deserialize)]
pub struct WorkflowRequest {
    pub tasks: Vec<WorkflowTask>,
    #[serde(default)]
    pub dependencies: Vec<WorkflowDependency>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WorkflowTask {
    pub id: String,
    pub job: JobRequest,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WorkerExecutionEstimate {
    pub worker_id: Uuid,
    pub duration: u64,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WorkflowDependency {
    pub from: String,
    pub to: String,
    pub communication_cost: u64,
    /// Copies a value from the completed parent result into child parameters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_mapping: Option<ResultMapping>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ResultMapping {
    /// JSON Pointer into the parent's `JobResult.result`.
    pub source: String,
    /// JSON Pointer to an existing value in the child's parameters.
    pub target: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Workflow {
    pub tasks: std::collections::HashMap<String, Job>,
    pub schedule: Vec<ScheduleEntry>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ScheduleEntry {
    pub task_id: String,
    pub job_id: Uuid,
    pub worker_id: Uuid,
    pub rank: f64,
    pub start_time: u64,
    pub end_time: u64,
}

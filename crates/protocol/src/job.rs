//! Job submission, status, and results.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{wasm::RpcCall, workload::Workload};

#[derive(Debug, Serialize, Deserialize)]
pub struct Job {
    pub id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workload: Option<Workload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rpc: Option<RpcCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_blob: Option<Uuid>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct JobRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workload: Option<Workload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rpc: Option<RpcCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<serde_json::Value>,
    /// Blob that the WASM module reads from stdin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_blob: Option<Uuid>,
}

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

#[derive(Debug, Serialize, Deserialize)]
pub struct WorkerExecutionEstimate {
    pub worker_id: Uuid,
    pub duration: u64,
}

#[derive(Debug, Serialize, Deserialize)]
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

#[derive(Debug, Serialize, Deserialize)]
pub struct ScheduleEntry {
    pub task_id: String,
    pub job_id: Uuid,
    pub worker_id: Uuid,
    pub rank: f64,
    pub start_time: u64,
    pub end_time: u64,
}

pub type HeftWorkflowRequest = WorkflowRequest;
pub type HeftWorkflowTask = WorkflowTask;
pub type ProcessorExecutionTime = WorkerExecutionEstimate;
pub type HeftDependency = WorkflowDependency;
pub type HeftResultMapping = ResultMapping;
pub type HeftWorkflow = Workflow;
pub type HeftScheduleEntry = ScheduleEntry;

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
    pub success: bool,
    pub result: serde_json::Value,
    /// Blob holding what the WASM module wrote to stdout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_blob: Option<Uuid>,
}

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

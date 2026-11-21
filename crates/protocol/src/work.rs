//! Work assignments and assignment-specific results.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{job::JobResult, wasm::RpcCall, workload::Workload};

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WorkUnit {
    pub id: Uuid,
    pub job_id: Uuid,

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

    // Lease information
    pub assigned_worker: Option<Uuid>,
    pub lease_expires_at: Option<u64>,
    pub attempts: u32,
}

/// Identifies the exact assignment that produced a result.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WorkResult {
    pub worker_id: Uuid,
    pub work_id: Uuid,
    #[serde(flatten)]
    pub output: JobResult,
}

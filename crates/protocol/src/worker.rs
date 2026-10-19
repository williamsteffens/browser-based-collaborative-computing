//! Worker registration, capabilities, and liveness.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Serialize, Deserialize)]
pub struct WorkerRegistration {
    pub worker_id: Uuid,
    pub hostname: String,
    #[serde(default)]
    pub supports_wasm: bool,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WorkerInfo {
    pub worker_id: Uuid,
    pub hostname: String,
    #[serde(default)]
    pub supports_wasm: bool,
    pub status: WorkerStatus,
    pub last_heartbeat: u64,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum WorkerStatus {
    Online,
    Offline,
}

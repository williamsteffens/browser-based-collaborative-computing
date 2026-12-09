//! Worker registration, capabilities, and liveness.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::WorkUnit;

fn default_supports_builtins() -> bool {
    true
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Capabilities {
    #[serde(default = "default_supports_builtins")]
    pub supports_builtins: bool,
    #[serde(default)]
    pub wasi_versions: Vec<crate::WasiVersion>,
    #[serde(default)]
    pub limits: crate::ExecutionLimits,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            supports_builtins: default_supports_builtins(),
            wasi_versions: Vec::new(),
            limits: crate::ExecutionLimits::default(),
        }
    }
}

impl Capabilities {
    pub fn can_run(&self, work: &WorkUnit) -> bool {
        let supported = match &work.execution {
            crate::Execution::WasiCommand { wasi_version, .. } => {
                self.wasi_versions.contains(wasi_version)
            }
            crate::Execution::Builtin { .. } => self.supports_builtins,
        };
        supported
            && work.limits.valid()
            && work.limits.memory_bytes <= self.limits.memory_bytes
            && work.limits.timeout_ms <= self.limits.timeout_ms
            && work.limits.stdout_bytes <= self.limits.stdout_bytes
            && work.limits.stderr_bytes <= self.limits.stderr_bytes
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Resources {
    pub platform: String,
    pub cpu_cores: u32,
    pub memory_bytes: Option<u64>,
    pub gpu: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WorkerRegistration {
    pub worker_id: Uuid,
    pub hostname: String,
    #[serde(flatten)]
    pub capabilities: Capabilities,
    #[serde(default)]
    pub resources: Option<Resources>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WorkerInfo {
    pub worker_id: Uuid,
    pub hostname: String,
    #[serde(flatten)]
    pub capabilities: Capabilities,
    #[serde(default)]
    pub resources: Option<Resources>,
    pub status: WorkerStatus,
    pub last_heartbeat: u64,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum WorkerStatus {
    Online,
    Offline,
}

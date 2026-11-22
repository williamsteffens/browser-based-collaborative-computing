//! Worker registration, capabilities, and liveness.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::WorkUnit;

fn default_supports_wasm() -> bool {
    true
}

fn default_supports_builtins() -> bool {
    true
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Capabilities {
    #[serde(default = "default_supports_wasm")]
    pub supports_wasm: bool,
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
            supports_wasm: default_supports_wasm(),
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
            crate::Execution::NumericRpc { .. } => self.supports_wasm,
            crate::Execution::Builtin { .. } => self.supports_builtins,
        };
        supported && work.limits.valid()
            && work.limits.memory_bytes <= self.limits.memory_bytes
            && work.limits.timeout_ms <= self.limits.timeout_ms
            && work.limits.stdout_bytes <= self.limits.stdout_bytes
            && work.limits.stderr_bytes <= self.limits.stderr_bytes
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WorkerRegistration {
    pub worker_id: Uuid,
    pub hostname: String,
    #[serde(flatten)]
    pub capabilities: Capabilities,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WorkerInfo {
    pub worker_id: Uuid,
    pub hostname: String,
    #[serde(flatten)]
    pub capabilities: Capabilities,
    pub status: WorkerStatus,
    pub last_heartbeat: u64,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum WorkerStatus {
    Online,
    Offline,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_keep_the_existing_registration_json_shape() {
        let registration: WorkerRegistration =
            serde_json::from_value(serde_json::json!({
                "worker_id": Uuid::new_v4(),
                "hostname": "provider",
                "supports_wasm": true
            }))
            .unwrap();
        assert!(registration.capabilities.supports_wasm);
        assert_eq!(
            serde_json::to_value(registration).unwrap()["supports_wasm"],
            true
        );
    }
}

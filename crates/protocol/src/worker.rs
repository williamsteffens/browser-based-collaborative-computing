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
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            supports_wasm: default_supports_wasm(),
            supports_builtins: default_supports_builtins(),
        }
    }
}

impl Capabilities {
    pub fn can_run(&self, work: &WorkUnit) -> bool {
        if work.module_hash.is_some() {
            self.supports_wasm
        } else {
            self.supports_builtins
        }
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

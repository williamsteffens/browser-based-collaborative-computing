//! Explicit execution contracts and bounded binary I/O.
use crate::{RpcCall, Workload};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BlobRef {
    pub blob_id: String,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WasiVersion {
    Preview1,
    Preview2,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Execution {
    WasiCommand {
        module_hash: String,
        wasi_version: WasiVersion,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        stdin: Option<BlobRef>,
    },
    NumericRpc {
        module_hash: String,
        rpc: RpcCall,
    },
    Builtin {
        workload: Workload,
        parameters: serde_json::Value,
    },
}

impl Execution {
    pub fn module_hash(&self) -> Option<&str> {
        match self {
            Self::WasiCommand { module_hash, .. }
            | Self::NumericRpc { module_hash, .. } => Some(module_hash),
            Self::Builtin { .. } => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ExecutionLimits {
    pub timeout_ms: u64,
    pub memory_bytes: u64,
    pub stdout_bytes: u64,
    pub stderr_bytes: u64,
}

impl Default for ExecutionLimits {
    fn default() -> Self {
        Self {
            timeout_ms: 30_000,
            memory_bytes: 256 * 1024 * 1024,
            stdout_bytes: 64 * 1024 * 1024,
            stderr_bytes: 1024 * 1024,
        }
    }
}

impl ExecutionLimits {
    pub fn valid(&self) -> bool {
        self.timeout_ms > 0
            && self.timeout_ms <= 30_000
            && self.memory_bytes >= 65_536
            && self.memory_bytes <= 256 * 1024 * 1024
            && self.stdout_bytes > 0
            && self.stdout_bytes <= 64 * 1024 * 1024
            && self.stderr_bytes > 0
            && self.stderr_bytes <= 1024 * 1024
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Outcome {
    Value {
        value: serde_json::Value,
    },
    Exited {
        exit_code: u32,
        stdout: BlobRef,
        stderr: BlobRef,
    },
    TimedOut,
    ResourceLimit {
        message: String,
    },
    Trapped {
        message: String,
    },
    HostError {
        message: String,
        retryable: bool,
    },
}

impl Outcome {
    pub fn successful(&self) -> bool {
        matches!(self, Self::Value { .. } | Self::Exited { exit_code: 0, .. })
    }

    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::HostError {
                retryable: true,
                ..
            }
        )
    }
}

//! Shared messages and types exchanged by clients, brokers, and providers.
//!
//! Types are grouped by responsibility and re-exported here for convenience.

pub mod backend;
pub mod bytecode;
pub mod job;
pub mod wasm;
pub mod work;
pub mod worker;
pub mod workload;

pub use backend::Backend;
pub use bytecode::{BytecodeOutput, BytecodeParameters};
pub use job::{Job, JobRequest, JobResult, JobStatus};
pub use wasm::{RpcCall, WasmModule};
pub use work::{WorkResult, WorkUnit};
pub use worker::{WorkerInfo, WorkerRegistration, WorkerStatus};
pub use workload::Workload;

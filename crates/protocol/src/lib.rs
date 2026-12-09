//! Shared messages and types exchanged by clients, brokers, and providers.
//!
//! Types are grouped by responsibility and re-exported here for convenience.

pub mod execution;
pub use execution::{
    BlobRef, Execution, ExecutionLimits, Outcome, WasiVersion,
};

pub mod backend;
pub mod job;
pub mod wasm;
pub mod work;
pub mod worker;
pub mod workload;

pub use backend::Backend;
pub use job::{Job, JobRequest, JobResult, JobStatus, PhaseTimings};
pub use wasm::WasmModule;
pub use work::{WorkResult, WorkUnit};
pub use worker::{
    Capabilities, Resources, WorkerInfo, WorkerRegistration, WorkerStatus,
};
pub use workload::Workload;

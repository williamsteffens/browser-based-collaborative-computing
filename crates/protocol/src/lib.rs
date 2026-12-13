//! Shared messages and types exchanged by clients, brokers, and providers.
//!
//! Types are grouped by responsibility and re-exported here for convenience.

pub mod backend;
pub mod blob;
pub mod job;
pub mod wasm;
pub mod work;
pub mod worker;
pub mod workflow;
pub mod workload;

pub use backend::Backend;
pub use blob::Blob;
pub use job::{Job, JobRequest, JobResult, JobStatus};
pub use wasm::{RpcCall, WasmModule};
pub use work::{WorkResult, WorkUnit};
pub use worker::{
    Capabilities, Resources, WorkerInfo, WorkerRegistration, WorkerStatus,
};
pub use workflow::{
    ResultMapping, ScheduleEntry, WorkerExecutionEstimate, Workflow,
    WorkflowDependency, WorkflowRequest, WorkflowTask,
};
pub use workload::Workload;

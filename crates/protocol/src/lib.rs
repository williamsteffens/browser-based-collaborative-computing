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
<<<<<<< HEAD
pub use worker::{
    Capabilities, Resources, WorkerInfo, WorkerRegistration, WorkerStatus,
=======
pub use worker::{Capabilities, WorkerInfo, WorkerRegistration, WorkerStatus};
pub use workflow::{
    ResultMapping, ScheduleEntry, WorkerExecutionEstimate, Workflow,
    WorkflowDependency, WorkflowRequest, WorkflowTask,
>>>>>>> f30cb29286b24571019dd87854f19236b30924fe
};
pub use workload::Workload;

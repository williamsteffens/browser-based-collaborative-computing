use protocol::{JobStatus, WorkerInfo};
use scheduler::Scheduler;
use std::{collections::HashMap, sync::Arc, time::Instant};
use tokio::sync::RwLock;
use uuid::Uuid;

/// Shared state. Controllers access it through service operations.
#[derive(Clone, Default)]
pub struct AppState {
    pub(crate) inner: Arc<RwLock<BrokerState>>,
}

pub(crate) struct JobTiming {
    pub accepted_at: Instant,
    pub scheduling_latency_seconds: Option<f64>,
}

#[derive(Default)]
pub(crate) struct BrokerState {
    pub blobs: HashMap<String, Arc<[u8]>>,
    pub output_blobs: std::collections::HashSet<(Uuid, Uuid, String)>,
    pub modules: HashMap<String, Arc<[u8]>>,
    pub jobs: HashMap<Uuid, JobStatus>,
    pub job_timings: HashMap<Uuid, JobTiming>,
    pub scheduler: Scheduler,
    pub providers: HashMap<Uuid, WorkerInfo>,
}

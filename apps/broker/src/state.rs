use protocol::{JobStatus, WorkerInfo};
use scheduler::Scheduler;
use std::{collections::HashMap, sync::Arc};
use tokio::sync::RwLock;
use uuid::Uuid;

/// Shared state. Controllers access it through service operations.
#[derive(Clone, Default)]
pub struct AppState {
    pub(crate) inner: Arc<RwLock<BrokerState>>,
}

#[derive(Default)]
pub(crate) struct BrokerState {
    pub modules: HashMap<String, Arc<[u8]>>,
    pub blobs: HashMap<Uuid, Arc<[u8]>>,
    pub jobs: HashMap<Uuid, JobStatus>,
    pub scheduler: Scheduler,
    pub providers: HashMap<Uuid, WorkerInfo>,
}

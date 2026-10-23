use protocol::{JobStatus, WorkUnit, WorkerInfo};
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};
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
    pub jobs: HashMap<Uuid, JobStatus>,
    pub queue: VecDeque<WorkUnit>,
    // Keyed by job ID so completion can verify the current assignment.
    pub assigned: HashMap<Uuid, WorkUnit>,
    pub providers: HashMap<Uuid, WorkerInfo>,
}

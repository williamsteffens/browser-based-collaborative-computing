use crate::database::Database;
use protocol::{JobStatus, WorkerInfo};
use scheduler::Scheduler;
use std::{collections::HashMap, sync::Arc};
use tokio::sync::RwLock;
use uuid::Uuid;

/// Shared state. Controllers access it through service operations.
#[derive(Clone, Default)]
pub struct AppState {
    pub(crate) inner: Arc<RwLock<BrokerState>>,
    pub(crate) database: Option<Database>,
}

impl AppState {
    pub async fn connect(database_url: &str) -> anyhow::Result<Self> {
        let database = Database::connect(database_url).await?;
        let loaded = database.load_state().await?;
        let mut broker = BrokerState {
            modules: loaded.modules,
            jobs: loaded.jobs,
            ..BrokerState::default()
        };
        for work in loaded.queued_work {
            broker.scheduler.submit(work);
        }
        tracing::info!(
            jobs = broker.jobs.len(),
            "broker state restored from PostgreSQL"
        );
        Ok(Self {
            inner: Arc::new(RwLock::new(broker)),
            database: Some(database),
        })
    }
}

#[derive(Default)]
pub(crate) struct BrokerState {
    pub modules: HashMap<String, Arc<[u8]>>,
    pub jobs: HashMap<Uuid, JobStatus>,
    pub scheduler: Scheduler,
    pub providers: HashMap<Uuid, WorkerInfo>,
}

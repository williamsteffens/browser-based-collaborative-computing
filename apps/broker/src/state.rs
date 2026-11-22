use crate::database::Database;
use anyhow::Context;
use protocol::{JobStatus, WorkUnit, WorkerInfo};
use scheduler::Scheduler;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Instant,
};
use tokio::sync::RwLock;
use uuid::Uuid;

/// Shared state. Controllers access it through service operations.
#[derive(Clone, Default)]
pub struct AppState {
    pub(crate) inner: Arc<RwLock<BrokerState>>,
    pub(crate) storage: Storage,
}

impl AppState {
    pub async fn with_database(database: Database) -> anyhow::Result<Self> {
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
            storage: Storage::Postgres(database),
        })
    }

    pub(crate) async fn store_module(
        &self,
        hash: &str,
        bytes: &[u8],
    ) -> anyhow::Result<()> {
        match &self.storage {
            Storage::InMemory => {}
            Storage::Postgres(database) => {
                database.store_module(hash, bytes).await?;
            }
        }
        self.inner
            .write()
            .await
            .modules
            .insert(hash.to_owned(), Arc::from(bytes));
        Ok(())
    }

    pub(crate) async fn get_module(
        &self,
        hash: &str,
    ) -> anyhow::Result<Option<Arc<[u8]>>> {
        if let Some(bytes) = self.inner.read().await.modules.get(hash).cloned()
        {
            return Ok(Some(bytes));
        }
        match &self.storage {
            Storage::InMemory => Ok(None),
            Storage::Postgres(database) => database
                .get_module(hash)
                .await
                .with_context(|| format!("failed to load WASM module {hash}")),
        }
    }

    pub(crate) async fn store_blob(
        &self,
        id: &str,
        bytes: &[u8],
    ) -> anyhow::Result<()> {
        // Serialize uploads so concurrent requests cannot exceed the cache cap.
        let mut inner = self.inner.write().await;
        if !inner.blobs.contains_key(id) {
            let used: usize = inner.blobs.values().map(|blob| blob.len()).sum();
            anyhow::ensure!(
                used + bytes.len() <= 512 * 1024 * 1024,
                "blob storage full"
            );
        }
        match &self.storage {
            Storage::InMemory => {}
            Storage::Postgres(database) => {
                database.store_blob(id, bytes).await?;
            }
        }
        inner.blobs.insert(id.to_owned(), Arc::from(bytes));
        Ok(())
    }

    pub(crate) async fn get_blob(
        &self,
        id: &str,
    ) -> anyhow::Result<Option<Arc<[u8]>>> {
        if let Some(bytes) = self.inner.read().await.blobs.get(id).cloned() {
            return Ok(Some(bytes));
        }
        match &self.storage {
            Storage::InMemory => Ok(None),
            Storage::Postgres(database) => database
                .get_blob(id)
                .await
                .with_context(|| format!("failed to load blob {id}")),
        }
    }
}

#[derive(Clone, Default)]
pub(crate) enum Storage {
    #[default]
    InMemory,
    Postgres(Database),
}

impl Storage {
    pub(crate) async fn create_job(
        &self,
        job: &protocol::Job,
        work: &WorkUnit,
    ) -> anyhow::Result<()> {
        match self {
            Self::InMemory => Ok(()),
            Self::Postgres(database) => database.create_job(job, work).await,
        }
    }

    pub(crate) async fn assign_work(
        &self,
        work: &WorkUnit,
    ) -> anyhow::Result<()> {
        match self {
            Self::InMemory => Ok(()),
            Self::Postgres(database) => database.assign_work(work).await,
        }
    }

    pub(crate) async fn save_result(
        &self,
        work: &WorkUnit,
        worker_id: Uuid,
        result: &protocol::JobResult,
        status: &JobStatus,
        task_status: &str,
    ) -> anyhow::Result<()> {
        match self {
            Self::InMemory => Ok(()),
            Self::Postgres(database) => {
                database
                    .save_result(work, worker_id, result, status, task_status)
                    .await
            }
        }
    }

    pub(crate) async fn save_reaped_work(
        &self,
        work: &WorkUnit,
        status: &JobStatus,
        task_status: &str,
    ) -> anyhow::Result<()> {
        match self {
            Self::InMemory => Ok(()),
            Self::Postgres(database) => {
                database.save_reaped_work(work, status, task_status).await
            }
        }
    }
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
    pub pending_work: HashSet<Uuid>,
    pub reaping_jobs: HashSet<Uuid>,
}

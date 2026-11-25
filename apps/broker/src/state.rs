use crate::database::Database;
use anyhow::Context;
use protocol::{JobStatus, WorkUnit, WorkerInfo};
use scheduler::Scheduler;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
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
    pub fn new(scheduler: Scheduler) -> Self {
        Self {
            inner: Arc::new(RwLock::new(BrokerState {
                scheduler,
                ..BrokerState::default()
            })),
            storage: Storage::InMemory,
        }
    }

    pub async fn with_database(
        database: Database,
        scheduler: Scheduler,
    ) -> anyhow::Result<Self> {
        let loaded = database.load_state().await?;
        let mut broker = BrokerState {
            modules: loaded.modules,
            jobs: loaded.jobs,
            scheduler,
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

    pub(crate) async fn module_exists(
        &self,
        hash: &str,
    ) -> anyhow::Result<bool> {
        if self.inner.read().await.modules.contains_key(hash) {
            return Ok(true);
        }
        match &self.storage {
            Storage::InMemory => Ok(false),
            Storage::Postgres(database) => database.module_exists(hash).await,
        }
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
        id: Uuid,
        bytes: &[u8],
    ) -> anyhow::Result<()> {
        match &self.storage {
            Storage::InMemory => {}
            Storage::Postgres(database) => {
                database.store_blob(id, bytes).await?;
            }
        }
        self.inner.write().await.blobs.insert(id, Arc::from(bytes));
        Ok(())
    }

    pub(crate) async fn blob_exists(&self, id: Uuid) -> anyhow::Result<bool> {
        if self.inner.read().await.blobs.contains_key(&id) {
            return Ok(true);
        }
        match &self.storage {
            Storage::InMemory => Ok(false),
            Storage::Postgres(database) => database.blob_exists(id).await,
        }
    }

    pub(crate) async fn get_blob(
        &self,
        id: Uuid,
    ) -> anyhow::Result<Option<Arc<[u8]>>> {
        if let Some(bytes) = self.inner.read().await.blobs.get(&id).cloned() {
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

    pub(crate) async fn create_jobs(
        &self,
        jobs: &[(&protocol::Job, &WorkUnit)],
    ) -> anyhow::Result<()> {
        match self {
            Self::InMemory => Ok(()),
            Self::Postgres(database) => database.create_jobs(jobs).await,
        }
    }

    pub(crate) async fn delete_jobs(
        &self,
        job_ids: &[Uuid],
    ) -> anyhow::Result<()> {
        match self {
            Self::InMemory => Ok(()),
            Self::Postgres(database) => database.delete_jobs(job_ids).await,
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

#[derive(Default)]
pub(crate) struct BrokerState {
    pub modules: HashMap<String, Arc<[u8]>>,
    pub blobs: HashMap<Uuid, Arc<[u8]>>,
    pub jobs: HashMap<Uuid, JobStatus>,
    pub scheduler: Scheduler,
    pub providers: HashMap<Uuid, WorkerInfo>,
    pub pending_work: HashSet<Uuid>,
    pub reaping_jobs: HashSet<Uuid>,
}

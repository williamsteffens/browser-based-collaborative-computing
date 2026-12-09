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
    pub(crate) traffic: crate::traffic::Traffic,
}

impl AppState {
    pub async fn with_database(database: Database) -> anyhow::Result<Self> {
        let loaded = database.load_state().await?;
        let mut broker = BrokerState {
            modules: loaded.modules,
            programs: loaded.programs,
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
            traffic: Default::default(),
        })
    }

    pub(crate) async fn store_module(
        &self,
        hash: &str,
        bytes: &[u8],
    ) -> anyhow::Result<()> {
        if !self.module_exists(hash).await? {
            match &self.storage {
                Storage::InMemory => {}
                Storage::Postgres(database) => {
                    database.store_module(hash, bytes).await?;
                }
            }
        }
        self.inner
            .write()
            .await
            .modules
            .insert(hash.to_owned(), Arc::from(bytes));
        Ok(())
    }

    pub(crate) async fn store_program(
        &self,
        requested_name: &str,
        hash: &str,
    ) -> anyhow::Result<String> {
        let mut inner = self.inner.write().await;
        for suffix in 0_u64.. {
            let name = if suffix == 0 {
                requested_name.to_owned()
            } else {
                format!("{requested_name}-{suffix}")
            };
            if inner.programs.contains_key(&name) {
                continue;
            }
            if let Storage::Postgres(database) = &self.storage
                && !database.store_program(&name, hash).await?
            {
                continue;
            }
            inner.programs.insert(name.clone(), hash.to_owned());
            return Ok(name);
        }
        anyhow::bail!("program name suffixes exhausted")
    }

    pub(crate) async fn get_program(
        &self,
        name: &str,
    ) -> anyhow::Result<Option<String>> {
        if let Some(hash) = self.inner.read().await.programs.get(name) {
            return Ok(Some(hash.clone()));
        }
        match &self.storage {
            Storage::InMemory => Ok(None),
            Storage::Postgres(database) => database.get_program(name).await,
        }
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
        id: &str,
        bytes: &[u8],
    ) -> anyhow::Result<()> {
        let exists = self.blob_exists(id).await?;
        // Serialize uploads so concurrent requests cannot exceed the cache cap
        let mut inner = self.inner.write().await;
        if inner.blobs.contains_key(id) {
            return Ok(());
        }
        let used: usize = inner.blobs.values().map(|blob| blob.len()).sum();
        anyhow::ensure!(
            used + bytes.len() <= 512 * 1024 * 1024,
            "blob storage full"
        );
        if !exists {
            match &self.storage {
                Storage::InMemory => {}
                Storage::Postgres(database) => {
                    database.store_blob(id, bytes).await?;
                }
            }
        }
        inner.blobs.insert(id.to_owned(), Arc::from(bytes));
        Ok(())
    }

    pub(crate) async fn blob_exists(&self, id: &str) -> anyhow::Result<bool> {
        if self.inner.read().await.blobs.contains_key(id) {
            return Ok(true);
        }
        match &self.storage {
            Storage::InMemory => Ok(false),
            Storage::Postgres(database) => database.blob_exists(id).await,
        }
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

/// Broker-clock attempt intervals; provider phases remain elapsed durations.
#[derive(Clone, serde::Serialize)]
pub(crate) struct AttemptTiming {
    pub work_id: Uuid,
    pub job_id: Uuid,
    pub worker_id: Uuid,
    pub attempt: u32,
    pub assigned_at: f64,
    pub finished_at: Option<f64>,
    pub status: String,
    pub computation_seconds: Option<f64>,
    pub phase_timings: Option<protocol::PhaseTimings>,
}

pub(crate) fn timestamp() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

#[derive(Default)]
pub(crate) struct BrokerState {
    pub blobs: HashMap<String, Arc<[u8]>>,
    pub output_blobs: std::collections::HashSet<(Uuid, Uuid, String)>,
    pub modules: HashMap<String, Arc<[u8]>>,
    pub programs: HashMap<String, String>,
    pub jobs: HashMap<Uuid, JobStatus>,
    pub job_timings: HashMap<Uuid, JobTiming>,
    pub attempts: HashMap<Uuid, Vec<AttemptTiming>>,
    pub scheduler: Scheduler,
    pub providers: HashMap<Uuid, WorkerInfo>,
    pub pending_work: HashSet<Uuid>,
    pub reaping_jobs: HashSet<Uuid>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn blob_exists_handles_string_ids_and_concurrent_duplicate_uploads() {
        let state = AppState::default();
        assert!(!state.blob_exists("blob-hash").await.unwrap());
        let (first, second) =
            tokio::time::timeout(std::time::Duration::from_secs(1), async {
                tokio::join!(
                    state.store_blob("blob-hash", b"input"),
                    state.store_blob("blob-hash", b"input"),
                )
            })
            .await
            .expect("duplicate uploads must not deadlock");
        first.unwrap();
        second.unwrap();
        assert!(state.blob_exists("blob-hash").await.unwrap());
        let blob = state.get_blob("blob-hash").await.unwrap().unwrap();
        assert_eq!(&*blob, b"input");
        assert!(!state.blob_exists("missing").await.unwrap());
    }

    #[tokio::test]
    async fn module_exists_handles_missing_and_stored_modules() {
        let state = AppState::default();
        assert!(!state.module_exists("module-hash").await.unwrap());
        state.store_module("module-hash", b"module").await.unwrap();
        state.store_module("module-hash", b"module").await.unwrap();
        assert!(state.module_exists("module-hash").await.unwrap());
        let module = state.get_module("module-hash").await.unwrap().unwrap();
        assert_eq!(&*module, b"module");
    }
}

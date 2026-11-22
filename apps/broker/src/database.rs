use anyhow::{Context, anyhow};
use protocol::{Job, JobResult, JobStatus, WorkUnit};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::{collections::HashMap, sync::Arc};
use uuid::Uuid;

#[derive(Clone)]
pub struct Database {
    pool: PgPool,
}

pub struct LoadedState {
    pub jobs: HashMap<Uuid, JobStatus>,
    pub queued_work: Vec<WorkUnit>,
    pub modules: HashMap<String, Arc<[u8]>>,
    pub programs: HashMap<String, String>,
}

impl Database {
    pub async fn connect(url: &str) -> anyhow::Result<Self> {
        let pool = PgPoolOptions::new()
            .max_connections(10)
            .connect(url)
            .await
            .context("failed to connect to PostgreSQL")?;
        Ok(Self { pool })
    }

    // Load the persisted state from the database, including jobs, queued work, and modules.
    pub async fn load_state(&self) -> anyhow::Result<LoadedState> {
        //TODO: needs to be updated when jobs can have multiple tasks
        let mut transaction = self.pool.begin().await?;
        let interrupted_jobs = sqlx::query_scalar::<_, Uuid>(
            "UPDATE tasks
             SET status = 'queued', work_id = NULL, assigned_worker = NULL,
                 lease_expires_at = NULL
             WHERE status = 'running'
             RETURNING job_id",
        )
        .fetch_all(&mut *transaction)
        .await?;

        for job_id in interrupted_jobs {
            sqlx::query(
                "UPDATE jobs SET status = $2, updated_at = NOW() WHERE id = $1",
            )
            .bind(job_id)
            .bind(serde_json::to_value(JobStatus::Queued)?)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;

        // Load every job's persisted status into memory.
        // "status" is stored as JSON, so each value must be deserialized into a JobStatus. The load is all-or-nothing: collecting into a `Result` aborts on the first row that fails to deserialize.
        let jobs = sqlx::query_as::<_, (Uuid, serde_json::Value)>(
            "SELECT id, status FROM jobs",
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|(id, status)| {
            serde_json::from_value(status)
                .map(|status| (id, status))
                .with_context(|| {
                    format!("invalid persisted job status for job {id}")
                })
        })
        .collect::<anyhow::Result<HashMap<_, _>>>()?;

        // Load every queued work unit into memory.
        //The payload is stored as JSON, so each value must be deserialized into a WorkUnit.
        let db_rows = sqlx::query_as::<_, (serde_json::Value, i32)>(
            "SELECT payload, attempts FROM tasks WHERE status = 'queued'
             ORDER BY created_at",
        )
        .fetch_all(&self.pool)
        .await?;
        let queued_work = db_rows
            .into_iter()
            .map(|(payload, attempts)| {
                let mut work: WorkUnit = serde_json::from_value(payload)
                    .context("invalid persisted task payload")?;
                work.attempts = u32::try_from(attempts)
                    .context("persisted task attempt count is negative")?;
                work.assigned_worker = None;
                work.lease_expires_at = None;
                Ok(work)
            })
            .collect::<anyhow::Result<Vec<_>>>()?;

        // Load all WASM modules keyed by hash.
        //Stored as `Arc<[u8]>` so the bytes can be shared cheaply between workers without copying.
        let modules = sqlx::query_as::<_, (String, Vec<u8>)>(
            "SELECT hash, content FROM wasm_modules",
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|(hash, bytes)| (hash, Arc::from(bytes)))
        .collect();

        let programs = sqlx::query_as::<_, (String, String)>(
            "SELECT name, module_hash FROM programs",
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .collect();

        Ok(LoadedState {
            jobs,
            queued_work,
            modules,
            programs,
        })
    }

    // Persist a new job and its associated work unit in the database.
    //The job is inserted with a status of "queued", and the work unit is inserted with a status of "queued" and an initial attempt count of 0.
    pub async fn create_job(
        &self,
        job: &Job,
        work: &WorkUnit,
    ) -> anyhow::Result<()> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO jobs (id, payload, status)
             VALUES ($1, $2, $3)",
        )
        .bind(job.id)
        .bind(serde_json::to_value(job)?)
        .bind(serde_json::to_value(JobStatus::Queued)?)
        .execute(&mut *transaction)
        .await?;
        // needs to be updated when jobs can have multiple tasks
        sqlx::query(
            "INSERT INTO tasks (id, job_id, payload, status, attempts)
             VALUES ($1, $2, $3, 'queued', $4)",
        )
        .bind(work.id)
        .bind(job.id)
        .bind(serde_json::to_value(work)?)
        .bind(i32::try_from(work.attempts)?)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    // Assign a work unit to a worker and update the task and job status in the database.
    pub async fn assign_work(&self, work: &WorkUnit) -> anyhow::Result<()> {
        let mut transaction = self.pool.begin().await?;
        let updated = sqlx::query(
            "UPDATE tasks SET status = 'running', work_id = $2,
                 assigned_worker = $3, lease_expires_at = $4, attempts = $5
             WHERE job_id = $1", // TODO: needs to be changed when jobs can have multiple tasks
        )
        .bind(work.job_id)
        .bind(work.id)
        .bind(work.assigned_worker)
        .bind(work.lease_expires_at.map(i64::try_from).transpose()?)
        .bind(i32::try_from(work.attempts)?)
        .execute(&mut *transaction)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(anyhow!(
                "persisted task for job {} was not found",
                work.job_id
            ));
        }
        update_job_status(&mut transaction, work.job_id, &JobStatus::Running)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    // Save the result of a completed work unit and update the task and job status in the database.
    pub async fn save_result(
        &self,
        work: &WorkUnit,
        worker_id: Uuid,
        result: &JobResult,
        status: &JobStatus,
        task_status: &str,
    ) -> anyhow::Result<()> {
        let mut transaction = self.pool.begin().await?;
        let task_id = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM tasks WHERE job_id = $1 FOR UPDATE", // TODO: needs to be changed when jobs can have multiple tasks
        )
        .bind(work.job_id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or_else(|| {
            anyhow!("persisted task for job {} was not found", work.job_id)
        })?;

        sqlx::query(
            "INSERT INTO results (job_id, task_id, work_id, worker_id, success, payload)
             VALUES ($1, $2, $3, $4, $5, $6)", // TODO: needs to be changed when jobs can have multiple tasks
        )
        .bind(work.job_id)
        .bind(task_id)
        .bind(work.id)
        .bind(worker_id)
        .bind(result.outcome.successful())
        .bind(serde_json::to_value(result)?)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "UPDATE tasks SET status = $2, work_id = NULL, assigned_worker = NULL,
                 lease_expires_at = NULL, attempts = $3
             WHERE id = $1", // TODO: needs to be changed when jobs can have multiple tasks
        )
        .bind(task_id)
        .bind(task_status)
        .bind(i32::try_from(work.attempts)?)
        .execute(&mut *transaction)
        .await?;
        update_job_status(&mut transaction, work.job_id, status).await?;
        transaction.commit().await?;
        Ok(())
    }

    // Save a reaped work unit (a work unit that was not completed before its lease expired) and update the task and job status in the database.
    pub async fn save_reaped_work(
        &self,
        work: &WorkUnit,
        status: &JobStatus,
        task_status: &str,
    ) -> anyhow::Result<()> {
        let mut transaction = self.pool.begin().await?;
        let updated = sqlx::query(
            "UPDATE tasks SET status = $2, work_id = NULL, assigned_worker = NULL,
                 lease_expires_at = NULL, attempts = $3
             WHERE job_id = $1", // TODO: needs to be changed when jobs can have multiple tasks
        )
        .bind(work.job_id)
        .bind(task_status)
        .bind(i32::try_from(work.attempts)?)
        .execute(&mut *transaction)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(anyhow!(
                "persisted task for job {} was not found",
                work.job_id
            ));
        }
        update_job_status(&mut transaction, work.job_id, status).await?;
        transaction.commit().await?;
        Ok(())
    }

    // Store a WASM module in the database, keyed by its hash. If a module with the same hash already exists, do nothing.
    pub async fn store_module(
        &self,
        hash: &str,
        bytes: &[u8],
    ) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO wasm_modules (hash, content) VALUES ($1, $2)
             ON CONFLICT (hash) DO NOTHING",
        )
        .bind(hash)
        .bind(bytes)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // Retrieve a WASM module from the database by its hash. Returns `None` if no module with the given hash exists.
    pub async fn get_module(
        &self,
        hash: &str,
    ) -> anyhow::Result<Option<Arc<[u8]>>> {
        let bytes = sqlx::query_scalar::<_, Vec<u8>>(
            "SELECT content FROM wasm_modules WHERE hash = $1",
        )
        .bind(hash)
        .fetch_optional(&self.pool)
        .await?;
        Ok(bytes.map(Arc::from))
    }

    pub async fn module_exists(&self, hash: &str) -> anyhow::Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM wasm_modules WHERE hash = $1)",
        )
        .bind(hash)
        .fetch_one(&self.pool)
        .await
        .context("failed to check whether WASM module exists")
    }

    pub async fn store_program(
        &self,
        name: &str,
        hash: &str,
    ) -> anyhow::Result<bool> {
        let inserted = sqlx::query(
            "INSERT INTO programs (name, module_hash) VALUES ($1, $2)
             ON CONFLICT (name) DO NOTHING",
        )
        .bind(name)
        .bind(hash)
        .execute(&self.pool)
        .await?;
        Ok(inserted.rows_affected() == 1)
    }

    pub async fn get_program(
        &self,
        name: &str,
    ) -> anyhow::Result<Option<String>> {
        Ok(sqlx::query_scalar(
            "SELECT module_hash FROM programs WHERE name = $1",
        )
        .bind(name)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn store_blob(
        &self,
        id: &str,
        bytes: &[u8],
    ) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO blobs (id, content) VALUES ($1, $2)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(id)
        .bind(bytes)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_blob(
        &self,
        id: &str,
    ) -> anyhow::Result<Option<Arc<[u8]>>> {
        let bytes = sqlx::query_scalar::<_, Vec<u8>>(
            "SELECT content FROM blobs WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(bytes.map(Arc::from))
    }

    pub async fn blob_exists(&self, id: &str) -> anyhow::Result<bool> {
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM blobs WHERE id = $1)")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .context("failed to check whether blob exists")
    }
}

// Update the status of a job in the database. If the job does not exist, return an error.
async fn update_job_status(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    job_id: Uuid,
    status: &JobStatus,
) -> anyhow::Result<()> {
    // TODO: needs to be changed when jobs can have multiple tasks
    let updated = sqlx::query(
        "UPDATE jobs SET status = $2, updated_at = NOW() WHERE id = $1",
    )
    .bind(job_id)
    .bind(serde_json::to_value(status)?)
    .execute(&mut **transaction)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(anyhow!("persisted job {job_id} was not found"));
    }
    Ok(())
}

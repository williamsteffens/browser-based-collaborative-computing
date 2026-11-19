CREATE TABLE jobs (
    id UUID PRIMARY KEY,
    payload JSONB NOT NULL,
    status JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE tasks (
    id UUID PRIMARY KEY,
    job_id UUID NOT NULL UNIQUE REFERENCES jobs (id) ON DELETE CASCADE, -- "UNIQUE" needs to change when jobs can have multiple tasks
    payload JSONB NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'completed', 'failed')),
    work_id UUID UNIQUE,
    assigned_worker UUID,
    lease_expires_at BIGINT,
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- helper to find queued tasks sorted by creation time
CREATE INDEX tasks_queued_created_at_idx
    ON tasks (created_at)
    WHERE status = 'queued';

CREATE TABLE results (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    job_id UUID NOT NULL REFERENCES jobs (id) ON DELETE CASCADE,
    task_id UUID NOT NULL REFERENCES tasks (id) ON DELETE CASCADE,
    work_id UUID NOT NULL UNIQUE, -- to keep track on retried tasks
    worker_id UUID NOT NULL,
    success BOOLEAN NOT NULL,
    payload JSONB NOT NULL,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- helper for lookups of a job's results ordered by recorded_at
CREATE INDEX results_job_recorded_at_idx
    ON results (job_id, recorded_at);

CREATE TABLE modules (
    hash TEXT PRIMARY KEY,
    content BYTEA NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

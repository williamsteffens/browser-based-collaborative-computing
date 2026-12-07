# BBCC Broker

## Overview

The Broker is the central coordination component of the distributed computing framework. It manages communication between clients and providers, facilitating the distribution and execution of computational tasks across the system.

## Responsibilities

- Receive and manage computational tasks submitted by clients.
- Coordinate task distribution to available providers.
- Track task execution status and results.
- Facilitate communication between clients and providers.
- Handle provider availability and task scheduling.

## Communication

The Broker acts as the intermediary between the Client and Provider components.

- **Client → Broker:** Task submission and status requests.
- **Broker → Provider:** Task assignment and execution requests.
- **Provider → Broker:** Execution status updates and results.

## Running the Broker

Start the broker on the default address, `http://127.0.0.1:42069`:

```bash
cargo run -p broker -- start
```

HEFT is the default scheduler. Select an algorithm when starting the broker:

```bash
cargo run -p broker -- start --scheduler fifo
cargo run -p broker -- debug --scheduler heft
```

Both algorithms are included in the same binary and share the same job and
workflow API. The selected algorithm applies for the broker's lifetime.

| Subcommand | Description                                        |
| ---------- | -------------------------------------------------- |
| `start`    | Start the HTTP server.                             |
| `debug`    | Start the HTTP server with detailed activity logs. |

Both subcommands accept these optional flags:

| Flag                      | Default        | Description            |
| ------------------------- | -------------- | ---------------------- |
| `--host <IP>`             | `127.0.0.1`    | IP address to bind to. |
| `--port <PORT>`           | `42069`        | Port to listen on.     |
| `--transport <TRANSPORT>` | `http-polling` | Transport to use.      |
| `--scheduler <SCHEDULER>` | `heft`         | `heft` or `fifo`.       |

## PostgreSQL persistence

Set `DATABASE_URL` to enable PostgreSQL storage. Without it, the broker keeps using in-memory state for local development and tests.
The broker expects the Flyway schema to be applied before startup; it does not run schema migrations itself.

The default Docker Compose stack starts PostgreSQL, applies migrations from `apps/broker/db/migration` with Flyway, and then starts the broker:

```bash
docker compose up --build
```

Compose persists database files in the `postgres-data` volume.
Its development defaults are database/user/password `bbcc`; override `BROKER_DB_NAME`, `BROKER_DB_USER`, and `BROKER_DB_PASSWORD` together when changing them.
These defaults are for development only.
If running the broker outside Compose, apply migrations with Flyway and set a PostgreSQL connection URL.

HEFT is the Compose default. To run the stack with FIFO:

```bash
BROKER_SCHEDULER=fifo docker compose up --build
```

Set `BROKER_SCHEDULER=heft` or leave it unset for HEFT. Only `heft` and `fifo`
are accepted.

Jobs, queued/running tasks, execution results, and WASM modules are stored in PostgreSQL.
Queued work survives restarts; assignments interrupted by a broker restart are requeued and may execute again.
Provider registrations and heartbeats remain in memory.
The scheduler is currently process-local, so run one broker instance per database.

For example, enable detailed logs and use a custom port:

```bash
cargo run -p broker -- debug --port 8080
```

Show all commands or the options for a specific subcommand:

```bash
cargo run -p broker -- --help
cargo run -p broker -- start --help
```

## API Endpoints Exposed by the Broker

| Method | Endpoint                    | Description                                                                                                                                      |
| ------ | --------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------ |
| GET    | `/`                         | Serves the browser provider website.                                                                                                             |
| GET    | `/client/`                  | Serves the client website for submitting and monitoring jobs.                                                                                    |
| GET    | `/health`                   | Returns `ok` to indicate the broker is reachable.                                                                                                |
| GET    | `/status`                   | Returns counts of jobs, registered workers, and queued work units.                                                                               |
| GET    | `/status/jobs`              | Lists job IDs and their current statuses, including completed or failed results.                                                                 |
| GET    | `/providers/status`         | Lists registered providers, synthetic processing power, capabilities, status, and last heartbeat.                                                |
| POST   | `/jobs`                     | Accepts JSON jobs or multipart WASM upload-and-call requests; targets the online compatible provider with the lowest projected load per processing power. |
| GET    | `/jobs/status`              | Lists job IDs and their current statuses, including completed or failed results.                                                                 |
| GET    | `/jobs/{id}`                | Returns a job's status and its result when available; returns HTTP 404 for an unknown job.                                                       |
| POST   | `/modules`                  | Uploads raw WASM bytes and returns their SHA-256 hash and size.                                                                                  |
| GET    | `/modules/{hash}`           | Downloads a stored module as `application/wasm`; returns HTTP 404 for an unknown hash.                                                           |
| POST   | `/blobs`                    | Uploads raw data bytes and returns their generated ID and size.                                                                                  |
| GET    | `/blobs/{id}`               | Downloads a stored blob as `application/octet-stream`; returns HTTP 404 for an unknown ID.                                                       |
| POST   | `/providers/register`       | Registers a provider using its ID, hostname, and capabilities.                                                                                   |
| POST   | `/providers/{id}/heartbeat` | Marks the provider online, updates its heartbeat, and renews its active work lease; returns HTTP 404 for an unknown provider.                    |
| GET    | `/providers/{id}/work`      | Assigns compatible queued work or a ready HEFT workflow task planned for the provider, or returns `null`.                                       |
| POST   | `/results`                  | Accepts a result containing `worker_id`, `work_id`, `job_id`, `success`, and `result`; returns HTTP 409 for an expired or mismatched assignment. |
| POST   | `/workflows`                | Submits a DAG of jobs; the broker estimates execution costs from provider processing power and task parameters, then returns the HEFT plan.       |
| GET    | `/ws`                       | Placeholder endpoint; WebSocket communication is not implemented.                                                                                |

## Test dependent workflow results

With the broker and a native provider running, execute the client integration
script to verify that a task can consume a value from a dependency's result:

```bash
bash apps/client/test_workflow_dependencies.sh
```

The script submits a `vector_add` task followed by a `vector_scale` task, maps
the add result's `/values` into the scale task's `/values` parameter, and checks
both final results. It requires `curl` and `jq`; optionally pass a broker URL
and timeout in seconds:

```bash
bash apps/client/test_workflow_dependencies.sh http://127.0.0.1:42069 180
```

## Serving the browser provider

Build the browser app, then start the broker from the repository root:

```bash
cd apps/provider/web
npm ci
npm run build
cd ../../..
cargo run -p broker start --port 42069
```

Open <http://localhost:42069/> and click Start. The broker serves the built website
and its worker assets alongside the API. The browser uses the same origin for API
requests, so it follows the broker's hostname and port automatically.

The default asset directory is `apps/provider/web/dist`. Set `BROKER_WEB_ROOT` to
another directory when deploying the broker with a separately built website.
Rebuild the browser app after frontend changes. Missing files return HTTP 404;
API routes keep their existing behavior. The API can still run without a frontend build.

For frontend development, `npm run dev` serves Vite on port 5173 and proxies API
requests to the broker at `http://localhost:42069`.

## Client website and worker recovery

The client website is served at `/client/`; its source is in `apps/client/web`.
Use `BROKER_CLIENT_ROOT` to change the directory. It submits built-in jobs and WASM
calls and polls job and worker status. `GET /status/workers` lists registered
workers, including their online/offline status.

The broker reaps expired work leases and checks provider liveness every second.
After 20 seconds without a heartbeat a provider becomes offline. Work has a
30-second lease, renewed by provider heartbeats. The native provider sends a
heartbeat every 10 seconds while executing work; providers that stop renewing
their lease have their work retried. Explicit execution failures are retried too.
After three attempts, the job is marked failed. Providers become online again
when they heartbeat and re-register if the broker has restarted.

`POST /results` now requires `worker_id` and `work_id` alongside the existing
`job_id`, `success`, and `result` fields. `work_id` is the assigned work unit's
`id`, which changes on every assignment. Results from an expired assignment
receive HTTP 409 and cannot overwrite a newer result. Providers retry network
failures during polling and result submission. Recovery provides at-least-once
execution; modules should tolerate being run again.
Without `DATABASE_URL`, broker state remains in memory.

## Upload and call a WASM module in one request

`POST /jobs` accepts either JSON (`application/json`) or a multipart form
(`multipart/form-data`). JSON submissions keep their existing format. Multipart
submissions require `wasm` (binary bytes) and `rpc` (JSON with a nonempty function
name and numeric arguments). An optional `parameters` field contains JSON and
defaults to `{}`. Unknown or duplicate fields, invalid JSON, and invalid WASM
headers return HTTP 400. The default body limit is 2 MiB, including form overhead;
oversized requests return HTTP 413. Invalid forms do not store modules or create jobs.

```bash
curl --fail-with-body http://localhost:42069/jobs \
  -F 'wasm=@apps/client/examples/wasm-add/add.wasm;type=application/wasm' \
  -F 'rpc={"function":"add","arguments":[10,23]}'
```

The broker calculates the module hash and returns the job, including `id` and
`module_hash`. Retrieve the result with `GET /jobs/{id}`. A browser provider must
be running to execute the call. The client website uses this combined request
for WASM submissions. Separate `/modules` uploads remain available for reuse.
This endpoint uses the existing numeric RPC ABI; string/JSON memory arguments
and an `input` form field are not supported.

## Upload and download data blobs

`POST /blobs` stores the raw request body in memory (for now) and returns its generated
`id` and `size`. Blobs are limited to 16 MiB.

```bash
curl --fail-with-body http://localhost:42069/blobs \
  --data-binary @example-jobs/ray-tracing/scene.bin
```

Download the original bytes with `GET /blobs/{id}`:

```bash
curl --fail -o scene.bin http://localhost:42069/blobs/<id>
```

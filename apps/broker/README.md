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

## API

| Method | Endpoint | Purpose |
| --- | --- | --- |
| GET | `/health` | Broker health. |
| GET | `/transports` | Supported provider transports. |
| GET | `/provider/` | Built browser provider. |
| POST | `/programs/{name}` | Upload WASM under a unique name; return its location. |
| GET | `/programs/{name}` | Run with optional `Args` and `Stdin` headers; return stdout. |
| POST | `/jobs` | Submit `module_hash`, optional `args`, `stdin`, and `limits`. |
| GET | `/jobs/status` | All job statuses. |
| GET | `/jobs/{id}` | Job status and typed outcome. |
| POST | `/modules` | Store core WASM or component bytes; return hash and size. |
| GET | `/modules/{hash}` | Download a stored module. |
| POST | `/blobs` | Store up to 64 MiB; return `BlobRef { blob_id, size }`. |
| GET | `/blobs/{id}` | Download raw blob bytes. |
| POST | `/providers/register` | Register identity and capabilities. |
| POST | `/providers/{id}/heartbeat` | Renew active work leases. |
| GET | `/providers/{id}/work` | Claim compatible work. |
| POST | `/providers/{worker}/work/{work}/outputs/{stream}` | Upload assignment-owned stdout or stderr. |
| POST | `/results` | Submit an assignment result. |
| GET | `/ws` | WebSocket provider connection when enabled. |

Use `--transport websocket` to enable WebSockets alongside HTTP polling.
Modules and blobs transfer over HTTP for both transports.

Named programs reference module hashes. Uploading an occupied name selects
`name-1`, `name-2`, and so on without overwriting an existing program. Uploads
return HTTP 201 with `name`, `module_hash`, `location`, and a `Location` header.
Apply migration V5 before starting a PostgreSQL-backed broker to persist names.

Program GET requests create jobs with default limits. `Args` accepts one
literal argument or a JSON array of strings. `Stdin` supplies single-line text,
stored as a blob internally without appending a newline; omitting it gives an
empty input stream. Each header may appear once. Use `/jobs` for binary,
multiline, or large input blobs. The broker waits up to
30 seconds, returning raw stdout with HTTP 200 for exit code zero or HTTP 422
for a nonzero exit. `Exit-Code` and `Stderr-Location` describe the exit and stderr.
Other execution failures return HTTP 422 with a JSON result. Pending jobs return
HTTP 202 with the submitted job. Execution responses include `Job-Id`, a job
`Location`, and `Cache-Control: no-store`; poll that location instead of
repeating the program GET. HEAD requests do not execute programs.

Jobs execute uploaded WASI programs:

```json
{
    "module_hash": "HASH",
    "args": [],
    "stdin": {"blob_id": "INPUT_ID", "size": 6}
}
```

The broker selects Preview 1 for core modules and Preview 2 for components
from the uploaded binary format. Runtime validation still checks the command's
imports and entry point. Clients omit `kind` and `wasi_version`; built-in
workloads are development-only and cannot be submitted. `args`, `stdin`, and
`limits` are optional. Provider assignments retain the resolved execution kind
and WASI version for capability matching.

Results include `worker_id`, `work_id`, `job_id`, a typed `outcome`, and optional
`computation_seconds` and `phase_timings`. Phase timings contain provider
startup, download, setup, and output-upload durations in seconds. All values
must be finite and nonnegative. Older results may omit these timings.
Legacy job and result fields are not the merged API.

Successful values and exit code 0 complete a job. Nonzero exits, traps,
timeouts, resource limits and nonretryable host errors fail it permanently.
Only host errors marked `retryable: true` and expired assignments are retried,
up to three attempts. Every assignment gets a new work ID; expired or mismatched
results return HTTP 409. Heartbeats renew leases while providers execute.

`computation_seconds` measures the guest entry point, excluding compilation,
initialization and transfers. `GET /jobs/{id}` includes
`x-scheduling-latency-seconds` after the first assignment; retries preserve it.
Scheduling timing is process-local and is not restored after broker restarts.

## Persistent blob upload and download

```bash
curl --fail-with-body http://localhost:42069/blobs --data-binary @input.bin
curl --fail -o output.bin http://localhost:42069/blobs/BLOB_ID
```

Uploads return `blob_id` (SHA-256) and `size` in bytes. Repeated uploads of the
same content reuse the ID. With `DATABASE_URL`, bytes are stored in PostgreSQL;
otherwise they remain in memory. The in-process blob cache is capped at 512 MiB.
Apply all migrations, including V4 which converts blob IDs to text.

Command outputs must use the assignment-scoped upload endpoint. The broker
checks the worker, live lease, stream limit and output ownership before accepting
an `exited` result. Arbitrary uploaded blobs cannot be substituted for outputs.

## Browser provider

```bash
cd apps/provider/web
npm ci
npm test
npm run build
cd ../../..
cargo run -p broker -- start
```

Open <http://localhost:42069/provider/>. Set `BROKER_PROVIDER_ROOT` to override
the built asset directory. Vite development proxies API requests to port 42069.
Browser identity survives reload; duplicated tabs check for identity collisions.

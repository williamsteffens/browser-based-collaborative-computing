# BBCC Client

Submit uploaded WASI programs through the broker HTTP API. The broker infers
Preview 1 execution from core modules and Preview 2 execution from components.
The runtime validates imports and the command entry point during execution.
Clients do not specify an execution kind or WASI version.

## Named programs

Upload a WASI program under a name, then execute it with arguments:

```bash
curl --fail-with-body --data-binary \
    @example-jobs/primes/c++/primes.wasm \
    http://localhost:42069/programs/primes

curl --fail-with-body http://localhost:42069/programs/primes \
    -H 'Args: 1000000'
```

The upload returns HTTP 201 with a `Location` header and a JSON response:

```json
{
    "message": "program created",
    "name": "primes",
    "module_hash": "MODULE_HASH",
    "location": "/programs/primes"
}
```

If the name is taken, the broker tries `primes-1`, `primes-2`, and so on.
Use the returned location to run the uploaded program. Names reference existing
module storage; identical modules retain the same content hash. Names may
contain ASCII letters, digits, dots, underscores, and hyphens, must start with
a letter or digit, and may be up to 100 characters before adding a suffix.
Names persist with PostgreSQL; in-memory names disappear on broker restart.

A plain `Args` header supplies one argument, including any spaces. For multiple
arguments, use a JSON array. Omit the header to run without arguments:

```bash
curl http://localhost:42069/programs/hello -H 'Args: will'
curl http://localhost:42069/programs/hello -H 'Args: ["will", "smith jones"]'
```

Use `Stdin` to supply a small, single-line text input. It can be combined with
`Args`; the broker passes the text exactly as provided, without adding a newline:

```bash
curl --fail-with-body http://localhost:42069/programs/mandel \
    -H 'Stdin: 800 800 1000' -o output.pgm
```

Each GET creates a new job and waits up to 30 seconds for completion. HTTP 200
returns raw stdout; a nonzero exit returns HTTP 422 with stdout. `Exit-Code`
reports the program exit code, and `Stderr-Location` points to stderr. Runtime
failures return HTTP 422 with a JSON job result. Execution responses include
`Job-Id` and a `Location` header pointing to `/jobs/JOB_ID`.

If the wait expires, HTTP 202 returns the submitted job as JSON. Poll its job
location to continue tracking it; repeating the program GET starts another job.
A connected compatible provider is required for execution. Stdin is empty when
the `Stdin` header is omitted. This shortcut uses default execution limits;
use `/jobs` below for binary or multiline input, large inputs, or custom limits.

## Submit with curl

Build the [add example](../../example-jobs/add/rust/README.md), then run from
the repository root with a native or browser provider connected:

```bash
curl --fail-with-body http://localhost:42069/modules \
    -H 'Content-Type: application/octet-stream' \
    --data-binary \
    @example-jobs/add/rust/target/wasm32-wasip2/release/add.wasm

printf '10 23\n' | curl --fail-with-body http://localhost:42069/blobs \
    -H 'Content-Type: application/octet-stream' --data-binary @-

curl --fail-with-body http://localhost:42069/jobs \
    -H 'Content-Type: application/json' \
    -d '{"module_hash":"a34cc78ca4b7be2f1f5cf0f1dc928aa234293a3f91ebf5951d02ba2d1f0a66d3","args":[],
         "stdin":{"blob_id":"2602f376088ccadc68402f0498918dc142655bd4d957d3ae808e8eea6c0a9ff8","size":6}}'
```

Replace `MODULE_HASH` with the upload response's `hash` and `INPUT_ID` with
its `blob_id`. Omit `stdin` for an empty input stream and `args` for no arguments.
Optional `limits` configure execution timeout, memory, and output sizes.
Built-in development workloads are not accepted by the submission API.

Poll the returned job ID, then download stdout using the completed outcome:

```bash
curl --fail-with-body http://localhost:42069/jobs/JOB_ID
curl --fail-with-body http://localhost:42069/blobs/STDOUT_BLOB_ID
```

Completed commands return an `exited` outcome with `exit_code`, `stdout`, and
`stderr` blob references. The expected stdout is `33` followed by a newline.

## Submission script

The script uploads the module and stdin, submits the job, polls its status,
and downloads stdout and stderr:

```bash
printf '10 23\n' > /tmp/add-input.txt
python scripts/submit_wasi.py \
    --module example-jobs/add/rust/target/wasm32-wasip2/release/add.wasm \
    --input /tmp/add-input.txt
```

Use `--output FILE` to save stdout and `-- ARGUMENTS` to pass arguments.
See the [broker API](../broker/README.md) for limits and
[provider instructions](../provider/README.md) for execution setup.
<!-- 

For a Rust job that compiles to WebAssembly, see the
[WASM add example](example-jobs/wasm-add/README.md).

A browser client is served by the broker at `/client/`.
Start the broker, then open <http://localhost:42069/client/> to submit built-in
workloads, upload WASM modules and call their exports, and monitor jobs and workers.
The client uses the broker API on the same origin and needs no frontend build.
Set `BROKER_CLIENT_ROOT` to override the default `apps/client/web` directory.
The provider website remains at `/`.

Workers that stop sending heartbeats are marked offline after 20 seconds. Their
unfinished jobs return to the queue. Each job allows three assignments before
failing due to repeated disconnects or lease expiry. Execution can happen more
than once during recovery; only the current assignment's result is accepted.

Currently the curl is used to communicate with the Broker.
Example:

    curl -X POST http://localhost:42069/jobs \
        -H 'Content-Type: application/json' \
        -d '{
            "workload": "vector_add",
            "parameters": {
                "a": [1,2,3,4],
                "b": [1,2,3,4]
            }
        }'

<br>

    curl -X POST http://localhost:42069/jobs \
        -H 'Content-Type: application/json' \
        -d '{
            "workload": "vector_scale",
            "parameters": {
                "values": [1,2,3,4],
                "scalar": 10
            }
        }'

<br>

    curl http://localhost:42069/jobs/<id>





<br>

    curl --fail-with-body http://localhost:42069/jobs \
        -F 'wasm=@apps/client/examples/wasm-add/add.wasm;type=application/wasm' \
        -F 'rpc={"function":"add","arguments":[10,23]}'

This multipart request uploads the WASM module and submits its RPC call in one
step. The broker calculates the module hash and returns the job with a generated
`id`. Poll `/jobs/<id>` for the result. Leave a browser provider running at `/`.
The optional `parameters` form field contains JSON and defaults to `{}`.
The RPC ABI supports numeric arguments; arbitrary JSON or text in an `input`
field is not supported. The default request-body limit is 2 MiB, including form
overhead. JSON submissions and separate `/modules` uploads remain available.


On linux it is recommended although not necessary to use `jq` for pretty print, e.g. ``curl -s http://localhost:42069/jobs/status | jq .``


<!-- 
# BBCC Client

## Overview

The BBCC Client is the entry point for users and applications interacting with the distributed computing framework. It allows users to define computational jobs, submit them to the Broker, monitor their execution, and retrieve results.

The Client is intended to be accessible through two interfaces:

- **CLI:** A command-line interface for submitting jobs, managing projects, and integrating BBCC into scripts and automated workflows.
- **Web Client:** A browser-based interface for managing projects, submitting jobs, monitoring execution, and inspecting results.

Both interfaces interact with the Broker through a common API.

## Core Concepts

### Projects

A project groups related computational jobs under a common context. It provides an organizational boundary for managing jobs, configuration, and execution history.

### Jobs

A job represents a computational task submitted by a user. It contains the executable workload, such as a WebAssembly module, along with the input data and execution parameters.

Jobs are submitted to the Broker as a single logical unit.

### Workunits

A workunit represents an individual unit of execution derived from a job. When processing a job, the Broker determines how it should be distributed and creates workunits for execution by available Providers.

A job may produce one or more workunits, depending on the workload and its execution model. The Broker coordinates their scheduling and tracks their completion.

## Job Lifecycle

The general job flow is:

1. **Define:** The user creates a job within a project, specifying the executable and input data.
2. **Submit:** The Client sends the job to the Broker through the API.
3. **Validate:** The Broker validates the submission and acknowledges the job.
4. **Distribute:** The Broker decomposes the job into workunits and schedules them for available Providers.
5. **Execute:** Providers execute their assigned workunits and return the results.
6. **Aggregate:** The Broker collects and, where necessary, aggregates the workunit results into the job result.
7. **Retrieve:** The Client queries the job status and retrieves the completed results.

The exact decomposition and aggregation behavior depends on the workload's execution model.

## Responsibilities

- Define and submit computational jobs.
- Organize jobs within projects.
- Upload executable artifacts and provide input data.
- Authenticate with the Broker.
- Track job and workunit execution status where exposed by the API.
- Retrieve execution results.
- Handle communication errors, rejected submissions, and failed jobs.

## Interfaces

### CLI

The CLI provides a programmatic interface for managing projects and jobs. It is intended for developers, automation, and scripting.

Example commands:

```bash
# Authenticate
bbcc login

# Create a project
bbcc project create my-project

# Submit a job
bbcc job submit \
  --project my-project \
  --module ./workload.wasm \
  --input ./input.json

# Inspect job status
bbcc job status <job-id>

# Retrieve results
bbcc job results <job-id>
```

These commands illustrate the intended interface and are not yet implemented.

### Web Client

The Web Client provides a dashboard for interactive job management.

Planned capabilities include:

- User authentication.
- Project creation and management.
- Job submission and artifact uploads.
- Job listings and execution status.
- Workunit-level execution details, where available.
- Result inspection and downloads.
- Execution history and error reporting.

## Communication

The Client communicates primarily with the Broker through an HTTP API.

- **Client → Broker:** Authentication, project and job operations, workload uploads, and status queries.
- **Broker → Client:** Submission acknowledgments, job status, execution results, and error responses.

Providers communicate with the Broker to receive workunits and return execution results. The Client does not need to coordinate Provider execution directly.

## API Usage

The following example illustrates a possible multipart job submission endpoint. The endpoint and request format are illustrative and must be aligned with the actual Broker API.

```bash
curl -X POST https://example.com/api/jobs \
  -H "Authorization: Bearer $BBCC_TOKEN" \
  -F "module=@./workload.wasm" \
  -F 'parameters={"values":[1,2,3,4],"scalar":10}'
```

A successful submission should return a job identifier that can be used to query its status and retrieve its results.

## Authentication

Client authentication is required to associate submissions with users and control access to projects and jobs.

The intended authentication mechanism should define:

- How users obtain and refresh credentials.
- How credentials are supplied to the CLI and Web Client.
- How the Broker authenticates and authorizes requests.
- How project and job access is enforced.

The specific authentication protocol remains to be defined.

## Configuration

Configuration should cover:

- Broker API endpoint.
- Authentication credentials or token source.
- Default project.
- Request timeouts and retry behavior.
- Optional configuration file location.

## Running the Client

Installation and execution instructions will be added when the CLI and Web Client implementations are available.

## Implementation Status

The Client interfaces and API integration are not yet implemented. The CLI, Web Client, authentication flow, and job-submission API remain planned functionality.

## Dependencies

The Client is expected to depend on shared BBCC Rust crates for protocol definitions and common runtime functionality, alongside the libraries required by its chosen interface.

Exact dependencies will be documented as implementation progresses. -->
<!-- 
## Calling a WASM export remotely

For a complete source-to-result walkthrough with a ready-to-upload binary and an
automated script, see [the WASM add example](examples/wasm-add/README.md).

Build the example module:

```bash
cargo build -p hello-wasm --target wasm32-unknown-unknown --release
```

Upload the binary to the broker (the default upload limit is 2 MiB):

```bash
curl http://localhost:42069/modules \
  -H 'Content-Type: application/wasm' \
  --data-binary @target/wasm32-unknown-unknown/release/hello-wasm.wasm
```

Copy the returned `hash` into the request below. Start a browser provider, then submit the call:

```bash
curl http://localhost:42069/jobs \
  -H 'Content-Type: application/json' \
  -d '{"module_hash":"<hash>","rpc":{"function":"add","arguments":[10,23]},"parameters":{}}'
```

Poll `/jobs/<id>` using the returned job ID. Completion contains `result: {"value":33}`. Modules and jobs are stored in memory and are lost when the broker restarts. The RPC ABI accepts positional numeric arguments for i32/f32/f64 exports and returns numeric values (an array for multiple results, null for void). i64, WASI, imports, and pointer/string arguments are not supported. WASM calls run on browser providers; native providers continue to execute built-in workloads. Each call gets a fresh WASM instance. The broker checks the binary header; the browser validates the full module and verifies its SHA-256 hash before execution. Traps and invalid exports fail the job. --> -->
# BBCC Client

For a Rust job that compiles to WebAssembly, see the
[WASM add example](example-jobs/wasm-add/README.md).

A browser client is served by the broker at `/client/`.
Start the broker, then open <http://localhost:42069/client/> to submit built-in
workloads, upload WASM modules and call their exports, and monitor jobs and workers.
The client uses the broker API on the same origin and needs no frontend build.
Set `BROKER_CLIENT_ROOT` to override the default `apps/client/web` directory.
The provider website remains at `/`.

Workers that stop sending heartbeats are marked offline after 20 seconds. Their
unfinished jobs return to the queue. Each job allows three assignments before
failing due to repeated disconnects or lease expiry. Execution can happen more
than once during recovery; only the current assignment's result is accepted.

Currently the curl is used to communicate with the Broker.
Example:

    curl -X POST http://localhost:42069/jobs \
        -H 'Content-Type: application/json' \
        -d '{
            "workload": "vector_add",
            "parameters": {
                "a": [1,2,3,4],
                "b": [1,2,3,4]
            }
        }'

<br>

    curl -X POST http://localhost:42069/jobs \
        -H 'Content-Type: application/json' \
        -d '{
            "workload": "vector_scale",
            "parameters": {
                "values": [1,2,3,4],
                "scalar": 10
            }
        }'

<br>

    curl http://localhost:42069/jobs/<id>





<br>

    curl --fail-with-body http://localhost:42069/jobs \
        -F 'wasm=@apps/client/examples/wasm-add/add.wasm;type=application/wasm' \
        -F 'rpc={"function":"add","arguments":[10,23]}'

This multipart request uploads the WASM module and submits its RPC call in one
step. The broker calculates the module hash and returns the job with a generated
`id`. Poll `/jobs/<id>` for the result. Leave a browser provider running at `/`.
The optional `parameters` form field contains JSON and defaults to `{}`.
The RPC ABI supports numeric arguments; arbitrary JSON or text in an `input`
field is not supported. The default request-body limit is 2 MiB, including form
overhead. JSON submissions and separate `/modules` uploads remain available.


On linux it is recommended although not necessary to use `jq` for pretty print, e.g. ``curl -s http://localhost:42069/jobs/status | jq .``


<!-- 
# BBCC Client

## Overview

The BBCC Client is the entry point for users and applications interacting with the distributed computing framework. It allows users to define computational jobs, submit them to the Broker, monitor their execution, and retrieve results.

The Client is intended to be accessible through two interfaces:

- **CLI:** A command-line interface for submitting jobs, managing projects, and integrating BBCC into scripts and automated workflows.
- **Web Client:** A browser-based interface for managing projects, submitting jobs, monitoring execution, and inspecting results.

Both interfaces interact with the Broker through a common API.

## Core Concepts

### Projects

A project groups related computational jobs under a common context. It provides an organizational boundary for managing jobs, configuration, and execution history.

### Jobs

A job represents a computational task submitted by a user. It contains the executable workload, such as a WebAssembly module, along with the input data and execution parameters.

Jobs are submitted to the Broker as a single logical unit.

### Workunits

A workunit represents an individual unit of execution derived from a job. When processing a job, the Broker determines how it should be distributed and creates workunits for execution by available Providers.

A job may produce one or more workunits, depending on the workload and its execution model. The Broker coordinates their scheduling and tracks their completion.

## Job Lifecycle

The general job flow is:

1. **Define:** The user creates a job within a project, specifying the executable and input data.
2. **Submit:** The Client sends the job to the Broker through the API.
3. **Validate:** The Broker validates the submission and acknowledges the job.
4. **Distribute:** The Broker decomposes the job into workunits and schedules them for available Providers.
5. **Execute:** Providers execute their assigned workunits and return the results.
6. **Aggregate:** The Broker collects and, where necessary, aggregates the workunit results into the job result.
7. **Retrieve:** The Client queries the job status and retrieves the completed results.

The exact decomposition and aggregation behavior depends on the workload's execution model.

## Responsibilities

- Define and submit computational jobs.
- Organize jobs within projects.
- Upload executable artifacts and provide input data.
- Authenticate with the Broker.
- Track job and workunit execution status where exposed by the API.
- Retrieve execution results.
- Handle communication errors, rejected submissions, and failed jobs.

## Interfaces

### CLI

The CLI provides a programmatic interface for managing projects and jobs. It is intended for developers, automation, and scripting.

Example commands:

```bash
# Authenticate
bbcc login

# Create a project
bbcc project create my-project

# Submit a job
bbcc job submit \
  --project my-project \
  --module ./workload.wasm \
  --input ./input.json

# Inspect job status
bbcc job status <job-id>

# Retrieve results
bbcc job results <job-id>
```

These commands illustrate the intended interface and are not yet implemented.

### Web Client

The Web Client provides a dashboard for interactive job management.

Planned capabilities include:

- User authentication.
- Project creation and management.
- Job submission and artifact uploads.
- Job listings and execution status.
- Workunit-level execution details, where available.
- Result inspection and downloads.
- Execution history and error reporting.

## Communication

The Client communicates primarily with the Broker through an HTTP API.

- **Client → Broker:** Authentication, project and job operations, workload uploads, and status queries.
- **Broker → Client:** Submission acknowledgments, job status, execution results, and error responses.

Providers communicate with the Broker to receive workunits and return execution results. The Client does not need to coordinate Provider execution directly.

## API Usage

The following example illustrates a possible multipart job submission endpoint. The endpoint and request format are illustrative and must be aligned with the actual Broker API.

```bash
curl -X POST https://example.com/api/jobs \
  -H "Authorization: Bearer $BBCC_TOKEN" \
  -F "module=@./workload.wasm" \
  -F 'parameters={"values":[1,2,3,4],"scalar":10}'
```

A successful submission should return a job identifier that can be used to query its status and retrieve its results.

## Authentication

Client authentication is required to associate submissions with users and control access to projects and jobs.

The intended authentication mechanism should define:

- How users obtain and refresh credentials.
- How credentials are supplied to the CLI and Web Client.
- How the Broker authenticates and authorizes requests.
- How project and job access is enforced.

The specific authentication protocol remains to be defined.

## Configuration

Configuration should cover:

- Broker API endpoint.
- Authentication credentials or token source.
- Default project.
- Request timeouts and retry behavior.
- Optional configuration file location.

## Running the Client

Installation and execution instructions will be added when the CLI and Web Client implementations are available.

## Implementation Status

The Client interfaces and API integration are not yet implemented. The CLI, Web Client, authentication flow, and job-submission API remain planned functionality.

## Dependencies

The Client is expected to depend on shared BBCC Rust crates for protocol definitions and common runtime functionality, alongside the libraries required by its chosen interface.

Exact dependencies will be documented as implementation progresses. -->
<!-- 
## Calling a WASM export remotely

For a complete source-to-result walkthrough with a ready-to-upload binary and an
automated script, see [the WASM add example](examples/wasm-add/README.md).

Build the example module:

```bash
cargo build -p hello-wasm --target wasm32-unknown-unknown --release
```

Upload the binary to the broker (the default upload limit is 2 MiB):

```bash
curl http://localhost:42069/modules \
  -H 'Content-Type: application/wasm' \
  --data-binary @target/wasm32-unknown-unknown/release/hello-wasm.wasm
```

Copy the returned `hash` into the request below. Start a browser provider, then submit the call:

```bash
curl http://localhost:42069/jobs \
  -H 'Content-Type: application/json' \
  -d '{"module_hash":"<hash>","rpc":{"function":"add","arguments":[10,23]},"parameters":{}}'
```

Poll `/jobs/<id>` using the returned job ID. Completion contains `result: {"value":33}`. Modules and jobs are stored in memory and are lost when the broker restarts. The RPC ABI accepts positional numeric arguments for i32/f32/f64 exports and returns numeric values (an array for multiple results, null for void). i64, WASI, imports, and pointer/string arguments are not supported. WASM calls run on browser providers; native providers continue to execute built-in workloads. Each call gets a fresh WASM instance. The broker checks the binary header; the browser validates the full module and verifies its SHA-256 hash before execution. Traps and invalid exports fail the job. -->

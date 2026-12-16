# Browser-Based Collaborative Computing

<!-- TODO: we could include our problem formulation as part of the README.md maybe in a more sharktank like formulation -->

<!-- TODO: do we want specs here?  -->

A Rust-based distributed computing framework designed to distribute computational workloads across multiple machines via the browser.

## Overview

The framework separates task submission, coordination, and execution into independent components. Clients submit workloads, the broker coordinates their execution, and providers contribute computational resources.

## Architecture

Architecturally, the project distinguishes between two perspectives: a conceptual architecture, reflecting the project's design philosophy, and an implementation architecture, describing how its components are organized and interact.

The implementation consists of three primary components:
- Client: Submits computational workloads and retrieves execution results.
- Broker: Coordinates task distribution, scheduling, and communication between components.
- Provider: Executes assigned workloads using available computational resources.

These components collectively support three logical layers:
- Execution Layer: Responsible for executing computational workloads on available provider resources.
- Control and Coordination Layer: Manages task scheduling, distribution, and coordination between clients, brokers, and providers.
- Data Transfer Layer: Handles the exchange of workloads, execution results, and other data between components.

Shared Rust crates provide the protocol definitions, runtime functionality, and scheduling logic that underpin these components and layers, enabling consistent behavior across applications.

## Repository Structure

| Directory | Description |
|---|---|
| [`apps/`](apps/README.md) | Executable applications in the framework |
| [`crates/protocol/`](crates/protocol/) | Shared protocol definitions |
| [`crates/runtime/`](crates/runtime/) | Runtime and computational execution functionality |
| [`crates/scheduler/`](crates/scheduler/) | Task scheduling functionality |

## Prerequisites

- Rust toolchain compatible with the workspace edition
- Cargo
- Additional system dependencies required by the runtime or GPU backend, if applicable

## Getting Started

To start a broker and CPU provider with Docker:

```bash
docker compose up --build
```

See the [Docker guide](docs/docker.md) for scaling providers, checking a full job,
and optional GPU setup. 

To build and run directly with Rust, use the commands
below.

Check and build the workspace:

```bash
cargo check --workspace
cargo build --workspace
```

Run an individual application using its package name and the appropriate configuration:

```bash
cargo run -p broker start <--port portnumber>
cargo run -p provider
```

<!-- TODO: wasm instructions here -->

Refer to the individual application READMEs for configuration and usage instructions.

At the moment, ``curl`` is used in place of a CLI/website Client application. See examples of requests in the [README.md under /apps/client](apps/client/README.md).

## Running Tests 

Run the workspace tests:

```bash
cargo test --workspace
```

Run project/crate level tests (e.g. for runtime):
```bash
cargo test -p runtime
```

## Generating Benchmark Reports 

[Criterion.rs](https://github.com/criterion-rs/criterion.rs) is used to benchmark and generate benchmark reports for the different runtime implementaitons.  

Run only the runtime benchmarks
```bash
cargo bench -p runtime --bench bench_runtime
```

Run a specific benchmark
```bash
cargo bench -p runtime --bench bench_runtime -- vector_add
```

The `vector_add_granularity` benchmark keeps the total vector size fixed and
tests 1–64, 128, 256, and 512 queued work units with 1 or 4 simulated workers.
It includes work-unit creation, scheduler assignment/completion, worker-thread
execution, and result aggregation. It is a local model of splitting overhead;
it does not measure broker HTTP/database work or network transfer time.

After running a benchmark the HTML report can be found under ``/target/criterion/report``.



## Documentation

- [Docker setup](docs/docker.md)
- [CI and release pipeline](docs/ci-cd.md)
- [Applications](apps/README.md)
- [Broker](apps/broker/README.md)
- [Provider](apps/provider/README.md)
- [Client](apps/client/README.md)

## License

MIT License

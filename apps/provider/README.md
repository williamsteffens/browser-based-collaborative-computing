# BBCC Provider

## Overview

The Provider is the worker component of the distributed computing framework. It makes computational resources available to the system by receiving tasks from the Broker, executing them, and reporting the results.

## Responsibilities

- Register with the Broker and advertise available resources.
- Receive computational tasks assigned by the Broker.
- Execute assigned tasks using local resources.
- Report execution status and results.
- Handle task failures and resource availability.

## Communication

The Provider communicates with the Broker to participate in distributed task execution.

- **Provider → Broker:** Registration, resource information, status updates, and results.
- **Broker → Provider:** Task assignments and execution instructions.

## Running the Provider

The provider can be ran natively using the Rust implementation (mainly used for comparing the web-based implementation) or using the web-based model in a browser. 

### Native Rust Implementation

```bash
cargo run -p provider
```

### Browser-Based Web Worker

```bash
nmp install
npm run dev
```

rustup target add wasm32-wasip1

wasm32-unknown-unknown
and 
wasm32-wasip1/2 (comes with shit like stdout)

cargo build --release --target wasm32-unknown-unknown

wasmtime target/wasm32-unknown-unknown/release/hello_wasm.wasm



Test level	Tool	What it verifies
CPU unit tests	cargo test	Matrix math, validation, expected JSON
WASM compilation	wasm-pack or cargo check	Target compatibility and dependencies
WASM runtime tests	wasm-bindgen-test	Actual Rust/WASM behavior in a JS environment
Browser GPU tests	wasm-bindgen-test + WebGPU	Shader compilation, dispatch, readback
CI integration	Headless browser with WebGPU support	Repeatable GPU regression tests

## GPU execution from Rust WASM modules

The browser provider supports the example GPU-add interface with two `f32` inputs
and one output. Rust-built modules export `memory`, `add`, `shader_ptr`, and
`shader_len`. The `add` export returns an input pointer; the browser compiles and
runs the embedded shader and returns its result. Set `parameters.backend` to
`webgl` or `webgpu` when submitting these modules. Leave it absent for the
existing numeric CPU WASM interface.

Follow the full build-and-curl walkthroughs:

- [WebGL2 WASM add](../client/examples/wasm-add-webgl/README.md)
- [WebGPU WASM add](../client/examples/wasm-add-webgpu/README.md)

GPU work runs in the separate WASM execution worker, preserving provider
heartbeats. Missing GPU APIs fail the job; there is no CPU fallback or broker
matching by GPU capability yet. Rebuild `apps/provider/web` before trying these
examples with a broker-served provider page.

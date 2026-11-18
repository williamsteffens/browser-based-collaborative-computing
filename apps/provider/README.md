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

WASI preview 1 modules are also supported. The primary way data is input and outputted is using stdin and stdout. The following example shows how to compile a WASI module and how to upload and run it.

```cpp
#include <cctype>
#include <cstdio>

extern "C" __attribute__((export_name("upper"))) int upper() {
    int count = 0;
    for (int c; (c = std::getchar()) != EOF; ++count) {
        std::putchar(std::toupper(c));
    }
    std::fflush(stdout);
    return count;
}
```

```bash
"$WASI_SDK/bin/clang++" --target=wasm32-wasip1 -mexec-model=reactor -O2 \
    upper.cpp -o upper.wasm
curl --data-binary @upper.wasm http://127.0.0.1:42069/modules
echo hello > input.txt
curl --data-binary @input.txt http://127.0.0.1:42069/blobs
curl -H 'Content-Type: application/json' \
    -d '{"module_hash":"HASH",
         "rpc":{"function":"upper","arguments":[]},
         "input_blob":"INPUT_ID"}' \
    http://127.0.0.1:42069/jobs
curl http://127.0.0.1:42069/jobs/JOB_ID
curl -o output.txt http://127.0.0.1:42069/blobs/OUTPUT_ID
```

### Browser provider

Build the provider before starting the broker:

```bash
cd apps/provider/web
npm i (for installing dependencies)
npm ci
npm run build
cd ../../..
cargo run -p broker -- start
```

Open <http://127.0.0.1:42069/provider/> and click **Start**. The broker
serves the page and its API from the same origin. Set `BROKER_PROVIDER_ROOT`
to override the default `apps/provider/web/dist` asset directory.

The browser registers with `supports_wasm: true` and
`supports_builtins: false`. Native and older providers retain built-in
workload support by default. The browser polls once per second, executes
one assignment at a time, and retries result delivery before claiming more
work. **Stop after current job** finishes execution and result delivery.
Keep the page open until it reports **Stopped**; the broker does not yet
reclaim assignments when a tab disappears. Browser background throttling
can also delay execution and polling.

Uploaded modules must be standalone WebAssembly (for Rust, use
`wasm32-unknown-unknown`) or WASI preview 1 modules, which use stdin and
stdout as on the native provider. Calls use `rpc.function`
and numeric `rpc.arguments`; supported values are i32/f32/f64, with a
single finite numeric result or no result (`null`). i64, GPU execution,
and built-in workloads are not supported by this provider. Each call gets
a fresh instance. Compiled modules are cached (up to 16), and a worker is
terminated after a 30-second execution timeout.

For example, compile this Rust source as `add.wasm`:

```rust
#[unsafe(no_mangle)]
pub extern "C" fn add(a: i32, b: i32) -> i32 {
    a + b
}
```

```bash
rustup target add wasm32-unknown-unknown
rustc --edition 2024 --crate-type cdylib --target wasm32-unknown-unknown \
    -O add.rs -o add.wasm
curl --data-binary @add.wasm http://127.0.0.1:42069/modules
```

Use the returned `hash` to submit the call:

```bash
curl -H 'Content-Type: application/json' \
    -d '{"module_hash":"HASH",
         "rpc":{"function":"add","arguments":[2,3]},
         "parameters":{}}' \
    http://127.0.0.1:42069/jobs
curl http://127.0.0.1:42069/jobs/JOB_ID
```

The completed job has `result: 5`.

### Start N providers with Python

From the repository root:

```bash
python3 -m venv .venv
. .venv/bin/activate
pip install -r scripts/provider-requirements.txt
python -m playwright install chromium
python scripts/start_providers.py 4
```

The launcher creates N independent provider tabs in one headless Chromium
browser. Each tab has its own provider ID and execution worker. Add
`--headed` to see the tabs or `--broker http://localhost:42069` to select
another broker. Ctrl-C asks the providers to drain before closing them,
with a 45-second shutdown wait per provider. If the broker is unavailable, result
submission can outlast that wait.

### Frontend development

```bash
cd apps/provider/web
npm ci
npm run dev
```

Open the Vite URL with `/provider/`. Its development proxy forwards broker
API requests to `http://127.0.0.1:42069`. Production uses the broker origin
directly. Rebuild after frontend changes when using the broker-served page.
<!-- 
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
examples with a broker-served provider page. -->
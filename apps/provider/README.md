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

WASI Preview 1 core commands and Preview 2 component commands are supported.
Both execute uploaded WASI jobs with arguments, stdin, stdout, stderr,
exit codes and execution limits. The primary way data is input and outputted is using stdin and stdout. The following example shows how to compile a WASI module and how to upload and run it.

```cpp
#include <cctype>
#include <cstdio>

int main() {
    int count = 0;
    for (int c; (c = std::getchar()) != EOF; ++count) {
        std::putchar(std::toupper(c));
    }
    std::fflush(stdout);
    return 0;
}
```

```bash
"$WASI_SDK/bin/clang++" --target=wasm32-wasip1 -O2 \
    upper.cpp -o upper.wasm
curl --data-binary @upper.wasm http://127.0.0.1:42069/modules
echo hello > input.txt
curl --data-binary @input.txt http://127.0.0.1:42069/blobs
curl -H 'Content-Type: application/json' \
    -d '{"module_hash":"HASH","args":[],
         "stdin":{"blob_id":"INPUT_ID","size":6}}' \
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

The browser advertises WASI Preview 1 and Preview 2 support through
`wasi_versions`, with `supports_builtins: false`. Built-in workloads are
internal development helpers, not client-submittable jobs.
The browser polls once per second, executes
one assignment at a time, and retries result delivery before claiming more
work. **Stop after current job** finishes execution and result delivery.
Keep the page open until it reports **Stopped**. If a tab disappears, the
broker retries its work after the lease expires. Browser background throttling
can also delay execution and polling.

Clients submit a module hash without an execution kind or WASI version.
The broker infers Preview 1 for core modules or Preview 2 for components and
includes the resolved version in provider assignments. The runtime validates
`_start` for core commands or `wasi:cli/run` for component commands.
Preview 1 browser hosting supplies
arguments, stdin, stdout, stderr and exits; unsupported WASI functions return
`ENOSYS`. Native hosting uses Wasmtime WASI. The browser provider does not
execute built-in workloads or GPU jobs. Each command gets a fresh instance,
and its worker is terminated when the job's execution timeout expires.

For a complete build and submission walkthrough, see the
[WASI add example](../../example-jobs/add/rust/README.md) and the
[client guide](../client/README.md).

Both providers report `computation_seconds` for the entry-point call, excluding
compilation, initialization and transfer time. The browser preserves its worker
identity on reload and checks for duplicated-tab identities before registering.

WASI results also include `phase_timings`: `startup_seconds`,
`download_seconds`, `setup_seconds`, and `output_upload_seconds`. Browser
startup runs from Web Worker creation until its ready message, including
module loading. Native startup measures dispatch to the blocking execution
thread. Setup covers compilation, linking, and instantiation before entry;
downloads and stdout/stderr uploads are timed separately. Durations use local
monotonic clocks and do not require clock synchronization across hosts.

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

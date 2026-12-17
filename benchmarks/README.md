# Benchmark harness

Run each task against each worker count, repeated independently, using Locust
to generate client load. Browser workers are real Selenium-controlled
providers; native workers are separate provider processes. Prometheus scrapes
the Python runner and Grafana ships with a provisioned dashboard.

## Setup

From the repository root:

```bash
python3 -m venv .venv
. .venv/bin/activate
pip install -r benchmarks/requirements.txt
cargo build --release -p broker -p provider
npm --prefix apps/provider/web ci
npm --prefix apps/provider/web run build
```

Install Chrome (or Firefox/Edge) for local browser runs. Selenium Manager
resolves the matching driver; prepare its cache before timed experiments if
network access is restricted. Browser/driver setup happens before measurement.
Use `providers.browser_binary` for a nonstandard browser executable and
`providers.browser_arguments` for additional command-line arguments.

The example uses the checked-in primes module. For a native-only experiment,
set `providers.kind: [native]`; the browser build and installation are optional.
Builds happen explicitly before the experiment and are never timed.

## Run with Prometheus and Grafana

```bash
docker compose -f benchmarks/monitoring/compose.yml up -d
python -m benchmarks.harness --config benchmarks/configs/prime_compute.yml
```

- Grafana: <http://localhost:3000>, initial login `admin` / `admin`.
  Set `BENCHMARK_GRAFANA_PASSWORD` before first startup to change the password.
- Dashboard: <http://localhost:3000/d/bbcc-benchmarks>.
- Prometheus: <http://localhost:9090>.
- Runner metrics: <http://localhost:9464/metrics> while a run is active.

Prometheus and Grafana persist data in named Docker volumes. Stop them with:

```bash
docker compose -f benchmarks/monitoring/compose.yml down
```

Monitoring services run independently of the runner and are optional for raw
result collection. The runner always exposes metrics. Its default bind address
is `0.0.0.0` so containers can reach the host through `host.docker.internal`.
If you change the exporter port, update `monitoring/prometheus.yml` too. Docker
Desktop / WSL networking must allow containers to reach the runner's host.

## Configuration

See [configs/prime_compute.yml](configs/prime_compute.yml) for a complete example. Validate
without starting processes:

```bash
python -m benchmarks.harness \
    --config benchmarks/configs/prime_compute.yml --validate
```

Paths inside YAML resolve from the repository root. Unknown keys, unavailable
input files, unsupported transports, and incompatible tasks fail validation.

A task can share its module across several named argument sets:

```yaml
tasks:
    - name: [primes-1k, primes-10k, primes-100k, primes-1m]
      module: example-jobs/primes/c++/primes.wasm
      args: [["1000"], ["10000"], ["100000"], ["1000000"]]
      work_units: [1000, 10000, 100000, 1000000]
      work_unit: candidates
      expected_stdout:
        - example-jobs/primes/c++/expected/1000.txt
        - example-jobs/primes/c++/expected/10000.txt
        - example-jobs/primes/c++/expected/100000.txt
        - example-jobs/primes/c++/expected/1000000.txt
```

Names and argument arrays pair by position and must have the same nonzero
length. Each inner argument array contains all arguments for that task.
`expected_stdout` and `work_units` can be arrays of the same length, paired
by position, or scalar values shared by every task. `work_units` defaults to
one when omitted; `work_unit` is a shared label and defaults to `jobs`.
Other fields are shared. Grouped
entries can be mixed with existing entries using a single name and a flat
argument array. Expanded task names must still be unique.

Run controls live under `experiment`:

```yaml
experiment:
    repetitions: 3
    warmup_seconds: 30
    workers: [1, 2, 4, 8]
    concurrent_clients: [1, 16]
    load_model: closed_loop
    jobs_per_run: 128
    # duration_seconds: 120
    job_timeout_seconds: 60
    status_poll_interval_ms: 250
    continue_on_job_failure: false
```

Choose exactly one stopping condition: `jobs_per_run` or `duration_seconds`.
The job limit counts attempts across all clients, including failed submissions
and failed jobs; it is not a per-client limit. Fixed batches measure the same
number of attempts at each worker count. Duration runs submit until the time
limit, then drain outstanding attempts.

Each task × worker count × client count × repetition × browser is an independent run.
The example above with two tasks and one browser produces 48 runs.
The checked-in config has four tasks, four worker counts, one client count, and one repetition: 16 runs.
Runs execute sequentially, each with a fresh broker and fresh providers.

Every run starts all configured clients together, without a configured ramp.
Warmup uses the selected task and client count for `warmup_seconds`, stops
submissions, and drains before measurement. Warmup samples are validated but
excluded from measured summaries and job metrics. The same broker and providers
stay alive between phases; measured timers and attempt counters start afresh.
If timed-out warmup clients leave broker jobs active, the runner waits up to
another `job_timeout_seconds` for the broker to drain and fails if it cannot.
Warmup does not guarantee a persistent WASM cache: browser providers currently
recreate their execution worker per job.

With `continue_on_job_failure: false`, the first observed job failure stops new
submissions, drains active attempts, saves available results, and stops the
experiment with a nonzero exit status. With `true`, job failures are recorded
and remaining attempts/runs continue, including after warmup job failures.
An experiment marked `complete` can therefore contain failed jobs; inspect
failure counts and rates. Infrastructure failures still stop the experiment.

Press Ctrl+C or send SIGTERM to stop gracefully. The harness stops new job
submissions, lets active client attempts finish within their job timeout, and
then closes its providers and managed broker. Partial samples and logs remain;
the manifest records `interrupted`, and the process exits with code 130 for
Ctrl+C or 143 for SIGTERM. An interrupted phase gets no completed summary.
Repeated stop signals are ignored during cleanup. Broker jobs abandoned by
timed-out clients may still be unfinished when providers are closed.

`experiment.concurrent_clients` is a list of simultaneous submitting-client
counts, independent of compute-worker counts and Locust's own distributed-worker
terminology. Only `closed_loop` is supported: each client waits for its job
before submitting another. Warmup and measurement use separate Locust processes.

`broker.managed: false` connects to an existing broker and still launches the
specified providers. The broker must have no registered providers, and only
one task/worker-count/client-count/repetition/browser combination is supported
in this mode because broker state and provider registrations cannot be reset through the current API.
The harness
never terminates an external broker. Existing job state appears in its status
metrics. Prefer managed mode for experiments.

`providers.transport` is `http-polling` (default) or `websocket`. WebSocket
is only implemented by native providers, so it requires `kind: [native]`.
Locust's submission traffic, modules and blobs stay on HTTP either way.

`providers.poll_interval_ms` (default 1000) is how long an idle provider waits
before asking for work again; it is passed to native providers as
`--poll-interval-ms` and to browser providers as `?poll=`. With the default,
queueing delay dominates short jobs, so lower it (and
`experiment.status_poll_interval_ms`) when comparing latencies.

### Network shaping

With the Docker backend, `network` applies `tc netem` to the egress of the
broker and of every provider container, through a sidecar that shares the
container's network namespace (the host kernel needs `sch_netem`):

```yaml
network:
    rate: 50mbit     # kbit, mbit or gbit
    delay_ms: 10     # per shaped container; round trip gains twice this
```

Broker egress covers provider and client downloads, provider egress covers
uploads. Each run directory gets `<container>-netem.txt` with the applied
qdisc.

### Churn: providers that leave, join or freeze

`experiment.churn` changes the provider pool at fixed times during the
measured phase, for experiments on ephemeral participation (EC5). Times are
seconds after the load process starts submitting jobs, the same zero as
`measured-throughput.csv`; warmup is never affected.

```yaml
experiment:
    churn:
        - {at_seconds: 40, action: stop, provider: provider-3}
        - {at_seconds: 40, action: start, provider: provider-5}
        - {at_seconds: 40, action: pause, provider: provider-4, for_seconds: 45}
```

- `stop` kills the provider without telling the broker, like a closed tab or
  a crash. Its current work unit is only reassigned when its lease expires.
- `start` adds a new provider under a name that has not run before. Without
  `providers.instances` the name must be `provider-N`; with instances it must
  be one of them, so it gets that instance's resources. Browser providers
  that join are launched before measuring, idle, so the step only opens
  the provider page, as a person visiting it would.
- `pause` freezes the provider while its connection stays open (`docker
  pause` on Docker, a suspended process tree locally); `resume` unfreezes it.
  `for_seconds` adds the resume automatically.

Validation rejects actions on providers in the wrong state for any
configured worker count. Each run then writes:

- `measured-churn.jsonl`: every step with its wall-clock time, or
  `skipped: true` if the jobs finished first.
- `measured-churn-events.csv` and `measured-throughput.csv`: event times and
  validated completions per 5 s, both relative to the start of the load,
  ready for plotting.
- Summary fields `valid_completion_rate`, `interrupted_jobs` (jobs whose
  attempt was lost on a stopped or paused provider and that ran again),
  `extra_attempts`, and `recovery_median_seconds` / `recovery_max_seconds`
  (from the event until the client validated the interrupted job's result,
  both on the harness clock).

The `ec5_*.yml` configs run the four EC5 scenarios: a stable pool,
departures, arrivals and a freeze longer than the 30 s lease.

### Native providers

To launch native provider processes from the config, use:

```yaml
providers:
    kind: [native]
    transport: http-polling
    binary: target/release/provider
```

Build the executable first with `cargo build --release -p provider`.
The harness starts one process per configured worker, waits for registration,
and stops the processes after each run. `binary` is optional and defaults to
the path above. Run the same harness command as for browser experiments.

### Browser comparisons

```yaml
providers:
    kind: [browser, native]
    browsers: [chrome, firefox, edge]
    headless: true
```

Each browser runs the full task/worker/client/repetition matrix independently,
with a fresh broker and a homogeneous set of workers. Browsers run sequentially;
this does not create mixed-browser worker pools. Two browsers double the run
count. Use `kind: [browser, native]` to also run the full matrix with local
native providers, labeled `native`. Kinds run in the listed order and must be
unique. The default is `[browser]`; `[native]` runs only native providers.
Build the native provider first; `providers.binary` selects its executable.
Existing scalar values (`kind: browser` or `kind: native`) remain supported.

Run directory names, summary CSV/JSON, measured plans, and Prometheus/Grafana
labels include the browser. The manifest preserves browser versions per run.
The old singular `browser: chrome` setting is accepted, but cannot be combined
with `browsers`. `chromium` normalizes to `chrome`; duplicates are rejected.
A shared `browser_binary` requires a single browser. `browser_arguments` apply
to all selected browsers, so use arguments supported by every selected browser.
Grid must have slots for each selected browser; local runs need them installed.

### Chrome performance traces

Set `providers.chrome_trace: true` to record local Chrome providers through
the Chrome DevTools Protocol. Tracing is off by default and requires no
changes to the provider. Native providers and other browsers are not traced;
remote Selenium Grid tracing is not supported.

A small profiling configuration is provided:

```bash
python -m benchmarks.harness \
    --config benchmarks/configs/profile_monte_carlo.yml
```

Each provider gets a separate `provider-N-trace.json` in its run directory.
Recording starts after warmup drains and stops after the measured phase,
before browsers are closed. This captures per-job Web Worker creation,
JavaScript CPU samples, WASM activity, compilation, and browser timeline
events. Browser launch and warmup are excluded. Function names depend on the
available symbol information; stripped WASM can show generated names.

The report marks Chrome profiling as enabled and adds trace links in
**Runs → Profiles**. Hover over a link for the full file path. In Chrome
DevTools' **Performance** panel, use **Load trace** to select that JSON file,
or drag the file from your file manager into the panel. The report
does not embed trace files; keep the run directories when sharing them.

Use short, separate profiling runs because sampling adds overhead and traces
can be large. Profiling results should not be mixed with normal benchmark
results. Collection failures produce an error log linked from the report;
incomplete trace files are not offered as downloads.

### Selenium Grid

Local execution is the default. To create sessions on a Grid, configure:

```yaml
broker:
    url: http://127.0.0.1:42069
    managed: true
    bind_host: 0.0.0.0
providers:
    kind: [browser]
    browsers: [chrome, firefox]
    headless: true
    grid_url: http://localhost:4444
    broker_url: http://YOUR_RUNNER_HOST:42069
```

`broker.url` is the harness-facing broker address; `providers.broker_url` is the
address opened by browser sessions. Grid nodes must be able to reach that
address, including WASM downloads and provider polling. The managed broker binds
to `broker.bind_host` (loopback by default). An external broker can also be used,
subject to the single-run restriction above.

Each worker gets its own WebDriver session. The Grid must have enough slots for
the requested worker count because all sessions stay open through the run.
Sessions are quit during teardown, including after startup or readiness errors.
Supported browser names are `chrome`, `firefox`, and `edge`; `chromium` remains
an alias for Chrome options. Playwright's `webkit` name is no longer supported.

Queue, scheduling, computation, throughput, and latency metrics work with Grid.
Remote CPU/memory are saved as unavailable with null values: local process
monitoring cannot inspect Grid-node browsers. Collect node metrics separately
when running remotely. Local runs retain process-tree CPU/memory sampling.

### Docker execution and individual provider budgets

The local backend remains the default. For a local Docker daemon running Linux
containers, install the Python requirements and run:

```bash
python -m benchmarks.harness --config benchmarks/configs/docker_resources.yml
```

The Docker backend builds the existing broker and native-provider Dockerfile
targets and resolves browser images before running the experiment matrix.
The broker image also builds and serves the browser-provider assets. The
Python harness, Selenium controller, and Locust load generator run on the host.
Every run owns a new bridge network, one broker container, and one container
per provider. Browser containers run one Selenium session each. PostgreSQL
is not started: the broker uses in-memory storage, matching the local default.
The ordinary application Compose stack is not used for benchmarks.

```yaml
execution:
    backend: docker
broker:
    resources:
        cpus: 1.0
        memory: 1g
providers:
    resources:
        cpus: 1.0
        memory: 2g
    instances:
        - name: native-small
          kind: native
          resources:
              cpus: 0.5
              memory: 1g
        - name: chrome-large
          kind: browser
          browser: chrome
          resources:
              cpus: 2.0
              memory: 4g
              # cpuset_cpus: "2-3"
```

`providers.resources` supplies defaults; each named instance overrides only
the fields it specifies. Each container receives its own budget. With
`instances`, each run uses the first `experiment.workers` entries, and the
runtime label is `mixed`; `kind` and `browsers` no longer generate separate
runs. Provider names must be unique and cannot be `broker`. Worker counts
cannot exceed the instance list. Without `instances`, the existing runtime
matrix remains in effect and every provider receives the shared defaults.

CPU quotas express logical CPU time, not reserved cores. Optional
`cpuset_cpus` restricts execution to specific logical CPUs. Memory accepts
integer Docker sizes such as `512m`, `1g`, or `2048m`; every configured memory
limit also sets the combined memory/swap limit to the same value to disable
container swap. Limits apply to the whole provider, including browser
subprocesses or Wasmtime. They do not change the separate WASM guest memory
limit (256 MiB by default). Choose limits that fit your browser and workload.
See [Docker resource constraints](https://docs.docker.com/engine/containers/resource_constraints/).

`execution.docker.build: false` reuses existing broker/native images. Image
names can be set with `broker_image`, `native_image`, and a `browser_images`
map keyed by `chrome`, `firefox`, or `edge`. Defaults use dated
[Selenium standalone images](https://github.com/SeleniumHQ/docker-selenium).
Missing browser images are pulled before any measurements. Resolved image
IDs are used for every run, even if tags subsequently change. Browser shared
memory defaults to `512m`; set `execution.docker.shm_size` to adjust it. It is
part of the container memory budget when used.

The SDK uses the local Docker socket or `DOCKER_HOST`; Docker CLI contexts
are not read. Remote Docker, external brokers, external Selenium Grid,
custom browser binaries, and Chrome tracing are excluded from this backend.
For WSL, enable Docker Desktop integration for the distro. CPU affinity and
limits refer to the daemon's Linux host/VM. Docker warnings and engine/cgroup
details are recorded so unsupported limits can be identified.

The manifest records Docker version, engine details, resolved image IDs and
digests, and a per-run reference to `containers.json`, which saves requested
budgets, applied Docker host configuration, exit state, and OOM events.
`docker-build.log` records builds. Teardown saves container logs and removes
owned containers, anonymous volumes, and the run network on success or
failure. Built/pulled images remain cached. SIGINT/SIGTERM use the existing
drain-and-cleanup path; forced process termination can leave owned resources.

### Provider activity and useful work

The offline report's run selector now includes a provider activity timeline,
cumulative validated work by provider, and CPU, memory, and throttling traces
on a shared time axis. Failed, retried, expired, and client-rejected attempts
are marked; idle time is blank. Each provider currently executes one job at a
time. Broker resource traces appear alongside provider traces.

Broker assignment and completion timestamps delimit attempts. Phase
boundaries inside each attempt are reconstructed from provider-measured
startup, download, setup, execution, and output-upload durations. They are
illustrative boundaries, not synchronized phase timestamps. Other overhead
remains separate. Missing phase timings show an unmeasured attempt interval.
Execution duration is wall time, not CPU time. Attempt telemetry is retained
in memory for the broker lifetime; it is not restored from PostgreSQL.

Task work defaults to one `job`. To compare useful work for Monte Carlo job
sizes, configure the known sample count explicitly:

```yaml
tasks:
    - name: monte-carlo-100000samples
      work_units: 100000
      work_unit: samples
      # module, args, expected_stdout as in e1_monte_carlo.yml
```

Only successful stdout validation earns work. Each job is counted once;
retries do not earn additional work. The cumulative chart includes drain
completions beyond the dashed measurement boundary; throughput summaries
and live validated-work counters count only measurement-window completions.
Work units describe the configured input size, not measured instruction
counts. Use the same unit when comparing tasks.

`providers.json` maps broker provider IDs to stable names, and
`measured-attempts.jsonl` (or `warmup-attempts.jsonl`) retains attempt IDs,
provider IDs, broker intervals, retry status, and provider phase durations.
Attribution is collected after the load phase, outside job latency timing.
Older brokers/reports without attribution still render the existing charts;
attempt-collection errors are saved alongside the samples.

Docker resource samples distinguish `container_memory_bytes` (including
cache) from local `memory_rss_bytes`; they are never combined in a memory
summary. CPU is shown relative to the applied quota and memory relative to
the applied hard limit, with absolute values in hover details. Throttling
is the percentage of scheduling periods throttled during the sample
interval; cumulative throttled seconds are also retained. Missing limits or
unsupported counters stay unknown. Docker OOM state is sampled and Engine
OOM events are collected during teardown, including for failed runs.

### Workload types

WASI Preview 2 tasks use a component module and binary stdin/stdout files:

```yaml
tasks:
    - name: add
      module: example-jobs/add/rust/target/wasm32-wasip2/release/add.wasm
      args: []
      stdin: benchmarks/inputs/add.txt
      expected_stdout: benchmarks/expected/add.txt
```

Build the component and supply these input/output files before validation.
The broker infers the WASI execution path from the uploaded binary;
no execution kind or WASI version is needed in the task configuration.
The runner compares stdout byte for byte and requires exit code zero.
Built-in development workloads are not supported by the submission API.

## Measurements and artifacts

Each experiment creates a timestamped directory under `benchmark-results/`:

```text
manifest.json
summary.csv
chrome-primes-1k-1w-16c-r1/
    broker.log
    warmup.jsonl
    warmup-locust.json
    warmup-system.jsonl
    measured.jsonl
    measured-system.jsonl
    measured-locust.json
    measured-plan.json
    summary.json
```

Native provider logs are saved alongside the broker log. The manifest records
the resolved configuration, Git revision, input/module/output SHA-256 hashes,
platform, dependency versions, and per-run browser versions when applicable. Plans
preserve the exact submitted contract.

- Job latency starts before submission (or uploads when enabled) and ends
  after output retrieval and validation. It uses a monotonic clock.
- `submit_seconds` isolates the submission request; `terminal_seconds` ends
  when polling observes a terminal status. Polling adds observation delay.
- `include_uploads: false` uploads module/input outside the measured phase.
  Enabling it includes broker uploads per job; provider fetching is always
  part of the job. Repeated content hashes can still benefit from caching.
- WASI requires `include_output_download: true` for correctness validation.
  Builtin results already arrive in the status response.
- Duration-run throughput counts successful, validated completions inside the
  measurement window divided by its configured duration. Drain successes are
  separate.
- Fixed-batch throughput divides all validated successes by elapsed time from
  measured-phase start to the final attempt's completion. All batch completions
  count inside the window. `batch_completion_seconds` records this elapsed time
  and is empty for duration runs. A stopped batch can contain fewer attempts.
- `failure_rate` is failed attempts divided by all recorded attempts, including
  drain attempts. Summaries include the configured `concurrent_clients`.
- Median and nearest-rank p95 use all successful measured-phase jobs,
  including drain completions. Failures remain in raw samples and counts.
- Each job has a client deadline. A deadline does not cancel broker work.
  `continue_on_job_failure` controls whether failures stop the experiment;
  managed stacks are torn down at the end of each run.

Grafana shows successful completion rate, observed latency histograms,
failures, online providers, broker job-state counts, and probe health. Labels
include experiment, task, worker count, client count, repetition, and browser;
individual job IDs remain in JSONL. Warmup job samples are excluded from job counters/histograms,
but broker state snapshots include warmup jobs. Snapshot collection reads the
full `/jobs/status` API; increase `monitoring.interval_seconds` if this adds
significant overhead at high job counts.

Dashboard latency quantiles are bucket estimates. Raw samples and summary CSV
provide exact per-run analysis. Computation timing is recorded separately from end-to-end job latency. HTTP timings in Locust JSON include all requests and a separate
`JOB` entry; do not interpret their combined total as job throughput.

Local workers share one machine's resources. Record machine/network topology for
distributed experiments. Providers request new work immediately after a
successful result submission, with polling delays retained for empty polls
and errors. Browser providers recreate their execution worker per job;
interpret small workload latency and warmup effects accordingly.
Reusing an experiment name
reuses metric label sets, so compare reruns by time range or distinct names.

### Computation runtime

Rebuild both providers and the broker to collect computation timing:

```bash
cargo build --release -p broker -p provider
npm --prefix apps/provider/web run build
```

Providers include optional `computation_seconds` in job results. WASI measures
the command entry point after component setup, excluding input download and
output upload.
Guest I/O and runtime work performed during the call remain included. Builtins
measure the runtime execution call, including backend dispatch and allocation.
These are elapsed wall-clock timings, so operating-system scheduling can affect
them; they are not CPU instruction time.

The harness saves the value in each job sample. Summaries report
`computation_samples`, `computation_mean_seconds`, `computation_median_seconds`,
and `computation_p95_seconds` for successful jobs, including drain completions.
Prometheus and Grafana expose a separate computation-time histogram. Failed calls
may retain timing in raw samples, but failures before entry, forcibly terminated
browser workers, and older providers have no value. Missing timing stays null;
previous results cannot recover it. Browser timer resolution may produce zero
for very short calls.

### Stacked end-to-end durations

In a custom plot, choose **Stacked average durations** as the plot type.
Each bar represents a task/runtime/provider-count/client-count combination.
X and Y selectors are disabled because the breakdown defines its own axes.
The task filter and LaTeX export remain available.

The stack contains client uploads, scheduling, provider startup, program/input
downloads, runtime setup, execution, output uploads, client output retrieval
and validation, and other overhead. Browser startup includes Web Worker
creation and module loading; native startup is dispatch to a blocking thread.
Runtime setup covers compilation and instantiation before command execution.
Client uploads are zero when `include_uploads: false`.

Other overhead is the measured end-to-end duration minus the disjoint measured
phases. It includes result reporting, polling observation delay, teardown,
and any uninstrumented work. Submission time is not stacked separately because
it can overlap broker scheduling or provider work.

Per-run means use only successful jobs with complete, finite, nonnegative
phase timings whose sum fits within end-to-end latency (allowing 1 microsecond
of rounding tolerance). `breakdown_samples` records this cohort size. The
`breakdown_*_mean_seconds` fields and `breakdown_latency_mean_seconds` describe
that same cohort. Bars average these per-run means with equal weight across
completed repetitions, so phase totals match the corresponding mean latency.
Missing legacy timings are excluded rather than filled with zero. Rebuild
the broker and both providers, then rerun benchmarks to collect these phases.

### Scheduling, queue, and resource measurements

Rebuild the broker after updating: `cargo build --release -p broker`.
The broker measures scheduling latency with a monotonic clock from acceptance
into its queue to the first assignment. Retries and repeated claims preserve
that first value. Job status responses carry it in
`x-scheduling-latency-seconds`, so no extra per-job request is needed.
The harness saves `scheduling_latency_seconds` on each observed assigned job,
and scheduling sample count, median, and p95 in summaries. Unassigned jobs or
older brokers have no scheduling value; missing values stay empty, not zero.
This is queue-to-assignment latency, not the scheduler function's runtime.

Each phase saves timestamped queue depth, broker job-state counts, and per-worker
CPU/memory in `warmup-system.jsonl` or `measured-system.jsonl`, even without
Prometheus. Sampling uses `monitoring.interval_seconds`, plus a final sample.
Measured summaries include queue depth and total worker CPU/memory sample means,
peaks, and valid sample counts. These summaries include the drain period.
Warmup system samples remain separate. Means average valid sampling points;
peaks are sampled peaks and can miss brief spikes.

Worker CPU measures the provider process tree; 100% means one CPU core, so
multithreaded workers can exceed 100%. Worker memory is summed resident set size
(RSS) across the tree, in bytes. Shared pages can be counted by multiple
processes. These are process resource measurements, not WASM-only memory or
machine-wide utilization. CPU sampling can miss subprocesses that start and
exit entirely between samples. Failed measurements are recorded as unavailable
with null values and errors, rather than as zero usage.

Native workers include the provider and its descendants. Browser workers now
use one dedicated browser instance per provider, including that browser's
subprocesses; the local WebDriver service is excluded. This changes browser
memory overhead compared with the previous shared-browser/tab setup, so rerun
baselines before comparing resource or scaling results. The harness monitors
only the local processes it launches.

Grafana includes scheduling latency, queue depth, per-worker CPU and memory,
and failure-rate panels. Failure rate includes submission errors, timeouts,
incorrect results, and broker-reported failures, divided by recorded attempts.

## Offline report after a run

The harness automatically generates `report.html` in the experiment directory
after each benchmark, including failed or interrupted experiments. It prints
the report path after saving the measurements. Report generation failures are
reported separately and do not change the benchmark's outcome.

Generate or refresh a report from an existing experiment directory:

```bash
python -m benchmarks.harness.report \
    benchmark-results/primes-browser-scaling-20261029T123623.212142Z
```

Open the generated `report.html` in your browser. It embeds Plotly and all
chart data, so it works offline and can be shared as one file. The chart
library is compressed, and timelines render only the selected run. Use a
current Chrome, Firefox, Edge, or Safari with gzip DecompressionStream
support. Prometheus, Grafana, the broker, and providers do not need to be
running. Install updated dependencies with
`pip install -r benchmarks/requirements.txt` first.

The report heading is a dropdown listing generated reports in sibling
experiment folders. Selecting an experiment opens its report immediately.
Generating a report also updates the dropdowns in existing reports that
support it, so newly generated experiments become available there too.
Relative links support local files and reports served together over HTTP.

Use **Open experiment folder** to open a report outside that list. Choose
the experiment folder containing `report.html`; the report opens locally
without a server. For older experiments without an HTML report, generate
one with the command above first.

The report shows throughput, median latency, and p95 latency versus worker
count, with one point per repetition and a colour per task. Only finished
measurements enter the scaling charts. A table preserves sample/failure counts
and distinguishes successful window completions from drain completions.

In custom plots, select **Task average** on X to show the arithmetic mean of
each selected Y metric across completed repetitions. Tasks, runtimes, worker
counts, and client counts remain separate. Repetitions have equal weight;
missing metric values are skipped. For example, averaging per-run medians
does not calculate the median of all underlying jobs.

Each custom plot has an **Export for LaTeX** button. It downloads a PGFPlots
figure as `benchmark-figure.tex`, preserving visible series, selected metrics,
and axis ranges. Add `\usepackage{pgfplots}` and
`\pgfplotsset{compat=1.18}` to your document preamble, then include the file
with `\input{benchmark-figure.tex}`. Edit its caption and label for your thesis.

Custom tables let you select any recorded summary fields as columns, filter
tasks and runtimes, and show individual repetitions or task averages. Tables
use alternating row colors. Choose decimal precision and a caption, then use
**Export for LaTeX** to download `benchmark-table.tex`. The export includes
the selected columns and filtered rows, with the caption below the table.
Add `\usepackage{booktabs}`, `\usepackage[table]{xcolor}`, and
`\usepackage{graphicx}` to your preamble and include the table with
`\input{benchmark-table.tex}`. Each added table has independent settings.

Use the run selector for job-latency and cumulative-completion timelines.
Orange points mark successful drain completions, red points mark failures,
and a dashed line marks the measurement-window boundary. Timeline positions
use recorded wall-clock timestamps; latency values use monotonic elapsed time.

The **Custom plots** section lets you pick X, left Y, an optional right Y,
and scatter, line, or bar style. Changes redraw the plot immediately in the
browser, offline. Choose `workers` and `computation_median_seconds` for
worker count versus computation time, or `task` on X for named workloads.
The task selector can restrict the plot to one workload. Numeric metrics
include computation, throughput, latency, queue depth, CPU, and memory when
available. Each point represents one completed run; missing values are
skipped. The optional second Y-axis has an independent scale.
Use **Add plot** to create as many independent plots as you need, and
**Remove plot** to delete any plot. Plot selections last until the page is
reloaded.

Failed and partial experiments are supported: the report displays the saved
experiment status, available samples, unfinished runs, and missing planned
combinations. An incomplete last JSONL record is ignored. Statistics are
recomputed from the saved samples, using the harness's existing definitions.
Regenerate the report to refresh a snapshot taken during a run.

Choose another destination with `--output /tmp/benchmark-report.html`.
The report command leaves measurement artifacts unchanged and writes only
the HTML report.

## Plot selected metrics

Pass an experiment directory followed by X and Y field names from its run
`summary.json` files. An optional third field uses the right Y-axis; the
second field uses the left Y-axis. Choose `--type scatter` (the default),
`--type line`, or `--type bar`:

```bash
python -m benchmarks.plot benchmark-results/YOUR-EXPERIMENT \
    workers computation_median_seconds

python -m benchmarks.plot benchmark-results/YOUR-EXPERIMENT \
    workers computation_median_seconds throughput_jobs_per_second --type line
```

Use `task` as X to compare named workloads, or other summary fields such as
`concurrent_clients`, `median_seconds`, `p95_seconds`, and
`batch_completion_seconds`. Time fields ending in `_seconds` use seconds.
An unknown field prints the available names.

Each point is a saved run. With two Y-axes, colours match each metric to its
axis and marker shapes distinguish run groups. With one Y-axis, colours
distinguish groups. Groups use the remaining task, browser, worker-count,
and client-count combinations. Missing values are skipped. Lines connect
points in X order; repetitions are kept separately, without averaging or
error bars. The two Y-axis scales are independent.

The command saves HTML and prints its path. Override the path with
`--output /tmp/my-plot.html`. The HTML works offline using the adjacent
`plotly.min.js`; keep that file alongside the HTML when sharing it.

## Tests

```bash
python -m unittest discover -s benchmarks/tests -v
```

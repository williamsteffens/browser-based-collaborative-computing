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
      expected_stdout:
        - example-jobs/primes/c++/expected/1000.txt
        - example-jobs/primes/c++/expected/10000.txt
        - example-jobs/primes/c++/expected/100000.txt
        - example-jobs/primes/c++/expected/1000000.txt
```

Names and argument arrays pair by position and must have the same nonzero
length. Each inner argument array contains all arguments for that task.
`expected_stdout` can be an array of the same length, paired by position,
or a single file shared by every task. Other fields are shared. Grouped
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

The only implemented transport is `http-polling`. Future provider transports
can be selected here once implemented; Locust's submission traffic can remain
HTTP while the actual provider transport varies.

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
distributed experiments. Browser polling currently sleeps one second between
some operations and recreates its execution worker per job; interpret small
workload latency and warmup effects accordingly. Reusing an experiment name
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

Generate an interactive report from an existing experiment directory:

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

The report shows throughput, median latency, and p95 latency versus worker
count, with one point per repetition and a colour per task. Only finished
measurements enter the scaling charts. A table preserves sample/failure counts
and distinguishes successful window completions from drain completions.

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

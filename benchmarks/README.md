# Benchmark harness

Run each task against each worker count, repeated independently, using Locust
to generate client load. Browser workers are real Playwright-controlled
providers; native workers are separate provider processes. Prometheus scrapes
the Python runner and Grafana ships with a provisioned dashboard.

## Setup

From the repository root:

```bash
python3 -m venv .venv
. .venv/bin/activate
pip install -r benchmarks/requirements.txt
python -m playwright install chromium
cargo build --release -p broker -p provider
npm --prefix apps/provider/web ci
npm --prefix apps/provider/web run build
```

The example uses the checked-in primes module. For a native-only experiment,
set `providers.kind: native`; the browser build and installation are optional.
Builds happen explicitly before the experiment and are never timed.

## Run with Prometheus and Grafana

```bash
docker compose -f benchmarks/monitoring/compose.yml up -d
python -m benchmarks.harness --config benchmarks/configs/scaling.yml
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

See [configs/scaling.yml](configs/scaling.yml) for a complete example. Validate
without starting processes:

```bash
python -m benchmarks.harness \
    --config benchmarks/configs/scaling.yml --validate
```

Paths inside YAML resolve from the repository root. Unknown keys, unavailable
input files, unsupported transports, and incompatible tasks fail validation.

`workers: [1, 2, 4, 8]` and two `tasks` with `repetitions: 3` produce 24 runs.
Runs execute sequentially, each with a fresh broker and fresh providers. Each
run warms up, drains warmup jobs, measures load, drains outstanding jobs, and
cleans up its processes. Failed warmups or measured jobs stop the experiment
with a nonzero exit status and retain available samples and logs.

Press Ctrl+C or send SIGTERM to stop gracefully. The harness stops new job
submissions, lets active client attempts finish within their job timeout, and
then closes its providers and managed broker. Partial samples and logs remain;
the manifest records `interrupted`, and the process exits with code 130 for
Ctrl+C or 143 for SIGTERM. An interrupted phase gets no completed summary.
Repeated stop signals are ignored during cleanup. Broker jobs abandoned by
timed-out clients may still be unfinished when providers are closed.

`load.users` is the number of concurrent submitting clients, independent of
compute-worker counts and Locust's own distributed-worker terminology. Each
client has at most one outstanding job. The duration includes the user ramp;
choose a spawn rate and duration that allow the desired concurrency to be
reached. Warmup and measurement use separate Locust processes, with the same
providers kept alive between them.

`broker.managed: false` connects to an existing broker and still launches the
specified providers. The broker must have no registered providers, and only
one task/count/repetition is supported in this mode because broker state and
provider registrations cannot be reset through the current API. The harness
never terminates an external broker. Existing job state appears in its status
metrics. Prefer managed mode for experiments.

The only implemented transport is `http-polling`. Future provider transports
can be selected here once implemented; Locust's submission traffic can remain
HTTP while the actual provider transport varies.

### Workload types

Numeric RPC tasks use `module`, `function`, `arguments`, and `expected_value`,
as shown in the example config. Equality checks are exact; use deterministic
results (for example integer prime counts).

WASI Preview 2 tasks use a component module and binary stdin/stdout files:

```yaml
tasks:
    - name: add
      execution: wasi_command
      module: example-jobs/add/rust/target/wasm32-wasip2/release/add.wasm
      args: []
      stdin: benchmarks/inputs/add.txt
      expected_stdout: benchmarks/expected/add.txt
```

Build the component and supply these input/output files before validation.
The runner compares stdout byte for byte and requires exit code zero.

Native providers also support builtins:

```yaml
providers:
    kind: native
tasks:
    - name: vector-add
      execution: builtin
      workload: vector_add
      parameters:
          a: [1, 2]
          b: [3, 4]
      expected_value:
          values: [4, 6]
```

## Measurements and artifacts

Each experiment creates a timestamped directory under `benchmark-results/`:

```text
manifest.json
summary.csv
primes-small-1w-r1/
    broker.log
    warmup.jsonl
    warmup-locust.json
    measured.jsonl
    measured-locust.json
    measured-plan.json
    summary.json
```

Native provider logs are saved alongside the broker log. The manifest records
the resolved configuration, Git revision, input/module/output SHA-256 hashes,
platform, dependency versions, and browser version when applicable. Plans
preserve the exact submitted contract.

- Job latency starts before submission (or uploads when enabled) and ends
  after output retrieval and validation. It uses a monotonic clock.
- `submit_seconds` isolates the submission request; `terminal_seconds` ends
  when polling observes a terminal status. Polling adds observation delay.
- `include_uploads: false` uploads module/input outside the measured phase.
  Enabling it includes broker uploads per job; provider fetching is always
  part of the job. Repeated content hashes can still benefit from caching.
- WASI requires `include_output_download: true` for correctness validation.
  Numeric RPC and builtin results already arrive in the status response.
- Throughput counts successful, validated completions inside the measurement
  window divided by its configured duration. Drain successes are separate.
- Median and nearest-rank p95 use all successful measured-phase jobs,
  including drain completions. Failures remain in raw samples and counts.
- Each job has a client deadline. A deadline does not cancel broker work;
  failed runs stop and tear down the managed stack.

Grafana shows successful completion rate, observed latency histograms,
failures, online providers, broker job-state counts, and probe health. Labels
include experiment, task, worker count, and repetition; individual job IDs
remain in JSONL. Warmup job samples are excluded from job counters/histograms,
but broker state snapshots include warmup jobs. Snapshot collection reads the
full `/jobs/status` API; increase `monitoring.interval_seconds` if this adds
significant overhead at high job counts.

Dashboard latency quantiles are bucket estimates. Raw samples and summary CSV
provide exact per-run analysis. Metrics do not separate execution time from
queueing or measure host CPU/memory; that needs provider instrumentation or a
host exporter. HTTP timings in Locust JSON include all requests and a separate
`JOB` entry; do not interpret their combined total as job throughput.

Local tabs share one machine's resources. Record machine/network topology for
distributed experiments. Browser polling currently sleeps one second between
some operations and recreates its execution worker per job; interpret small
workload latency and warmup effects accordingly. Reusing an experiment name
reuses metric label sets, so compare reruns by time range or distinct names.

## Offline report after a run

Generate an interactive report from an existing experiment directory:

```bash
python -m benchmarks.harness.report \
    benchmark-results/primes-browser-scaling-20261029T123623.212142Z
```

Open the generated `report.html` in your browser. It embeds Plotly and all
chart data, so it works offline and can be shared as one file. Prometheus,
Grafana, the broker, and providers do not need to be running. Install updated
dependencies with `pip install -r benchmarks/requirements.txt` first.

The report shows throughput, median latency, and p95 latency versus worker
count, with one point per repetition and a colour per task. Only finished
measurements enter the scaling charts. A table preserves sample/failure counts
and distinguishes successful window completions from drain completions.

Use the run selector for job-latency and cumulative-completion timelines.
Orange points mark successful drain completions, red points mark failures,
and a dashed line marks the measurement-window boundary. Timeline positions
use recorded wall-clock timestamps; latency values use monotonic elapsed time.

Failed and partial experiments are supported: the report displays the saved
experiment status, available samples, unfinished runs, and missing planned
combinations. An incomplete last JSONL record is ignored. Statistics are
recomputed from the saved samples, using the harness's existing definitions.
Regenerate the report to refresh a snapshot taken during a run.

Choose another destination with `--output /tmp/benchmark-report.html`.
The report command leaves measurement artifacts unchanged and writes only
the HTML report.

## Tests

```bash
python -m unittest discover -s benchmarks/tests -v
```

"""Execute each task / provider count / repetition in isolation."""

import argparse
import csv
import hashlib
import itertools
import json
import platform
import signal
import subprocess
import sys
import time
from contextlib import contextmanager
from datetime import datetime, timezone
from importlib.metadata import version
from pathlib import Path

from .churn import (
    Churn, read_events, schedule, summarize_churn, timeline,
)
from .client import get_json, prepare, request
from .config import ROOT, load_config
from .metrics import Metrics, consume
from .results import (
    read_samples, summarize, summarize_system, summarize_traffic,
    write_summary,
)
from .stack import Stack


class ShutdownRequested(KeyboardInterrupt):
    def __init__(self, signum):
        self.signum = signum
        super().__init__(signal.Signals(signum).name)


@contextmanager
def shutdown_signals():
    def stop(signum, frame):
        # Let the first signal start cleanup without subsequent interruptions.
        for shutdown_signal in (signal.SIGINT, signal.SIGTERM):
            signal.signal(shutdown_signal, signal.SIG_IGN)
        print("Stopping harness; draining active clients...", flush=True)
        raise ShutdownRequested(signum)

    previous = {
        signum: signal.signal(signum, stop)
        for signum in (signal.SIGINT, signal.SIGTERM)
    }
    try:
        yield
    finally:
        for signum, handler in previous.items():
            signal.signal(signum, handler)


def read_traffic(base):
    """Broker byte counters, or None for a broker without /traffic."""
    try:
        return get_json(base, "/traffic")
    except Exception:
        return None


def phase(
    config,
    task,
    directory,
    name,
    duration,
    stack,
    metrics,
    labels,
    clients,
    jobs_per_run=None,
    churn=None,
):
    samples_path = directory / f"{name}.jsonl"
    samples_path.touch()
    payload = None
    if not config.measurement.include_uploads:
        payload = prepare(task, lambda path, data: json.loads(request(
            config.broker.url, path, raw=data,
        )))
    plan = {
        "broker": config.broker.url,
        "task": task,
        "payload": payload,
        "experiment": config.experiment.model_dump(),
        "concurrent_clients": clients,
        "browser": labels[-1],
        "jobs_per_run": jobs_per_run,
        "duration": duration,
        "measurement": config.measurement.model_dump(),
        "samples": str(samples_path),
        "stats": str(directory / f"{name}-locust.json"),
    }
    if churn is not None:
        plan["started_marker"] = str(churn.marker)
    plan_path = directory / f"{name}-plan.json"
    plan_path.write_text(json.dumps(plan, indent=4))
    timeout = config.experiment.job_timeout_seconds
    budget = duration if duration is not None else jobs_per_run * timeout
    limit = time.monotonic() + budget + timeout + 15
    next_probe = 0
    stack.resource_monitor.sample()
    with (
        (directory / f"{name}-system.jsonl").open("w", buffering=1) as system,
        (directory / f"{name}-locust.log").open("w") as logs,
    ):
        def snapshot():
            sample = metrics.snapshot(
                labels, config.broker.url, stack.resource_monitor.sample(),
            )
            system.write(json.dumps(sample) + "\n")

        # Keep gevent monkey-patching isolated from orchestration.
        process = subprocess.Popen(
            [
                sys.executable,
                "-m",
                "benchmarks.harness.load",
                str(plan_path)
            ],
            cwd=ROOT, 
            stdout=logs,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        try:
            with samples_path.open() as stream:
                try:
                    while process.poll() is None:
                        if churn is not None:
                            churn.tick()
                        stack.check()
                        consume(stream, lambda sample: (
                            metrics.observe(labels, sample)
                            if name == "measured" else None
                        ))
                        now = time.monotonic()
                        if now >= next_probe:
                            snapshot()
                            next_probe = (
                                now + config.monitoring.interval_seconds
                            )
                        if now > limit:
                            raise TimeoutError(
                                "load process exceeded phase deadline"
                            )
                        time.sleep(0.1)
                except KeyboardInterrupt:
                    if process.poll() is None:
                        process.terminate()
                        try:
                            process.wait(timeout=(
                                config.experiment.job_timeout_seconds + 5
                            ))
                        except subprocess.TimeoutExpired:
                            process.kill()
                            process.wait()
                    raise
                finally:
                    snapshot()
                    consume(stream, lambda sample: (
                        metrics.observe(labels, sample)
                        if name == "measured" else None
                    ))
            if process.returncode:
                raise RuntimeError(f"Locust phase failed; see {logs.name}")
        finally:
            Stack.stop_process(process)
            if churn is not None:
                churn.close()
                # Name providers that joined mid-run in the attempt log.
                try:
                    stack.save_providers()
                except (OSError, ValueError) as error:
                    print(f"Could not refresh providers: {error}",
                          file=sys.stderr, flush=True)
            stack.save_attempts(name, read_samples(samples_path))
    return read_samples(samples_path)


THROUGHPUT_BIN_SECONDS = 5


def churn_summary(directory, samples, stats, providers):
    """EC5 figures, plus a throughput timeline for plotting."""
    attempts_path = directory / "measured-attempts.jsonl"
    attempts = (
        read_samples(attempts_path) if attempts_path.is_file() else []
    )
    events = read_events(directory / "measured-churn.jsonl")
    rows = timeline(samples, stats["started_at"], THROUGHPUT_BIN_SECONDS)
    with (directory / "measured-throughput.csv").open(
        "w", newline="",
    ) as output:
        writer = csv.DictWriter(output, fieldnames=[
            "start_seconds", "completed", "jobs_per_second",
        ])
        writer.writeheader()
        writer.writerows(rows)
    (directory / "measured-churn-events.csv").write_text(
        "elapsed_seconds,action,provider\n" + "".join(
            f"{event['time'] - stats['started_at']:.3f},"
            f"{event['action']},{event['provider']}\n"
            for event in events if not event["skipped"]
        )
    )
    return summarize_churn(samples, events, attempts, providers)


dependencies = {
    "locust",
    "selenium",
    "websocket-client",
    "prometheus-client",
    "PyYAML",
    "pydantic",
    "psutil",
}

def metadata(config):
    # Print the git revision and artifact hashes to the manifest so we can
    # trace back to the exact code and inputs used for a benchmark run
    revision = subprocess.run(
        ["git", "rev-parse", "HEAD"], cwd=ROOT,
        capture_output=True, text=True, check=False,
    ).stdout.strip()
    artifacts = {}
    for task in config.tasks:
        for field in ("module", "stdin", "expected_stdout"):
            path = getattr(task, field)
            if path:
                artifacts[path] = hashlib.sha256(
                    (ROOT / path).read_bytes(),
                ).hexdigest()
    return {
        "config": config.model_dump(), "git_revision": revision,
        "artifact_sha256": artifacts,
        "python": sys.version, "platform": platform.platform(),
        "dependencies": {
            name: version(name) for name in dependencies | (
                {"docker"} if config.execution.backend == "docker" else set()
            )
        },
        "started_at": time.time(), "status": "running",
    }


def execute(config):
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S.%fZ")
    
    directory = ROOT / config.output.directory / f"{config.name}-{stamp}"
    directory.mkdir(parents=True)
    
    manifest = metadata(config)
    manifest_path = directory / "manifest.json"
    manifest_path.write_text(json.dumps(manifest, indent=4))
    
    print(f"Results: {directory}", flush=True)
    metrics = None
    docker_client = None
    try:
        if config.execution.backend == "docker":
            from .docker_backend import prepare_docker

            docker_client, manifest["docker"] = prepare_docker(
                config, directory,
            )
            manifest_path.write_text(json.dumps(manifest, indent=4))
        metrics = Metrics(config.monitoring)
        matrix = itertools.product(
            config.tasks,
            config.experiment.workers,
            config.experiment.concurrent_clients,
            range(1, config.experiment.repetitions + 1),
            config.providers.runtimes,
        )
        for task, workers, clients, repetition, browser in matrix:
            name = (
                f"{browser}-{task.name}-{workers}w-{clients}c-r{repetition}"
            )
            run_directory = directory / name
            run_directory.mkdir()
            labels = (
                config.name, task.name, str(workers), str(clients),
                str(repetition), browser,
            )
            print(f"Running {name}", flush=True)
            metrics.begin(labels)
            try:
                if docker_client is not None:
                    from .docker_backend import DockerStack

                    stack_context = DockerStack(
                        config, workers, run_directory, browser,
                        docker_client, manifest["docker"],
                    )
                    manifest.setdefault("docker_runs", {})[name] = (
                        f"{name}/containers.json"
                    )
                else:
                    stack_context = Stack(
                        config, workers, run_directory, browser=browser,
                    )
                with stack_context as stack:
                    metrics.provider_names = stack.provider_map
                    if stack.browsers:
                        manifest.setdefault("browser_versions", {})[name] = [
                            driver.capabilities.get("browserVersion")
                            for driver in stack.browsers
                        ]
                    task_data = task.model_dump()
                    
                    # Warmup phase is optional, but if configured,
                    # it runs before the measured phase to stabilize the system.
                    if config.experiment.warmup_seconds:
                        warmup = phase(
                            config, task_data, run_directory, "warmup",
                            config.experiment.warmup_seconds,
                            stack, metrics, labels, clients,
                        )
                        if not warmup or (
                            not config.experiment.continue_on_job_failure
                            and any(not sample["success"] for sample in warmup)
                        ):
                            raise RuntimeError("warmup failed; inspect samples")
                        # Client timeouts do not cancel broker work.
                        stack.wait(
                            lambda: all(
                                isinstance(status, dict)
                                and (
                                    "Completed" in status or "Failed" in status
                                )
                                for status in get_json(
                                    config.broker.url, "/jobs/status",
                                ).values()
                            ),
                            timeout=config.experiment.job_timeout_seconds,
                        )
                    
                    # Measured phase
                    churn = None
                    if config.experiment.churn:
                        churn = Churn(
                            stack, schedule(config.experiment.churn),
                            run_directory / "measured-churn.jsonl",
                        )
                    traffic_before = read_traffic(config.broker.url)
                    stack.start_traces()
                    try:
                        samples = phase(
                            config, task_data, run_directory, "measured",
                            config.experiment.duration_seconds,
                            stack, metrics, labels, clients,
                            config.experiment.jobs_per_run,
                            **({"churn": churn} if churn else {}),
                        )
                    finally:
                        stack.stop_traces()
                    traffic_after = read_traffic(config.broker.url)
                    stats = json.loads(
                        (run_directory / "measured-locust.json").read_text()
                    )
                    summary = {
                        "task": task.name,
                        "browser": browser,
                        "workers": workers,
                        "concurrent_clients": clients,
                        "repetition": repetition,
                        "batch_completion_seconds": (
                            stats["batch_completion_seconds"]
                        ),
                        **summarize(samples, stats["window_seconds"]),
                        **summarize_system(read_samples(
                            run_directory / "measured-system.jsonl",
                        )),
                        **summarize_traffic(traffic_before, traffic_after),
                    }
                    if churn is not None:
                        summary.update(churn_summary(
                            run_directory, samples, stats, stack.provider_map,
                        ))

                    write_summary(directory / "summary.csv", summary)
                    (run_directory / "summary.json").write_text(
                        json.dumps(summary, indent=4),
                    )
                    if not samples or (
                        summary["failures"]
                        and not config.experiment.continue_on_job_failure
                    ):
                        raise RuntimeError(
                            "measured run failed; inspect samples"
                        )
            finally:
                metrics.providers.labels(*labels).set(0)
                metrics.active.labels(*labels).set(0)
        manifest["status"] = "complete"
    except KeyboardInterrupt as error:
        manifest.update(status="interrupted", error=str(error))
        raise
    except BaseException as error:
        manifest.update(status="failed", error=str(error))
        raise
    finally:
        if docker_client is not None:
            docker_client.close()
        manifest["finished_at"] = time.time()
        manifest_path.write_text(json.dumps(manifest, indent=4))
        try:
            from .report import report

            print(f"Report: {report(directory)}", flush=True)
        except Exception as error:
            print(f"Could not generate report: {error}", file=sys.stderr,
                  flush=True)
        # Give Prometheus time to scrape final values before exporter shutdown.
        if metrics is not None:
            try:
                time.sleep(config.monitoring.final_scrape_seconds)
            finally:
                metrics.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", type=Path, required=True)
    parser.add_argument("--validate", action="store_true")
    args = parser.parse_args()
    config = load_config(args.config)
    if args.validate:
        print(json.dumps(config.model_dump(), indent=4))
        return
    with shutdown_signals():
        try:
            execute(config)
        except KeyboardInterrupt as error:
            print("Harness stopped; partial results saved.", flush=True)
            raise SystemExit(128 + getattr(error, "signum", signal.SIGINT))


if __name__ == "__main__":
    main()

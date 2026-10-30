"""Execute each task / provider count / repetition in isolation."""

import argparse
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

from .client import prepare, request
from .config import ROOT, load_config
from .metrics import Metrics, consume
from .results import read_samples, summarize, write_summary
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


def phase(
    config,
    task,
    directory,
    name,
    duration,
    stack,
    metrics,
    labels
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
        "load": config.load.model_dump(),
        "duration": duration,
        "measurement": config.measurement.model_dump(),
        "samples": str(samples_path),
        "stats": str(directory / f"{name}-locust.json"),
    }
    plan_path = directory / f"{name}-plan.json"
    plan_path.write_text(json.dumps(plan, indent=4))
    limit = time.monotonic() + duration + config.load.job_timeout_seconds + 15
    next_probe = 0
    with (directory / f"{name}-locust.log").open("w") as logs:
        # Start a separate process to run the load phase in isolation using Locust, 
        # so that we can measure the system under test without interference 
        # from the harness itself.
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
                        stack.check()
                        consume(stream, lambda sample: (
                            metrics.observe(labels, sample)
                            if name == "measured" else None
                        ))
                        now = time.monotonic()
                        if now >= next_probe:
                            metrics.snapshot(labels, config.broker.url)
                            next_probe = now + config.monitoring.interval_seconds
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
                                config.load.job_timeout_seconds + 5
                            ))
                        except subprocess.TimeoutExpired:
                            process.kill()
                            process.wait()
                    raise
                finally:
                    consume(stream, lambda sample: (
                        metrics.observe(labels, sample)
                        if name == "measured" else None
                    ))
            if process.returncode:
                raise RuntimeError(f"Locust phase failed; see {logs.name}")
        finally:
            Stack.stop_process(process)
    return read_samples(samples_path)


dependencies = {
    "locust",
    "playwright",
    "prometheus-client",
    "PyYAML",
    "pydantic",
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
            name: version(name) for name in dependencies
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
    try:
        metrics = Metrics(config.monitoring)
        matrix = itertools.product(
            config.tasks,
            config.workers,
            range(1, config.repetitions + 1),
        )
        for task, workers, repetition in matrix:
            name = f"{task.name}-{workers}w-r{repetition}"
            run_directory = directory / name
            run_directory.mkdir()
            labels = (config.name, task.name, str(workers), str(repetition))
            print(f"Running {name}", flush=True)
            metrics.begin(labels)
            try:
                with Stack(config, workers, run_directory) as stack:
                    if stack.pages:
                        manifest["browser_version"] = (
                            stack.pages[0].context.browser.version
                        )
                    task_data = task.model_dump()
                    
                    # Warmup phase is optional, but if configured,
                    # it runs before the measured phase to stabilize the system.
                    if config.load.warmup_seconds:
                        warmup = phase(
                            config, task_data, run_directory, "warmup",
                            config.load.warmup_seconds, stack, metrics, labels,
                        )
                        if not warmup or any(
                            not sample["success"] for sample in warmup
                        ):
                            raise RuntimeError("warmup failed; inspect samples")
                    
                    # Measured phase
                    samples = phase(
                        config, task_data, run_directory, "measured",
                        config.load.duration_seconds, stack, metrics, labels,
                    )
                    metrics.snapshot(labels, config.broker.url)
                    summary = {
                        "task": task.name,
                        "workers": workers,
                        "repetition": repetition,
                        **summarize(samples, config.load.duration_seconds),
                    }
                    
                    write_summary(directory / "summary.csv", summary)
                    (run_directory / "summary.json").write_text(
                        json.dumps(summary, indent=4),
                    )
                    if not samples or summary["failures"]:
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
        manifest["finished_at"] = time.time()
        manifest_path.write_text(json.dumps(manifest, indent=4))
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

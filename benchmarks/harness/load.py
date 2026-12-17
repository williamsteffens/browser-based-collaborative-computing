"""Run one Locust phase in its own gevent-patched process."""

from gevent import monkey

monkey.patch_all()

import json
import signal
import sys
import time
from pathlib import Path

import gevent
from gevent.event import Event
from locust import HttpUser, task
from locust.env import Environment
from locust.exception import StopUser

from .client import check_outcome, prepare


def run(plan_path):
    plan = json.loads(Path(plan_path).read_text())
    load = plan["experiment"]
    duration = plan["duration"]
    job_limit = plan["jobs_per_run"]
    users = plan["concurrent_clients"]
    started = time.time()
    begin_phase = time.monotonic()
    if plan.get("started_marker"):
        # Churn schedules count from here, the same zero as the samples.
        Path(plan["started_marker"]).write_text(repr(started))
    deadline = (
        begin_phase + duration if duration is not None else float("inf")
    )
    submitted = 0
    completed = 0
    last_completion = begin_phase
    aborted = False
    samples = Path(plan["samples"]).open("w", buffering=1)
    stopping = Event()
    phase_done = Event()

    def stop():
        stopping.set()
        phase_done.set()

    handlers = [
        gevent.signal_handler(signum, stop)
        for signum in (signal.SIGINT, signal.SIGTERM)
    ]

    class JobUser(HttpUser):
        host = plan["broker"]

        def call(self, path, payload=None, raw=None):
            remaining = self.job_deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("job exceeded client deadline")
            kwargs = {"timeout": min(5, remaining)}
            if raw is not None:
                kwargs.update(data=raw, headers={
                    "Content-Type": "application/octet-stream",
                })
            elif payload is not None:
                kwargs["json"] = payload
            method = "POST" if raw is not None or payload is not None else "GET"
            # Group dynamic paths to keep Locust statistics bounded.
            name = path
            if path.startswith("/jobs/"):
                name = "/jobs/{id}"
            elif path.startswith("/blobs/"):
                name = "/blobs/{id}"
            response = self.client.request(method, path, name=name, **kwargs)
            response.raise_for_status()
            return response

        @task
        def execute(self):
            nonlocal submitted, completed, aborted, last_completion
            if (stopping.is_set() or aborted
                    or time.monotonic() >= deadline
                    or (job_limit is not None and submitted >= job_limit)):
                raise StopUser()
            # Reserve an attempt before yielding to another client.
            submitted += 1
            sample = {
                "started_at": time.time(), "job_id": None,
                "success": False, "error": None, "output_bytes": 0,
                "scheduling_latency_seconds": None,
                "computation_seconds": None,
                "phase_timings": None, "client_upload_seconds": 0.0,
                "client_result_seconds": None,
                "provider_id": None, "work_id": None,
                "work_units": plan["task"].get("work_units", 1),
                "work_unit": plan["task"].get("work_unit", "jobs"),
            }
            begin = time.perf_counter()
            self.job_deadline = (
                time.monotonic() + load["job_timeout_seconds"]
            )
            timer = gevent.Timeout.start_new(
                load["job_timeout_seconds"],
                TimeoutError("job exceeded client deadline"),
            )
            error = None
            try:
                payload = plan["payload"]
                if plan["measurement"]["include_uploads"]:
                    upload_started = time.perf_counter()
                    payload = prepare(
                        plan["task"],
                        lambda path, data: self.call(path, raw=data).json(),
                    )
                    sample["client_upload_seconds"] = (
                        time.perf_counter() - upload_started
                    )
                submit_start = time.perf_counter()
                job = self.call("/jobs", payload=payload).json()
                sample["submit_seconds"] = (
                    time.perf_counter() - submit_start
                )
                sample["job_id"] = job["id"]
                while True:
                    response = self.call(f"/jobs/{job['id']}")
                    sample["provider_id"] = response.headers.get(
                        "x-provider-id",
                    )
                    sample["work_id"] = response.headers.get("x-work-id")
                    timing = response.headers.get(
                        "x-scheduling-latency-seconds",
                    )
                    if timing is not None:
                        sample["scheduling_latency_seconds"] = float(timing)
                    status = response.json()
                    if isinstance(status, dict):
                        result = status.get("Completed", status.get("Failed"))
                        if result is not None:
                            break
                    gevent.sleep(load["status_poll_interval_ms"] / 1000)
                sample["computation_seconds"] = result.get(
                    "computation_seconds",
                )
                sample["phase_timings"] = result.get("phase_timings")
                sample["terminal_seconds"] = time.perf_counter() - begin
                sample["output_bytes"] = check_outcome(
                    plan["task"], result["outcome"],
                    lambda path: self.call(path).content,
                )
                sample["client_result_seconds"] = (
                    time.perf_counter() - begin - sample["terminal_seconds"]
                )
                sample["success"] = "Completed" in status
                if not sample["success"]:
                    raise ValueError("broker marked job failed")
            except Exception as exception:
                error = exception
                sample["success"] = False
                sample["error"] = str(exception)
            finally:
                timer.cancel()
            sample["latency_seconds"] = time.perf_counter() - begin
            sample["finished_at"] = time.time()
            sample["during_window"] = (
                not stopping.is_set()
                and (job_limit is not None or time.monotonic() <= deadline)
            )
            samples.write(json.dumps(sample) + "\n")
            last_completion = time.monotonic()
            completed += 1
            if not sample["success"] and not load["continue_on_job_failure"]:
                aborted = True
                phase_done.set()
            if job_limit is not None and completed == job_limit:
                phase_done.set()
            self.environment.events.request.fire(
                request_type="JOB", name=plan["task"]["name"],
                response_time=sample["latency_seconds"] * 1000,
                response_length=sample["output_bytes"], exception=error,
                context={},
            )

    environment = Environment(user_classes=[JobUser])
    runner = environment.create_local_runner()
    try:
        runner.start(users, spawn_rate=users)
        phase_done.wait(timeout=duration)
        # Stop submissions before draining outstanding attempts.
        deadline = min(deadline, time.monotonic())
        runner.spawning_greenlet.kill()
        drain_deadline = (
            time.monotonic() + load["job_timeout_seconds"] + 2
        )
        while runner.user_count and time.monotonic() < drain_deadline:
            gevent.sleep(0.05)
        if runner.user_count:
            raise TimeoutError("Locust users did not drain")
        elapsed = last_completion - begin_phase
        window = duration if duration is not None and not aborted else elapsed
        Path(plan["stats"]).write_text(json.dumps({
            "started_at": started, "window_seconds": window,
            "batch_completion_seconds": elapsed if job_limit else None,
            "submitted": submitted, "aborted": aborted,
            "interrupted": stopping.is_set(),
            "finished_at": time.time(),
            "requests": environment.stats.serialize_stats(),
            "errors": {
                key: error.to_dict()
                for key, error in environment.stats.errors.items()
            },
        }, indent=4))
    finally:
        try:
            runner.quit()
        finally:
            samples.close()
            for handler in handlers:
                handler.cancel()


if __name__ == "__main__":
    run(sys.argv[1])

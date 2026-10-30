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
    load = plan["load"]
    duration = plan["duration"]
    started = time.time()
    deadline = time.monotonic() + duration
    samples = Path(plan["samples"]).open("w", buffering=1)
    stopping = Event()
    handlers = [
        gevent.signal_handler(signum, stopping.set)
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
            if stopping.is_set() or time.monotonic() >= deadline:
                raise StopUser()
            sample = {
                "started_at": time.time(), "job_id": None,
                "success": False, "error": None, "output_bytes": 0,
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
                    payload = prepare(
                        plan["task"],
                        lambda path, data: self.call(path, raw=data).json(),
                    )
                submit_start = time.perf_counter()
                job = self.call("/jobs", payload=payload).json()
                sample["submit_seconds"] = (
                    time.perf_counter() - submit_start
                )
                sample["job_id"] = job["id"]
                while True:
                    status = self.call(f"/jobs/{job['id']}").json()
                    if isinstance(status, dict):
                        result = status.get("Completed", status.get("Failed"))
                        if result is not None:
                            break
                    gevent.sleep(load["status_poll_interval_ms"] / 1000)
                sample["terminal_seconds"] = time.perf_counter() - begin
                sample["output_bytes"] = check_outcome(
                    plan["task"], result["outcome"],
                    lambda path: self.call(path).content,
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
                not stopping.is_set() and time.monotonic() <= deadline
            )
            samples.write(json.dumps(sample) + "\n")
            self.environment.events.request.fire(
                request_type="JOB", name=plan["task"]["name"],
                response_time=sample["latency_seconds"] * 1000,
                response_length=sample["output_bytes"], exception=error,
                context={},
            )

    environment = Environment(user_classes=[JobUser])
    runner = environment.create_local_runner()
    try:
        runner.start(load["users"], spawn_rate=load["spawn_rate"])
        stopping.wait(timeout=duration)
        # Stop the ramp so it cannot create users during the drain.
        runner.spawning_greenlet.kill()
        drain_deadline = (
            time.monotonic() + load["job_timeout_seconds"] + 2
        )
        while runner.user_count and time.monotonic() < drain_deadline:
            gevent.sleep(0.05)
        if runner.user_count:
            raise TimeoutError("Locust users did not drain")
        Path(plan["stats"]).write_text(json.dumps({
            "started_at": started, "window_seconds": duration,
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

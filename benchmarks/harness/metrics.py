"""Expose live benchmark samples and sampled broker state to Prometheus."""

import json

from prometheus_client import (
    CollectorRegistry, Counter, Gauge, Histogram, start_http_server,
)

from .client import get_json


LABELS = ("experiment", "task", "workers", "repetition")


class Metrics:
    def __init__(self, settings):
        self.registry = CollectorRegistry()
        self.jobs = Counter(
            "bbcc_benchmark_jobs", "Observed terminal job samples",
            LABELS + ("outcome", "period"), registry=self.registry,
        )
        self.latency = Histogram(
            "bbcc_benchmark_job_seconds", "Successful observed job latency",
            LABELS, registry=self.registry,
            buckets=(0.01, 0.05, 0.1, 0.25, 0.5, 1, 2, 5, 10, 30, 60, 120),
        )
        self.state = Gauge(
            "bbcc_benchmark_broker_jobs", "Sampled broker job state",
            LABELS + ("state",), registry=self.registry,
        )
        self.providers = Gauge(
            "bbcc_benchmark_providers", "Sampled online providers", LABELS,
            registry=self.registry,
        )
        self.probe = Gauge(
            "bbcc_benchmark_broker_probe_success",
            "Whether the latest broker status probe succeeded", LABELS,
            registry=self.registry,
        )
        self.active = Gauge(
            "bbcc_benchmark_run_active", "Currently running experiment",
            LABELS, registry=self.registry,
        )
        self.server, self.thread = start_http_server(
            settings.port, addr=settings.host, registry=self.registry,
        )

    def begin(self, labels):
        for outcome in ("success", "failure"):
            for period in ("window", "drain"):
                self.jobs.labels(*labels, outcome, period).inc(0)
        self.latency.labels(*labels)
        self.active.labels(*labels).set(1)

    def observe(self, labels, sample):
        outcome = "success" if sample["success"] else "failure"
        period = "window" if sample["during_window"] else "drain"
        self.jobs.labels(*labels, outcome, period).inc()
        if sample["success"]:
            self.latency.labels(*labels).observe(sample["latency_seconds"])

    def snapshot(self, labels, base):
        try:
            statuses = get_json(base, "/jobs/status").values()
            providers = get_json(base, "/providers/status")
            counts = dict.fromkeys(("Queued", "Running", "Completed",
                                    "Failed"), 0)
            for status in statuses:
                state = (
                    status if isinstance(status, str) else next(iter(status))
                )
                counts[state] += 1
            for state, count in counts.items():
                self.state.labels(*labels, state).set(count)
            self.providers.labels(*labels).set(sum(
                provider["status"] == "Online" for provider in providers
            ))
            self.probe.labels(*labels).set(1)
        except (OSError, ValueError, KeyError, TypeError):
            self.probe.labels(*labels).set(0)

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)


def consume(stream, callback):
    """Do not consume a JSONL record until the writer finishes its line."""
    while True:
        position = stream.tell()
        line = stream.readline()
        if not line.endswith("\n"):
            stream.seek(position)
            return
        callback(json.loads(line))

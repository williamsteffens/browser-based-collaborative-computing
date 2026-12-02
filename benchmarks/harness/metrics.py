"""Expose live benchmark samples and sampled broker state to Prometheus."""

import json
import time

from prometheus_client import (
    CollectorRegistry, Counter, Gauge, Histogram, start_http_server,
)

from .client import get_json


LABELS = (
    "experiment", "task", "workers", "concurrent_clients", "repetition",
    "browser",
)


class Metrics:
    def __init__(self, settings):
        self.provider_names = {}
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
        self.computation = Histogram(
            "bbcc_benchmark_computation_seconds",
            "Successful provider entry-point elapsed time",
            LABELS, registry=self.registry,
            buckets=(0.00001, 0.0001, 0.001, 0.01, 0.1, 1, 10, 60, 120),
        )
        self.scheduling = Histogram(
            "bbcc_benchmark_scheduling_seconds",
            "Broker acceptance to first assignment",
            LABELS, registry=self.registry,
            buckets=(0.001, 0.01, 0.1, 0.5, 1, 2, 5, 10, 30, 60, 120),
        )
        worker_labels = LABELS + ("worker",)
        self.cpu = Gauge(
            "bbcc_benchmark_worker_cpu_percent",
            "Process-tree or container CPU percent; 100 is one core",
            worker_labels, registry=self.registry,
        )
        self.memory = Gauge(
            "bbcc_benchmark_worker_memory_rss_bytes",
            "Provider process-tree summed resident memory",
            worker_labels, registry=self.registry,
        )
        self.resources_available = Gauge(
            "bbcc_benchmark_worker_resources_available",
            "Whether the latest provider resource sample succeeded",
            worker_labels, registry=self.registry,
        )
        self.container_gauges = {
            field: Gauge(
                f"bbcc_benchmark_worker_{field}", description,
                worker_labels, registry=self.registry,
            ) for field, description in (
                ("container_memory_bytes", "Container memory including cache"),
                ("memory_limit_bytes", "Applied container hard memory limit"),
                ("cpu_quota_percent", "CPU usage as percent of CPU quota"),
                ("memory_limit_percent", "Memory as percent of hard limit"),
                ("throttled_periods_percent",
                 "Percent of CPU scheduling periods throttled in interval"),
                ("throttled_seconds", "Cumulative CPU throttled seconds"),
                ("oom_killed", "Docker reports container was OOM killed"),
            )
        }
        self.provider_jobs = Counter(
            "bbcc_benchmark_provider_validated_jobs",
            "Validated job completions by provider", LABELS + ("provider",),
            registry=self.registry,
        )
        self.provider_work = Counter(
            "bbcc_benchmark_provider_validated_work_units",
            "Validated useful work by provider and unit",
            LABELS + ("provider", "unit"), registry=self.registry,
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
        self.provider_names = {}
        for outcome in ("success", "failure"):
            for period in ("window", "drain"):
                self.jobs.labels(*labels, outcome, period).inc(0)
        self.latency.labels(*labels)
        self.active.labels(*labels).set(1)

    def observe(self, labels, sample):
        outcome = "success" if sample["success"] else "failure"
        period = "window" if sample["during_window"] else "drain"
        self.jobs.labels(*labels, outcome, period).inc()
        scheduling = sample.get("scheduling_latency_seconds")
        if scheduling is not None:
            self.scheduling.labels(*labels).observe(scheduling)
        if sample["success"]:
            provider = sample.get("provider_id")
            if provider and sample["during_window"]:
                provider = self.provider_names.get(provider, provider)
                self.provider_jobs.labels(*labels, provider).inc()
                self.provider_work.labels(
                    *labels, provider, sample.get("work_unit", "jobs"),
                ).inc(sample.get("work_units", 1))
            computation = sample.get("computation_seconds")
            if computation is not None:
                self.computation.labels(*labels).observe(computation)
            self.latency.labels(*labels).observe(sample["latency_seconds"])

    def snapshot(self, labels, base, resources=()):
        sample = {
            "sampled_at": time.time(),
            "broker_available": False, "queue_depth": None,
            "job_states": None, "workers": list(resources),
        }
        for worker in sample["workers"]:
            values = (*labels, worker["worker"])
            self.resources_available.labels(*values).set(worker["available"])
            self.cpu.labels(*values).set(
                worker["cpu_percent"]
                if worker["cpu_percent"] is not None else float("nan")
            )
            self.memory.labels(*values).set(
                worker["memory_rss_bytes"]
                if worker["memory_rss_bytes"] is not None else float("nan")
            )
            for field, gauge in self.container_gauges.items():
                value = worker.get(field)
                gauge.labels(*values).set(
                    value if value is not None else float("nan"),
                )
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
            sample.update(
                broker_available=True, queue_depth=counts["Queued"],
                job_states=counts,
            )
        except (OSError, ValueError, KeyError, TypeError):
            self.probe.labels(*labels).set(0)
        return sample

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

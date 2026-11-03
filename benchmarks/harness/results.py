"""Persist exact samples and derive comparable per-run summaries."""

import csv
import json
import math
import statistics


def read_samples(path):
    return [json.loads(line) for line in path.read_text().splitlines()]


def summarize(samples, duration):
    successes = [sample for sample in samples if sample["success"]]
    measured = [sample for sample in successes if sample["during_window"]]
    latencies = sorted(sample["latency_seconds"] for sample in successes)
    scheduling = sorted(
        sample["scheduling_latency_seconds"] for sample in samples
        if sample.get("scheduling_latency_seconds") is not None
    )
    computation = sorted(
        sample["computation_seconds"] for sample in successes
        if sample.get("computation_seconds") is not None
    )
    return {
        "computation_samples": len(computation),
        "computation_mean_seconds": (
            statistics.mean(computation) if computation else None
        ),
        "computation_median_seconds": (
            statistics.median(computation) if computation else None
        ),
        "computation_p95_seconds": (
            computation[math.ceil(len(computation) * 0.95) - 1]
            if computation else None
        ),
        "scheduling_samples": len(scheduling),
        "scheduling_latency_median_seconds": (
            statistics.median(scheduling) if scheduling else None
        ),
        "scheduling_latency_p95_seconds": (
            scheduling[math.ceil(len(scheduling) * 0.95) - 1]
            if scheduling else None
        ),
        "samples": len(samples), "successes": len(successes),
        "failures": len(samples) - len(successes),
        "failure_rate": (
            (len(samples) - len(successes)) / len(samples) if samples else 0
        ),
        "window_successes": len(measured),
        "drain_successes": len(successes) - len(measured),
        "window_seconds": duration,
        "throughput_jobs_per_second": len(measured) / duration,
        "median_seconds": statistics.median(latencies) if latencies else None,
        "p95_seconds": (
            latencies[math.ceil(len(latencies) * 0.95) - 1]
            if latencies else None
        ),
    }


def write_summary(path, summary):
    with path.open("a", newline="") as output:
        writer = csv.DictWriter(output, fieldnames=list(summary))
        if output.tell() == 0:
            writer.writeheader()
        writer.writerow(summary)


def summarize_system(samples):
    """Summarize sampled queue depth and total provider resource use."""
    series = {"queue_depth": [], "total_worker_cpu_percent": [],
              "total_worker_memory_rss_bytes": []}
    for sample in samples:
        if sample["queue_depth"] is not None:
            series["queue_depth"].append(sample["queue_depth"])
        for field, target in (
            ("cpu_percent", "total_worker_cpu_percent"),
            ("memory_rss_bytes", "total_worker_memory_rss_bytes"),
        ):
            workers = sample["workers"]
            if workers and all(
                worker["available"] and worker[field] is not None
                for worker in workers
            ):
                series[target].append(sum(worker[field] for worker in workers))
    result = {"system_samples": len(samples)}
    for name, values in series.items():
        result[f"{name}_samples"] = len(values)
        result[f"{name}_mean"] = statistics.mean(values) if values else None
        result[f"{name}_peak"] = max(values) if values else None
    return result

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
    return {
        "samples": len(samples), "successes": len(successes),
        "failures": len(samples) - len(successes),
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

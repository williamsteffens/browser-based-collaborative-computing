"""Persist exact samples and derive comparable per-run summaries."""

import csv
import json
import math
import statistics


BREAKDOWN_PHASES = {
    "client_upload": "Client uploads",
    "scheduling": "Scheduling",
    "provider_startup": "Provider startup",
    "provider_download": "Provider downloads",
    "provider_setup": "Runtime setup",
    "computation": "Execution",
    "provider_output_upload": "Output uploads",
    "client_result": "Client retrieval and validation",
    "other_overhead": "Other overhead",
}


def duration_breakdown(sample):
    """Use complete, nonoverlapping phases from the same successful job."""
    provider = sample.get("phase_timings")
    if not sample["success"] or not isinstance(provider, dict):
        return None
    phases = {
        "client_upload": sample.get("client_upload_seconds"),
        "scheduling": sample.get("scheduling_latency_seconds"),
        "computation": sample.get("computation_seconds"),
        "client_result": sample.get("client_result_seconds"),
        **{f"provider_{name}": provider.get(f"{name}_seconds")
           for name in ("startup", "download", "setup", "output_upload")},
    }
    latency = sample["latency_seconds"]
    values = [latency, *phases.values()]
    if any(not isinstance(value, (int, float)) or isinstance(value, bool)
           or not math.isfinite(value) or value < 0 for value in values):
        return None
    remainder = latency - math.fsum(phases.values())
    if remainder < -1e-6:
        return None
    phases["other_overhead"] = max(0.0, remainder)
    return phases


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
    cohort = [(sample, phases) for sample in successes
              if (phases := duration_breakdown(sample)) is not None]
    breakdowns = [phases for _, phases in cohort]
    breakdown = {
        f"breakdown_{phase}_mean_seconds": (
            statistics.mean(row[phase] for row in breakdowns)
            if breakdowns else None
        )
        for phase in BREAKDOWN_PHASES
    }
    return {
        "breakdown_samples": len(breakdowns),
        "breakdown_latency_mean_seconds": (
            statistics.mean(sample["latency_seconds"] for sample, _ in cohort)
            if cohort else None
        ),
        **breakdown,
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
        "validated_work_units": sum(
            sample.get("work_units", 1) for sample in measured
        ),
        "work_units_per_second": sum(
            sample.get("work_units", 1) for sample in measured
        ) / duration,
        "median_seconds": statistics.median(latencies) if latencies else None,
        "p95_seconds": (
            latencies[math.ceil(len(latencies) * 0.95) - 1]
            if latencies else None
        ),
    }


TRAFFIC_KINDS = ("control", "module", "blob")


def summarize_traffic(before, after):
    """Broker body bytes (compressed size when enabled) during a phase.

    Values are None when the broker has no /traffic endpoint.
    """
    summary = {}
    for kind in TRAFFIC_KINDS:
        for direction in ("received", "sent"):
            key = f"{direction}_bytes"
            summary[f"broker_{kind}_{key}"] = (
                after[kind][key] - before[kind][key]
                if before is not None and after is not None else None
            )
    return summary


def write_summary(path, summary):
    with path.open("a", newline="") as output:
        writer = csv.DictWriter(output, fieldnames=list(summary))
        if output.tell() == 0:
            writer.writeheader()
        writer.writerow(summary)


def summarize_system(samples):
    """Summarize sampled queue depth and total provider resource use."""
    series = {"queue_depth": [], "total_worker_cpu_percent": [],
              "total_worker_memory_rss_bytes": [],
              "total_worker_container_memory_bytes": []}
    for sample in samples:
        if sample["queue_depth"] is not None:
            series["queue_depth"].append(sample["queue_depth"])
        for field, target in (
            ("cpu_percent", "total_worker_cpu_percent"),
            ("memory_rss_bytes", "total_worker_memory_rss_bytes"),
            ("container_memory_bytes", "total_worker_container_memory_bytes"),
        ):
            workers = [worker for worker in sample["workers"]
                       if worker.get("role", "provider") == "provider"]
            if workers and all(
                worker["available"] and worker.get(field) is not None
                for worker in workers
            ):
                series[target].append(sum(worker[field] for worker in workers))
    result = {"system_samples": len(samples)}
    for name, values in series.items():
        result[f"{name}_samples"] = len(values)
        result[f"{name}_mean"] = statistics.mean(values) if values else None
        result[f"{name}_peak"] = max(values) if values else None
    return result

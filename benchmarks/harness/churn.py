"""Stop, start and pause providers at fixed times in the measured phase.

The schedule simulates ephemeral participation: providers that leave
without warning (stop), join during a run (start), or stay connected but
stop making progress for a while (pause, then resume).
"""

import json
import math
import statistics
import time


def schedule(events):
    """Expand pause-with-duration into pause and resume, sorted by time."""
    steps = []
    for order, event in enumerate(events):
        steps.append((event.at_seconds, order, event.action, event.provider))
        if event.action == "pause" and event.for_seconds is not None:
            steps.append((
                event.at_seconds + event.for_seconds, order, "resume",
                event.provider,
            ))
    steps.sort(key=lambda step: (step[0], step[1]))
    return [
        {"at_seconds": at, "action": action, "provider": provider}
        for at, _, action, provider in steps
    ]


def validate(steps, initial, can_start):
    """Reject schedules that act on providers in the wrong state."""
    running = set(initial)
    seen = set(initial)
    paused = set()
    for step in steps:
        name, action = step["provider"], step["action"]
        if action == "start":
            if name in seen:
                raise ValueError(
                    f"churn starts {name}, which already ran; "
                    "use a new provider name"
                )
            if not can_start(name):
                raise ValueError(f"churn cannot start unknown provider {name}")
            running.add(name)
            seen.add(name)
        elif name not in running:
            raise ValueError(f"churn cannot {action} {name}: not running")
        elif action == "stop":
            running.discard(name)
            paused.discard(name)
        elif action == "pause":
            if name in paused:
                raise ValueError(f"churn pauses {name} twice")
            paused.add(name)
        elif name not in paused:
            raise ValueError(f"churn resumes {name}, which is not paused")
        else:
            paused.discard(name)


class Churn:
    """Apply scheduled steps from the phase loop and log when they happen.

    Times count from when the load process starts submitting, which it
    signals by writing its start time to `marker`.
    """

    def __init__(self, stack, steps, path):
        self.stack = stack
        self.pending = list(steps)
        self.path = path
        self.marker = path.with_name(path.stem + "-started")
        self.log = path.open("w", buffering=1)
        self.origin = None

    def write(self, record):
        self.log.write(json.dumps(record) + "\n")

    def tick(self):
        if self.origin is None:
            if not self.marker.is_file():
                return
            try:
                self.origin = float(self.marker.read_text())
            except ValueError:
                return  # Written but not yet flushed; retry next tick.
        while self.pending and (
            self.pending[0]["at_seconds"] <= time.time() - self.origin
        ):
            step = self.pending.pop(0)
            record = {
                **step, "time": time.time(),
                "elapsed_seconds": time.time() - self.origin,
                "duration_seconds": None, "skipped": False, "error": None,
            }
            began = time.monotonic()
            try:
                self.stack.apply_churn(step["action"], step["provider"])
            except Exception as error:
                record["error"] = str(error)
                self.write(record)
                raise
            record["duration_seconds"] = time.monotonic() - began
            self.write(record)

    def close(self):
        if self.log.closed:
            return
        # Steps after the last job are recorded so a short run is visible.
        for step in self.pending:
            self.write({
                **step, "time": None, "elapsed_seconds": None,
                "duration_seconds": None, "skipped": True, "error": None,
            })
        self.pending = []
        self.log.close()


def read_events(path):
    if not path.is_file():
        return []
    return [json.loads(line) for line in path.read_text().splitlines()]


def timeline(samples, started_at, bin_seconds):
    """Validated completions per time bin, from the client's clock."""
    finished = [
        sample["finished_at"] - started_at for sample in samples
        if sample["success"] and sample.get("finished_at") is not None
    ]
    if not finished:
        return []
    bins = math.floor(max(finished) / bin_seconds) + 1
    counts = [0] * bins
    for offset in finished:
        counts[max(0, math.floor(offset / bin_seconds))] += 1
    return [
        {"start_seconds": index * bin_seconds, "completed": count,
         "jobs_per_second": count / bin_seconds}
        for index, count in enumerate(counts)
    ]


def interruptions(events, samples, attempts, providers):
    """Jobs whose attempt was lost when a provider stopped or paused.

    An interrupted job has an attempt on the affected provider that did not
    complete, followed by a later attempt. Recovery time runs from the event
    until the client has validated the job's result. Both timestamps come
    from the harness host, so the broker's clock never enters the result.
    """
    names = {}
    for worker_id, name in providers.items():
        names.setdefault(name, set()).add(worker_id)
    by_job = {}
    for attempt in attempts:
        by_job.setdefault(attempt["job_id"], []).append(attempt)
    finished = {
        sample["job_id"]: sample for sample in samples
        if sample.get("job_id") is not None
    }
    rows = []
    for event in events:
        if event["skipped"] or event["action"] not in ("stop", "pause"):
            continue
        workers = names.get(event["provider"], set())
        for job_id, job_attempts in by_job.items():
            job_attempts = sorted(job_attempts, key=lambda row: row["attempt"])
            lost = [
                index for index, attempt in enumerate(job_attempts)
                if attempt["worker_id"] in workers
                and attempt["status"] != "completed"
                and index + 1 < len(job_attempts)
            ]
            if not lost:
                continue
            sample = finished.get(job_id)
            recovered = (
                sample is not None and sample["success"]
                and sample.get("finished_at") is not None
            )
            rows.append({
                "event": f"{event['action']} {event['provider']}",
                "job_id": job_id,
                "attempts": len(job_attempts),
                "success": recovered,
                "recovery_seconds": (
                    sample["finished_at"] - event["time"] if recovered
                    else None
                ),
            })
    return rows


def summarize_churn(samples, events, attempts, providers):
    """Ephemeral-participation figures for one run's summary."""
    applied = [event for event in events if not event["skipped"]]
    lost = interruptions(applied, samples, attempts, providers)
    recovery = sorted(
        row["recovery_seconds"] for row in lost
        if row["recovery_seconds"] is not None
    )
    attempts_per_job = {}
    for attempt in attempts:
        attempts_per_job[attempt["job_id"]] = (
            attempts_per_job.get(attempt["job_id"], 0) + 1
        )
    successes = sum(1 for sample in samples if sample["success"])
    return {
        "churn_events": len(applied),
        "churn_skipped_events": len(events) - len(applied),
        "valid_completion_rate": (
            successes / len(samples) if samples else None
        ),
        "interrupted_jobs": len(lost),
        "extra_attempts": sum(
            count - 1 for count in attempts_per_job.values()
        ),
        "recovery_median_seconds": (
            statistics.median(recovery) if recovery else None
        ),
        "recovery_max_seconds": recovery[-1] if recovery else None,
    }

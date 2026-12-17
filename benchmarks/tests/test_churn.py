"""Churn schedules (EC5) and the ephemeral-participation summary."""

import unittest

from pydantic import ValidationError

from benchmarks.harness.churn import (
    schedule, summarize_churn, timeline, validate,
)
from benchmarks.harness.config import ChurnEvent, Experiment, ROOT, load_config


def configuration(churn, workers=(4,)):
    return {
        "name": "test",
        "providers": {"kind": "native"},
        "experiment": {
            "workers": list(workers), "concurrent_clients": [8],
            "repetitions": 1, "warmup_seconds": 0,
            "jobs_per_run": 10, "churn": churn,
        },
        "tasks": [{
            "name": "test", "module": "example-jobs/primes/c++/primes.wasm",
            "args": ["1000"],
            "expected_stdout": "example-jobs/primes/c++/expected/1000.txt",
        }],
    }


def events(*rows):
    return [ChurnEvent.model_validate(row) for row in rows]


class ScheduleTests(unittest.TestCase):
    def test_pause_with_duration_adds_resume_in_time_order(self):
        steps = schedule(events(
            {"at_seconds": 30, "action": "pause", "provider": "provider-1",
             "for_seconds": 45},
            {"at_seconds": 40, "action": "stop", "provider": "provider-2"},
        ))
        self.assertEqual(
            [(step["at_seconds"], step["action"], step["provider"])
             for step in steps],
            [(30, "pause", "provider-1"), (40, "stop", "provider-2"),
             (75, "resume", "provider-1")],
        )

    def test_rejects_actions_on_providers_in_the_wrong_state(self):
        initial = ["provider-1", "provider-2"]
        for rows, message in (
            ([{"at_seconds": 1, "action": "stop", "provider": "provider-3"}],
             "not running"),
            ([{"at_seconds": 1, "action": "start", "provider": "provider-1"}],
             "already ran"),
            ([{"at_seconds": 1, "action": "stop", "provider": "provider-1"},
              {"at_seconds": 2, "action": "start", "provider": "provider-1"}],
             "already ran"),
            ([{"at_seconds": 1, "action": "resume", "provider": "provider-1"}],
             "not paused"),
            ([{"at_seconds": 1, "action": "start", "provider": "worker-9"}],
             "unknown provider"),
        ):
            with self.subTest(rows=rows):
                with self.assertRaisesRegex(ValueError, message):
                    validate(
                        schedule(events(*rows)), initial,
                        lambda name: name.startswith("provider-"),
                    )

    def test_config_validates_churn_for_every_worker_count(self):
        churn = [{"at_seconds": 5, "action": "stop", "provider": "provider-3"}]
        Experiment.model_validate(configuration(churn, workers=[4]))
        with self.assertRaisesRegex(ValidationError, "not running"):
            Experiment.model_validate(configuration(churn, workers=[2, 4]))
        with self.assertRaisesRegex(ValidationError, "only to pause"):
            Experiment.model_validate(configuration([{
                "at_seconds": 5, "action": "stop", "provider": "provider-1",
                "for_seconds": 3,
            }]))

    def test_checked_in_ec5_configs(self):
        for name in ("stable", "departure", "arrival", "inactivity"):
            with self.subTest(name=name):
                config = load_config(
                    ROOT / f"benchmarks/configs/ec5_{name}.yml"
                )
                self.assertEqual(config.experiment.concurrent_clients, [8])
                self.assertEqual(
                    bool(config.experiment.churn), name != "stable",
                )


class SummaryTests(unittest.TestCase):
    def test_timeline_counts_validated_completions_per_bin(self):
        samples = [
            {"success": True, "finished_at": 101},
            {"success": True, "finished_at": 104.9},
            {"success": False, "finished_at": 106},
            {"success": True, "finished_at": 111},
        ]
        self.assertEqual(timeline(samples, 100, 5), [
            {"start_seconds": 0, "completed": 2, "jobs_per_second": 0.4},
            {"start_seconds": 5, "completed": 0, "jobs_per_second": 0.0},
            {"start_seconds": 10, "completed": 1, "jobs_per_second": 0.2},
        ])

    def test_recovery_runs_from_the_event_to_validated_result(self):
        providers = {"w1": "provider-1", "w2": "provider-2"}
        attempts = [
            {"job_id": "a", "worker_id": "w1", "attempt": 1,
             "status": "running"},
            {"job_id": "a", "worker_id": "w2", "attempt": 2,
             "status": "completed"},
            {"job_id": "b", "worker_id": "w1", "attempt": 1,
             "status": "completed"},
            {"job_id": "c", "worker_id": "w2", "attempt": 1,
             "status": "completed"},
        ]
        samples = [
            {"job_id": "a", "success": True, "finished_at": 145.5},
            {"job_id": "b", "success": True, "finished_at": 110},
            {"job_id": "c", "success": True, "finished_at": 112},
        ]
        log = [
            {"action": "stop", "provider": "provider-1", "time": 110,
             "skipped": False},
            {"action": "start", "provider": "provider-3", "time": None,
             "skipped": True},
        ]
        summary = summarize_churn(samples, log, attempts, providers)
        self.assertEqual(summary["churn_events"], 1)
        self.assertEqual(summary["churn_skipped_events"], 1)
        self.assertEqual(summary["valid_completion_rate"], 1)
        self.assertEqual(summary["interrupted_jobs"], 1)
        self.assertEqual(summary["extra_attempts"], 1)
        self.assertEqual(summary["recovery_median_seconds"], 35.5)
        self.assertEqual(summary["recovery_max_seconds"], 35.5)


if __name__ == "__main__":
    unittest.main()

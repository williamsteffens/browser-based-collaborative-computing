"""Check resource attribution, saved system samples, and metric export."""

import json
import os
import tempfile
import unittest
from contextlib import nullcontext
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

import psutil
from prometheus_client import generate_latest

from benchmarks.harness.__main__ import phase
from benchmarks.harness.config import Experiment
from benchmarks.harness.metrics import Metrics
from benchmarks.harness.resources import ResourceMonitor
from benchmarks.harness.results import summarize, summarize_system
from benchmarks.tests.test_harness import configuration


class ResourceTests(unittest.TestCase):
    def test_counts_cpu_and_memory_for_root_and_children(self):
        root = Mock(pid=1)
        child = Mock(pid=2)
        root.children.return_value = [child]
        for process in (root, child):
            process.oneshot.side_effect = nullcontext
            process.create_time.return_value = 10
            process.cpu_times.return_value = SimpleNamespace(user=1, system=0)
            process.memory_info.return_value = SimpleNamespace(rss=100)
        monitor = ResourceMonitor()
        with patch("benchmarks.harness.resources.time.monotonic",
                   side_effect=[10, 12]):
            monitor.add("provider-1", [root])
            root.cpu_times.return_value = SimpleNamespace(user=2, system=0)
            child.cpu_times.return_value = SimpleNamespace(user=2, system=0)
            row = monitor.sample()[0]
        self.assertEqual(row["cpu_percent"], 100)
        self.assertEqual(row["memory_rss_bytes"], 200)
        self.assertTrue(row["available"])

    def test_unavailable_process_is_not_reported_as_zero(self):
        process = Mock()
        process.children.side_effect = psutil.AccessDenied(1)
        monitor = ResourceMonitor()
        monitor.add("provider-1", [process])
        row = monitor.sample()[0]
        self.assertFalse(row["available"])
        self.assertIsNone(row["cpu_percent"])
        self.assertIsNone(row["memory_rss_bytes"])
        self.assertTrue(row["error"])

    def test_can_sample_actual_process(self):
        monitor = ResourceMonitor()
        monitor.add("provider-1", [psutil.Process(os.getpid())])
        row = monitor.sample()[0]
        self.assertTrue(row["available"])
        self.assertGreater(row["memory_rss_bytes"], 0)
        self.assertGreaterEqual(row["cpu_percent"], 0)


class MeasurementTests(unittest.TestCase):
    def test_summary_keeps_missing_measurements_distinct_from_zero(self):
        good = {"worker": "provider-1", "available": True,
                "cpu_percent": 50, "memory_rss_bytes": 1024, "error": None}
        bad = {**good, "available": False,
               "cpu_percent": None, "memory_rss_bytes": None}
        result = summarize_system([
            {"queue_depth": 0, "workers": [good]},
            {"queue_depth": 4, "workers": [good, good]},
            {"queue_depth": None, "workers": [bad]},
        ])
        self.assertEqual(result["queue_depth_mean"], 2)
        self.assertEqual(result["queue_depth_peak"], 4)
        self.assertEqual(result["total_worker_cpu_percent_mean"], 75)
        self.assertEqual(result["total_worker_memory_rss_bytes_peak"], 2048)
        self.assertEqual(result["total_worker_cpu_percent_samples"], 2)
        missing = summarize_system([{"queue_depth": None, "workers": [bad]}])
        self.assertIsNone(missing["total_worker_cpu_percent_mean"])
        self.assertIsNone(missing["queue_depth_peak"])

    def test_computation_summary_excludes_failures_and_missing_values(self):
        samples = [
            {"success": success, "during_window": True,
             "latency_seconds": 1, "computation_seconds": seconds}
            for success, seconds in (
                (True, 0), (True, 0.2), (True, None), (False, 10),
            )
        ]
        result = summarize(samples, 1)
        self.assertEqual(result["computation_samples"], 2)
        self.assertEqual(result["computation_mean_seconds"], 0.1)
        self.assertEqual(result["computation_median_seconds"], 0.1)
        self.assertEqual(result["computation_p95_seconds"], 0.2)
        self.assertIsNone(summarize([], 1)["computation_mean_seconds"])

    def test_breakdown_means_use_one_complete_cohort_and_preserve_total(self):
        sample = {
            "success": True, "during_window": True, "latency_seconds": 2,
            "computation_seconds": 0.2, "client_upload_seconds": 0.1,
            "client_result_seconds": 0.1, "scheduling_latency_seconds": 0.1,
            "phase_timings": {"startup_seconds": 0.1,
                              "download_seconds": 0.1, "setup_seconds": 0.3,
                              "output_upload_seconds": 0.1},
        }
        second = {**sample, "latency_seconds": 4, "computation_seconds": 1.2}
        invalid = [
            {**sample, "phase_timings": None},
            {**sample, "success": False},
            {**sample, "latency_seconds": 0.01},
            {**sample, "phase_timings": {
                **sample["phase_timings"], "setup_seconds": -1,
            }},
            {**sample, "client_result_seconds": float("nan")},
        ]
        result = summarize([sample, second, *invalid], 1)
        self.assertEqual(result["breakdown_samples"], 2)
        self.assertAlmostEqual(result["breakdown_computation_mean_seconds"],
                               0.7)
        total = sum(value for key, value in result.items()
                    if key.startswith("breakdown_")
                    and key.endswith("_mean_seconds")
                    and key != "breakdown_latency_mean_seconds")
        self.assertAlmostEqual(total, 3)
        self.assertAlmostEqual(result["breakdown_latency_mean_seconds"], total)
        self.assertEqual(summarize(invalid, 1)["breakdown_samples"], 0)
        self.assertIsNone(summarize(invalid, 1)[
            "breakdown_provider_setup_mean_seconds"
        ])

    def test_scheduling_summary_includes_assigned_failed_jobs(self):
        samples = [
            {"success": success, "during_window": True,
             "latency_seconds": 1, "scheduling_latency_seconds": latency}
            for success, latency in ((True, 0), (False, 0.2), (False, None))
        ]
        result = summarize(samples, 1)
        self.assertEqual(result["scheduling_samples"], 2)
        self.assertEqual(result["scheduling_latency_median_seconds"], 0.1)
        self.assertEqual(result["scheduling_latency_p95_seconds"], 0.2)

    def test_container_memory_and_broker_are_separate_from_provider_rss(self):
        worker = {
            "worker": "provider-1", "role": "provider", "available": True,
            "cpu_percent": 50, "container_memory_bytes": 4096,
            "memory_rss_bytes": None,
        }
        result = summarize_system([{
            "queue_depth": 0, "workers": [worker, {
                **worker, "role": "broker", "cpu_percent": 100,
                "container_memory_bytes": 8192,
            }],
        }])
        self.assertEqual(result["total_worker_cpu_percent_mean"], 50)
        self.assertEqual(result["total_worker_container_memory_bytes_peak"],
                         4096)
        self.assertIsNone(result["total_worker_memory_rss_bytes_peak"])

    def test_useful_work_excludes_failed_and_drain_jobs(self):
        rows = [{
            "success": success, "during_window": window,
            "latency_seconds": 1, "work_units": 100000,
        } for success, window in ((True, True), (False, True), (True, False))]
        result = summarize(rows, 2)
        self.assertEqual(result["validated_work_units"], 100000)
        self.assertEqual(result["work_units_per_second"], 50000)

    def test_export_and_saved_queue_resource_snapshot(self):
        settings = SimpleNamespace(port=0, host="127.0.0.1")
        with patch("benchmarks.harness.metrics.start_http_server") as server:
            server.return_value = (Mock(), Mock())
            metrics = Metrics(settings)
        labels = ("test", "task", "1", "1", "1", "chrome")
        metrics.provider_names = {"uuid-a": "provider-1"}
        resources = [{"worker": "provider-1", "cpu_percent": 25,
                      "memory_rss_bytes": 4096, "available": True,
                      "error": None}]
        with patch("benchmarks.harness.metrics.get_json", side_effect=[
            {"1": "Queued", "2": "Running"}, [{"status": "Online"}],
        ]):
            snapshot = metrics.snapshot(labels, "http://unused", resources)
        self.assertEqual(snapshot["queue_depth"], 1)
        self.assertEqual(snapshot["workers"], resources)
        self.assertTrue(snapshot["broker_available"])
        metrics.observe(labels, {
            "success": True, "during_window": True,
            "latency_seconds": 1, "scheduling_latency_seconds": 0.25,
            "computation_seconds": 0.001,
            "provider_id": "uuid-a", "work_units": 100000,
            "work_unit": "samples",
        })
        exported = generate_latest(metrics.registry).decode()
        self.assertIn("bbcc_benchmark_scheduling_seconds_count", exported)
        self.assertIn("bbcc_benchmark_computation_seconds_count", exported)
        self.assertIn("bbcc_benchmark_worker_cpu_percent", exported)
        self.assertIn("bbcc_benchmark_worker_memory_rss_bytes", exported)
        self.assertIn("bbcc_benchmark_provider_validated_work_units_total",
                      exported)
        self.assertIn('provider="provider-1"', exported)
        self.assertIn('unit="samples"', exported)
        with patch("benchmarks.harness.metrics.get_json", side_effect=OSError):
            missing = metrics.snapshot(labels, "http://unused")
        self.assertIsNone(missing["queue_depth"])
        self.assertFalse(missing["broker_available"])

    def test_phase_persists_system_samples_without_prometheus(self):
        config = Experiment.model_validate(configuration())
        stack = Mock()
        metrics = Mock()
        snapshot = {"queue_depth": 3, "workers": [], "sampled_at": 1}
        metrics.snapshot.return_value = snapshot
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            with (
                patch("benchmarks.harness.__main__.subprocess.Popen") as popen,
                patch("benchmarks.harness.__main__.prepare", return_value={}),
            ):
                process = popen.return_value
                process.poll.side_effect = [None, 0, 0]
                process.returncode = 0
                phase(
                    config, config.tasks[0].model_dump(), directory,
                    "measured", 0.1, stack, metrics,
                    ("test", "task", "1", "1", "1", "chrome"), 1,
                )
            path = directory / "measured-system.jsonl"
            lines = path.read_text().splitlines()
            self.assertGreaterEqual(len(lines), 2)
            self.assertTrue(all(json.loads(line) == snapshot for line in lines))


if __name__ == "__main__":
    unittest.main()

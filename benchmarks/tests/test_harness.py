"""Exercise configuration and real Locust phases against a local broker stub."""

import csv
import json
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest.mock import patch

from pydantic import ValidationError

from benchmarks.harness import __main__ as harness
from benchmarks.harness.client import prepare
from benchmarks.harness.config import Experiment, ROOT, load_config
from benchmarks.harness.results import summarize


def configuration():
    return {
        "name": "test",
        "providers": {"kind": "native"},
        "experiment": {
            "workers": [1], "concurrent_clients": [4],
            "repetitions": 1, "warmup_seconds": 0,
            "jobs_per_run": 7, "job_timeout_seconds": 2,
            "status_poll_interval_ms": 10,
        },
        "tasks": [{
            "name": "test", "module": "example-jobs/primes/c++/primes.wasm",
            "args": ["1000"], "stdin": None,
            "expected_stdout": "example-jobs/primes/c++/expected/1000.txt",
        }],
        "monitoring": {"final_scrape_seconds": 0},
    }


class ConfigTests(unittest.TestCase):
    def test_checked_in_config(self):
        config = load_config(ROOT / "benchmarks/configs/prime_compute.yml")
        self.assertEqual(config.experiment.jobs_per_run, 128)
        self.assertEqual([task.name for task in config.tasks], [
            "primes-1k", "primes-10k", "primes-100k", "primes-1m",
        ])
        for task, limit in zip(
            config.tasks, ["1000", "10000", "100000", "1000000"],
        ):
            self.assertEqual(task.args, [limit])
            self.assertEqual(
                task.expected_stdout,
                f"example-jobs/primes/c++/expected/{limit}.txt",
            )

    def test_transport_and_network_shaping(self):
        data = configuration()
        data["providers"] = {"kind": "native", "transport": "websocket",
                             "poll_interval_ms": 100}
        config = Experiment.model_validate(data)
        self.assertEqual(config.providers.poll_interval_ms, 100)
        data["providers"]["kind"] = ["browser", "native"]
        with self.assertRaisesRegex(ValidationError, "requires native"):
            Experiment.model_validate(data)

        data = configuration()
        data["network"] = {"rate": "50mbit", "delay_ms": 10}
        with self.assertRaisesRegex(ValidationError, "Docker backend"):
            Experiment.model_validate(data)
        data["execution"] = {"backend": "docker"}
        self.assertEqual(Experiment.model_validate(data).network.netem(),
                         ["netem", "delay", "10ms", "rate", "50mbit"])
        data["network"]["rate"] = "50 mbit; reboot"
        with self.assertRaises(ValidationError):
            Experiment.model_validate(data)

    def test_grouped_and_single_tasks(self):
        data = configuration()
        original = dict(data["tasks"][0])
        data["tasks"].append({
            **original, "name": ["empty", "multiple"],
            "args": [[], ["1000", "extra"]],
        })
        config = Experiment.model_validate(data)
        self.assertEqual([task.name for task in config.tasks], [
            "test", "empty", "multiple",
        ])
        self.assertEqual([task.args for task in config.tasks], [
            ["1000"], [], ["1000", "extra"],
        ])
        self.assertTrue(all(
            task.expected_stdout == original["expected_stdout"]
            for task in config.tasks
        ))
        self.assertEqual(data["tasks"][1]["name"], ["empty", "multiple"])
        self.assertEqual(
            Experiment.model_validate(config.model_dump()), config,
        )

    def test_grouped_work_units(self):
        for work_units, expected in (
            ([1000, 10000], [1000, 10000]),
            (1000, [1000, 1000]),
        ):
            with self.subTest(work_units=work_units):
                data = configuration()
                data["tasks"][0].update(
                    name=["small", "large"],
                    args=[["1000"], ["10000"]],
                    work_units=work_units,
                    work_unit="samples",
                )
                config = Experiment.model_validate(data)
                self.assertEqual(
                    [task.work_units for task in config.tasks], expected,
                )
                self.assertEqual(
                    [task.work_unit for task in config.tasks],
                    ["samples", "samples"],
                )
                self.assertEqual(
                    Experiment.model_validate(config.model_dump()), config,
                )

    def test_invalid_grouped_tasks(self):
        for overrides in (
            {"name": [], "args": []},
            {"args": [["1000"]]},
            {"args": ["1000", "10000"]},
            {"args": None},
            {"args": [[1000], [10000]]},
            {"expected_stdout": []},
            {"expected_stdout": ["missing.txt", "missing.txt"]},
            {"work_units": []},
            {"work_units": [1000]},
            {"work_units": [1000, 10000, 100000]},
            {"work_units": [0, 10000]},
            {"work_units": [1000, -1]},
            {"work_units": [1000, "invalid"]},
            {"work_units": [1000, float("inf")]},
            {"name": ["duplicate", "duplicate"]},
            {"name": ["invalid name", "valid"]},
        ):
            data = configuration()
            data["tasks"][0].update(
                name=["first", "second"], args=[["1000"], ["10000"]],
            )
            data["tasks"][0].update(overrides)
            with self.subTest(overrides=overrides), self.assertRaises(
                ValidationError,
            ):
                Experiment.model_validate(data)

    def test_submission_leaves_wasi_inference_to_broker(self):
        task = load_config(
            ROOT / "benchmarks/configs/prime_compute.yml",
        ).tasks[0].model_dump()
        payload = prepare(task, lambda path, data: {"hash": "module"})
        self.assertEqual(payload, {
            "module_hash": "module", "args": ["1000"], "stdin": None,
        })

    def test_stopping_conditions(self):
        for limits in ({}, {"jobs_per_run": 1, "duration_seconds": 1}):
            data = configuration()
            data["experiment"].pop("jobs_per_run")
            data["experiment"].update(limits)
            with self.subTest(limits=limits), self.assertRaises(
                ValidationError,
            ):
                Experiment.model_validate(data)
        data = configuration()
        data["experiment"].pop("jobs_per_run")
        data["experiment"]["duration_seconds"] = 1
        self.assertIsNone(
            Experiment.model_validate(data).experiment.jobs_per_run,
        )

    def test_invalid_settings(self):
        for key, value in (
            ("workers", [0]), ("workers", [1, 1]),
            ("concurrent_clients", []), ("concurrent_clients", [-1]),
            ("concurrent_clients", [2, 2]), ("jobs_per_run", 0),
            ("load_model", "open_loop"), ("spawn_rate", 50),
            ("duration_seconds", 0),
        ):
            data = configuration()
            data["experiment"][key] = value
            with self.subTest(key=key, value=value), self.assertRaises(
                ValidationError,
            ):
                Experiment.model_validate(data)

    def test_external_broker_disallows_client_matrix(self):
        data = configuration()
        data["broker"] = {"managed": False}
        data["experiment"]["concurrent_clients"] = [1, 2]
        with self.assertRaises(ValidationError):
            Experiment.model_validate(data)

    def test_external_broker_disallows_native_comparison(self):
        data = configuration()
        data["broker"] = {"managed": False}
        data["providers"] = {"kind": ["browser", "native"]}
        with self.assertRaises(ValidationError):
            Experiment.model_validate(data)


class BrokerHandler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def respond(self, payload):
        body = json.dumps(payload).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("x-scheduling-latency-seconds", "0.025")
        self.send_header("x-provider-id", "provider-uuid")
        self.send_header("x-work-id", "attempt-uuid")
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        self.rfile.read(int(self.headers["Content-Length"]))
        with self.server.lock:
            self.server.count += 1
            job_id = self.server.count
        self.respond({"id": job_id})

    def do_GET(self):
        if self.server.delay:
            time.sleep(self.server.delay)
        if self.path.startswith("/blobs/"):
            body = self.server.stdout
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        self.respond({"Completed": {"outcome": {
            "kind": "exited", "exit_code": 0,
            "stdout": {"blob_id": "stdout", "size": len(self.server.stdout)},
        }, "computation_seconds": 0.001}})


class LoadTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.base = Path(self.directory.name)
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), BrokerHandler)
        self.server.count = 0
        self.server.stdout = b"168\n"
        self.server.delay = 0
        self.server.lock = threading.Lock()
        thread = threading.Thread(target=self.server.serve_forever)
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)

    def run_phase(self, jobs=7, clients=4, duration=None, keep_going=False,
                  interrupt=False):
        settings = configuration()["experiment"]
        settings["continue_on_job_failure"] = keep_going
        plan = {
            "broker": f"http://127.0.0.1:{self.server.server_port}",
            "task": configuration()["tasks"][0],
            "payload": {"module_hash": "module", "args": ["1000"]},
            "experiment": settings,
            "jobs_per_run": jobs, "concurrent_clients": clients,
            "duration": duration,
            "measurement": {"include_uploads": False},
            "samples": str(self.base / "samples.jsonl"),
            "stats": str(self.base / "stats.json"),
        }
        plan_path = self.base / "plan.json"
        plan_path.write_text(json.dumps(plan))
        with subprocess.Popen(
            [sys.executable, "-m", "benchmarks.harness.load", str(plan_path)],
            cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            text=True,
        ) as process:
            try:
                if interrupt:
                    deadline = time.monotonic() + 5
                    while not self.server.count and time.monotonic() < deadline:
                        time.sleep(0.01)
                    self.assertGreater(self.server.count, 0)
                    process.send_signal(signal.SIGTERM)
                stdout, stderr = process.communicate(timeout=15)
            finally:
                if process.poll() is None:
                    process.kill()
            self.assertEqual(process.returncode, 0, stdout + stderr)
        samples = [
            json.loads(line)
            for line in (self.base / "samples.jsonl").read_text().splitlines()
        ]
        stats = json.loads((self.base / "stats.json").read_text())
        return samples, stats

    def test_exact_batch_with_concurrent_clients(self):
        samples, stats = self.run_phase()
        self.assertEqual(len(samples), 7)
        self.assertEqual(self.server.count, 7)
        self.assertTrue(all(sample["success"] for sample in samples))
        self.assertTrue(all(sample["during_window"] for sample in samples))
        self.assertTrue(all(
            sample["scheduling_latency_seconds"] == 0.025 for sample in samples
        ))
        self.assertTrue(all(
            sample["computation_seconds"] == 0.001 for sample in samples
        ))
        self.assertGreater(stats["batch_completion_seconds"], 0)
        self.assertTrue(all(sample["provider_id"] == "provider-uuid"
                            for sample in samples))
        self.assertTrue(all(sample["work_id"] == "attempt-uuid"
                            for sample in samples))
        self.assertEqual(stats["window_seconds"],
                         stats["batch_completion_seconds"])

    def test_batch_smaller_than_client_count(self):
        samples, _ = self.run_phase(jobs=2, clients=16)
        self.assertEqual(len(samples), 2)
        self.assertEqual(self.server.count, 2)

    def test_continue_counts_failed_attempts(self):
        self.server.stdout = b"wrong\n"
        samples, stats = self.run_phase(keep_going=True)
        self.assertEqual(len(samples), 7)
        self.assertFalse(stats["aborted"])
        self.assertEqual(summarize(samples, stats["window_seconds"])[
            "failure_rate"
        ], 1)

    def test_failure_stops_new_submissions(self):
        self.server.stdout = b"wrong\n"
        samples, stats = self.run_phase(jobs=20, clients=1)
        self.assertEqual(len(samples), 1)
        self.assertTrue(stats["aborted"])

    def test_fixed_batch_sigterm_drains_and_marks_interrupted(self):
        self.server.delay = 0.3
        samples, stats = self.run_phase(
            jobs=100, clients=1, interrupt=True,
        )
        self.assertTrue(stats["interrupted"])
        self.assertEqual(len(samples), 1)
        self.assertTrue(samples[0]["success"])
        self.assertFalse(samples[0]["during_window"])

    def test_duration_failure_stops_without_waiting_for_window(self):
        self.server.stdout = b"wrong\n"
        samples, stats = self.run_phase(
            jobs=None, clients=1, duration=10,
        )
        self.assertEqual(len(samples), 1)
        self.assertTrue(stats["aborted"])
        self.assertLess(stats["window_seconds"], 10)

    def test_duration_drains_outstanding_attempts(self):
        self.server.delay = 0.2
        samples, stats = self.run_phase(
            jobs=None, clients=2, duration=0.1,
        )
        self.assertEqual(len(samples), 2)
        self.assertTrue(all(sample["success"] for sample in samples))
        self.assertTrue(all(not sample["during_window"] for sample in samples))
        self.assertEqual(stats["window_seconds"], 0.1)
        self.assertIsNone(stats["batch_completion_seconds"])


class ExecutionTests(unittest.TestCase):
    def test_report_failure_preserves_benchmark_failure_and_cleanup(self):
        data = configuration()
        with tempfile.TemporaryDirectory() as directory:
            data["output"] = {"directory": directory}
            config = Experiment.model_validate(data)
            with (
                patch.object(harness, "Stack") as stack_class,
                patch.object(harness, "Metrics") as metrics_class,
                patch("benchmarks.harness.report.report",
                      side_effect=ValueError("report unavailable")) as report,
            ):
                stack_class.return_value.__enter__.side_effect = (
                    RuntimeError("provider unavailable")
                )
                with self.assertRaisesRegex(RuntimeError,
                                            "provider unavailable"):
                    harness.execute(config)
                report.assert_called_once()
                metrics_class.return_value.close.assert_called_once()

    def test_interruption_also_generates_a_report(self):
        data = configuration()
        with tempfile.TemporaryDirectory() as directory:
            data["output"] = {"directory": directory}
            config = Experiment.model_validate(data)
            with patch.object(harness, "Stack") as stack_class, patch.object(
                harness, "Metrics",
            ):
                stack_class.return_value.__enter__.side_effect = (
                    KeyboardInterrupt()
                )
                with self.assertRaises(KeyboardInterrupt):
                    harness.execute(config)
            output = next(Path(directory).iterdir())
            self.assertTrue((output / "report.html").is_file())
            self.assertEqual(json.loads(
                (output / "manifest.json").read_text(),
            )["status"], "interrupted")

    def test_undrained_warmup_prevents_measurement(self):
        data = configuration()
        data["experiment"]["warmup_seconds"] = 0.1
        with tempfile.TemporaryDirectory() as directory:
            data["output"] = {"directory": directory}
            config = Experiment.model_validate(data)
            with patch.object(harness, "Stack") as stack_class, patch.object(
                harness, "Metrics",
            ), patch.object(harness, "phase") as phase:
                stack = stack_class.return_value.__enter__.return_value
                stack.browsers = []
                stack.wait.side_effect = TimeoutError("warmup still running")
                phase.return_value = [{"success": True}]
                with self.assertRaises(TimeoutError):
                    harness.execute(config)
                self.assertEqual(phase.call_count, 1)
                self.assertEqual(phase.call_args.args[3], "warmup")
            manifest_path = next(Path(directory).glob("*/manifest.json"))
            self.assertEqual(json.loads(manifest_path.read_text())["status"],
                             "failed")
            self.assertTrue((manifest_path.parent / "report.html").is_file())

    def test_matrix_warmup_and_summaries(self):
        data = configuration()
        data["providers"] = {
            "kind": ["browser", "native"],
            "browsers": ["chrome", "firefox"],
        }
        data["tasks"] = [load_config(
            ROOT / "benchmarks/configs/prime_compute.yml",
        ).tasks[0].model_dump()]
        data["experiment"].update(
            workers=[1, 2], concurrent_clients=[1, 4], repetitions=2,
            warmup_seconds=0.1, continue_on_job_failure=True,
        )
        events = []

        def fake_phase(config, task, directory, name, duration, stack,
                       metrics, labels, clients, jobs_per_run=None):
            events.append((name, clients, jobs_per_run, labels))
            (directory / f"{name}-system.jsonl").touch()
            (directory / f"{name}-locust.json").write_text(json.dumps({
                "window_seconds": 1, "batch_completion_seconds": 1,
            }))
            return [{
                "success": False, "during_window": True,
                "latency_seconds": 1,
            }]

        with tempfile.TemporaryDirectory() as directory:
            data["output"] = {"directory": directory}
            config = Experiment.model_validate(data)
            with patch.object(harness, "Stack") as stack_class, patch.object(
                harness, "Metrics",
            ), patch.object(harness, "phase", side_effect=fake_phase):
                stack = stack_class.return_value.__enter__.return_value
                stack.browsers = []
                harness.execute(config)
                self.assertEqual(stack_class.call_count, 24)
                self.assertEqual(stack.wait.call_count, 24)
            experiment_dir = next(Path(directory).iterdir())
            rows = list(csv.DictReader(
                (experiment_dir / "summary.csv").read_text().splitlines(),
            ))
            self.assertEqual(len(rows), 24)
            self.assertEqual({row["browser"] for row in rows},
                             {"chrome", "firefox", "native"})
            self.assertEqual({row["concurrent_clients"] for row in rows},
                             {"1", "4"})
            self.assertEqual(len(list(experiment_dir.glob("*/summary.json"))),
                             24)
            manifest = json.loads(
                (experiment_dir / "manifest.json").read_text(),
            )
            self.assertEqual(manifest["status"], "complete")
            html = (experiment_dir / "report.html").read_text()
            self.assertIn("Experiment status: complete", html)
        self.assertEqual([event[0] for event in events],
                         ["warmup", "measured"] * 24)
        self.assertTrue(all(event[2] is None for event in events[::2]))
        self.assertTrue(all(event[2] == 7 for event in events[1::2]))
        self.assertEqual(len({event[3] for event in events}), 24)


if __name__ == "__main__":
    unittest.main()

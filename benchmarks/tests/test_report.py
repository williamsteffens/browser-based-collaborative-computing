"""Check offline reporting without starting benchmark infrastructure."""

import base64
import gzip
import json
import re
import tempfile
import unittest
from pathlib import Path

from benchmarks.harness.report import (
    chart_data, load_runs, read_records, report, scaling_chart, timeline_chart,
)


class ReportTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.directory = Path(self.temporary.name)
        self.config = {
            "name": "<experiment>", "providers": {"kind": "native"},
            "tasks": [{"name": "task"}],
            "experiment": {
                "workers": [1, 2, 4], "concurrent_clients": [1],
                "repetitions": 1,
            },
        }
        (self.directory / "manifest.json").write_text(json.dumps({
            "config": self.config, "status": "interrupted",
        }))
        self.samples = [
            {
                "started_at": 100, "finished_at": 101 + index,
                "latency_seconds": 1 + index, "success": index != 2,
                "during_window": index == 0,
            }
            for index in range(3)
        ]
        for workers in (1, 2):
            folder = self.directory / f"native-task-{workers}w-1c-r1"
            folder.mkdir()
            (folder / "measured.jsonl").write_text(
                "".join(json.dumps(item) + "\n" for item in self.samples)
                + '{"unfinished":',
            )
        self.finished = self.directory / "native-task-1w-1c-r1"
        (self.finished / "summary.json").write_text("{}")
        (self.finished / "measured-locust.json").write_text(json.dumps({
            "started_at": 100, "window_seconds": 2,
        }))

    def test_recomputed_statistics_and_partial_runs(self):
        runs = load_runs(self.directory, self.config)
        self.assertEqual([run["status"] for run in runs], [
            "finished", "unfinished", "missing",
        ])
        self.assertEqual(runs[0]["summary"]["throughput_jobs_per_second"],
                         0.5)
        self.assertEqual(runs[0]["summary"]["median_seconds"], 1.5)
        self.assertIsNone(runs[1]["summary"])
        scaling = scaling_chart(runs)
        self.assertEqual(list(scaling.data[0].x), [1])
        timelines = timeline_chart(runs[0])
        self.assertEqual(list(timelines.data[3].y), [0, 1, 2])
        self.assertEqual(len(timelines.data), 4)
        self.assertEqual(timelines.layout.shapes[0].x0, 2)
        other = timeline_chart(runs[1])
        self.assertEqual(len(other.data), 4)
        self.assertEqual(other.layout.title.text,
                         "Timelines: native-task-2w-1c-r1")

    def test_native_comparison_in_browser_report(self):
        self.config["providers"] = {
            "kind": ["browser", "native"], "browsers": ["chrome"],
        }
        runs = load_runs(self.directory, self.config)
        self.assertEqual(len(runs), 6)
        self.assertEqual([run["browser"] for run in runs],
                         ["chrome", "native"] * 3)
        self.assertEqual(runs[1]["status"], "finished")


    def test_standalone_html_preserves_artifacts(self):
        before = {
            path: path.read_bytes() for path in self.directory.rglob("*")
            if path.is_file()
        }
        output = report(self.directory)
        html = output.read_text()
        self.assertIn("&lt;experiment&gt;", html)
        self.assertIn("Experiment status: interrupted", html)
        bundle = re.search(
            r'id="plotly-bundle">([^<]+)</script>', html,
        ).group(1)
        library = gzip.decompress(base64.b64decode(bundle))
        self.assertIn(b"plotly.js", library)
        self.assertLess(len(html.encode("utf-8")), len(library) // 2)
        timelines = re.findall(
            r'id="timeline-data-\d+">([^<]+)</script>', html,
        )
        self.assertEqual(len(timelines), 2)
        for timeline in timelines:
            self.assertEqual(len(json.loads(timeline)["data"]), 4)
        self.assertNotIn('<script src="', html)
        self.assertIn("missing", html)
        for path, contents in before.items():
            self.assertEqual(path.read_bytes(), contents)
        custom = self.directory / "custom.html"
        self.assertEqual(report(self.directory, custom), custom)

    def test_chart_data_escapes_html_without_changing_labels(self):
        runs = load_runs(self.directory, self.config)
        runs[0]["name"] = "</script><script>alert(1)</script>"
        data = chart_data("test-data", timeline_chart(runs[0]))
        payload = data.split(">", 1)[1].rsplit("</script>", 1)[0]
        self.assertNotIn("<", payload)
        self.assertEqual(json.loads(payload)["layout"]["title"]["text"],
                         f"Timelines: {runs[0]['name']}")

    def test_custom_plot_embeds_completed_runs_and_system_metrics(self):
        (self.finished / "measured-system.jsonl").write_text(json.dumps({
            "queue_depth": 7, "workers": [],
        }) + "\n")
        (self.finished / "measured-locust.json").write_text(json.dumps({
            "started_at": 100, "window_seconds": 2,
            "batch_completion_seconds": 3,
        }))
        html = report(self.directory).read_text()
        payload = re.search(
            r'id="custom-data">([^<]+)</script>', html,
        ).group(1)
        rows = json.loads(payload)
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["workers"], 1)
        self.assertEqual(rows[0]["concurrent_clients"], 1)
        self.assertEqual(rows[0]["median_seconds"], 1.5)
        self.assertEqual(rows[0]["queue_depth_mean"], 7)
        self.assertEqual(rows[0]["batch_completion_seconds"], 3)
        self.assertIsNone(rows[0]["computation_median_seconds"])

    def test_jsonl_only_ignores_incomplete_tail(self):
        path = self.finished / "measured.jsonl"
        self.assertEqual(read_records(path), self.samples)
        path.write_text("invalid\n")
        with self.assertRaises(json.JSONDecodeError):
            read_records(path)

    def test_report_before_any_runs(self):
        self.config["experiment"]["workers"] = [8]
        (self.directory / "manifest.json").write_text(json.dumps({
            "config": self.config, "status": "running",
        }))
        self.assertTrue(report(self.directory).exists())


if __name__ == "__main__":
    unittest.main()

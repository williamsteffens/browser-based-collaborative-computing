"""Check offline reporting without starting benchmark infrastructure."""

import base64
import gzip
import json
import re
import shutil
import subprocess
import tempfile
import unittest
from urllib.parse import unquote
from pathlib import Path

from benchmarks.harness.report import (
    CHART_SCRIPT, chart_data, load_runs, read_records, report, scaling_chart,
    timeline_chart,
    provider_chart,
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

    def test_provider_activity_counts_validated_work_once(self):
        run = load_runs(self.directory, self.config)[0]
        run["provider_map"] = {"uuid-a": "native-small"}
        run["stats"]["finished_at"] = 104
        sample = {
            **self.samples[0], "job_id": "job-a", "work_id": "work-2",
            "provider_id": "uuid-a", "work_units": 100000,
            "work_unit": "samples",
        }
        run["samples"] = [sample, sample, {
            **sample, "job_id": "invalid", "finished_at": 103,
            "success": False, "error": "stdout mismatch",
        }]
        run["attempts"] = [{
            "job_id": "job-a", "work_id": f"work-{index}",
            "worker_id": "uuid-a", "provider": "native-small",
            "attempt": index, "assigned_at": 100 + index * 0.1,
            "finished_at": 100.5 + index * 0.1,
            "status": "queued" if index == 1 else "completed",
            "computation_seconds": 0.1,
            "phase_timings": {
                "startup_seconds": 0.01, "download_seconds": 0.01,
                "setup_seconds": 0.02, "output_upload_seconds": 0.01,
            },
        } for index in (1, 2)]
        run["system"] = [{
            "sampled_at": 101, "workers": [{
                "worker": "native-small", "scope": "container",
                "cpu_quota_percent": 80, "cpu_percent": 40,
                "memory_limit_percent": 50,
                "container_memory_bytes": 128,
                "memory_limit_bytes": 256,
                "throttled_periods_percent": 20,
            }],
        }]
        figure = provider_chart(run)
        completions = next(trace for trace in figure.data
                           if trace.name == "native-small"
                           and trace.xaxis == "x2")
        self.assertEqual(list(completions.y), [0, 100000, 100000])
        execution = next(trace for trace in figure.data
                         if trace.name == "Execution")
        self.assertEqual(list(execution.x), [0.1, 0.1])
        self.assertTrue(any(trace.name.startswith("Failed / retried")
                            for trace in figure.data))
        self.assertTrue(any(trace.name.startswith("Client failure")
                            for trace in figure.data))
        cpu = next(trace for trace in figure.data if trace.xaxis == "x3")
        self.assertEqual(list(cpu.y), [80])
        self.assertIn("samples", figure.layout.annotations[1].text)

    def test_mixed_runs_and_unmeasured_attempts(self):
        self.config["providers"]["instances"] = [{"name": "provider-a"}]
        runs = load_runs(self.directory, self.config)
        self.assertTrue(all(run["browser"] == "mixed" for run in runs))
        run = runs[0]
        run["stats"] = {"started_at": 100, "finished_at": 102}
        run["attempts"] = [{
            "job_id": "job-a", "work_id": "work-a", "worker_id": "uuid-a",
            "attempt": 1, "assigned_at": 100.5, "finished_at": 101.5,
            "status": "lease_expired", "phase_timings": None,
        }]
        figure = provider_chart(run)
        unknown = next(trace for trace in figure.data
                       if trace.name == "Other / unmeasured")
        self.assertEqual(list(unknown.x), [1])
        self.assertEqual(list(unknown.base), [0.5])
        self.assertIsNotNone(provider_chart(None))

    def test_oom_startup_failure_remains_selectable_without_job_samples(self):
        folder = self.directory / "native-task-4w-1c-r1"
        folder.mkdir()
        (folder / "containers.json").write_text(json.dumps({
            "containers": {"provider-1": {
                "state": {"OOMKilled": True}, "oom_events": [],
            }},
        }))
        html = report(self.directory).read_text()
        self.assertIn("native-task-4w-1c-r1</option>", html)
        self.assertIn("Docker OOM event: provider-1", html)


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

    @unittest.skipUnless(shutil.which("node"), "Node.js is required")
    def test_task_averages_preserve_groups_and_skip_missing_metrics(self):
        helper = CHART_SCRIPT.split("<script>", 1)[1].split(
            "function initializeCustomPlot", 1,
        )[0]
        script = helper + """
const assert = require("node:assert/strict");
const base = {
    task: "small", browser: "chrome", workers: 1, concurrent_clients: 1,
    repetition: 1, median_seconds: 2, computation_median_seconds: null
};
const rows = taskAverageRows([
    base,
    {...base, repetition: 2, median_seconds: 4,
     computation_median_seconds: 10},
    {...base, browser: "native", median_seconds: 8},
    {...base, task: "large", median_seconds: 12},
    {...base, workers: 2, median_seconds: 16},
    {...base, concurrent_clients: 2, median_seconds: 20}
], ["median_seconds", "computation_median_seconds"]);
assert.equal(rows.length, 5);
assert.equal(rows[0].median_seconds, 3);
assert.equal(rows[0].computation_median_seconds, 10);
assert.equal(rows[1].computation_median_seconds, null);
assert.deepEqual(rows.slice(1).map(row => row.median_seconds),
                 [8, 12, 16, 20]);
assert.equal(rows[0].repetition, undefined);
assert.deepEqual(taskAverageRows([], ["median_seconds"]), []);
"""
        subprocess.run(["node", "-e", script], check=True)

    def test_report_before_any_runs(self):
        self.config["experiment"]["workers"] = [8]
        (self.directory / "manifest.json").write_text(json.dumps({
            "config": self.config, "status": "running",
        }))
        self.assertTrue(report(self.directory).exists())

    def test_chrome_trace_links_and_profiling_label(self):
        self.config["providers"]["chrome_trace"] = True
        (self.directory / "manifest.json").write_text(json.dumps({
            "config": self.config, "status": "complete",
        }))
        (self.finished / "provider-1-trace.json").write_text(
            '{"traceEvents":[]}',
        )
        (self.finished / "provider-2-trace.json.part").write_text("incomplete")
        html = report(self.directory).read_text()
        self.assertIn('native-task-1w-1c-r1/provider-1-trace.json', html)
        self.assertIn('target="_blank" rel="noopener"', html)
        self.assertIn('>provider-1-trace.json</a>', html)
        self.assertNotIn('provider-2-trace.json.part', html)
        self.assertIn('These results include profiling overhead.', html)

    @unittest.skipUnless(shutil.which("node"), "Node.js is required")
    def test_folder_picker_only_opens_the_selected_experiment_report(self):
        helper = CHART_SCRIPT.split("<script>", 1)[1].split(
            "function initializeCustomPlot", 1,
        )[0]
        script = helper + r"""
const assert = require("node:assert/strict");
const nested = {name: "report.html",
                webkitRelativePath: "experiment/nested/report.html"};
const report = {name: "report.html",
                webkitRelativePath: "experiment/report.html"};
assert.equal(experimentReport([nested, report]), report);
assert.throws(() => experimentReport([nested]), /No report.html/);
assert.throws(() => experimentReport([]), /No report.html/);
"""
        subprocess.run(["node", "-e", script], check=True)

    def test_report_dropdown_links_experiments_and_stays_current(self):
        first = self.directory / 'first & experiment'
        second = self.directory / 'second experiment'
        for directory in (first, second):
            directory.mkdir()
            (directory / 'manifest.json').write_text(json.dumps({
                'config': self.config, 'status': 'complete',
            }))
        first_report = report(first)
        self.assertNotIn('second%20experiment', first_report.read_text())
        second_report = report(second)
        for path, other in [(first_report, second_report),
                            (second_report, first_report)]:
            html = path.read_text()
            picker = re.search(
                r"<select id='report-picker'[^>]*>(.*?)</select>", html,
            ).group(1)
            options = re.findall(r'<option value="([^"]+)"', picker)
            destinations = [(path.parent / unquote(value)).resolve()
                            for value in options]
            self.assertIn(path.resolve(), destinations)
            self.assertIn(other.resolve(), destinations)
            self.assertEqual(picker.count(' selected'), 1)
            self.assertIn('&amp;', picker)

    @unittest.skipUnless(shutil.which("node"), "Node.js is required")
    def test_latex_table_exports_selected_columns_and_escaped_values(self):
        helper = CHART_SCRIPT.split("<script>", 1)[1].split(
            "function initializeCustomPlot", 1,
        )[0]
        script = helper + r"""
const assert = require("node:assert/strict");
const rows = [{task: "sample_1&2", browser: "chrome", median_seconds: 1.23456,
               failure_rate: null}];
const tex = latexTable(rows, ["task", "median_seconds", "failure_rate"],
                       "Results: 100% & valid", 3);
assert.ok(tex.includes("\\begin{tabular}{@{}lrl@{}}"));
assert.ok(tex.includes("sample\\_1\\&2 & 1.235 & -- \\\\"));
assert.ok(!tex.includes("chrome"));
assert.ok(tex.includes("\\rowcolors{2}{gray!7}{white}"));
assert.ok(tex.includes("\\caption{Results: 100\\% \\& valid}"));
assert.ok(tex.indexOf("\\caption") > tex.indexOf("\\end{tabular}"));
assert.equal(tableValue(0.000000123, 3), "1.230e-7");
assert.equal(tableValue(Infinity, 3), "—");
assert.equal(tableValue(0, 3), "0");
assert.equal(tableValue(128, 3), "128");
"""
        subprocess.run(["node", "-e", script], check=True)

    @unittest.skipUnless(shutil.which("node"), "Node.js is required")
    def test_stacked_durations_average_repetitions_and_export_as_stacks(self):
        helper = CHART_SCRIPT.split("<script>", 1)[1].split(
            "function initializeCustomPlot", 1,
        )[0]
        script = helper + r"""
const assert = require("node:assert/strict");
const row = {
    task: "small", browser: "chrome", workers: 1, concurrent_clients: 1,
    repetition: 1, breakdown_samples: 10
};
const fields = Object.keys(DURATION_PHASES).map(
    phase => `breakdown_${phase}_mean_seconds`);
for (const field of fields) row[field] = 1;
const second = {...row, repetition: 2};
for (const field of fields) second[field] = 3;
const result = stackedDurationFigure([
    row, second, {...row, browser: "native"},
    {...row, breakdown_samples: 0}, {...row, task: "other"}
], "small");
assert.equal(result.layout.barmode, "stack");
assert.equal(result.traces.length, fields.length);
assert.deepEqual(result.traces[0].y, [2, 1]);
assert.equal(result.traces.reduce((sum, trace) => sum + trace.y[0], 0), 18);
assert.equal(new Set(result.traces.map(trace => trace.offsetgroup)).size, 1);
const tex = latexFigure(result.traces, result.layout);
assert.ok(tex.includes("ybar stacked"));
assert.equal(tex.split("bar shift=0pt").length - 1, fields.length * 2);
assert.equal(stackedDurationFigure([{
    ...row, breakdown_samples: 0
}], "").traces.length, 0);
"""
        subprocess.run(["node", "-e", script], check=True)

    @unittest.skipUnless(shutil.which("node"), "Node.js is required")
    def test_latex_export_preserves_series_axes_and_escapes_labels(self):
        helper = CHART_SCRIPT.split("<script>", 1)[1].split(
            "function initializeCustomPlot", 1,
        )[0]
        script = helper + r"""
const assert = require("node:assert/strict");
const traces = [{
    x: ["small_100%", "large&task"], y: [1.25, 2.5], yaxis: "y",
    name: "Chrome_100%", type: "scatter", mode: "lines+markers",
    marker: {color: "#0072b2", symbol: 0}, line: {dash: "solid"}
}, {
    x: ["small_100%", "large&task"], y: [3, 4], yaxis: "y2",
    name: "Native & right", type: "bar", marker: {color: "#d55e00"}
}];
const layout = {
    xaxis: {title: {text: "Task"}, range: [-0.5, 1.5]},
    yaxis: {title: {text: "Time (s)"}, range: [0, 5]},
    yaxis2: {title: {text: "Rate_2"}, range: [0, 10]}
};
const tex = latexFigure(traces, layout);
assert.ok(tex.includes("\\begin{figure}[htbp]"));
assert.equal(tex.split("\\begin{axis}").length - 1, 2);
assert.ok(tex.includes("small\\_100\\%"));
assert.ok(tex.includes("large\\&task"));
assert.ok(tex.includes("Chrome\\_100\\%"));
assert.ok(tex.includes("Native \\& right"));
assert.ok(tex.includes("coordinates {(0,1.25) (1,2.5)};"));
assert.ok(tex.includes("coordinates {(0,3) (1,4)};"));
assert.ok(tex.includes("axis y line*=right"));
assert.ok(tex.includes("ymin=0, ymax=10"));
assert.ok(tex.includes("ybar, bar width=9pt"));
assert.ok(tex.includes("\\definecolor{series0}{RGB}{0,114,178}"));
const numeric = latexFigure([
    {...traces[0], x: [100, 1000]}
], layout);
assert.ok(numeric.includes("coordinates {(100,1.25) (1000,2.5)};"));
assert.ok(!numeric.includes("xticklabels="));
assert.equal(numeric.split("\\begin{axis}").length - 1, 1);
"""
        subprocess.run(["node", "-e", script], check=True)


if __name__ == "__main__":
    unittest.main()

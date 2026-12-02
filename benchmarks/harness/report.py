"""Generate a standalone, offline HTML report from harness artifacts."""

import argparse
import base64
import gzip
import itertools
import json
import os
import re
from html import escape
from pathlib import Path
from urllib.parse import quote

import plotly.graph_objects as go
from plotly.colors import qualitative
from plotly.offline import get_plotlyjs
from plotly.subplots import make_subplots

from .results import BREAKDOWN_PHASES, summarize, summarize_system


def read_records(path):
    """Allow a snapshot while the final JSONL record is still being written."""
    if not path.exists():
        return []
    records = []
    with path.open() as stream:
        for line in stream:
            if not line.endswith("\n"):
                break
            records.append(json.loads(line))
    return records


def report_picker(directory, output):
    """Link sibling experiments using paths relative to each HTML report."""
    directory, output = directory.resolve(), output.resolve()
    reports = {
        path.parent: path
        for path in sorted(directory.parent.glob("*/report.html"),
                           reverse=True)
        if (path.parent / "manifest.json").is_file()
        and path.parent != directory
    }
    reports = {directory: output, **reports}
    options = []
    for experiment, path in reports.items():
        relative = quote(Path(os.path.relpath(path, output.parent)).as_posix())
        selected = " selected" if path == output else ""
        options.append(f'<option value="{escape(relative)}"{selected}>'
                       f'{escape(experiment.name)}</option>')
    return (
        f"<select id='report-picker' data-base-url='{escape(output.as_uri())}' "
        "aria-label='Select experiment report'>" + "".join(options)
        + "</select>"
    )


def load_runs(directory, config):
    experiment = config["experiment"]
    providers = config["providers"]
    kinds = providers["kind"]
    if isinstance(kinds, str):
        kinds = [kinds]
    browsers = [
        runtime for kind in kinds
        for runtime in (
            providers.get("browsers", [providers.get("browser", "chrome")])
            if kind == "browser" else ["native"]
        )
    ]
    if providers.get("instances"):
        browsers = ["mixed"]
    runs = []
    for task, workers, clients, repetition, browser in itertools.product(
        config["tasks"], experiment["workers"],
        experiment["concurrent_clients"],
        range(1, experiment["repetitions"] + 1), browsers,
    ):
        name = f"{browser}-{task['name']}-{workers}w-{clients}c-r{repetition}"
        folder = directory / name
        samples = read_records(folder / "measured.jsonl")
        stats_path = folder / "measured-locust.json"
        stats = (
            json.loads(stats_path.read_text()) if stats_path.exists() else {}
        )
        finished = (
            (folder / "summary.json").exists()
            and not stats.get("interrupted", False)
        )
        window = stats.get("window_seconds")
        summary = None
        if finished and window is not None and window > 0:
            summary = {
                **summarize(samples, window),
                **summarize_system(read_records(
                    folder / "measured-system.jsonl",
                )),
                "batch_completion_seconds": stats.get(
                    "batch_completion_seconds",
                ),
            }
        runs.append({
            "name": name, "task": task["name"], "workers": workers,
            "clients": clients, "repetition": repetition,
            "browser": browser, "samples": samples, "stats": stats,
            "summary": summary,
            "attempts": read_records(folder / "measured-attempts.jsonl"),
            "system": read_records(folder / "measured-system.jsonl"),
            "provider_map": (
                json.loads((folder / "providers.json").read_text())
                if (folder / "providers.json").exists() else {}
            ),
            "containers": (
                json.loads((folder / "containers.json").read_text())
                .get("containers", {})
                if (folder / "containers.json").exists() else {}
            ),
            "status": (
                "finished" if finished else
                "unfinished" if folder.exists() else "missing"
            ),
        })
    return runs


def scaling_chart(runs):
    fields = (
        ("throughput_jobs_per_second", "Throughput (jobs/s)"),
        ("median_seconds", "Median latency (s)"),
        ("p95_seconds", "p95 latency (s)"),
    )
    figure = make_subplots(rows=1, cols=3, subplot_titles=[
        title for _, title in fields
    ])
    tasks = list(dict.fromkeys(run["task"] for run in runs))
    groups = dict.fromkeys(
        (run["task"], run["browser"], run["clients"]) for run in runs
    )
    for task, browser, clients in groups:
        selected = [
            run for run in runs if run["summary"] is not None
            and (run["task"], run["browser"], run["clients"])
            == (task, browser, clients)
        ]
        color = qualitative.Plotly[tasks.index(task) % len(qualitative.Plotly)]
        label = f"{task} / {browser} / {clients} clients"
        for column, (field, _) in enumerate(fields, 1):
            figure.add_trace(go.Scatter(
                x=[run["workers"] for run in selected],
                y=[run["summary"][field] for run in selected],
                text=[run["name"] for run in selected],
                mode="markers", name=label, legendgroup=label,
                showlegend=column == 1, marker={"color": color},
                hovertemplate="%{text}<br>Workers: %{x}<br>%{y}<extra></extra>",
            ), row=1, col=column)
    figure.update_xaxes(title_text="Providers", dtick=1,
                        gridcolor="#e7ebef", automargin=True)
    figure.update_yaxes(gridcolor="#e7ebef", automargin=True)
    figure.update_annotations(font_size=13)
    figure.update_layout(
        height=500, paper_bgcolor="white", plot_bgcolor="white",
        font={"family": "Arial, sans-serif", "size": 12,
              "color": "#465d73"},
        margin={"t": 45, "b": 120, "l": 50, "r": 25},
        legend={"orientation": "h", "y": -0.3, "font": {"size": 10}},
    )
    return figure


def timeline_chart(run):
    figure = make_subplots(rows=2, cols=1, subplot_titles=(
        "Job latency", "Cumulative successful completions",
    ))
    if run is not None:
        samples = sorted(run["samples"], key=lambda item: item["finished_at"])
        start = run["stats"].get("started_at", min(
            (sample["started_at"] for sample in samples), default=0,
        ))
        for label, color, selected in (
            ("Window success", "#1f77b4", [
                item for item in samples
                if item["success"] and item["during_window"]
            ]),
            ("Drain success", "#ff7f0e", [
                item for item in samples
                if item["success"] and not item["during_window"]
            ]),
            ("Failure", "#d62728", [
                item for item in samples if not item["success"]
            ]),
        ):
            figure.add_trace(go.Scatter(
                x=[item["finished_at"] - start for item in selected],
                y=[item["latency_seconds"] for item in selected],
                mode="markers", name=label, marker={"color": color},
            ), row=1, col=1)
        successes = [item for item in samples if item["success"]]
        figure.add_trace(go.Scatter(
            x=[0] + [item["finished_at"] - start for item in successes],
            y=list(range(len(successes) + 1)), mode="lines",
            line={"shape": "hv"}, name="Successful completions",
        ), row=2, col=1)
        window = run["stats"].get("window_seconds")
        if window is not None:
            for axis in ("x", "x2"):
                figure.add_shape(
                    type="line", xref=axis, yref="paper",
                    x0=window, x1=window, y0=0, y1=1,
                    line={"dash": "dash", "color": "gray"},
                )
        figure.update_layout(title=f"Timelines: {run['name']}")
    figure.update_layout(
        height=750, paper_bgcolor="white", plot_bgcolor="white",
        font={"family": "Arial, sans-serif", "size": 12,
              "color": "#465d73"},
        title_font_size=13,
        margin={"t": 90, "b": 110, "l": 60, "r": 25},
        legend={"orientation": "h", "y": -0.15},
    )
    figure.update_annotations(font_size=13)
    figure.update_xaxes(gridcolor="#e7ebef", automargin=True)
    figure.update_yaxes(gridcolor="#e7ebef", automargin=True)
    figure.update_xaxes(title_text="Seconds since measurement start")
    figure.update_yaxes(title_text="Latency (s)", row=1, col=1)
    figure.update_yaxes(title_text="Successes", row=2, col=1)
    return figure


def provider_chart(run):
    """Keep useful output and resource consumption on one shared time axis."""
    system = run.get("system", []) if run else []
    container_scope = bool(run and run.get("containers")) or any(
        worker.get("scope") == "container"
        for sample in system for worker in sample.get("workers", [])
    )
    unit = next((sample.get("work_unit", "jobs")
                 for sample in run["samples"]), "jobs") if run else "jobs"
    figure = make_subplots(
        rows=5, cols=1, shared_xaxes=True, vertical_spacing=0.07,
        subplot_titles=(
            "Provider activity (phase boundaries reconstructed)",
            f"Cumulative validated work ({unit})",
            "CPU (% of quota)" if container_scope else "CPU (% of one core)",
            "Container memory (% of limit)" if container_scope
            else "Process-tree RSS (MiB)",
            "CPU scheduling periods throttled (%)",
        ),
        row_heights=[0.28, 0.24, 0.18, 0.18, 0.12],
    )
    if run:
        samples = run["samples"]
        attempts = run.get("attempts", [])
        mapping = run.get("provider_map", {})
        start = run["stats"].get("started_at", min(
            (sample["started_at"] for sample in samples), default=0,
        ))
        end = run["stats"].get("finished_at", max(
            [sample["finished_at"] for sample in samples] + [start],
        ))
        names = sorted(set(mapping.values()) | {
            worker["worker"] for sample in system
            for worker in sample.get("workers", [])
        } | {attempt.get("provider", attempt["worker_id"])
             for attempt in attempts})
        colors = {name: qualitative.Plotly[index % len(qualitative.Plotly)]
                  for index, name in enumerate(names)}
        phases = {
            "Startup": "#9467bd", "Download": "#17becf",
            "Runtime setup": "#ff7f0e", "Execution": "#2ca02c",
            "Output upload": "#1f77b4", "Other / unmeasured": "#bdbdbd",
        }
        bars = {phase: [] for phase in phases}
        terminal = []
        for attempt in attempts:
            name = attempt.get("provider", attempt["worker_id"])
            assigned = attempt["assigned_at"]
            finished = attempt.get("finished_at") or end
            timings = attempt.get("phase_timings")
            computation = attempt.get("computation_seconds")
            segments = []
            if timings is not None and computation is not None:
                segments = [
                    ("Startup", timings.get("startup_seconds")),
                    ("Download", timings.get("download_seconds")),
                    ("Runtime setup", timings.get("setup_seconds")),
                    ("Execution", computation),
                    ("Output upload", timings.get("output_upload_seconds")),
                ]
                if (any(seconds is None or seconds < 0
                        for _, seconds in segments)
                        or sum(seconds for _, seconds in segments)
                        > finished - assigned + 1e-6):
                    segments = []
            cursor = assigned
            detail = (f"Job {attempt['job_id']}<br>"
                      f"Attempt {attempt['attempt']}: {attempt['status']}")
            for phase, seconds in segments:
                if seconds > 0:
                    bars[phase].append((name, cursor - start, seconds, detail))
                cursor += seconds
            if finished > cursor:
                bars["Other / unmeasured"].append((
                    name, cursor - start, finished - cursor, detail,
                ))
            if attempt["status"] != "completed":
                terminal.append((name, finished - start, detail))
        for phase, rows in bars.items():
            if rows:
                figure.add_trace(go.Bar(
                    name=phase, orientation="h",
                    y=[row[0] for row in rows],
                    base=[row[1] for row in rows],
                    x=[row[2] for row in rows],
                    customdata=[row[3] for row in rows],
                    marker_color=phases[phase], width=0.55,
                    hovertemplate=("%{y}<br>%{customdata}<br>"
                                   + phase + ": %{x:.4f}s<extra></extra>"),
                ), row=1, col=1)
        if terminal:
            figure.add_trace(go.Scatter(
                name="Failed / retried / unfinished attempt", mode="markers",
                y=[row[0] for row in terminal],
                x=[row[1] for row in terminal],
                text=[row[2] for row in terminal],
                marker={"symbol": "x", "color": "#d62728", "size": 9},
                hovertemplate="%{y}<br>%{text}<extra></extra>",
            ), row=1, col=1)
        winners = {attempt["work_id"]: attempt for attempt in attempts}
        completions = {}
        seen = set()
        for sample in sorted(samples, key=lambda row: row["finished_at"]):
            identity = sample.get("job_id")
            if not sample["success"] or identity is None or identity in seen:
                continue
            seen.add(identity)
            attempt = winners.get(sample.get("work_id"), {})
            provider = sample.get("provider_id") or attempt.get("worker_id")
            if not provider:
                continue
            name = mapping.get(provider, provider)
            completions.setdefault(name, []).append(sample)
        for name, rows in completions.items():
            x, y, total = [0], [0], 0
            for sample in rows:
                total += sample.get("work_units", 1)
                x.append(sample["finished_at"] - start)
                y.append(total)
            figure.add_trace(go.Scatter(
                name=name, legendgroup=name, mode="lines",
                x=x + [end - start], y=y + [total],
                line={"shape": "hv", "color": colors.get(name)},
                hovertemplate=("%{x:.2f}s: %{y:,.2f} " + unit
                               + "<extra>%{fullData.name}</extra>"),
            ), row=2, col=1)
        rejected = []
        for sample in samples:
            if sample["success"] or not sample.get("provider_id"):
                continue
            provider = sample["provider_id"]
            rejected.append((mapping.get(provider, provider), sample))
        if rejected:
            figure.add_trace(go.Scatter(
                name="Client failure / validation rejected", mode="markers",
                y=[name for name, _ in rejected],
                x=[sample["finished_at"] - start for _, sample in rejected],
                text=[sample.get("error") for _, sample in rejected],
                marker={"symbol": "diamond-open", "color": "#d62728"},
                hovertemplate="%{y}<br>%{text}<extra></extra>",
            ), row=1, col=1)
        fields = (
            (3, "cpu_quota_percent" if container_scope else "cpu_percent"),
            (4, "memory_limit_percent" if container_scope
             else "memory_rss_bytes"),
            (5, "throttled_periods_percent"),
        )
        for name in names:
            rows = [(sample["sampled_at"] - start, worker)
                    for sample in system
                    for worker in sample.get("workers", [])
                    if worker["worker"] == name]
            for index, field in fields:
                values = [worker.get(field) for _, worker in rows]
                if not any(value is not None for value in values):
                    continue
                if field == "memory_rss_bytes":
                    values = [value / 2 ** 20 if value is not None else None
                              for value in values]
                figure.add_trace(go.Scatter(
                    name=name, legendgroup=name,
                    showlegend=(name not in completions and index == 3),
                    mode="lines", x=[at for at, _ in rows], y=values,
                    line={"color": colors[name]}, connectgaps=False,
                    customdata=[[
                        worker.get("cpu_percent"),
                        worker.get("container_memory_bytes"),
                        worker.get("memory_limit_bytes"),
                        worker.get("throttled_seconds"),
                        worker.get("oom_killed"),
                    ] for _, worker in rows],
                    hovertemplate=(
                        "%{x:.2f}s: %{y:.2f}<br>CPU (% one core): "
                        "%{customdata[0]}<br>Container memory (bytes): "
                        "%{customdata[1]} / %{customdata[2]}<br>"
                        "Throttled (s): %{customdata[3]}<br>"
                        "OOM killed: %{customdata[4]}"
                        "<extra>%{fullData.name}</extra>"
                    ),
                ), row=index, col=1)
        if container_scope:
            for row in (3, 4):
                figure.add_hline(y=100, line_dash="dot", row=row, col=1)
        window = run["stats"].get("window_seconds")
        if window is not None:
            figure.add_vline(x=window, line_dash="dash", line_color="gray")
        figure.update_layout(
            title=f"Provider work and resources: {run['name']}",
        )
        if not attempts:
            figure.add_annotation(
                text="No attempt records available for this run",
                xref="paper", yref="paper", x=0.5, y=1, showarrow=False,
            )
        oom = [name for name, container in run.get("containers", {}).items()
               if container.get("state", {}).get("OOMKilled")
               or container.get("oom_events")]
        if oom:
            figure.add_annotation(
                text="Docker OOM event: " + escape(", ".join(oom)),
                xref="paper", yref="paper", x=0.5, y=1.07,
                showarrow=False, font={"color": "#d62728"},
            )
    figure.update_layout(
        height=1250, barmode="overlay", template="plotly_white",
        margin={"t": 100, "b": 100, "l": 110, "r": 30},
        legend={"orientation": "h", "y": -0.08},
    )
    figure.update_yaxes(type="category", row=1, col=1)
    figure.update_xaxes(title_text="Seconds since measurement start",
                       row=5, col=1)
    return figure


def chart_data(identifier, figure):
    # JSON script contents must not be able to close their HTML element.
    figure.update_layout(template=None)
    data = figure.to_json().replace("<", "\\u003c")
    return (
        f'<script type="application/json" id="{identifier}">'
        f'{data}</script>'
    )


# Keep the report self-contained without making the HTML parser read 5 MB of
# JavaScript before it can display the report. Decompress after the first paint.
CHART_SCRIPT = r"""
<script>
const DURATION_PHASES = __DURATION_PHASES__;

function experimentReport(files) {
    const report = [...files].find(file => file.name === "report.html"
        && file.webkitRelativePath.split("/").length === 2);
    if (!report) throw new Error("No report.html in the selected folder. "
        + "Generate it with python -m benchmarks.harness.report "
        + "PATH_TO_EXPERIMENT, then choose the folder again.");
    return report;
}

function initializeReportPicker() {
    const reports = document.getElementById("report-picker");
    if (window.location.protocol === "blob:") {
        for (const link of document.querySelectorAll("a[data-artifact]")) {
            link.href = new URL(link.getAttribute("href"),
                                reports.dataset.baseUrl).href;
        }
    }
    reports.addEventListener("change", () => {
        const base = window.location.protocol === "blob:"
            ? reports.dataset.baseUrl : window.location.href;
        window.location.assign(new URL(reports.value, base).href);
    });
    const picker = document.getElementById("experiment-folder");
    const status = document.getElementById("experiment-status");
    document.getElementById("choose-experiment").addEventListener(
        "click", () => picker.click()
    );
    picker.addEventListener("change", async () => {
        if (!picker.files.length) return;
        try {
            status.textContent = "Opening experiment report…";
            const source = await experimentReport(picker.files).text();
            const url = URL.createObjectURL(new Blob(
                [source], {type: "text/html;charset=utf-8"}
            ));
            window.location.assign(url);
        } catch (error) {
            status.textContent = String(error.message || error);
        } finally {
            picker.value = "";
        }
    });
}

function latexEscape(value) {
    const escapes = {
        "\\": "\\textbackslash{}", "{": "\\{", "}": "\\}",
        "$": "\\$", "&": "\\&", "#": "\\#", "_": "\\_",
        "%": "\\%", "~": "\\textasciitilde{}",
        "^": "\\textasciicircum{}"
    };
    return String(value).replace(/[\\{}$&#_%~^]/g, char => escapes[char]);
}

function metricLabel(field) {
    return ({
        task: "Task", browser: "Runtime", workers: "Providers",
        concurrent_clients: "Clients", repetition: "Repetition", name: "Run",
        median_seconds: "Median job latency (s)",
        p95_seconds: "95th-percentile job latency (s)",
        computation_median_seconds: "Median computation time (s)",
        computation_mean_seconds: "Mean computation time (s)",
        computation_p95_seconds: "95th-percentile computation time (s)",
        throughput_jobs_per_second: "Throughput (jobs/s)",
        work_units_per_second: "Validated work units/s",
        validated_work_units: "Validated work units",
        total_worker_container_memory_bytes_mean:
            "Mean provider container memory (bytes)",
        failure_rate: "Failure rate"
    }[field] || field.replaceAll("_", " "));
}

function downloadText(text, filename) {
    const url = URL.createObjectURL(new Blob(
        [text], {type: "text/plain;charset=utf-8"}
    ));
    const link = document.createElement("a");
    link.href = url;
    link.download = filename;
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
}

function tableValue(value, precision) {
    if (value == null || (typeof value === "number"
                         && !Number.isFinite(value))) return "—";
    if (typeof value !== "number") return String(value);
    if (Number.isInteger(value)) return String(value);
    return value !== 0 && Math.abs(value) < 10 ** -precision
        ? value.toExponential(precision) : value.toFixed(precision);
}

function latexTable(rows, columns, caption, precision) {
    const alignment = columns.map(field => rows.some(row =>
        typeof row[field] === "number") ? "r" : "l").join("");
    const lines = [
        "% Preamble: \\usepackage{booktabs}",
        "% Preamble: \\usepackage[table]{xcolor}",
        "% Preamble: \\usepackage{graphicx}",
        "% Include with \\input{benchmark-table.tex}.",
        "\\begin{table}[htbp]", "\\centering", "\\small", "\\begingroup",
        "\\rowcolors{2}{gray!7}{white}",
        "\\resizebox{\\linewidth}{!}{%",
        `\\begin{tabular}{@{}${alignment}@{}}`, "\\toprule",
        columns.map(field => latexEscape(metricLabel(field))).join(" & ")
            + " \\\\", "\\midrule"
    ];
    for (const row of rows) {
        lines.push(columns.map(field => {
            const value = tableValue(row[field], precision);
            return value === "—" ? "--" : latexEscape(value);
        }).join(" & ") + " \\\\");
    }
    lines.push("\\bottomrule", "\\end{tabular}%", "}", "\\endgroup",
               `\\caption{${latexEscape(caption)}}`,
               "\\label{tab:benchmark-results}", "\\end{table}");
    return lines.join("\n") + "\n";
}

function initializeCustomTable(container, rows) {
    const get = role => container.querySelector(`[data-role="${role}"]`);
    const fields = [...new Set(rows.flatMap(row => Object.keys(row)))];
    const dimensions = ["task", "browser", "workers", "concurrent_clients"];
    const columns = get("table-columns");
    const defaults = [...dimensions, "computation_median_seconds",
        "median_seconds", "throughput_jobs_per_second", "failure_rate"];
    const numeric = fields.filter(field => rows.some(row =>
        typeof row[field] === "number"));
    const ordered = [...dimensions, "repetition", ...fields.filter(field =>
        ![...dimensions, "repetition"].includes(field))]
        .filter(field => fields.includes(field));
    for (const field of ordered) {
        const label = document.createElement("label");
        const checkbox = document.createElement("input");
        checkbox.type = "checkbox";
        checkbox.value = field;
        checkbox.checked = defaults.includes(field);
        label.append(checkbox, document.createTextNode(metricLabel(field)));
        columns.append(label);
    }
    for (const field of ["task", "browser"]) {
        for (const value of new Set(rows.map(row => row[field]))) {
            get(`table-${field}`).add(new Option(value, value));
        }
    }
    let selectedRows = [], selectedColumns = [];
    const render = () => {
        const average = get("table-view").value === "average";
        const repetition = columns.querySelector('[value="repetition"]');
        if (repetition) repetition.disabled = average;
        selectedColumns = [...columns.querySelectorAll("input:checked")]
            .filter(input => !input.disabled).map(input => input.value);
        selectedRows = (average ? taskAverageRows(rows,
            numeric.filter(field => field !== "repetition")) : rows)
            .filter(row => ["task", "browser"].every(field =>
                !get(`table-${field}`).value
                || row[field] === get(`table-${field}`).value));
        const precision = Number(get("table-precision").value);
        const table = get("table-preview");
        table.replaceChildren();
        const head = table.createTHead().insertRow();
        for (const field of selectedColumns) {
            const cell = document.createElement("th");
            cell.scope = "col";
            cell.textContent = metricLabel(field);
            cell.className = numeric.includes(field) ? "number" : "text";
            head.append(cell);
        }
        const body = table.createTBody();
        for (const row of selectedRows) {
            const tr = body.insertRow();
            for (const field of selectedColumns) {
                const cell = tr.insertCell();
                cell.textContent = tableValue(row[field], precision);
                cell.className = numeric.includes(field) ? "number" : "text";
            }
        }
        get("table-caption-preview").textContent = get("table-caption").value;
        get("table-export").disabled = !selectedRows.length
            || !selectedColumns.length;
        get("table-status").textContent = !selectedColumns.length
            ? "Select at least one column." : !selectedRows.length
                ? "No completed runs match these filters."
                : `${selectedRows.length} rows · ${selectedColumns.length} `
                    + "columns" + (average ? " · Mean across repetitions" : "");
    };
    container.addEventListener("change", render);
    get("table-caption").addEventListener("input", render);
    for (const action of ["all", "none"]) {
        get(`table-${action}`).addEventListener("click", () => {
            for (const input of columns.querySelectorAll("input")) {
                input.checked = action === "all";
            }
            render();
        });
    }
    get("table-export").addEventListener("click", () => {
        downloadText(latexTable(selectedRows, selectedColumns,
            get("table-caption").value,
            Number(get("table-precision").value)), "benchmark-table.tex");
    });
    render();
}

function latexFigure(traces, layout) {
    const stacked = layout.barmode === "stack";
    const categories = [...new Set(traces.flatMap(trace => trace.x))];
    const categorical = categories.some(value => typeof value !== "number");
    const axisOptions = [
        "width=0.82\\linewidth", "height=0.52\\linewidth",
        "scale only axis", "tick align=outside",
        "axis line style={black!50}", "tick style={black!50}",
        "font=\\small", "grid=major", "grid style={black!10}",
        ...(stacked ? ["ybar stacked"] : []),
        `xlabel={${latexEscape(layout.xaxis.title.text)}}`,
        "legend style={draw=none, at={(0.5,-0.32)}, anchor=north, "
            + "legend columns=2, font=\\footnotesize}",
        ...(categorical ? [
            `xtick={${categories.map((_, index) => index).join(",")}}`,
            "xticklabels={" + categories.map(value => {
                const index = (layout.xaxis.tickvals || []).indexOf(value);
                const text = index < 0 ? value : layout.xaxis.ticktext[index];
                return `{${latexEscape(text)}}`;
            }).join(",") + "}",
            "x tick label style={rotate=25, anchor=east}",
            "enlarge x limits=0.15"
        ] : [])
    ];
    const dual = traces.some(trace => trace.yaxis === "y2");
    const lines = [
        "% Preamble: \\usepackage{pgfplots}",
        "% Preamble: \\pgfplotsset{compat=1.18}",
        "% Include this file with \\input{benchmark-figure.tex}.",
        "% Export contains the visible data and current axis ranges.",
        "\\begin{figure}[htbp]", "\\centering", "\\begin{tikzpicture}"
    ];
    const styles = traces.map((trace, index) => {
        const hex = trace.marker.color.replace("#", "");
        const rgb = [0, 2, 4].map(offset =>
            parseInt(hex.slice(offset, offset + 2), 16));
        lines.push(`\\definecolor{series${index}}{RGB}{${rgb.join(",")}}`);
        const style = [`color=series${index}`, "line width=1pt"];
        if (trace.type === "bar") {
            const bars = traces.filter(item => item.type === "bar");
            const shift = stacked ? 0
                : (bars.indexOf(trace) - (bars.length - 1) / 2) * 10;
            if (!stacked) style.push("ybar");
            style.push("bar width=9pt", `bar shift=${shift}pt`,
                       `fill=series${index}!80`);
        } else {
            style.push(`mark=${["*", "square*", "triangle*", "diamond*"]
                [trace.marker.symbol % 4]}`, "mark size=2.5pt");
            if (trace.mode === "markers") style.push("only marks");
            if (trace.line.dash === "dash") style.push("dashed");
        }
        return style.join(", ");
    });
    for (const axis of dual ? ["y", "y2"] : ["y"]) {
        const right = axis === "y2";
        const yaxis = right ? layout.yaxis2 : layout.yaxis;
        const options = [...axisOptions,
            `ylabel={${latexEscape(yaxis.title.text)}}`];
        if (dual) options.push(`axis y line*=${right ? "right" : "left"}`,
                              `axis x line=${right ? "none" : "bottom"}`);
        if (right) options.push("grid=none", "xtick=\\empty", "xlabel={}");
        if (layout.xaxis.range) options.push(
            `xmin=${layout.xaxis.range[0]}, xmax=${layout.xaxis.range[1]}`);
        if (yaxis.range) options.push(
            `ymin=${yaxis.range[0]}, ymax=${yaxis.range[1]}`);
        lines.push("\\begin{axis}[", options.join(",\n"), "]");
        traces.forEach((trace, index) => {
            if (trace.yaxis !== axis) return;
            const coordinates = trace.x.map((x, point) =>
                `(${categorical ? categories.indexOf(x) : x},` +
                `${trace.y[point]})`).join(" ");
            lines.push(`\\addplot+[${styles[index]}, forget plot]`,
                       `coordinates {${coordinates}};`);
        });
        if (!right) traces.forEach((trace, index) => {
            lines.push(`\\addlegendimage{${styles[index]}}`,
                       `\\addlegendentry{${latexEscape(trace.name)}}`);
        });
        lines.push("\\end{axis}");
    }
    lines.push("\\end{tikzpicture}",
               "% Replace the caption and label for your document.",
               "\\caption{Benchmark execution comparison.}",
               "\\label{fig:benchmark-comparison}", "\\end{figure}");
    return lines.join("\n") + "\n";
}

function taskAverageRows(rows, metrics) {
    const dimensions = ["task", "browser", "workers", "concurrent_clients"];
    const groups = new Map();
    for (const row of rows) {
        const key = JSON.stringify(dimensions.map(field => row[field]));
        if (!groups.has(key)) groups.set(key, []);
        groups.get(key).push(row);
    }
    return [...groups.values()].map(group => {
        const row = Object.fromEntries(
            dimensions.map(field => [field, group[0][field]])
        );
        row.name = `${row.task} / ${group.length} completed repetitions`;
        for (const metric of metrics) {
            const values = group.map(item => item[metric])
                .filter(Number.isFinite);
            row[metric] = values.length
                ? values.reduce((sum, value) => sum + value, 0) / values.length
                : null;
        }
        return row;
    });
}

function taskLabel(task) {
    const samples = task.match(/^monte-carlo-(\d+)samples$/);
    return samples ? Number(samples[1]).toLocaleString("en-US")
        + " samples" : task;
}

function stackedDurationFigure(rows, task) {
    const phases = Object.keys(DURATION_PHASES);
    const fields = phases.map(phase => `breakdown_${phase}_mean_seconds`);
    const selected = rows.filter(row => (!task || row.task === task)
        && row.breakdown_samples > 0
        && fields.every(field => Number.isFinite(row[field])));
    const averaged = taskAverageRows(selected, fields);
    const labels = averaged.map(row => `${taskLabel(row.task)} · ${row.browser}`
        + ` · ${row.workers}p/${row.concurrent_clients}c`);
    const colors = ["#a6cee3", "#6a8caf", "#cab2d6", "#33a6a6",
        "#e6ab50", "#0072b2", "#63a375", "#cc79a7", "#b4bbc4"];
    return {
        traces: averaged.length ? phases.map((phase, index) => ({
            type: "bar", name: DURATION_PHASES[phase], x: labels,
            y: averaged.map(row => row[fields[index]]), yaxis: "y",
            offsetgroup: "duration", marker: {color: colors[index]},
            hovertemplate: "%{x}<br>%{fullData.name}: %{y:.5f} s<extra></extra>"
        })) : [],
        layout: {
            barmode: "stack", height: 650,
            margin: {t: 25, b: 220, l: 100, r: 30},
            font: {family: "Georgia, Times New Roman, serif", size: 14,
                   color: "#243343"},
            paper_bgcolor: "white", plot_bgcolor: "white",
            xaxis: {title: {text: "Task · runtime · providers/clients"},
                    tickangle: -20, automargin: true},
            yaxis: {title: {text: "Mean end-to-end job latency (s)"},
                    gridcolor: "#e7ebef", rangemode: "tozero",
                    automargin: true},
            legend: {orientation: "h", y: -0.5, x: 0, font: {size: 12}}
        }
    };
}

function initializeCustomPlot(container, rows, config) {
    const get = role => container.querySelector(`[data-role="${role}"]`);
    const xSelect = get("metric-x");
    const ySelect = get("metric-y");
    const rightSelect = get("metric-right");
    const taskSelect = get("metric-task");
    const typeSelect = get("metric-type");
    const controls = [xSelect, ySelect, rightSelect, taskSelect, typeSelect];
    const status = get("custom-status");
    const exportButton = get("export-latex");
    exportButton.addEventListener("click", () => {
        try {
            const plot = get("custom-plot");
            const visible = plot.data.filter(trace =>
                trace.visible !== false && trace.visible !== "legendonly");
            if (!visible.length) throw new Error("No visible data to export");
            downloadText(latexFigure(visible, plot.layout),
                         "benchmark-figure.tex");
            status.textContent = "Exported. Add pgfplots to your preamble "
                + "and include the figure with \\input{benchmark-figure.tex}.";
        } catch (error) {
            status.textContent = "Could not export LaTeX: " + error;
        }
    });
    const fields = [...new Set(rows.flatMap(row => Object.keys(row)))];
    const numeric = fields.filter(field =>
        rows.some(row => Number.isFinite(row[field]))
    ).sort();
    const label = metricLabel;
    for (const field of ["task", ...numeric]) {
        xSelect.add(new Option(label(field), field));
    }
    xSelect.add(new Option("Task average", "task_average"));
    for (const field of numeric) {
        ySelect.add(new Option(label(field), field));
        rightSelect.add(new Option(label(field), field));
    }
    for (const task of new Set(rows.map(row => row.task))) {
        taskSelect.add(new Option(task, task));
    }
    if (!numeric.length) {
        status.textContent = "No completed measurements available yet.";
        return;
    }
    xSelect.value = "workers";
    ySelect.value = numeric.includes("computation_median_seconds")
        ? "computation_median_seconds" : "median_seconds";
    const colors = ["#0072b2", "#d55e00", "#009e73", "#cc79a7"];
    const draw = async () => {
        const stacked = typeSelect.value === "stacked";
        for (const control of [xSelect, ySelect, rightSelect]) {
            control.disabled = stacked;
        }
        if (stacked) {
            const figure = stackedDurationFigure(rows, taskSelect.value);
            await Plotly.react(get("custom-plot"), figure.traces,
                               figure.layout, config);
            exportButton.disabled = !figure.traces.length;
            status.textContent = figure.traces.length
                ? "Mean phase durations over the same successful jobs; "
                    + "completed repetitions have equal weight. Other "
                    + "overhead includes result reporting and polling."
                : "No complete phase timings. Rerun the benchmark with "
                    + "the updated broker, providers, and harness.";
            return;
        }
        const average = xSelect.value === "task_average";
        const x = average ? "task" : xSelect.value;
        const metrics = [ySelect.value, rightSelect.value].filter(Boolean);
        const selectedRows = average ? taskAverageRows(rows, metrics) : rows;
        const groups = new Map();
        const dimensions = [
            "task", "browser", "workers", "concurrent_clients", "repetition"
        ].filter(field => ![x, ...metrics].includes(field)
            && !(average && field === "repetition"))
            .filter(field =>
                new Set(selectedRows.map(row => row[field])).size > 1);
        for (const row of selectedRows) {
            if (taskSelect.value && row.task !== taskSelect.value) continue;
            const key = dimensions.map(field =>
                `${label(field)}: ${row[field]}`)
                .join(" / ");
            if (!groups.has(key)) groups.set(key, []);
            groups.get(key).push(row);
        }
        const traces = [];
        metrics.forEach((metric, axis) => {
            [...groups].forEach(([name, group], index) => {
                const points = group.filter(row =>
                    row[x] != null && Number.isFinite(row[metric])
                ).sort((a, b) => typeof a[x] === "number"
                    ? a[x] - b[x]
                    : String(a[x]).localeCompare(String(b[x]), undefined,
                                                {numeric: true}));
                if (!points.length) return;
                const color = colors[index % colors.length];
                const bar = typeSelect.value === "bar";
                traces.push({
                    type: bar ? "bar" : "scatter",
                    ...(bar ? {offsetgroup: `${axis}-${index}`,
                               textposition: "none"} : {
                        mode: typeSelect.value === "line"
                            ? "lines+markers" : "markers",
                        line: {color, width: 2, dash: axis ? "dash" : "solid"}
                    }),
                    x: points.map(row => row[x]),
                    y: points.map(row => row[metric]),
                    text: points.map(row => row.name),
                    yaxis: axis ? "y2" : "y",
                    name: [metrics.length === 2 ? label(metric) : "", name]
                        .filter(Boolean).join(" · ") || label(metric),
                    marker: {color, ...(bar ? {} : {
                        size: 8, symbol: index % 4,
                        line: {color: "white", width: 1}
                    })},
                    hovertemplate: "%{text}<br>" + label(x) + ": %{x}<br>"
                        + label(metric) + ": %{y}<extra></extra>"
                });
            });
        });
        const axisTitle = metric => average
            ? "Mean of per-run " + label(metric).toLowerCase() : label(metric);
        const layout = {
            height: 600, margin: {t: 25, b: 160, l: 90, r: 90},
            font: {family: "Georgia, Times New Roman, serif", size: 15,
                   color: "#243343"},
            paper_bgcolor: "white", plot_bgcolor: "white", barmode: "group",
            bargap: 0.25, hovermode: "closest",
            xaxis: {title: {text: label(x), standoff: 20},
                    showgrid: false, showline: true, linecolor: "#aab3bc",
                    ticks: "outside", automargin: true},
            yaxis: {title: {text: axisTitle(metrics[0]), standoff: 15},
                    gridcolor: "#e7ebef", zerolinecolor: "#aab3bc",
                    ticks: "outside", automargin: true},
            legend: {orientation: "h", y: -0.3, x: 0.5, xanchor: "center",
                     font: {size: 12}}
        };
        if (x === "task") {
            const tasks = [...new Set(traces.flatMap(trace => trace.x))];
            layout.xaxis.tickmode = "array";
            layout.xaxis.tickvals = tasks;
            layout.xaxis.ticktext = tasks.map(taskLabel);
        }
        if (metrics.length === 2) {
            layout.yaxis2 = {
                title: {text: axisTitle(metrics[1]), standoff: 15},
                overlaying: "y", side: "right", showgrid: false,
                ticks: "outside", automargin: true
            };
        }
        await Plotly.react(get("custom-plot"), traces, layout, config);
        exportButton.disabled = !traces.length;
        status.textContent = traces.length ? ""
            : "No measurements match this selection.";
    };
    for (const control of controls) {
        control.disabled = false;
        control.addEventListener("change", () => {
            draw().catch(error => {
                status.textContent = "Could not draw plot: " + error;
            });
        });
    }
    return draw();
}

initializeReportPicker();
requestAnimationFrame(() => requestAnimationFrame(async () => {
    const status = document.getElementById("chart-status");
    try {
        const encoded = document.getElementById("plotly-bundle").textContent;
        const bytes = Uint8Array.from(atob(encoded), c => c.charCodeAt(0));
        const stream = new Blob([bytes]).stream().pipeThrough(
            new DecompressionStream("gzip")
        );
        const script = document.createElement("script");
        script.textContent = await new Response(stream).text();
        document.body.appendChild(script);
        const config = {responsive: true, displaylogo: false};
        const read = id => JSON.parse(document.getElementById(id).textContent);
        const scaling = read("scaling-data");
        await Plotly.newPlot("scaling", scaling.data, scaling.layout, config);
        const selector = document.getElementById("run-selector");
        const showTimeline = () => {
            const figure = read("timeline-data-" + (selector.value || "0"));
            const providers = read(
                "provider-data-" + (selector.value || "0")
            );
            return Promise.all([
                Plotly.react("timeline", figure.data, figure.layout, config),
                Plotly.react(
                    "provider-timeline", providers.data,
                    providers.layout, config
                )
            ]);
        };
        selector.addEventListener("change", () => {
            showTimeline().catch(error => {
                status.textContent = "Could not load timeline: " + error;
            });
        });
        await showTimeline();
        selector.disabled = selector.options.length === 0;
        const rows = read("custom-data");
        const tables = document.getElementById("custom-tables");
        const tableTemplate = document.getElementById("custom-table-template");
        const addTable = () => {
            const container = tableTemplate.content.firstElementChild
                .cloneNode(true);
            tables.append(container);
            container.querySelector('[data-role="table-remove"]')
                .addEventListener("click", () => container.remove());
            initializeCustomTable(container, rows);
        };
        const tableButton = document.getElementById("add-custom-table");
        tableButton.addEventListener("click", addTable);
        tableButton.disabled = false;
        addTable();
        const plots = document.getElementById("custom-plots");
        const template = document.getElementById("custom-plot-template");
        const addPlot = async () => {
            const container = template.content.firstElementChild
                .cloneNode(true);
            plots.appendChild(container);
            const plot = container.querySelector('[data-role="custom-plot"]');
            container.querySelector('[data-role="remove-plot"]')
                .addEventListener("click", () => {
                Plotly.purge(plot);
                container.remove();
            });
            try {
                await initializeCustomPlot(container, rows, config);
            } catch (error) {
                container.querySelector('[data-role="custom-status"]')
                    .textContent = "Could not draw plot: " + error;
            }
        };
        const addButton = document.getElementById("add-custom-plot");
        addButton.addEventListener("click", addPlot);
        addButton.disabled = false;
        await addPlot();
        status.textContent = "";
    } catch (error) {
        status.textContent = "Could not load charts: " + error;
    }
}));
</script>
""".replace("__DURATION_PHASES__", json.dumps(BREAKDOWN_PHASES))


REPORT_STYLE = """
:root {
    color-scheme: light;
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
    color: #243343;
    background: #f5f7f9;
    font-size: 15px;
    line-height: 1.55;
}
* { box-sizing: border-box; }
body { margin: 0; }
main { max-width: 1440px; margin: auto; padding: 40px 32px 64px; }
h1, h2, p { margin-top: 0; }
h1 { font-size: clamp(1.5rem, 3vw, 2.1rem); line-height: 1.25;
     letter-spacing: -.035em; overflow-wrap: anywhere; margin-bottom: 12px; }
h2 { font-size: 1.15rem; letter-spacing: -.02em; margin-bottom: 4px; }
p { margin-bottom: 12px; }
.eyebrow { color: #64748b; font-size: .75rem; font-weight: 650;
           letter-spacing: .12em; text-transform: uppercase; }
.muted, .help { color: #64748b; font-size: .88rem; }
.report-header { margin-bottom: 28px; }
.report-title { margin: 0 0 12px; }
#report-picker { font-size: clamp(1.1rem, 2.5vw, 1.6rem); font-weight: 600;
                 letter-spacing: -.025em; min-height: 52px; width: 100%;
                 background-color: white; padding: 10px 14px; }
.experiment-picker { display: flex; flex-wrap: wrap; align-items: center;
                     justify-content: space-between; gap: 12px;
                     margin-bottom: 28px; padding-bottom: 20px;
                     border-bottom: 1px solid #dfe5eb; }
.experiment-path { min-width: 0; flex: 1 1 300px; }
.experiment-path span { display: block; color: #64748b; font-size: .75rem; }
.experiment-path code { display: block; overflow-wrap: anywhere;
                        font-size: .8rem; }
.report-header nav { display: flex; flex-wrap: wrap; gap: 8px 24px;
                     margin-top: 20px; }
a { color: #246290; text-underline-offset: 4px; }
nav a { text-decoration: none; font-size: .9rem; }
nav a:hover { text-decoration: underline; }
.summary { display: flex; flex-wrap: wrap; gap: 20px 48px;
           margin: 24px 0 0; padding-top: 20px; border-top: 1px solid #dfe5eb; }
.summary dt { color: #64748b; font-size: .8rem; }
.summary dd { margin: 2px 0 0; font-weight: 600; }
.panel { background: white; border: 1px solid #dfe5eb; border-radius: 10px;
         padding: 24px; margin-bottom: 24px; min-width: 0;
         scroll-margin-top: 24px; }
.section-heading { display: flex; align-items: center;
                   justify-content: space-between; gap: 16px;
                   flex-wrap: wrap; margin-bottom: 16px; }
.section-heading p { margin-bottom: 0; }
.custom-section { margin: 32px 0; scroll-margin-top: 24px; }
fieldset { border: 0; border-bottom: 1px solid #e7ebef; margin: 0 0 16px;
           padding: 0 0 20px; display: grid;
           grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
           gap: 14px; align-items: end; min-width: 0; }
legend { font-weight: 600; font-size: .9rem; padding: 0 0 14px; }
label { display: flex; flex-direction: column; gap: 6px;
        font-size: .8rem; font-weight: 600; min-width: 0; }
select, button, input[type=text] {
                 font: inherit; border-radius: 6px; min-height: 38px;
                 border: 1px solid #cdd6df; background: white;
                 color: #243343; padding: 8px 12px; }
select { width: 100%; min-width: 0; text-overflow: ellipsis;
         font-size: .85rem; }
button { cursor: pointer; font-size: .85rem; font-weight: 550; }
button:hover:not(:disabled) { background: #edf3f8; border-color: #a4b6c7; }
button:disabled { opacity: .5; cursor: default; }
button.primary { background: #246290; border-color: #246290; color: white; }
button.primary:hover:not(:disabled) { background: #1c5078; }
button.secondary { color: #64748b; }
:focus-visible { outline: 3px solid #8abde3; outline-offset: 3px; }
.plot-actions { display: flex; flex-wrap: wrap; gap: 10px;
                justify-content: flex-end; margin-top: 16px; }
.chart-scroll { overflow-x: auto; }
.chart-scroll > div { min-width: 640px; }
#scaling { min-width: 800px; }
details.help { margin-bottom: 16px; max-width: 85ch; }
summary { cursor: pointer; color: #465d73; }
details p { margin: 10px 0 0; }
[role=status]:empty { display: none; }
[role=status] { font-size: .85rem; color: #465d73; overflow-wrap: anywhere; }
.timeline-control { max-width: 720px; margin: 20px 0; }
.table-scroll { overflow: auto; max-height: 560px; }
table { border-collapse: collapse; width: 100%; font-size: .85rem;
        font-variant-numeric: tabular-nums; }
th { text-align: left; background: #f8fafc; color: #64748b;
     font-size: .75rem; font-weight: 600; position: sticky; top: 0; }
td, th { padding: 12px 14px; border-bottom: 1px solid #e7ebef;
         white-space: nowrap; }
td:first-child { font-family: ui-monospace, monospace; font-size: .78rem; }
td:nth-child(n+3), th:nth-child(n+3) { text-align: right; }
td.profile-links { text-align: left; }
tbody tr:nth-child(even) { background: #f3f6f9; }
tbody tr:hover { background: #eaf1f7; }
.column-options { display: grid; gap: 10px 20px; padding: 16px 0;
                  grid-template-columns: repeat(auto-fit, minmax(230px, 1fr));
                  max-height: 260px; overflow: auto; }
.column-options label { flex-direction: row; align-items: center;
                        font-weight: 400; }
.column-options input { accent-color: #246290; }
.column-buttons { display: flex; gap: 8px; margin-top: 12px; }
.custom-table td:first-child { font-family: inherit; font-size: inherit; }
.custom-table .text { text-align: left; }
.custom-table .number { text-align: right; }
.table-caption { margin: 14px 0 0; color: #526477; font-size: .85rem; }
.badge { display: inline-block; border-radius: 4px; padding: 2px 8px;
         font-size: .75rem; background: #eef2f6; color: #526477; }
.badge[data-state=finished] { background: #eaf5ef; color: #28704c; }
.badge[data-state=unfinished] { background: #fff4df; color: #8a6017; }
footer { color: #64748b; font-size: .8rem; text-align: center;
         margin-top: 32px; }
@media (max-width: 640px) {
    main { padding: 24px 12px 40px; }
    .panel { padding: 16px 10px; }
    fieldset { grid-template-columns: 1fr; padding: 0 6px 16px; }
    .summary { gap: 16px 28px; }
}
"""


def report(directory, output=None):
    """Write an offline report and return its path."""
    directory = Path(directory)
    manifest = json.loads((directory / "manifest.json").read_text())
    runs = load_runs(directory, manifest["config"])
    output = Path(output) if output is not None else directory / "report.html"
    # Reports must never overwrite the source measurements.
    if output.suffix.lower() != ".html":
        raise ValueError("report output must have an .html extension")
    rows = []
    for run in runs:
        samples = run["samples"]
        successes = [item for item in samples if item["success"]]
        window = sum(item["during_window"] for item in successes)
        cells = (
            run["name"], run["status"], len(samples),
            len(samples) - len(successes), window, len(successes) - window,
        )
        cells = [escape(str(cell)) for cell in cells]
        cells[1] = (f'<span class="badge" data-state="{cells[1]}">'
                    f'{cells[1]}</span>')
        folder = directory / run["name"]
        profiles = sorted(folder.glob("provider-*-trace.json"))
        profiles += sorted(folder.glob("provider-*-trace.error.log"))
        links = []
        for profile in profiles:
            relative = Path(os.path.relpath(profile, output.parent)).as_posix()
            links.append(f'<a href="{escape(quote(relative))}" data-artifact '
                         f'target="_blank" rel="noopener" '
                         f'title="{escape(str(profile.resolve()))}">'
                         f'{escape(profile.name)}</a>')
        rows.append("<tr>" + "".join(
            f"<td>{cell}</td>" for cell in cells
        ) + '<td class="profile-links">' + "<br>".join(links or ["—"])
            + "</td></tr>")
    title = escape(manifest["config"]["name"])
    status = escape(manifest.get("status", "unknown"))
    error = escape(str(manifest.get("error", "")))
    finished_count = sum(run["summary"] is not None for run in runs)
    task_count = len(manifest["config"]["tasks"])
    runtimes = escape(", ".join(dict.fromkeys(run["browser"] for run in runs)))
    experiment_path = escape(str(directory.resolve()))
    profiling_note = (
        "<p class='help'>Chrome performance tracing was enabled. "
        "These results include profiling overhead.</p>"
        if manifest["config"]["providers"].get("chrome_trace") else ""
    )
    available = [run for run in runs if any(
        run[field] for field in ("samples", "attempts", "system", "containers")
    )]
    options = "".join(
        f'<option value="{index}">{escape(run["name"])}</option>'
        for index, run in enumerate(available)
    )
    charts = chart_data("scaling-data", scaling_chart(runs))
    charts += "".join(
        chart_data(f"timeline-data-{index}", timeline_chart(run))
        for index, run in enumerate(available or [None])
    )
    charts += "".join(
        chart_data(f"provider-data-{index}", provider_chart(run))
        for index, run in enumerate(available or [None])
    )
    custom_rows = [{
        **run["summary"], "name": run["name"], "task": run["task"],
        "browser": run["browser"], "workers": run["workers"],
        "concurrent_clients": run["clients"], "repetition": run["repetition"],
    } for run in runs if run["summary"] is not None]
    custom_data = json.dumps(custom_rows).replace("<", "\\u003c")
    charts += ('<script type="application/json" id="custom-data">'
               + custom_data + '</script>')
    bundle = base64.b64encode(gzip.compress(
        get_plotlyjs().encode("utf-8"), mtime=0,
    )).decode("ascii")
    output.write_text(
        "<!doctype html><html lang='en'><head><meta charset='utf-8'>"
        "<meta name='viewport' content='width=device-width, initial-scale=1'>"
        f"<title>{title} benchmark report</title>"
        f"<style>{REPORT_STYLE}</style></head><body><main>"
        "<header class='report-header'><div class='experiment-picker'>"
        "<div class='experiment-path'><span>Experiment folder</span>"
        f"<code>{experiment_path}</code></div>"
        "<button id='choose-experiment' type='button'>"
        "Open experiment folder</button>"
        "<input id='experiment-folder' type='file' webkitdirectory hidden>"
        "</div><p id='experiment-status' role='status'></p>"
        "<p class='eyebrow'>Benchmark report</p>"
        "<h1 class='report-title'>"
        + report_picker(directory, output)
        + "</h1>"
        f"<p class='muted'>Experiment status: {status}. {error}</p>"
        + profiling_note
        +
        "<nav aria-label='Report sections'><a href='#overview'>Overview</a>"
        "<a href='#custom-plots-section'>Custom plots</a>"
        "<a href='#custom-tables-section'>Custom tables</a>"
        "<a href='#timelines'>Timelines</a><a href='#runs'>Runs</a></nav>"
        "<dl class='summary'><div><dt>Finished runs</dt>"
        f"<dd>{finished_count} / {len(runs)}</dd></div>"
        f"<div><dt>Tasks</dt><dd>{task_count}</dd></div>"
        f"<div><dt>Runtimes</dt><dd>{runtimes}</dd></div></dl></header>"
        "<section class='panel' id='overview' aria-labelledby='overview-title'>"
        "<div class='section-heading'><div>"
        "<h2 id='overview-title'>Overview</h2>"
        "<p class='muted'>Performance across completed runs.</p></div></div>"
        "<details class='help'><summary>How to read the measurements</summary>"
        "<p>Scaling statistics use successful measured jobs, including drain "
        "latencies. Each point is one repetition. Unfinished runs are excluded."
        " Timeline positions use wall-clock timestamps.</p></details>"
        "<p id='chart-status' role='status'>Loading interactive charts…</p>"
        "<noscript>Enable JavaScript to view interactive charts.</noscript>"
        "<div class='chart-scroll' tabindex='0' role='region' "
        "aria-label='Performance charts'>"
        "<div id='scaling' style='min-height:450px'></div></div></section>"
        "<section class='custom-section' id='custom-plots-section' "
        "aria-labelledby='custom-title'><div class='section-heading'><div>"
        "<h2 id='custom-title'>Custom plots</h2>"
        "<p class='muted'>Compare metrics and export figures for your thesis."
        "</p></div><button id='add-custom-plot' class='primary' type='button' "
        "disabled>Add plot</button></div>"
        "<div id='custom-plots'></div>"
        "<template id='custom-plot-template'><section class='panel'>"
        "<fieldset><legend>Choose metrics</legend>"
        "<label>X <select data-role='metric-x' disabled></select></label>"
        "<label>Left Y <select data-role='metric-y' disabled></select></label>"
        "<label>Right Y <select data-role='metric-right' disabled>"
        "<option value=''>None</option></select></label>"
        "<label>Plot type <select data-role='metric-type' disabled>"
        "<option value='scatter'>Scatter</option>"
        "<option value='line'>Line</option>"
        "<option value='bar'>Bar</option>"
        "<option value='stacked'>Stacked average durations</option>"
        "</select></label>"
        "<label>Task <select data-role='metric-task' disabled>"
        "<option value=''>All tasks</option></select></label>"
        "</fieldset>"
        "<details class='help'><summary>Metrics and task averages</summary>"
        "<p>Each point is one completed run. Missing values are skipped. "
        "Time metrics ending in seconds use seconds. Right Y is optional; "
        "the two Y-axis scales are independent. Select task on X to compare "
        "named workloads. Select Task average to average each selected Y "
        "metric across completed repetitions, keeping each task, runtime, "
        "worker count, and client count separate. Each repetition has equal "
        "weight; missing metric values are skipped.</p></details>"
        "<p data-role='custom-status' role='status'></p>"
        "<div class='chart-scroll' tabindex='0' role='region' "
        "aria-label='Custom chart'><div data-role='custom-plot'></div></div>"
        "<div class='plot-actions'>"
        "<button type='button' class='secondary' data-role='remove-plot'>"
        "Remove plot</button>"
        "<button type='button' data-role='export-latex' disabled>"
        "Export for LaTeX</button></div></section></template></section>"
        "<section class='custom-section' id='custom-tables-section' "
        "aria-labelledby='tables-title'><div class='section-heading'><div>"
        "<h2 id='tables-title'>Custom tables</h2><p class='muted'>Choose "
        "columns and export a table for your thesis.</p></div>"
        "<button id='add-custom-table' class='primary' type='button' disabled>"
        "Add table</button></div><div id='custom-tables'></div>"
        "<template id='custom-table-template'><section class='panel'>"
        "<fieldset><legend>Table settings</legend>"
        "<label>Rows<select data-role='table-view'>"
        "<option value='runs'>Individual repetitions</option>"
        "<option value='average'>Task averages</option></select></label>"
        "<label>Task<select data-role='table-task'>"
        "<option value=''>All tasks</option></select></label>"
        "<label>Runtime<select data-role='table-browser'>"
        "<option value=''>All runtimes</option></select></label>"
        "<label>Decimal places<select data-role='table-precision'>"
        "<option value='2'>2</option><option value='3'>3</option>"
        "<option value='4' selected>4</option><option value='6'>6</option>"
        "</select></label><label>Caption<input type='text' "
        "data-role='table-caption' value='Benchmark results.'></label>"
        "</fieldset><details><summary>Choose columns</summary>"
        "<div class='column-buttons'><button type='button' "
        "data-role='table-all'>Select all</button><button type='button' "
        "data-role='table-none'>Clear selection</button></div>"
        "<div class='column-options' data-role='table-columns'></div>"
        "</details><p class='help'>Task averages give each completed "
        "repetition equal weight, keeping tasks, runtimes, provider counts, "
        "and client counts separate. Missing values are skipped.</p>"
        "<p data-role='table-status' role='status'></p>"
        "<div class='table-scroll' tabindex='0' role='region' "
        "aria-label='Custom results table'><table class='custom-table' "
        "data-role='table-preview'></table></div>"
        "<p class='table-caption' data-role='table-caption-preview'></p>"
        "<div class='plot-actions'><button type='button' class='secondary' "
        "data-role='table-remove'>Remove table</button>"
        "<button type='button' data-role='table-export' disabled>"
        "Export for LaTeX</button></div></section></template></section>"
        "<section class='panel' id='timelines' "
        "aria-labelledby='timelines-title'><h2 id='timelines-title'>Timelines"
        "</h2><p class='muted'>"
        "Inspect latency and completions within a run.</p>"
        "<label class='timeline-control' for='run-selector'>Select run"
        f"<select id='run-selector' disabled>{options}</select></label>"
        "<div class='chart-scroll' tabindex='0' role='region' "
        "aria-label='Run timeline'>"
        "<div id='timeline' style='min-height:750px'></div></div>"
        "<p class='help'>Provider activity uses broker-clock attempt "
        "intervals. "
        "Phase boundaries are reconstructed sequentially from provider "
        "durations; gaps inside attempts are other or unmeasured overhead. "
        "Execution blocks show wall time. Cumulative work counts validated "
        "jobs once, including drain completions after the dashed measurement "
        "boundary. Retries and failed validation earn no work. Container "
        "memory includes cache and is distinct from process RSS. Missing "
        "limits or unsupported metrics appear as gaps. Throttling is the "
        "percentage of scheduling periods throttled, not CPU usage.</p>"
        "<div id='provider-timeline' style='min-height:1250px' "
        "role='img' aria-label='Provider activity, validated work, CPU, "
        "memory and throttling timelines'></div></section>"
        "<section class='panel' id='runs' aria-labelledby='runs-title'>"
        "<div class='section-heading'><div><h2 id='runs-title'>Runs</h2>"
        "<p class='muted'>Completion status and recorded job counts. "
        "Trace links open the saved JSON; hover for the full file path. "
        "Use Load trace in Chrome DevTools → Performance to select that file."
        "</p>"
        "</div></div><div class='table-scroll' tabindex='0' "
        "role='region' aria-label='Benchmark runs'>"
        "<table><thead><tr><th scope='col'>Run</th><th scope='col'>Status</th>"
        "<th scope='col'>Samples</th><th scope='col'>Failures</th>"
        "<th scope='col'>Window successes</th>"
        "<th scope='col'>Drain successes</th>"
        "<th scope='col'>Profiles</th></tr></thead><tbody>"
        + "".join(rows) + "</tbody></table></div></section>"
        + "<footer>Generated from saved benchmark measurements. "
        "This report works offline.</footer></main>"
        + charts
        + '<script type="application/octet-stream" id="plotly-bundle">'
        + bundle + "</script>" + CHART_SCRIPT + "</body></html>",
        encoding="utf-8",
    )
    # Keep older reports' dropdowns current as new experiments are added.
    for path in set(directory.parent.glob("*/report.html")) | {output}:
        if path != output and not (path.parent / "manifest.json").is_file():
            continue
        html = path.read_text()
        if "id='report-picker'" not in html:
            continue
        experiment = directory if path == output else path.parent
        updated = re.sub(
            r"<select id='report-picker'[^>]*>.*?</select>",
            lambda match: report_picker(experiment, path), html,
            flags=re.DOTALL,
        )
        if updated != html:
            path.write_text(updated)
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    print(report(args.directory, args.output))


if __name__ == "__main__":
    main()

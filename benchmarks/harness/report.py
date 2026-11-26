"""Generate a standalone, offline HTML report from harness artifacts."""

import argparse
import base64
import gzip
import itertools
import json
from html import escape
from pathlib import Path

import plotly.graph_objects as go
from plotly.colors import qualitative
from plotly.offline import get_plotlyjs
from plotly.subplots import make_subplots

from .results import summarize, summarize_system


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
    figure.update_xaxes(title_text="Workers", dtick=1)
    figure.update_layout(title="Completed measurements", height=450)
    return figure


def timeline_chart(run):
    figure = make_subplots(rows=2, cols=1, subplot_titles=(
        "Job latency", "Cumulative successful completions",
    ))
    if run is not None:
        samples = sorted(run["samples"], key=lambda item: item["finished_at"])
        start = run["stats"].get("started_at", min(
            sample["started_at"] for sample in samples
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
    figure.update_layout(height=750)
    figure.update_xaxes(title_text="Seconds since measurement start")
    figure.update_yaxes(title_text="Latency (s)", row=1, col=1)
    figure.update_yaxes(title_text="Successes", row=2, col=1)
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
CHART_SCRIPT = """
<script>
function initializeCustomPlot(container, rows, config) {
    const get = role => container.querySelector(`[data-role="${role}"]`);
    const xSelect = get("metric-x");
    const ySelect = get("metric-y");
    const rightSelect = get("metric-right");
    const taskSelect = get("metric-task");
    const typeSelect = get("metric-type");
    const controls = [xSelect, ySelect, rightSelect, taskSelect, typeSelect];
    const status = get("custom-status");
    const fields = [...new Set(rows.flatMap(row => Object.keys(row)))];
    const numeric = fields.filter(field =>
        rows.some(row => Number.isFinite(row[field]))
    ).sort();
    const label = field => field.replaceAll("_", " ");
    for (const field of ["task", ...numeric]) {
        xSelect.add(new Option(field, field));
    }
    for (const field of numeric) {
        ySelect.add(new Option(field, field));
        rightSelect.add(new Option(field, field));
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
    const colors = ["#087f8c", "#7354ad", "#d97706", "#b33b57"];
    const draw = async () => {
        const x = xSelect.value;
        const metrics = [ySelect.value, rightSelect.value].filter(Boolean);
        const groups = new Map();
        const dimensions = [
            "task", "browser", "workers", "concurrent_clients", "repetition"
        ].filter(field => ![x, ...metrics].includes(field));
        for (const row of rows) {
            if (taskSelect.value && row.task !== taskSelect.value) continue;
            const key = dimensions.map(field => `${field}=${row[field]}`)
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
                const color = colors[(metrics.length === 2 ? axis : index)
                    % colors.length];
                const bar = typeSelect.value === "bar";
                traces.push({
                    type: bar ? "bar" : "scatter",
                    ...(bar ? {offsetgroup: `${axis}-${index}`} : {
                        mode: typeSelect.value === "line"
                            ? "lines+markers" : "markers",
                        line: {color, width: 2}
                    }),
                    x: points.map(row => row[x]),
                    y: points.map(row => row[metric]),
                    text: points.map(row => row.name),
                    yaxis: axis ? "y2" : "y",
                    name: `${label(metric)} | ${name}`,
                    marker: {color, ...(bar ? {} : {
                        size: 9, symbol: index % 5
                    })},
                    hovertemplate: "%{text}<br>" + label(x) + ": %{x}<br>"
                        + label(metric) + ": %{y}<extra></extra>"
                });
            });
        });
        const layout = {
            height: 650, margin: {t: 30, b: 180, l: 100, r: 100},
            paper_bgcolor: "white", plot_bgcolor: "white", barmode: "group",
            xaxis: {title: {text: label(x)}},
            yaxis: {title: {text: label(metrics[0])},
                    ...(metrics.length === 2 ? {color: colors[0]} : {})},
            legend: {orientation: "h", y: -0.25, font: {size: 10}}
        };
        if (metrics.length === 2) {
            layout.yaxis2 = {
                title: {text: label(metrics[1])}, color: colors[1],
                overlaying: "y", side: "right", showgrid: false
            };
        }
        await Plotly.react(get("custom-plot"), traces, layout, config);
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
            return Plotly.react(
                "timeline", figure.data, figure.layout, config
            );
        };
        selector.addEventListener("change", () => {
            showTimeline().catch(error => {
                status.textContent = "Could not load timeline: " + error;
            });
        });
        await showTimeline();
        selector.disabled = selector.options.length === 0;
        const rows = read("custom-data");
        const plots = document.getElementById("custom-plots");
        const template = document.getElementById("custom-plot-template");
        const addPlot = async () => {
            const container = template.content.firstElementChild
                .cloneNode(true);
            plots.appendChild(container);
            const plot = container.querySelector('[data-role="custom-plot"]');
            container.querySelector("button").addEventListener("click", () => {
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
        rows.append("<tr>" + "".join(
            f"<td>{escape(str(cell))}</td>" for cell in cells
        ) + "</tr>")
    title = escape(manifest["config"]["name"])
    status = escape(manifest.get("status", "unknown"))
    error = escape(str(manifest.get("error", "")))
    available = [run for run in runs if run["samples"]]
    options = "".join(
        f'<option value="{index}">{escape(run["name"])}</option>'
        for index, run in enumerate(available)
    )
    charts = chart_data("scaling-data", scaling_chart(runs))
    charts += "".join(
        chart_data(f"timeline-data-{index}", timeline_chart(run))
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
        "<!doctype html><html lang='en'><meta charset='utf-8'>"
        f"<title>{title} benchmark report</title>"
        "<style>body{font-family:system-ui;margin:2rem}"
        "fieldset{display:flex;flex-wrap:wrap;gap:1rem;padding:1rem}"
        "select{max-width:100%;padding:.3rem}"
        "table{border-collapse:collapse}td,th{padding:.5rem;"
        "border:1px solid #ccc;text-align:left}</style>"
        f"<h1>{title}</h1><p>Experiment status: {status}. {error}</p>"
        "<p>Scaling statistics use successful measured jobs, including drain "
        "latencies. Each point is one repetition. Unfinished runs are excluded."
        " Timeline positions use wall-clock timestamps.</p>"
        "<p id='chart-status' role='status'>Loading interactive charts…</p>"
        "<noscript>Enable JavaScript to view interactive charts.</noscript>"
        "<div id='scaling' style='min-height:450px'></div>"
        "<h2>Custom plots</h2>"
        "<button id='add-custom-plot' type='button' disabled>Add plot</button>"
        "<div id='custom-plots'></div>"
        "<template id='custom-plot-template'><section>"
        "<fieldset><legend>Choose metrics</legend>"
        "<label>X <select data-role='metric-x' disabled></select></label>"
        "<label>Left Y <select data-role='metric-y' disabled></select></label>"
        "<label>Right Y <select data-role='metric-right' disabled>"
        "<option value=''>None</option></select></label>"
        "<label>Plot type <select data-role='metric-type' disabled>"
        "<option value='scatter'>Scatter</option>"
        "<option value='line'>Line</option>"
        "<option value='bar'>Bar</option></select></label>"
        "<label>Task <select data-role='metric-task' disabled>"
        "<option value=''>All tasks</option></select></label>"
        "<button type='button'>Remove plot</button></fieldset>"
        "<p>Each point is one completed run. Missing values are skipped. "
        "Time metrics ending in seconds use seconds. Right Y is optional; "
        "the two Y-axis scales are independent. Select task on X to compare "
        "named workloads.</p>"
        "<p data-role='custom-status' role='status'></p>"
        "<div data-role='custom-plot'></div></section></template>"
        "<label for='run-selector'>Timeline run: </label>"
        f"<select id='run-selector' disabled>{options}</select>"
        "<div id='timeline' style='min-height:750px'></div>"
        + "<h2>Runs</h2><table><thead><tr><th>Run</th><th>Status</th>"
        "<th>Samples</th><th>Failures</th><th>Window successes</th>"
        "<th>Drain successes</th></tr></thead><tbody>"
        + "".join(rows) + "</tbody></table>"
        + charts
        + '<script type="application/octet-stream" id="plotly-bundle">'
        + bundle + "</script>" + CHART_SCRIPT + "</html>",
        encoding="utf-8",
    )
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    print(report(args.directory, args.output))


if __name__ == "__main__":
    main()

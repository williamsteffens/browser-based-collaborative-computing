"""Plot X against one or two Y metrics from an experiment's run summaries."""

import argparse
import json
from collections import defaultdict
from pathlib import Path

import plotly.graph_objects as go
from plotly.colors import qualitative
from plotly.subplots import make_subplots


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("experiment", type=Path)
    parser.add_argument("metrics", nargs="+", metavar="METRIC")
    parser.add_argument("--output", type=Path)
    parser.add_argument(
        "--type", choices=("scatter", "line", "bar"), default="scatter",
        help="plot style for both Y metrics (default: scatter)",
    )
    args = parser.parse_args()
    if len(args.metrics) not in (2, 3):
        parser.error("provide X, Y, and optionally a second Y metric")

    paths = sorted(args.experiment.glob("*/summary.json"))
    if not paths:
        parser.error("no run summaries found in the experiment directory")
    rows = [dict(json.loads(path.read_text()), run=path.parent.name)
            for path in paths]
    available = sorted(set().union(*(row.keys() for row in rows)) - {"run"})
    for metric in args.metrics:
        if metric not in available:
            parser.error(
                f"unknown metric {metric!r}; available: " + ", ".join(available)
            )

    x_metric, *y_metrics = args.metrics
    groups = defaultdict(list)
    dimensions = (
        "task", "browser", "workers", "concurrent_clients", "repetition",
    )
    for row in rows:
        key = tuple(
            f"{field}={row[field]}"
            for field in dimensions
            if field not in args.metrics and field in row
        )
        groups[key].append(row)

    def label(metric):
        return metric.replace("_", " ").capitalize()

    dual_axis = len(y_metrics) == 2
    figure = make_subplots(specs=[[{"secondary_y": dual_axis}]])
    axis_colors = ("#087f8c", "#7354ad")
    for metric_index, y_metric in enumerate(y_metrics):
        count = 0
        for index, (key, group) in enumerate(groups.items()):
            points = [
                row
                for row in group
                if row.get(x_metric) is not None
                and isinstance(row.get(y_metric), (int, float))
            ]
            points.sort(key=lambda row: row[x_metric])
            count += len(points)
            if not points:
                continue
            color = (axis_colors[metric_index] if dual_axis else
                     qualitative.Safe[index % len(qualitative.Safe)])
            name = " / ".join(key) or "Runs"
            if dual_axis:
                name = f"{label(y_metric)} | {name}"
            trace = {
                "x": [row[x_metric] for row in points],
                "y": [row[y_metric] for row in points],
                "text": [row["run"] for row in points],
                "name": name,
                "hovertemplate": (
                    "%{text}<br>" + label(x_metric) + ": %{x}<br>"
                    + label(y_metric) + ": %{y}<extra></extra>"
                ),
            }
            if args.type == "bar":
                plot = go.Bar(**trace, marker_color=color,
                              offsetgroup=f"{metric_index}-{index}")
            else:
                plot = go.Scatter(
                    **trace,
                    mode=("lines+markers" if args.type == "line"
                          else "markers"),
                    marker={"size": 9, "color": color,
                            "symbol": index % 5},
                    line={"color": color, "width": 2},
                )
            figure.add_trace(
                plot, secondary_y=dual_axis and metric_index == 1,
            )
        if not count:
            parser.error(f"no numeric measurements available for {y_metric}")
        figure.update_yaxes(
            title_text=label(y_metric),
            secondary_y=dual_axis and metric_index == 1,
            color=axis_colors[metric_index] if dual_axis else None,
            showgrid=metric_index == 0,
        )
    figure.update_xaxes(title_text=label(x_metric))

    figure.update_layout(
        template="plotly_white",
        width=1400,
        height=850,
        title={"text": args.experiment.name, "font": {"size": 22}},
        font={"family": "Arial, sans-serif", "size": 13},
        margin={"t": 100, "b": 260, "l": 110, "r": 110},
        legend={"orientation": "h", "y": -0.2, "font": {"size": 11}},
        barmode="group",
    )
    output = args.output or args.experiment / (
        "plot-" + "-".join(args.metrics) + ".html"
    )
    if output.suffix.lower() != ".html":
        parser.error("output must have an .html extension")
    figure.write_html(
        output,
        include_plotlyjs="directory",
        config={"displaylogo": False, "responsive": True},
    )
    print(output)


if __name__ == "__main__":
    main()

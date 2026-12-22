"""Plot window for tui_eda.

The Rust TUI starts this script as:   python plot.py /tmp/tui_eda/plot_N.json

The JSON file says what to draw:
    {
      "version": 1,
      "data": "/tmp/tui_eda/plot_N.arrow",   # Arrow IPC (Feather) file with the columns
      "kind": "line" | "scatter" | "bar" | "hist",
      "x": "Time" or null,                     # null = use the row number
      "y": ["TempZ001", "TempZ002"],
      "title": "file.csv",
      "source_file": "/full/path/file.csv"
    }

Anything printed here goes to /tmp/tui_eda/plot_N.log. If the script fails,
the TUI shows the LAST line of that log, so errors end with a short one-liner.
"""

import json
import os
import sys
import traceback
from pathlib import Path

import matplotlib.pyplot as plt
import numpy as np
import pandas as pd

# Bar charts with thousands of bars are unreadable and slow; keep it sane.
MAX_BARS = 500


def load(spec):
    df = pd.read_feather(spec["data"])
    x_name = spec.get("x")
    y_names = spec["y"]
    if not y_names:
        raise ValueError("no Y columns in plot request")

    if x_name is None:
        x = pd.Series(np.arange(len(df)), name="row")
        x_label = "row"
    else:
        x = to_datetime_if_possible(df[x_name])
        x_label = x_name
    return df, x, x_label, y_names


def to_datetime_if_possible(col):
    """Text columns like '01:00:03.252' or '2024-02-12' become real times,
    so matplotlib can draw a proper time axis. Numbers are left alone."""
    if pd.api.types.is_numeric_dtype(col) or pd.api.types.is_datetime64_any_dtype(col):
        return col
    try:
        parsed = pd.to_datetime(col, format="mixed", errors="coerce")
    except (TypeError, ValueError):  # older pandas without format="mixed"
        parsed = pd.to_datetime(col, errors="coerce")
    # Only use it if (almost) everything parsed; otherwise keep the text.
    if parsed.notna().mean() >= 0.8:
        return parsed
    return col


def draw(ax, kind, df, x, y_names):
    if kind == "line":
        for name in y_names:
            ax.plot(x, df[name], label=name, linewidth=1.2)

    elif kind == "scatter":
        for name in y_names:
            ax.scatter(x, df[name], label=name, s=8)

    elif kind == "bar":
        n = min(len(df), MAX_BARS)
        positions = np.arange(n)
        width = 0.8 / len(y_names)
        for i, name in enumerate(y_names):
            offset = (i - (len(y_names) - 1) / 2) * width
            ax.bar(positions + offset, df[name].iloc[:n], width=width, label=name)
        # Label at most ~15 ticks with the X values.
        step = max(1, n // 15)
        ticks = positions[::step]
        ax.set_xticks(ticks)
        ax.set_xticklabels([format_tick(v) for v in x.iloc[:n].iloc[::step]], rotation=45, ha="right")
        if len(df) > MAX_BARS:
            ax.set_title(f"(first {MAX_BARS} of {len(df)} rows)", fontsize=9, loc="right")

    elif kind == "hist":
        alpha = 0.6 if len(y_names) > 1 else 1.0
        for name in y_names:
            ax.hist(df[name].dropna(), bins="auto", alpha=alpha, label=name)

    else:
        raise ValueError(f"unknown plot kind: {kind!r}")


def format_tick(value):
    if isinstance(value, pd.Timestamp):
        return value.strftime("%H:%M:%S") if value.date() == pd.Timestamp.today().date() else str(value)
    return str(value)


def main():
    if len(sys.argv) != 2:
        print("usage: plot.py <plot_request.json>", file=sys.stderr)
        return 2

    spec_path = Path(sys.argv[1])
    spec = json.loads(spec_path.read_text())
    kind = spec["kind"]
    df, x, x_label, y_names = load(spec)

    fig, ax = plt.subplots(figsize=(11, 6))
    draw(ax, kind, df, x, y_names)

    ax.set_xlabel("value" if kind == "hist" else x_label)
    ax.set_ylabel("count" if kind == "hist" else ", ".join(y_names) if len(y_names) <= 3 else "value")
    fig.suptitle(f"{spec.get('title', '')}  —  {kind}")
    ax.grid(True, alpha=0.3)
    if len(y_names) > 1:
        ax.legend(fontsize=8, ncols=2 if len(y_names) > 8 else 1)
    if kind != "hist" and pd.api.types.is_datetime64_any_dtype(x):
        fig.autofmt_xdate()
    fig.tight_layout()

    # No screen (e.g. over SSH): save a PNG instead of opening a window.
    if not (os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY")):
        out = spec_path.with_suffix(".png")
        fig.savefig(out, dpi=150)
        print(f"no display, saved plot to {out}")
        return 0

    if fig.canvas.manager is not None:
        fig.canvas.manager.set_window_title(f"tui_eda — {spec.get('title', '')}")
    plt.show()
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as e:
        traceback.print_exc()
        # Last line = what the TUI shows in its status bar.
        print(f"error: {type(e).__name__}: {e}", file=sys.stderr)
        sys.exit(1)

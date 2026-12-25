"""Plot windows for tui_eda.

The Rust TUI starts this script once, as:   python plot.py --serve
and keeps it running, so matplotlib is only imported once. Then, per plot:

  stdin   gets one line: the path of a JSON plot request
  stdout  answers one line of JSON:
              {"id": 1, "status": "opened" | "saved" | "error", "detail": "..."}
          "detail" is the PNG path for "saved" and the message for "error".
  stderr  (and anything printed) goes to /tmp/tui_eda/plotter_PID.log

When stdin closes (the TUI quit), open windows stay until the user closes them.

To draw a single request by hand:   python plot.py plot_request.json

The JSON file says what to draw:
    {
      "version": 1,
      "id": 1,                                 # plot number, repeated in the answer
      "data": "/tmp/tui_eda/plot_PID_N.arrow", # Arrow IPC (Feather) file with the columns
      "kind": "line" | "scatter" | "bar" | "hist",
      "x": "Time" or null,                     # null = use the row number
      "y": ["TempZ001", "TempZ002"],
      "title": "file.csv",
      "source_file": "/full/path/file.csv"
    }
"""

import json
import os
import queue
import sys
import threading
import traceback
from pathlib import Path

import matplotlib.dates as mdates
import matplotlib.pyplot as plt
import numpy as np
import pandas as pd
import pyarrow as pa

# Bar charts with thousands of bars are unreadable and slow; keep it sane.
MAX_BARS = 500


def read_data(path):
    """Read the Arrow file. Returns the data and the names of the columns that
    hold a time of day. Those have no date, which matplotlib can't draw, so
    they get today's date."""
    with pa.ipc.open_file(path) as reader:
        table = reader.read_all()
    df = table.to_pandas(date_as_object=False)
    time_columns = [f.name for f in table.schema if pa.types.is_time(f.type)]
    for name in time_columns:
        since_midnight = table[name].cast(pa.time64("ns")).cast(pa.int64()).to_pandas()
        df[name] = pd.Timestamp.today().normalize() + pd.to_timedelta(since_midnight, unit="ns")
    return df, time_columns


def load(spec):
    df, time_columns = read_data(spec["data"])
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
    return df, x, x_label, y_names, x_name in time_columns


def to_datetime_if_possible(col):
    """tui_eda already converts clean date/time columns. This catches text it
    left alone, such as a time column with a few broken values."""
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


def make_figure(spec):
    kind = spec["kind"]
    df, x, x_label, y_names, x_is_time_of_day = load(spec)

    fig, ax = plt.subplots(figsize=(11, 6))
    try:
        draw(ax, kind, df, x, y_names)

        ax.set_xlabel("value" if kind == "hist" else x_label)
        ax.set_ylabel("count" if kind == "hist" else ", ".join(y_names) if len(y_names) <= 3 else "value")
        fig.suptitle(f"{spec.get('title', '')}  —  {kind}")
        ax.grid(True, alpha=0.3)
        if len(y_names) > 1:
            ax.legend(fontsize=8, ncols=2 if len(y_names) > 8 else 1)
        if kind in ("line", "scatter") and pd.api.types.is_datetime64_any_dtype(x):
            if x_is_time_of_day:
                ax.xaxis.set_major_formatter(mdates.DateFormatter("%H:%M:%S"))
            fig.autofmt_xdate()
        fig.tight_layout()
    except Exception:
        plt.close(fig)  # don't leave a half-drawn window behind
        raise
    return fig


def can_open_window(fig):
    """False over SSH, or if Python has no GUI toolkit such as tkinter."""
    has_screen = os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY") or sys.platform != "linux"
    return bool(has_screen) and fig.canvas.required_interactive_framework is not None


def open_plot(spec, spec_path):
    """Draw one request. Returns (figure, None) or, without a screen, (None, png path)."""
    fig = make_figure(spec)
    if not can_open_window(fig):
        out = Path(spec_path).with_suffix(".png")
        fig.savefig(out, dpi=150)
        plt.close(fig)
        return None, out
    fig.canvas.manager.set_window_title(f"tui_eda — {spec.get('title', '')}")
    return fig, None


class Server:
    def __init__(self):
        # stdout is only for answers; stray prints go to the log instead.
        self.answers = sys.stdout
        sys.stdout = sys.stderr
        self.requests = queue.Queue()
        self.stdin_closed = False
        threading.Thread(target=self.read_stdin, daemon=True).start()

    def read_stdin(self):
        # Only fills the queue: windows may only be touched by the main thread.
        for line in sys.stdin:
            if line.strip():
                self.requests.put(line.rstrip("\n"))
        self.requests.put(None)

    def answer(self, number, status, detail=""):
        try:
            print(json.dumps({"id": number, "status": status, "detail": str(detail)}),
                  file=self.answers, flush=True)
        except OSError:
            pass  # the TUI has quit; keep the windows open

    def handle(self, request):
        if request is None:
            self.stdin_closed = True
            return
        number = 0
        try:
            spec = json.loads(Path(request).read_text())
            number = spec["id"]
            fig, png = open_plot(spec, request)
            if fig is None:
                self.answer(number, "saved", png)
                return
            # While windows are open the GUI has control, so each window
            # looks for new requests from a timer.
            fig.tui_eda_timer = fig.canvas.new_timer(interval=100)
            fig.tui_eda_timer.add_callback(self.handle_waiting)
            fig.canvas.mpl_connect("close_event", lambda _: fig.tui_eda_timer.stop())
            fig.tui_eda_timer.start()
            fig.show()
            self.answer(number, "opened")
        except Exception as e:
            traceback.print_exc()
            self.answer(number, "error", f"{type(e).__name__}: {e}")

    def handle_waiting(self):
        while True:
            try:
                request = self.requests.get_nowait()
            except queue.Empty:
                return
            self.handle(request)

    def run(self):
        while not self.stdin_closed:
            self.handle(self.requests.get())
            if plt.get_fignums():
                plt.show()  # returns when the last window is closed


def main():
    if len(sys.argv) != 2:
        print("usage: plot.py --serve | plot.py <plot_request.json>", file=sys.stderr)
        return 2
    if sys.argv[1] == "--serve":
        Server().run()
        return 0
    fig, png = open_plot(json.loads(Path(sys.argv[1]).read_text()), sys.argv[1])
    if fig is None:
        print(f"no plot window available, saved plot to {png}")
    else:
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

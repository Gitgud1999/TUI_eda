"""Plot windows for tui_eda. This script only draws: everything that has to be
calculated (bins, curves, trend lines, correlations ...) arrives finished.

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
      "version": 2,
      "id": 1,                                 # plot number, repeated in the answer
      "data": "/tmp/tui_eda/plot_PID_N.arrow", # Arrow IPC (Feather) file with the rows
      "kind": "line",                          # see KINDS at the end of the drawing part
      "x": "Time" or null,                     # null = use the row number
      "y": ["temp_1", "temp_2"],
      "time_of_day": ["Time"],                 # times without a date; the date in the data is made up
      "marks": ["__mark_0", null],             # per Y: true/false column with its outliers
      "color": "zone" or null,                 # column that colors the dots
      "calc": {...},                           # calculated parts, depends on the kind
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
MAX_COLORS = 10


class Request:
    """One plot request with its data."""

    def __init__(self, spec):
        self.spec = spec
        self.kind = spec["kind"]
        self.y = spec["y"]
        self.calc = spec["calc"]
        with pa.ipc.open_file(spec["data"]) as reader:
            self.df = reader.read_all().to_pandas(date_as_object=False)
        name = spec["x"]
        if name in self.df:
            self.x, self.x_label = self.df[name], name
        else:
            self.x, self.x_label = pd.Series(np.arange(len(self.df))), "row"
        self.x_is_clock = name in spec["time_of_day"]
        self.x_is_date = pd.api.types.is_datetime64_any_dtype(self.x)

    def label_x(self, ax):
        ax.set_xlabel(self.x_label)
        if self.x_is_date:
            if self.x_is_clock:
                ax.xaxis.set_major_formatter(mdates.DateFormatter("%H:%M:%S"))
            ax.tick_params(axis="x", rotation=30)

    def draw_marks(self, ax, i):
        """Red rings around the outliers of Y column number i."""
        column = self.spec["marks"][i]
        if column:
            rows = self.df[column].to_numpy(dtype=bool)
            ax.scatter(self.x[rows], self.df[self.y[i]][rows], s=45, facecolors="none",
                       edgecolors="red", linewidths=1.5, zorder=5,
                       label="outlier" if column == next(filter(None, self.spec["marks"])) else None)


def numbers(values):
    """Missing numbers arrive as null."""
    return np.array(values, dtype=float)


def y_label(names):
    return ", ".join(names) if len(names) <= 3 else "value"


# ------------------------------------------------------------ over X

def draw_line(ax, r):
    for i, name in enumerate(r.y):
        ax.plot(r.x, r.df[name], label=name, linewidth=1.2)
        r.draw_marks(ax, i)
    r.label_x(ax)
    ax.set_ylabel(y_label(r.y))


def scatter(ax, r, x, y, label=None, explain=False):
    """Dots, colored by the color column if there is one. `explain` adds what
    the colors mean, which is needed only once per plot."""
    name = r.spec["color"]
    if name is None:
        ax.scatter(x, y, label=label, s=8)
        return
    values = r.df[name]
    if pd.api.types.is_numeric_dtype(values) and values.nunique() > MAX_COLORS:
        dots = ax.scatter(x, y, c=values.astype(float), s=8, cmap="viridis")
        if explain:
            ax.figure.colorbar(dots, ax=ax, label=name)
        return
    common = list(values.value_counts().index[:MAX_COLORS])
    for i, value in enumerate(sorted(common, key=str)):
        rows = values == value
        ax.scatter(x[rows], y[rows], s=8, color=f"C{i}", label=f"{name}: {value}" if explain else None)
    rest = ~values.isin(common)
    if rest.any():
        ax.scatter(x[rest], y[rest], s=8, color="lightgray", label="other" if explain else None)


def draw_scatter(ax, r):
    for i, name in enumerate(r.y):
        scatter(ax, r, r.x, r.df[name], name, explain=i == 0)
        r.draw_marks(ax, i)
    r.label_x(ax)
    ax.set_ylabel(y_label(r.y))


def draw_trend(ax, r):
    for i, (name, fit) in enumerate(zip(r.y, r.calc["fits"])):
        dots = ax.scatter(r.x, r.df[name], s=8, alpha=0.5)
        ax.plot(r.x, r.df[fit["column"]], label=fit["label"], color=dots.get_facecolor()[0][:3])
        r.draw_marks(ax, i)
    r.label_x(ax)
    ax.set_ylabel(y_label(r.y))
    ax.legend(fontsize=8)


def draw_band(ax, r):
    for i, name in enumerate(r.y):
        (line,) = ax.plot(r.x, r.df[f"__mean_{i}"], label=f"{name}, mean of {r.calc['window']} rows")
        ax.fill_between(r.x, r.df[f"__low_{i}"], r.df[f"__high_{i}"], alpha=0.2, color=line.get_color())
        ax.plot(r.x, r.df[name], linewidth=0.6, alpha=0.6, color=line.get_color())
        r.draw_marks(ax, i)
    r.label_x(ax)
    ax.set_ylabel(y_label(r.y))
    ax.legend(fontsize=8)


def draw_area(ax, r):
    ax.stackplot(r.x, *(r.df[name].fillna(0) for name in r.y), labels=r.y, alpha=0.8)
    r.label_x(ax)
    ax.set_ylabel("sum")


def draw_bar(ax, r):
    n = min(len(r.df), MAX_BARS)
    draw_bars(ax, r.y, [r.df[name].iloc[:n] for name in r.y])
    # Label at most ~15 bars with the X values.
    ticks = np.arange(n)[:: max(1, n // 15)]
    ax.set_xticks(ticks)
    ax.set_xticklabels([bar_label(r, r.x.iloc[i]) for i in ticks], rotation=45, ha="right")
    ax.set_xlabel(r.x_label)
    ax.set_ylabel(y_label(r.y))
    if len(r.df) > MAX_BARS:
        ax.set_title(f"(first {MAX_BARS} of {len(r.df)} rows)", fontsize=9, loc="right")


def draw_bars(ax, names, columns):
    """Bars next to each other, one color per name."""
    width = 0.8 / len(names)
    for i, (name, values) in enumerate(zip(names, columns)):
        offset = (i - (len(names) - 1) / 2) * width
        ax.bar(np.arange(len(values)) + offset, values, width=width, label=name)


def bar_label(r, value):
    return value.strftime("%H:%M:%S") if r.x_is_clock and not pd.isna(value) else str(value)


def draw_panels(fig, r):
    axes = fig.subplots(len(r.y), 1, sharex=True, squeeze=False)[:, 0]
    for i, (ax, name) in enumerate(zip(axes, r.y)):
        ax.plot(r.x, r.df[name], linewidth=1, color=f"C{i % 10}")
        r.draw_marks(ax, i)
        ax.set_ylabel(name, fontsize=8, rotation=0, ha="right")
        ax.grid(True, alpha=0.3)
    r.label_x(axes[-1])


def draw_twin(fig, r):
    left = fig.subplots()
    right = left.twinx()
    for i, name in enumerate(r.y):
        ax = right if i else left
        ax.plot(r.x, r.df[name], color=f"C{i % 10}", linewidth=1.2, label=name)
        r.draw_marks(ax, i)
    left.set_ylabel(r.y[0], color="C0")
    right.set_ylabel(y_label(r.y[1:]))
    r.label_x(left)
    left.grid(True, alpha=0.3)
    right.legend(*(a + b for a, b in zip(left.get_legend_handles_labels(), right.get_legend_handles_labels())), fontsize=8)


# ----------------------------------------------------- distributions

def draw_hist(ax, r):
    for name, h in zip(r.y, r.calc["hists"]):
        if h["counts"]:
            ax.stairs(h["counts"], h["edges"], fill=True, label=name, alpha=0.6 if len(r.y) > 1 else 1)
    ax.set_xlabel("value" if len(r.y) > 1 else r.y[0])
    ax.set_ylabel("count")


def with_values(r, parts):
    """Names and parts of the columns that aren't completely empty."""
    return [(n, p) for n, p in zip(r.y, parts) if p["med"] is not None]


def draw_box(ax, r):
    found = with_values(r, r.calc["boxes"])
    stats = [{"label": n, "med": b["med"], "q1": b["q1"], "q3": b["q3"], "whislo": b["low"],
              "whishi": b["high"], "fliers": b["dots"]} for n, b in found]
    ax.bxp(stats, flierprops={"markersize": 4, "markeredgecolor": "red"})
    name_ticks(ax, [n for n, _ in found])


def draw_violin(ax, r):
    found = with_values(r, r.calc["boxes"])
    curves = {n: c for n, c in zip(r.y, r.calc["curves"])}
    for i, (name, b) in enumerate(found, start=1):
        shape = curves[name]
        if shape["x"]:
            half = numbers(shape["y"]) / max(shape["y"]) * 0.4
            ax.fill_betweenx(shape["x"], i - half, i + half, alpha=0.5)
        ax.vlines(i, b["q1"], b["q3"], color="black", linewidth=5)
        ax.vlines(i, b["low"], b["high"], color="black", linewidth=1)
        ax.plot(i, b["med"], "o", color="white", markersize=4)
    ax.set_xticks(range(1, len(found) + 1))
    name_ticks(ax, [n for n, _ in found])


def name_ticks(ax, names):
    many = len(names) > 6
    ax.set_xticklabels(names, rotation=45 if many else 0, ha="right" if many else "center")
    ax.set_ylabel("value")


def draw_density(ax, r):
    for name, c in zip(r.y, r.calc["curves"]):
        (line,) = ax.plot(c["x"], c["y"], label=name)
        ax.fill_between(c["x"], c["y"], alpha=0.2, color=line.get_color())
    ax.set_xlabel("value" if len(r.y) > 1 else r.y[0])
    ax.set_ylabel("density")


def draw_ecdf(ax, r):
    for name, c in zip(r.y, r.calc["curves"]):
        ax.step(c["x"], c["y"], where="post", label=name)
    ax.set_xlabel("value" if len(r.y) > 1 else r.y[0])
    ax.set_ylabel("share of rows")


def draw_qq(ax, r):
    for name, c in zip(r.y, r.calc["curves"]):
        dots = ax.scatter(c["x"], numbers(c["y"]), s=8, label=name)
        ax.plot(c["x"], numbers(c["line"]), linewidth=1, color=dots.get_facecolor()[0][:3])
    ax.set_xlabel("expected if bell-shaped (std)")
    ax.set_ylabel(y_label(r.y))


# ----------------------------------------------------- relationships

def draw_heatmap(ax, r):
    matrix = numbers(r.calc["matrix"])
    image = ax.imshow(matrix, cmap="coolwarm", vmin=-1, vmax=1, aspect="auto")
    ax.figure.colorbar(image, ax=ax, label="correlation")
    ax.set_xticks(range(len(r.y)), r.y, rotation=60, ha="right", fontsize=8)
    ax.set_yticks(range(len(r.y)), r.y, fontsize=8)
    ax.grid(False)
    if len(r.y) <= 15:
        for (i, j), value in np.ndenumerate(matrix):
            if np.isfinite(value):
                ax.text(j, i, f"{value:.2f}", ha="center", va="center", fontsize=7,
                        color="white" if abs(value) > 0.7 else "black")


def draw_pair(fig, r):
    n = len(r.y)
    axes = fig.subplots(n, n, squeeze=False)
    for i, down in enumerate(r.y):
        for j, across in enumerate(r.y):
            ax = axes[i, j]
            if i == j:
                h = r.calc["hists"][i]
                if h["counts"]:
                    ax.stairs(h["counts"], h["edges"], fill=True)
            else:
                scatter(ax, r, r.df[across], r.df[down])
                value = r.calc["matrix"][i][j]
                if value is not None:
                    ax.set_title(f"r = {value:.2f}", fontsize=7, pad=2)
            ax.tick_params(labelsize=6)
            if i == n - 1:
                ax.set_xlabel(across, fontsize=8)
            if j == 0:
                ax.set_ylabel(down, fontsize=8)
    if r.calc["rows"] > len(r.df):
        fig.text(0.99, 0.005, f"dots: {len(r.df)} of {r.calc['rows']} rows", ha="right", fontsize=7)


def draw_hist2d(ax, r):
    c = r.calc
    x = pd.to_datetime(numbers(c["x_edges"]), unit="s") if c["x_is_time"] else c["x_edges"]
    counts = np.ma.masked_equal(c["counts"], 0)
    ax.figure.colorbar(ax.pcolormesh(x, c["y_edges"], counts, cmap="viridis"), ax=ax, label="rows")
    ax.set_xlabel(r.spec["x"])
    ax.set_ylabel(r.y[0])
    if c["x_is_time"]:
        if r.x_is_clock:
            ax.xaxis.set_major_formatter(mdates.DateFormatter("%H:%M:%S"))
        ax.tick_params(axis="x", rotation=30)


def draw_autocorr(ax, r):
    for name, bars in zip(r.y, r.calc["bars"]):
        ax.plot(range(len(bars)), bars, label=name, linewidth=1.2)
    chance = r.calc["chance"]
    ax.axhspan(-chance, chance, alpha=0.15, color="gray", label="could be chance")
    ax.axhline(0, color="gray", linewidth=0.8)
    ax.set_xlabel("shifted by this many rows")
    ax.set_ylabel("correlation with itself")
    ax.legend(fontsize=8)


# -------------------------------------------------------- categories

def draw_counts(ax, r):
    names, counts = r.calc["names"], r.calc["counts"]
    bars = ax.barh(range(len(names)), counts)
    ax.bar_label(bars, fontsize=8, padding=2)
    ax.set_yticks(range(len(names)), names, fontsize=8)
    ax.invert_yaxis()
    ax.set_xlabel("rows")
    ax.set_ylabel(r.calc["column"])


def draw_grouped(ax, r):
    names = r.calc["names"]
    draw_bars(ax, r.y, [numbers(b) for b in r.calc["bars"]])
    ax.set_xticks(range(len(names)), names, rotation=45 if len(names) > 6 else 0,
                  ha="right" if len(names) > 6 else "center")
    ax.set_xlabel(r.spec["x"])
    ax.set_ylabel("mean")
    if r.calc["groups"] > len(names):
        ax.set_title(f"(first {len(names)} of {r.calc['groups']} groups)", fontsize=9, loc="right")


KINDS = {
    "line": draw_line, "scatter": draw_scatter, "bar": draw_bar, "hist": draw_hist, "box": draw_box,
    "violin": draw_violin, "density": draw_density, "ecdf": draw_ecdf, "qq": draw_qq,
    "heatmap": draw_heatmap, "hist2d": draw_hist2d, "trend": draw_trend, "area": draw_area,
    "band": draw_band, "autocorr": draw_autocorr, "counts": draw_counts, "grouped": draw_grouped,
}
# These need more than one set of axes, so they get the whole figure.
FIGURE_KINDS = {"pair": draw_pair, "panels": draw_panels, "twin": draw_twin}


def make_figure(spec):
    r = Request(spec)
    if r.kind not in KINDS and r.kind not in FIGURE_KINDS:
        raise ValueError(f"unknown plot kind: {r.kind!r}")
    height = min(6 + max(0, len(r.y) - 4), 12) if r.kind == "panels" else 9 if r.kind == "pair" else 6
    fig = plt.figure(figsize=(11, height), layout="constrained")
    try:
        if r.kind in FIGURE_KINDS:
            FIGURE_KINDS[r.kind](fig, r)
        else:
            ax = fig.subplots()
            ax.grid(True, alpha=0.3)
            ax.set_axisbelow(True)
            KINDS[r.kind](ax, r)
            handles, _ = ax.get_legend_handles_labels()
            if len(handles) > 1 and ax.get_legend() is None:
                ax.legend(fontsize=8, ncols=2 if len(handles) > 8 else 1)
        fig.suptitle(f"{spec['title']}  —  {r.kind}")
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
    fig.canvas.manager.set_window_title(f"tui_eda — {spec['title']}")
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

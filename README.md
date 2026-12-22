# tui_eda

**Terminal Exploratory Data Analysis**: open a data file in your terminal, browse it as a table, and plot columns in a real matplotlib window.

The data side is written in Rust ([ratatui](https://ratatui.rs) for the interface, [Polars](https://pola.rs) for the data). Plotting is done by a small Python script, because matplotlib is still the best tool for that.

```
 tui_eda │ reflow_sample.csv │ 240 rows × 29 cols │ row 12 │ plot: line
┌──────────────────────────────────────────────────────────────────┐
│[X] Time          [Y] Zone01_C     [Y] Zone02_C     Zone03_C      │
│01:00:03.252      25.0             24.9             25.0          │
│01:00:18.252      27.9             28.3             29.8          │
│...                                                               │
└──────────────────────────────────────────────────────────────────┘
 plot 1 opened (line)
 ↑↓←→/hjkl move · PgUp/PgDn · g/G · x X-col · y Y-col · t type · p plot · c clear · q quit
```

## Features

- Opens CSV files of any size quickly. Polars detects column types, and only the visible part of the table is drawn.
- Moves through rows and columns with arrow keys or vim keys.
- Lets you pick an X column and one or more Y columns, then plot them as **line**, **scatter**, **bar** or **histogram**.
- Opens plots in a separate window, so the TUI stays usable. You can have several plots open at once.
- Converts text time columns (like `01:00:03.252`) into a real time axis.
- Saves a PNG instead of opening a window when there's no display (for example over SSH).

## Requirements

- **Rust 1.95 or newer** (Polars needs it). Check with `rustc --version` and update with `rustup update`.
- **Python 3** with `matplotlib`, `pandas` and `pyarrow` (only needed for plotting).

## Setup

```bash
git clone <this repo>
cd Tui_eda

# Python packages for the plot window (in a venv of your choice)
pip install -r plotter/requirements.txt

# Build. The first build takes a few minutes because Polars is large.
cargo build --release
```

## Usage

```bash
cargo run --release -- path/to/data.csv
# or run the built binary directly:
./target/release/tui_eda path/to/data.csv
```

### Keys

| Key | Action |
|---|---|
| `↑` `↓` / `j` `k` | Move between rows |
| `←` `→` / `h` `l` | Move between columns |
| `PgUp` / `PgDn` | Page up / down |
| `g` / `G` | First / last row |
| `x` | Use the current column as the X axis (press again to unset, which means the row number is used) |
| `y` | Add or remove the current column as a Y series (numeric columns only) |
| `t` | Change plot type: line → scatter → bar → hist |
| `p` | Open the plot |
| `c` | Clear the X/Y selection |
| `q` / `Esc` | Quit |

The X column header shows `[X]` in cyan, and Y column headers show `[Y]` in yellow.

### Choosing which Python runs the plots

By default the TUI runs `python3`, which is the Python of your activated venv if you have one. You can override it with environment variables:

| Variable | Meaning | Default |
|---|---|---|
| `TUI_EDA_PYTHON` | Python interpreter to use | `python3` |
| `TUI_EDA_PLOTTER` | Path to the plot script | `plotter/plot.py` in this project |

```bash
TUI_EDA_PYTHON=~/venvs/plot/bin/python cargo run --release -- data.csv
```

## How plotting works

Rust and Python don't share memory. They communicate through two files in `/tmp/tui_eda/`:

```
  tui_eda (Rust)                                  plot.py (Python)
  ──────────────                                  ────────────────
  press p ─► writes plot_N.arrow   (the X/Y columns, Arrow IPC format)
          ─► writes plot_N.json    (what to draw)
          ─► starts: python plot.py plot_N.json ─► reads both files
                                                   └► matplotlib window
  watches the process; on failure shows ◄────────── output goes to plot_N.log
  the last log line in the status bar
```

The plot request (`plot_N.json`) looks like this:

```json
{
  "version": 1,
  "data": "/tmp/tui_eda/plot_1.arrow",
  "kind": "line",
  "x": "Time",
  "y": ["Zone01_C", "Zone02_C"],
  "title": "reflow_sample.csv",
  "source_file": "/full/path/reflow_sample.csv"
}
```

- `kind` is one of `line`, `scatter`, `bar` or `hist`.
- `x` is `null` when no X column is chosen (the row number is used).
- The data is written as Arrow IPC (Feather v2), so column types survive. Read it with `pandas.read_feather()` or `polars.read_ipc()`.

Because of this split you can replace `plot.py` with any program that reads the same JSON, for example one that uses plotly or another plotting library.

## Project layout

```
Tui_eda/
├── Cargo.toml          # Rust dependencies: ratatui, polars (csv, ipc), serde_json
├── src/
│   ├── main.rs         # command line, terminal setup, main loop
│   ├── app.rs          # app state, key handling, drawing the screen
│   ├── data.rs         # loading files with Polars
│   └── plot.rs         # writing the plot files and starting Python
└── plotter/
    ├── plot.py         # draws the plot with matplotlib
    └── requirements.txt
```

## Troubleshooting

| Problem | Cause / fix |
|---|---|
| `plot script not found` | `plotter/plot.py` is missing, or `TUI_EDA_PLOTTER` points to the wrong file. |
| `python failed: ... No module named 'matplotlib'` | The Python being used doesn't have the packages. Run `pip install -r plotter/requirements.txt` in the right venv, or set `TUI_EDA_PYTHON`. |
| Packages are installed, but Python still can't find them | The venv may have been made with an older Python that the OS no longer has (for example after a Fedora upgrade). Check with `python -c "import sys; print(sys.version)"`, then recreate the venv or reinstall that Python version. |
| Plot fails with no clear message | The full output is in `/tmp/tui_eda/plot_N.log`. |
| No window appears over SSH | Expected. The plot is saved as `/tmp/tui_eda/plot_N.png` instead. |
| `rustc ... is not supported` when building | Rust is too old for Polars. Run `rustup update`. |

## Roadmap

- [ ] Statistics panel for the current column (mean, median, std, quartiles, missing values)
- [ ] Analysis operations: rolling mean, cumulative sum, difference, percent change, z-score
- [ ] Excel files (`.xlsx` / `.xls`)
- [ ] Parse date/time columns in Rust (real time types instead of text)
- [ ] Open files from a browser inside the TUI
- [ ] Keep one Python process running for faster repeat plots

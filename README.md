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
 ↑↓←→/hjkl move · PgUp/PgDn · g/G · x X-col · y Y-col · t type · p plot · c clear · o open · q quit
```

## Features

- Opens CSV files of any size quickly, and Excel files (`.xlsx`, `.xlsm`, `.xls`). Polars detects column types, and only the visible part of the table is drawn.
- Moves through rows and columns with arrow keys or vim keys.
- Lets you pick an X column and one or more Y columns, then plot them as **line**, **scatter**, **bar** or **histogram**.
- Opens plots in a separate window, so the TUI stays usable. You can have several plots open at once, and after the first one they open quickly.
- Turns text dates and times (like `01:00:03.252` or `2024-02-12 01:00`) into real date/time columns, so plots get a proper time axis.
- Has a small file browser, so you can switch files without leaving the app.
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

tui_eda book.xlsx            # first sheet that has data
tui_eda book.xlsx "Sheet 2"  # a sheet by name
tui_eda                      # browse the current folder
tui_eda some/folder          # browse that folder
```

### Dates and times

A text column becomes a real date/time column only if **every** value fits one format: `HH:MM[:SS[.fff]]`, `YYYY-MM-DD`, `YYYY/MM/DD`, or a date and time together. `DD/MM/YYYY` and `MM/DD/YYYY` also work when the data shows which one it is (some day is above 12). If it could be either, the column stays text rather than being guessed.

### Excel files

The first non-empty row is used as column names. Each column gets one type: numbers, true/false, date, time, date and time, or text if it's mixed. Durations of 24 hours or more are shown as text.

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
| `o` | Open another file. In the browser: `Enter` opens, `Backspace` goes up a folder, `Esc` closes |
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

The first plot starts one Python process, which keeps running so matplotlib only has to load once. The data goes through files in `/tmp/tui_eda/` (`PID` is the process id of the TUI, `N` the plot number):

```
  tui_eda (Rust)                                  plot.py --serve (Python)
  ──────────────                                  ────────────────────────
  press p ─► writes plot_PID_N.arrow  (the X/Y columns, Arrow IPC format)
          ─► writes plot_PID_N.json   (what to draw)
          ─► sends the .json path ───── stdin ──► reads both files
                                                  └► matplotlib window
  shows the result in the status ◄──── stdout ─── {"id": N, "status": "opened", "detail": ""}
  bar and deletes the two files                   errors in full: plotter_PID.log
```

- `status` is `opened`, `saved` (no window possible; `detail` is the PNG path) or `error` (`detail` is the message). The two files are kept after an error.
- When you quit the TUI, open plot windows stay. Python exits after you close the last one.

The plot request looks like this:

```json
{
  "version": 1,
  "id": 1,
  "data": "/tmp/tui_eda/plot_12345_1.arrow",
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

Because of this split you can replace `plot.py` with any program that accepts `--serve`, reads request paths from stdin and answers in the same way, for example one that uses plotly or another plotting library.

## Project layout

```
Tui_eda/
├── Cargo.toml          # Rust dependencies: ratatui, polars, calamine (Excel), serde_json
├── src/
│   ├── main.rs         # command line, terminal setup, main loop
│   ├── app.rs          # app state, key handling, drawing the screen
│   ├── browser.rs      # the file browser
│   ├── data.rs         # loading CSV/Excel, recognising dates and times
│   └── plot.rs         # writing the plot files and talking to Python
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
| Plot fails with no clear message | The full output is in `/tmp/tui_eda/plotter_PID.log`. |
| No window appears over SSH | Expected. The plot is saved as `/tmp/tui_eda/plot_PID_N.png` instead; the status bar shows the path. |
| `rustc ... is not supported` when building | Rust is too old for Polars. Run `rustup update`. |

## Roadmap

- [ ] Statistics panel for the current column (mean, median, std, quartiles, missing values)
- [ ] Analysis operations: rolling mean, cumulative sum, difference, percent change, z-score
- [x] Excel files (`.xlsx` / `.xls`)
- [x] Parse date/time columns in Rust (real time types instead of text)
- [x] Open files from a browser inside the TUI
- [x] Keep one Python process running for faster repeat plots

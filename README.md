# tui_eda

**Terminal Exploratory Data Analysis**: open a data file in your terminal, explore and clean it, find outliers, and plot columns in a real matplotlib window.

All analysis is written in Rust ([ratatui](https://ratatui.rs) for the interface, [Polars](https://pola.rs) for the data). A small Python script draws the plots with matplotlib; it calculates nothing itself.

```
 tui_eda │ machine_temperature_system_failure.csv │ 22695 rows × 4 cols │ row 3963 │ plot: line │ zscore
┌──────────────────────────────────────────────────────────────────────────────────────────────────────────┐
│[X] timestamp       [Y] value           value_z             value_z_outlier                               │
│2013-12-16 14:45:00 47.4939             -2.7957             false                                         │
│2013-12-16 14:50:00 46.9063076          -2.8385             false                                         │
│2013-12-16 14:55:00 45.3358             -2.9527             false                                         │
│2013-12-16 15:00:00 45.2085             -2.962              false                                         │
│2013-12-16 15:05:00 46.3448             -2.8793             false                                         │
│2013-12-16 15:10:00 46.2101             -2.8891             false                                         │
│2013-12-16 15:15:00 45.5483             -2.9373             false                                         │
│2013-12-16 15:20:00 45.7257             -2.9243             false                                         │
│2013-12-16 15:25:00 43.1775             -3.1097             true                                          │
└──────────────────────────────────────────────────────────────────────────────────────────────────────────┘
 outlier 1 of 462
 : commands · / search · s stats · f filter · x/y pick · t plot types · p plot · u undo · ? help · q quit
```

The same file plotted with `:plot line`, after `:zscore` marked the outliers:

![Machine temperature over time with outliers circled in red](docs/nab_zscore.png)

Of the 462 marked rows, 458 fall inside two of the four failure periods labelled in the dataset. The other two failures are not caught by a plain z-score.

Data: `machine_temperature_system_failure.csv` from the [Numenta Anomaly Benchmark (NAB)](https://github.com/numenta/NAB). It is not included in this repository.

## Features

- Opens CSV files of any size quickly, and Excel files (`.xlsx`, `.xlsm`, `.xls`). Polars detects column types, and only the visible part of the table is drawn.
- Moves through rows and columns with arrow keys or vim keys.
- **Summaries:** statistics of the current column, an overview of the whole file, correlation, group-by, value counts, and comparing two files.
- **Cleaning:** sort, filter, fill or drop missing values, drop repeated rows, change types, resample by time. Everything can be undone, and the file on disk is never changed.
- **New columns:** rolling mean/median/std, running total, difference, percent change, 0-1 scaling, trend and repeating pattern, principal components, clusters.
- **Outliers:** z-score, robust z-score, box-plot rule, rolling z-score, Mahalanobis distance and isolation forest. They are marked red in the table and in plots.
- **20 plot types,** from line and scatter to violin, heatmap, pair plot and autocorrelation.
- **Output:** CSV or Parquet, an HTML report without scripts, and sessions that you can continue later.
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
tui_eda data.eda.json        # continue a saved session
```

### Dates and times

A text column becomes a real date/time column only if **every** value fits one format: `HH:MM[:SS[.fff]]`, `YYYY-MM-DD`, `YYYY/MM/DD`, or a date and time together. `DD/MM/YYYY` and `MM/DD/YYYY` also work when the data shows which one it is (some day is above 12). If it could be either, the column stays text rather than being guessed.

A time without a date can't say which day it belongs to. If such a log runs past midnight, a column `<name>_day` (1, 2, ...) is added next to it. Plots, sorting and resampling use it to keep the days in order.

To convert a column that was left as text, use `:type date`, `:type date dayfirst` or `:type date monthfirst`.

### Excel files

The first non-empty row is used as column names. If there are title rows above them, use `:header 3` to say that the names are in row 3. `:sheet` lists the sheets, and `:sheet name` opens one. Each column gets one type: numbers, true/false, date, time, date and time, or text if it's mixed. Durations of 24 hours or more are shown as text.

### Keys

| Key | Action |
|---|---|
| `↑` `↓` / `j` `k` | Move between rows |
| `←` `→` / `h` `l` | Move between columns |
| `PgUp` / `PgDn` | Page up / down |
| `g` / `G` | First / last row |
| `:` | Type a command. `Tab` completes commands and column names |
| `/`, `n`, `N` | Search, next, previous |
| `s` | Statistics of the current column |
| `f` | Filter by the current column |
| `<` / `>` | Sort, smallest / largest first |
| `u` | Undo |
| `]` / `[` | Next / previous outlier |
| `x` | Use the current column as the X axis (press again to unset, which means the row number is used) |
| `y` | Add or remove the current column as a Y series (numeric columns only) |
| `c` | Clear the X/Y selection |
| `t` | Choose a plot type |
| `p` | Open the plot |
| `?` | All keys and commands |
| `o` | Open another file. In the browser: `Enter` opens, `Backspace` goes up a folder, `Esc` closes |
| `q` / `Esc` | Quit (`Esc` first closes what is open) |

The X column header shows `[X]` in cyan, and Y column headers show `[Y]` in yellow.

### Commands

Commands work on the column under the cursor. You can also name one at the end: `:roll mean 10 Zone01_C`. Commands for several columns use the Y columns, or all number columns if there are none.

| Command | What it does |
|---|---|
| `sort [desc]` | Sort by this column |
| `filter <condition>` | Keep rows, e.g.  temp > 100 and zone = A |
| `overview` | One row per column: type, missing, range |
| `corr` | Correlation table (Y columns, or all numbers) |
| <code>group [mean&#124;sum&#124;min&#124;max&#124;median&#124;std&#124;count]</code> | One row per value of this column |
| `counts` | How often each value occurs |
| `compare <file>` | Compare with another file, column by column |
| <code>roll &lt;mean&#124;median&#124;std&gt; &lt;rows&gt;</code> | Rolling value over the last rows |
| `cumsum` | Running total |
| `diff` | Change from the row before |
| `pct` | Change from the row before, in percent |
| `minmax` | Rescale to 0..1 |
| `decompose [period in rows]` | Split into trend + repeating pattern + rest |
| `pca [how many]` | Principal components (Y columns, or all numbers) |
| `cluster <how many>` | K-means clusters (Y columns, or all numbers) |
| <code>fill &lt;mean&#124;median&#124;forward&#124;linear&#124;value&gt;</code> | Fill missing values |
| `dropna [any]` | Drop rows where this (or any) column is missing |
| `dedup` | Drop repeated rows |
| <code>type &lt;number&#124;whole&#124;text&#124;date&gt; [dayfirst&#124;monthfirst]</code> | Change the column type |
| <code>resample &lt;30s&#124;5m&#124;1h&#124;1d&gt; [mean&#124;sum&#124;...]</code> | One row per step of time (uses the X column) |
| `rename <new name>` | Rename this column |
| `dropcol` | Remove this column |
| `zscore [limit 3]` | Outliers: distance from the mean |
| `mad [limit 3.5]` | Outliers: robust z-score (median) |
| `iqr [limit 1.5]` | Outliers: box-plot rule |
| `rollz [rows 20] [limit 3]` | Outliers: spikes, ignores slow changes |
| `mahal` | Outliers: odd combinations of columns that move together |
| `iforest [limit 0.6]` | Outliers: isolation forest over many columns |
| `outliers` | Keep only the rows marked as outliers |
| `normal` | Drop the rows marked as outliers |
| `clearmarks` | Remove all outlier columns and marks |
| `color` | Color scatter plots by this column (again: off) |
| `head <rows>` | Keep only the first rows |
| `undo` | Take back the last change |
| `reset` | Back to the data as it was loaded |
| `plot [type]` | Draw a plot |
| `window <rows>` | Rows for the rolling band plot |
| `stats` | Show or hide statistics of the current column |
| `goto <row or column name>` | Jump to a row or a column |
| <code>export &lt;file.csv &#124; file.parquet&gt;</code> | Write the table as it is now |
| `report [file.html]` | Write a report page |
| `save [name.eda.json]` | Save this session, to continue later |
| `open [file]` | Open a file or a saved session |
| `sheet [name]` | Open another sheet of this Excel file |
| `header <row>` | The column names are in this row of the file |
| `help` | All keys and commands |
| `quit` | Quit |

Filters can be combined with `and`, and know `>` `<` `>=` `<=` `=` `!=` `contains` `is empty` `is filled`:

```
:filter Board_C > 100 and Time >= 01:20:00
```

`export`, `report` and `save` don't replace existing files. Add `!` to allow it (`:export! clean.csv`). The file you opened is never replaced.

### Which outlier command?

| Your data | Use |
|---|---|
| One column, steady | `zscore`, or `mad` if there are many outliers |
| One column, skewed | `iqr` |
| A log that warms up, drifts or changes slowly | `rollz` |
| Columns that normally move together | `mahal` |
| Many columns, no idea what to look for | `iforest` |

`mahal` and `iforest` don't know about time, so a warm-up phase looks unusual to them. Filter it out first, or run them on `diff` columns.

### Plot types

| Type | Shows | Needs |
|---|---|---|
| `line` | Values in order | Y, X optional |
| `scatter` | One dot per row, can be colored | Y, X optional |
| `bar` | One bar per row | Y, X optional |
| `hist` | How values are spread | Y |
| `box` | Median, quartiles and outliers | Y |
| `violin` | Box plot with the full shape | Y |
| `density` | Smooth histogram | Y |
| `ecdf` | Share of rows below each value | Y |
| `qq` | Is it bell-shaped? | Y |
| `heatmap` | Correlation between columns | Y, or none for all |
| `pair` | Every column against every other | 2-6 Y |
| `hist2d` | Where the dots are dense, for many rows | X and one Y |
| `trend` | Scatter with a straight-line fit | Y, X optional |
| `area` | Columns stacked on each other | Y, X optional |
| `panels` | One small plot per column | Y, X optional |
| `twin` | First Y left axis, others right axis | 2+ Y |
| `band` | Rolling mean with a 2-std band | Y, X optional |
| `autocorr` | Does it repeat? after how many rows? | Y |
| `counts` | How often each value occurs | X, or the cursor column |
| `grouped` | Mean of Y for each value of X | X and Y |

If no Y column is picked, the column under the cursor is used.

### Choosing which Python runs the plots

By default the TUI runs `python3`, which is the Python of your activated venv if you have one. You can override it with environment variables:

| Variable | Meaning | Default |
|---|---|---|
| `TUI_EDA_PYTHON` | Python interpreter to use | `python3` |
| `TUI_EDA_PLOTTER` | Path to the plot script | `plotter/plot.py` in this project, or a built-in copy if that is gone |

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

The plot request says what to draw. All calculated parts (bins, curves, trend lines, correlations) are in `calc`; the format is described at the top of `plotter/plot.py`. The rows are written as Arrow IPC (Feather v2), so column types survive. Read them with `pandas.read_feather()` or `polars.read_ipc()`.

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
│   ├── ops.rs          # the commands that change the table
│   ├── table.rs        # filter, group, resample, summaries, export
│   ├── maths.rs        # statistics, transforms, PCA, clusters
│   ├── outliers.rs     # the outlier methods
│   ├── drawing.rs      # calculating everything a plot needs
│   ├── plot.rs         # writing the plot files and talking to Python
│   ├── report.rs       # column statistics and the HTML report
│   └── session.rs      # saved sessions
├── docs/               # the image in this README
└── plotter/
    ├── plot.py         # draws the plot with matplotlib
    └── requirements.txt
```

## Troubleshooting

| Problem | Cause / fix |
|---|---|
| `plot script not found` | `TUI_EDA_PLOTTER` points to the wrong file. |
| `python failed: ... No module named 'matplotlib'` | The Python being used doesn't have the packages. Run `pip install -r plotter/requirements.txt` in the right venv, or set `TUI_EDA_PYTHON`. |
| Packages are installed, but Python still can't find them | The venv may have been made with an older Python that the OS no longer has (for example after a Fedora upgrade). Check with `python -c "import sys; print(sys.version)"`, then recreate the venv or reinstall that Python version. |
| Plot fails with no clear message | The full output is in `/tmp/tui_eda/plotter_PID.log`. |
| No window appears over SSH | Expected. The plot is saved as `/tmp/tui_eda/plot_PID_N.png` instead; the status bar shows the path. |
| `rustc ... is not supported` when building | Rust is too old for Polars. Run `rustup update`. |

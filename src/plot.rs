//! Handing plots over to Python.
//!
//! For each plot we write two files into a temp folder:
//!   plot_N.arrow  the columns to plot (Arrow IPC / Feather v2, keeps column types)
//!   plot_N.json   the "plot request": what to draw from that data
//! and then start `python plot.py plot_N.json` in the background.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use polars::prelude::*;
use serde_json::json;

#[derive(Clone, Copy, PartialEq)]
pub enum PlotKind {
    Line,
    Scatter,
    Bar,
    Hist,
}

impl PlotKind {
    pub fn name(self) -> &'static str {
        match self {
            PlotKind::Line => "line",
            PlotKind::Scatter => "scatter",
            PlotKind::Bar => "bar",
            PlotKind::Hist => "hist",
        }
    }

    /// The next kind, for cycling with one key.
    pub fn next(self) -> PlotKind {
        match self {
            PlotKind::Line => PlotKind::Scatter,
            PlotKind::Scatter => PlotKind::Bar,
            PlotKind::Bar => PlotKind::Hist,
            PlotKind::Hist => PlotKind::Line,
        }
    }
}

/// What the user asked to plot.
pub struct PlotRequest<'a> {
    pub kind: PlotKind,
    /// X column; `None` means "use the row number".
    pub x: Option<&'a str>,
    pub y: Vec<&'a str>,
    pub source_file: &'a Path,
}

/// A Python plot process we started and are still watching.
pub struct RunningPlot {
    pub child: Child,
    pub log_path: PathBuf,
}

/// Which Python and which script to run. Both can be changed with
/// environment variables, so the Rust code doesn't need to know where
/// your venv lives.
fn python_command() -> (String, PathBuf) {
    let python = std::env::var("TUI_EDA_PYTHON").unwrap_or_else(|_| "python3".to_string());
    let script = std::env::var("TUI_EDA_PLOTTER")
        .map(PathBuf::from)
        // Default: plotter/plot.py next to Cargo.toml (fine while developing).
        .unwrap_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join("plotter").join("plot.py"));
    (python, script)
}

/// Write the data + JSON request, then start Python. Returns the running process.
pub fn launch(df: &DataFrame, req: &PlotRequest, plot_number: usize) -> Result<RunningPlot, String> {
    let (python, script) = python_command();
    if !script.exists() {
        return Err(format!("plot script not found: {}", script.display()));
    }

    let dir = std::env::temp_dir().join("tui_eda");
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let data_path = dir.join(format!("plot_{plot_number}.arrow"));
    let spec_path = dir.join(format!("plot_{plot_number}.json"));
    let log_path = dir.join(format!("plot_{plot_number}.log"));

    // 1. Keep only the columns the plot needs (X first, then the Ys).
    let mut names: Vec<&str> = Vec::new();
    if let Some(x) = req.x {
        names.push(x);
    }
    for y in &req.y {
        if !names.contains(y) {
            names.push(y);
        }
    }
    let mut subset = df.select(names).map_err(|e| format!("select columns: {e}"))?;

    // 2. Write them as an Arrow IPC file.
    let mut file = File::create(&data_path).map_err(|e| format!("create data file: {e}"))?;
    IpcWriter::new(&mut file)
        .finish(&mut subset)
        .map_err(|e| format!("write data file: {e}"))?;

    // 3. Write the plot request.
    let title = req
        .source_file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let spec = json!({
        "version": 1,
        "data": data_path,
        "kind": req.kind.name(),
        "x": req.x,
        "y": req.y,
        "title": title,
        "source_file": req.source_file,
    });
    let spec_text = serde_json::to_string_pretty(&spec).map_err(|e| e.to_string())?;
    fs::write(&spec_path, spec_text).map_err(|e| format!("write plot request: {e}"))?;

    // 4. Start Python in the background. Its output must NOT go to our
    //    terminal (it would scribble over the TUI), so it goes to a log file.
    let log = File::create(&log_path).map_err(|e| format!("create log: {e}"))?;
    let log_err = log.try_clone().map_err(|e| e.to_string())?;
    let child = Command::new(&python)
        .arg(&script)
        .arg(&spec_path)
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(log_err)
        .spawn()
        .map_err(|e| format!("could not start '{python}': {e}"))?;

    Ok(RunningPlot { child, log_path })
}

//! Handing plots over to Python.
//!
//! For each plot we write two files into a temp folder:
//!   plot_PID_N.arrow  the columns to plot (Arrow IPC / Feather v2, keeps column types)
//!   plot_PID_N.json   the "plot request": what to draw from that data
//!
//! One Python process (`plot.py --serve`) is started for the first plot and
//! kept running, because importing matplotlib is the slow part. We send it the
//! path of each JSON file as a line on stdin; it answers with one line of JSON
//! per plot on stdout.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};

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

/// The folder for all our temp files.
fn temp_dir() -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join("tui_eda");
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    Ok(dir)
}

/// The running Python process.
struct Server {
    child: Child,
    stdin: ChildStdin,
    /// Lines Python prints, collected by a background thread so that
    /// reading them never blocks the TUI.
    replies: Receiver<String>,
    log_path: PathBuf,
}

impl Server {
    fn start() -> Result<Server, String> {
        let (python, script) = python_command();
        if !script.exists() {
            return Err(format!("plot script not found: {}", script.display()));
        }
        // Errors must NOT go to our terminal (they would scribble over the
        // TUI), so they go to a log file.
        let log_path = temp_dir()?.join(format!("plotter_{}.log", std::process::id()));
        let log = File::create(&log_path).map_err(|e| format!("create log: {e}"))?;
        let mut child = Command::new(&python)
            .arg(&script)
            .arg("--serve")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(log)
            .spawn()
            .map_err(|e| format!("could not start '{python}': {e}"))?;
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let (sender, replies) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Server { child, stdin, replies, log_path })
    }

    fn has_exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
}

/// Sends plots to Python and collects the answers.
///
/// When this is dropped (the TUI quits), Python's stdin closes. It then exits
/// by itself once the user has closed the last plot window.
#[derive(Default)]
pub struct Plotter {
    server: Option<Server>,
    plots_sent: usize,
    /// Plots Python hasn't answered yet.
    waiting: Vec<usize>,
}

impl Plotter {
    /// Write the data + JSON request and tell Python. Returns the plot number.
    pub fn send(&mut self, df: &DataFrame, req: &PlotRequest) -> Result<usize, String> {
        if self.server.as_mut().is_none_or(Server::has_exited) {
            self.waiting.clear();
            self.server = Some(Server::start()?);
        }
        let number = self.plots_sent + 1;
        let spec_path = write_request(df, req, number)?;
        let server = self.server.as_mut().expect("started above");
        if let Err(e) = writeln!(server.stdin, "{}", spec_path.display()) {
            return Err(format!("python stopped: {e} (log: {})", server.log_path.display()));
        }
        self.plots_sent = number;
        self.waiting.push(number);
        Ok(number)
    }

    /// Called regularly from the main loop. Returns a message for the
    /// status bar if something happened.
    pub fn poll(&mut self) -> Option<String> {
        let server = self.server.as_mut()?;
        let exited = server.has_exited();
        let mut message = None;
        while let Ok(line) = server.replies.try_recv() {
            let Ok(reply) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            let id = reply["id"].as_u64().unwrap_or(0) as usize;
            let detail = reply["detail"].as_str().unwrap_or("");
            self.waiting.retain(|&n| n != id);
            let status = reply["status"].as_str().unwrap_or("");
            message = Some(match status {
                "opened" => format!("plot {id} opened"),
                "saved" => format!("no plot window available, plot {id} saved to {detail}"),
                _ => format!("plot {id} failed: {detail}  (full log: {})", server.log_path.display()),
            });
            // Python has read the files; keep them only when something is wrong.
            if matches!(status, "opened" | "saved")
                && let Ok(dir) = temp_dir()
            {
                let base = dir.join(request_name(id));
                let _ = fs::remove_file(base.with_extension("arrow"));
                let _ = fs::remove_file(base.with_extension("json"));
            }
        }
        if exited {
            if !self.waiting.is_empty() {
                let log = fs::read_to_string(&server.log_path).unwrap_or_default();
                message = Some(format!(
                    "python failed: {}  (full log: {})",
                    log.lines().last().unwrap_or("no output"),
                    server.log_path.display()
                ));
                self.waiting.clear();
            }
            self.server = None; // the next plot starts a new one
        }
        message
    }
}

/// File name without extension. The process id keeps two running copies of
/// tui_eda from overwriting each other's files.
fn request_name(number: usize) -> String {
    format!("plot_{}_{number}", std::process::id())
}

/// Write the data and the JSON request; returns the path of the JSON file.
fn write_request(df: &DataFrame, req: &PlotRequest, number: usize) -> Result<PathBuf, String> {
    let base = temp_dir()?.join(request_name(number));
    let data_path = base.with_extension("arrow");
    let spec_path = base.with_extension("json");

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
        "id": number,
        "data": data_path,
        "kind": req.kind.name(),
        "x": req.x,
        "y": req.y,
        "title": title,
        "source_file": req.source_file,
    });
    let spec_text = serde_json::to_string_pretty(&spec).map_err(|e| e.to_string())?;
    fs::write(&spec_path, spec_text).map_err(|e| format!("write plot request: {e}"))?;
    Ok(spec_path)
}

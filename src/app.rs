//! App state, key handling and drawing.

use std::io::Write;
use std::path::{Path, PathBuf};

use polars::prelude::DataType;
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{Block, Clear, List, ListState, Paragraph, Row, Table, TableState},
};

use crate::browser::{Action, Browser};
use crate::data::{self, Loaded, Options};
use crate::drawing::{self, PlotKind};
use crate::ops::{self, Command, Uses, View};
use crate::plot::{PlotRequest, Plotter};
use crate::{report, session, table};

/// How wide each table column is, in terminal cells.
const COL_WIDTH: u16 = 16;
/// Used when there are date + time columns: fits "2024-02-12 01:00:03".
const DATETIME_COL_WIDTH: u16 = 19;
const STATS_WIDTH: u16 = 34;
/// Undo steps to keep. Copies share their columns, so they are small.
const MAX_UNDO: usize = 100;

const fn cmd(name: &'static str, args: &'static str, help: &'static str) -> Command {
    Command { name, args, help, uses: Uses::Table }
}

/// Commands that don't change the table; the others are in `ops.rs`.
const APP_COMMANDS: [Command; 14] = [
    cmd("undo", "", "take back the last change"),
    cmd("reset", "", "back to the data as it was loaded"),
    cmd("plot", "[type]", "draw a plot"),
    cmd("window", "<rows>", "rows for the rolling band plot"),
    cmd("stats", "", "show or hide statistics of the current column"),
    cmd("goto", "<row or column name>", "jump to a row or a column"),
    cmd("export", "<file.csv | file.parquet>", "write the table as it is now"),
    cmd("report", "[file.html]", "write a report page"),
    cmd("save", "[name.eda.json]", "save this session, to continue later"),
    cmd("open", "[file]", "open a file or a saved session"),
    cmd("sheet", "[name]", "open another sheet of this Excel file"),
    cmd("header", "<row>", "the column names are in this row of the file"),
    cmd("help", "", "all keys and commands"),
    cmd("quit", "", "quit"),
];

const KEYS: [(&str, &str); 19] = [
    ("↑ ↓ ← →  h j k l", "move"),
    ("PgUp PgDn  g G", "page up / down, first / last row"),
    (":", "type a command (Tab completes)"),
    ("/  n  N", "search, next, previous"),
    ("s", "statistics of the current column"),
    ("f", "filter by the current column"),
    ("<  >", "sort, smallest / largest first"),
    ("x", "use the column as X (again: off)"),
    ("y", "add the column to Y (again: remove)"),
    ("c", "clear X and Y"),
    ("t", "choose a plot type"),
    ("p", "plot"),
    ("]  [", "next / previous outlier"),
    ("u", "undo"),
    ("o", "open a file"),
    ("?", "this help"),
    ("Esc", "close what is open"),
    ("q", "quit"),
    ("", ""),
];

/// What the keys are for right now.
enum Mode {
    Table,
    Browser(Browser),
    Command(Prompt),
    Search(String),
    /// Choosing a plot type.
    Plots(ListState),
    /// The help page, scrolled down by this many lines.
    Help(u16),
}

/// The command line, with its list of suggestions.
#[derive(Default)]
struct Prompt {
    text: String,
    /// `None` until the user moves into the list.
    selected: Option<usize>,
}

impl Prompt {
    /// Commands that fit what was typed: those that start with it first,
    /// then those that mention it.
    fn matches(&self) -> Vec<&'static Command> {
        let all = || ops::COMMANDS.iter().chain(&APP_COMMANDS);
        let (word, more) = self.text.split_once(' ').map_or((self.text.as_str(), false), |(w, _)| (w, true));
        let word = word.trim_end_matches('!');
        if more {
            return all().filter(|c| c.name == word).collect();
        }
        let mut found: Vec<_> = all().filter(|c| c.name.starts_with(word)).collect();
        found.extend(all().filter(|c| !c.name.starts_with(word) && (c.name.contains(word) || c.help.contains(word))));
        found
    }
}

pub struct App {
    path: PathBuf,
    options: Options,
    /// The table as it was loaded, and as it is now.
    original: View,
    view: View,
    /// Earlier versions, with the row and column the cursor was on.
    undo: Vec<(View, usize, usize)>,
    /// Highlighted row and column (indexes into the whole table).
    selected_row: usize,
    selected_col: usize,
    /// First row / column currently visible on screen.
    row_offset: usize,
    col_offset: usize,
    /// How many rows / columns fit on screen; updated every time we draw.
    visible_rows: usize,
    visible_cols: usize,
    col_width: u16,
    plot_kind: PlotKind,
    /// Rows for the rolling band plot.
    window: usize,
    plotter: Plotter,
    mode: Mode,
    search: String,
    show_stats: bool,
    /// The statistics panel for a column, kept until the column or data changes.
    stats: Option<(String, Vec<Line<'static>>)>,
    /// One-line message shown above the key help.
    status: String,
    pub quit: bool,
}

impl App {
    /// An app without data yet; follow up with `show` or `open_browser`.
    pub fn new() -> Self {
        let empty = View::new(polars::prelude::DataFrame::empty());
        App {
            path: PathBuf::new(),
            options: Options::default(),
            original: empty.clone(),
            view: empty,
            undo: Vec::new(),
            selected_row: 0,
            selected_col: 0,
            row_offset: 0,
            col_offset: 0,
            visible_rows: 1,
            visible_cols: 1,
            col_width: COL_WIDTH,
            plot_kind: PlotKind::Line,
            window: 20,
            plotter: Plotter::default(),
            mode: Mode::Table,
            search: String::new(),
            show_stats: false,
            stats: None,
            status: String::new(),
            quit: false,
        }
    }

    // -------------------------------------------------------------- files

    /// Load a data file or a saved session.
    pub fn open(&mut self, path: &Path, options: Options) -> Result<(), String> {
        if session::is_session(path) {
            let s = session::open(path)?;
            self.show(s.file, s.options, s.original, s.note.unwrap_or("session restored".into()));
            // One undo goes back to the untouched data.
            if !s.view.steps.is_empty() {
                self.remember();
            }
            self.set_view(s.view);
            self.plot_kind = s.kind;
            self.window = s.window;
            return Ok(());
        }
        let Loaded { df, note } = data::load(path, &options)?;
        let note = note.unwrap_or("x / y: pick columns · t: plot types · : commands · ? help".into());
        self.show(path.to_path_buf(), options, View::new(df), note);
        Ok(())
    }

    fn show(&mut self, path: PathBuf, options: Options, view: View, note: String) {
        self.path = path;
        self.options = options;
        self.original = view.clone();
        self.undo.clear();
        self.selected_row = 0;
        self.selected_col = 0;
        self.row_offset = 0;
        self.col_offset = 0;
        self.set_view(view);
        self.mode = Mode::Table;
        self.status = note;
    }

    /// Switch to another version of the table; the cursor stays on its column.
    fn set_view(&mut self, view: View) {
        let name = (self.view.df.width() > 0).then(|| self.column_name(self.selected_col).to_string());
        self.view = view;
        let df = &self.view.df;
        self.selected_col = name.and_then(|n| df.get_column_index(&n)).unwrap_or(0);
        self.selected_row = self.selected_row.min(df.height().saturating_sub(1));
        let has_datetime = df.columns().iter().any(|c| matches!(c.dtype(), DataType::Datetime(..)));
        self.col_width = if has_datetime { DATETIME_COL_WIDTH } else { COL_WIDTH };
        self.stats = None;
    }

    pub fn open_browser(&mut self, dir: &Path) {
        match Browser::new(dir) {
            Ok(browser) => {
                self.mode = Mode::Browser(browser);
                self.status = String::from("choose a CSV, Excel or session file");
            }
            Err(e) => self.status = format!("cannot open folder: {e}"),
        }
    }

    fn on_browser_action(&mut self, action: Action) {
        match action {
            Action::None => {}
            Action::Error(e) => self.status = format!("cannot open folder: {e}"),
            Action::Open(path) => {
                if let Err(e) = self.open(&path, Options::default()) {
                    self.status = format!("could not load {}: {e}", path.display());
                }
            }
            Action::Close => {
                self.mode = Mode::Table;
                self.status.clear();
                // Nothing behind the browser to go back to.
                self.quit = self.view.df.width() == 0;
            }
        }
    }

    // --------------------------------------------------------------- keys

    pub fn on_key(&mut self, key: KeyEvent) {
        // Raw mode hands us Ctrl+C as a key; people expect it to quit.
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            if key.code == KeyCode::Char('c') {
                self.quit = true;
            }
            return;
        }
        match std::mem::replace(&mut self.mode, Mode::Table) {
            Mode::Browser(mut browser) => {
                let action = browser.on_key(key.code);
                self.mode = Mode::Browser(browser);
                self.on_browser_action(action);
            }
            Mode::Command(prompt) => self.on_command_key(prompt, key.code),
            Mode::Search(text) => self.on_search_key(text, key.code),
            Mode::Plots(list) => self.on_plots_key(list, key.code),
            Mode::Help(line) => match key.code {
                KeyCode::Down | KeyCode::Char('j') => self.mode = Mode::Help(line + 1),
                KeyCode::Up | KeyCode::Char('k') => self.mode = Mode::Help(line.saturating_sub(1)),
                KeyCode::PageDown | KeyCode::Char(' ') => self.mode = Mode::Help(line + 15),
                KeyCode::PageUp => self.mode = Mode::Help(line.saturating_sub(15)),
                _ => {} // anything else closes it
            },
            Mode::Table => self.on_table_key(key.code),
        }
    }

    fn on_table_key(&mut self, key: KeyCode) {
        // A file without columns: only these keys make sense.
        if self.view.df.width() == 0 && !matches!(key, KeyCode::Char('q' | 'o' | '?') | KeyCode::Esc) {
            return;
        }
        let last_row = self.view.df.height().saturating_sub(1);
        let last_col = self.view.df.width().saturating_sub(1);
        let page = self.visible_rows.max(1);

        match key {
            KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
            KeyCode::Char('o') => self.browse(),
            KeyCode::Char(':') => self.mode = Mode::Command(Prompt::default()),
            KeyCode::Char('?') => self.mode = Mode::Help(0),
            KeyCode::Char('u') => self.go_back(),
            // moving around
            KeyCode::Down | KeyCode::Char('j') => self.selected_row = (self.selected_row + 1).min(last_row),
            KeyCode::Up | KeyCode::Char('k') => self.selected_row = self.selected_row.saturating_sub(1),
            KeyCode::PageDown => self.selected_row = (self.selected_row + page).min(last_row),
            KeyCode::PageUp => self.selected_row = self.selected_row.saturating_sub(page),
            KeyCode::Home | KeyCode::Char('g') => self.selected_row = 0,
            KeyCode::End | KeyCode::Char('G') => self.selected_row = last_row,
            KeyCode::Right | KeyCode::Char('l') => self.selected_col = (self.selected_col + 1).min(last_col),
            KeyCode::Left | KeyCode::Char('h') => self.selected_col = self.selected_col.saturating_sub(1),
            KeyCode::Char('/') => self.mode = Mode::Search(String::new()),
            KeyCode::Char('n') => self.find(true),
            KeyCode::Char('N') => self.find(false),
            KeyCode::Char(']') => self.next_outlier(true),
            KeyCode::Char('[') => self.next_outlier(false),
            // looking at the data
            KeyCode::Char('s') => self.show_stats = !self.show_stats,
            KeyCode::Char('f') => {
                let text = format!("filter {} ", self.cursor_name());
                self.mode = Mode::Command(Prompt { text, selected: None });
            }
            KeyCode::Char('<') => self.run("sort"),
            KeyCode::Char('>') => self.run("sort desc"),
            // plotting
            KeyCode::Char('x') => self.toggle_x(),
            KeyCode::Char('y') => self.toggle_y(),
            KeyCode::Char('t') => {
                let now = PlotKind::ALL.iter().position(|k| *k == self.plot_kind);
                self.mode = Mode::Plots(ListState::default().with_selected(now));
            }
            KeyCode::Char('c') => {
                self.view.x = None;
                self.view.y.clear();
                self.status = String::from("plot selection cleared");
            }
            KeyCode::Char('p') => self.start_plot(),
            _ => {}
        }
    }

    fn on_plots_key(&mut self, mut list: ListState, key: KeyCode) {
        let last = PlotKind::ALL.len() - 1;
        let now = list.selected().unwrap_or(0);
        let next = match key {
            KeyCode::Esc | KeyCode::Char('q' | 't') => return,
            KeyCode::Enter | KeyCode::Char('p') => {
                self.plot_kind = PlotKind::ALL[now];
                return self.start_plot();
            }
            KeyCode::Down | KeyCode::Char('j') => if now == last { 0 } else { now + 1 },
            KeyCode::Up | KeyCode::Char('k') => if now == 0 { last } else { now - 1 },
            KeyCode::Home | KeyCode::Char('g') => 0,
            KeyCode::End | KeyCode::Char('G') => last,
            _ => now,
        };
        list.select(Some(next));
        // Remembered, so that Esc and then p draws the highlighted type.
        self.plot_kind = PlotKind::ALL[next];
        self.mode = Mode::Plots(list);
    }

    fn on_search_key(&mut self, mut text: String, key: KeyCode) {
        match key {
            KeyCode::Esc => return,
            KeyCode::Enter => {
                self.search = text;
                return self.find(true);
            }
            KeyCode::Backspace if text.pop().is_none() => return,
            KeyCode::Char(c) => text.push(c),
            _ => {}
        }
        self.mode = Mode::Search(text);
    }

    fn on_command_key(&mut self, mut prompt: Prompt, key: KeyCode) {
        let matches = prompt.matches();
        match key {
            KeyCode::Esc => return,
            KeyCode::Enter => {
                // Run what was typed, or the highlighted suggestion.
                let typed = prompt.text.split(' ').next().unwrap_or("").trim_end_matches('!');
                let exact = matches.iter().any(|c| c.name == typed);
                let picked = prompt.selected.or((!exact).then_some(0)).and_then(|i| matches.get(i));
                match picked {
                    Some(c) if c.args.starts_with('<') => {
                        // It needs more than a name, so let the user go on typing.
                        prompt = Prompt { text: format!("{} ", c.name), selected: None };
                    }
                    Some(c) => return self.run(c.name),
                    None => return self.run(&prompt.text),
                }
            }
            KeyCode::Backspace => {
                if prompt.text.pop().is_none() {
                    return;
                }
                prompt.selected = None;
            }
            KeyCode::Down if !matches.is_empty() => {
                prompt.selected = Some(prompt.selected.map_or(0, |i| (i + 1) % matches.len()));
            }
            KeyCode::Up if !matches.is_empty() => {
                prompt.selected = Some(prompt.selected.map_or(0, |i| (i + matches.len() - 1) % matches.len()));
            }
            KeyCode::Tab => {
                if prompt.text.contains(' ') {
                    self.complete_column(&mut prompt.text);
                } else if let Some(c) = matches.get(prompt.selected.unwrap_or(0)) {
                    prompt = Prompt { text: format!("{} ", c.name), selected: None };
                }
            }
            KeyCode::Char(c) => {
                prompt.text.push(c);
                prompt.selected = None;
            }
            _ => {}
        }
        self.mode = Mode::Command(prompt);
    }

    /// Finish the last word if a column name starts with it.
    fn complete_column(&self, text: &mut String) {
        let start = text.rfind(' ').map_or(0, |i| i + 1);
        let word = text[start..].to_lowercase();
        let names = self.view.df.get_column_names();
        if let Some(name) = names.iter().find(|n| !word.is_empty() && n.to_lowercase().starts_with(&word)) {
            text.truncate(start);
            text.push_str(name);
        }
    }

    // ----------------------------------------------------------- commands

    /// Run a command line and show the result in the status bar.
    fn run(&mut self, line: &str) {
        match self.try_run(line.trim()) {
            Ok(message) if message.is_empty() => {}
            Ok(message) => self.status = message,
            Err(e) => self.status = e,
        }
    }

    fn try_run(&mut self, line: &str) -> Result<String, String> {
        let (name, arg) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let arg = arg.trim();
        // "export! file" is allowed to replace the file.
        let replace = name.ends_with('!');
        let done = String::new();
        match name.trim_end_matches('!') {
            "" => Ok(done),
            "undo" => { self.go_back(); Ok(done) }
            "reset" => {
                if self.view.steps.is_empty() {
                    return Ok("nothing was changed".into());
                }
                self.remember();
                self.set_view(self.original.clone());
                Ok("back to the data as it was loaded · u undoes this".into())
            }
            "plot" => {
                if !arg.is_empty() {
                    self.plot_kind = PlotKind::from_name(arg).ok_or_else(|| format!("no plot type '{arg}'; t shows all of them"))?;
                }
                self.start_plot();
                Ok(done)
            }
            "window" => {
                self.window = arg.parse().ok().filter(|n| *n >= 2).ok_or("how many rows? e.g.  window 20")?;
                Ok(format!("the band plot now uses {} rows", self.window))
            }
            "stats" => { self.show_stats = !self.show_stats; Ok(done) }
            "goto" => self.go_to(arg),
            "export" | "report" | "save" => self.write(name.trim_end_matches('!'), arg, replace),
            "open" if arg.is_empty() => { self.browse(); Ok(done) }
            "open" => { self.open(&typed_path(arg), Options::default())?; Ok(done) }
            "sheet" => self.change_sheet(arg),
            "header" => {
                let row: usize = arg.parse().ok().filter(|n| *n >= 1).ok_or("which row has the column names? e.g.  header 3")?;
                let options = Options { skip: row - 1, ..self.options.clone() };
                self.open(&self.path.clone(), options)?;
                Ok(format!("column names from row {row}"))
            }
            "help" => { self.mode = Mode::Help(0); Ok(done) }
            "quit" => { self.quit = true; Ok(done) }
            _ => self.change_table(line),
        }
    }

    /// Run one of the commands from `ops.rs`.
    fn change_table(&mut self, line: &str) -> Result<String, String> {
        if self.view.df.width() == 0 {
            return Err("there is no data".into());
        }
        // Compare reads a file; keep the full path, for a saved session.
        let full;
        let line = match line.strip_prefix("compare ") {
            Some(file) => {
                let path = typed_path(file.trim());
                full = format!("compare {}", path.canonicalize().unwrap_or(path).display());
                &full
            }
            None => line,
        };
        let step = ops::parse(line, &self.view, &self.cursor_name())?;
        let columns_before = self.view.df.width();
        let (next, message) = self.view.after(&step)?;
        self.remember();
        let added = next.summary == self.view.summary && next.df.width() > columns_before;
        let new_table = next.summary != self.view.summary;
        self.set_view(next);
        if added {
            // Show what was just made.
            self.selected_col = columns_before;
        }
        if new_table {
            self.selected_row = 0;
            self.selected_col = 0;
        }
        Ok(message)
    }

    fn remember(&mut self) {
        if self.undo.len() == MAX_UNDO {
            self.undo.remove(0);
        }
        self.undo.push((self.view.clone(), self.selected_row, self.selected_col));
    }

    fn go_back(&mut self) {
        let Some((before, row, col)) = self.undo.pop() else {
            self.status = String::from("nothing to undo");
            return;
        };
        let undone = self.view.steps.last().filter(|_| self.view.steps.len() > before.steps.len());
        self.status = undone.map_or("undone".into(), |s| format!("undone: {} {}", s.name, s.args));
        self.set_view(before);
        (self.selected_row, self.selected_col) = (row, col);
    }

    fn go_to(&mut self, arg: &str) -> Result<String, String> {
        if let Some(col) = self.view.df.get_column_index(arg) {
            self.selected_col = col;
            return Ok(String::new());
        }
        let row: usize = arg.parse().map_err(|_| format!("'{arg}' is no row number or column name"))?;
        self.selected_row = row.clamp(1, self.view.df.height().max(1)) - 1;
        Ok(String::new())
    }

    fn change_sheet(&mut self, name: &str) -> Result<String, String> {
        if !data::is_excel(&self.path) {
            return Err("only Excel files have sheets".into());
        }
        if name.is_empty() {
            return Ok(format!("sheets: {} · open one with  :sheet name", data::sheets(&self.path)?.join(", ")));
        }
        self.open(&self.path.clone(), Options { sheet: Some(name.into()), skip: 0 })?;
        Ok(format!("sheet '{name}'"))
    }

    fn write(&mut self, what: &str, arg: &str, replace: bool) -> Result<String, String> {
        let stem = self.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or("data".into());
        let path = match (what, arg) {
            ("export", "") => return Err("which file? e.g.  export clean.csv".into()),
            ("report", "") => PathBuf::from(format!("{stem}_report.html")),
            ("save", "") => PathBuf::from(format!("{stem}{}", ".eda.json")),
            _ => typed_path(arg),
        };
        // The original data must survive, even with "!".
        if let (Ok(a), Ok(b)) = (path.canonicalize(), self.path.canonicalize())
            && a == b
        {
            return Err("that is the file you are looking at; choose another name".into());
        }
        match what {
            "export" => table::export(&self.view.df, &path, replace)?,
            "report" => {
                if path.extension().is_none_or(|e| e != "html") {
                    return Err("the file name must end in .html".into());
                }
                let title = self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let page = report::html(&self.view, &title)?;
                table::create(&path, replace)?.write_all(page.as_bytes()).map_err(|e| e.to_string())?;
            }
            _ => session::save(&path, &self.path, &self.options, &self.view, self.plot_kind, self.window)?,
        }
        Ok(format!("saved {}", path.canonicalize().unwrap_or(path).display()))
    }

    fn browse(&mut self) {
        // Start in the folder of the current file.
        let dir = match self.path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
            _ => PathBuf::from("."),
        };
        self.open_browser(&dir);
    }

    fn find(&mut self, forward: bool) {
        if self.search.is_empty() {
            self.status = String::from("nothing to search for; start with /");
            return;
        }
        match table::find_cell(&self.view.df, &self.search, (self.selected_row, self.selected_col), forward) {
            Some((row, col)) => {
                (self.selected_row, self.selected_col) = (row, col);
                self.status = format!("/{} · n next, N previous", self.search);
            }
            None => self.status = format!("'{}' not found", self.search),
        }
    }

    fn next_outlier(&mut self, forward: bool) {
        if self.view.marks.is_empty() {
            self.status = String::from("nothing is marked yet; try  :rollz  or  :iforest");
            return;
        }
        let rows: Vec<usize> = self.view.marked_rows().iter().enumerate().filter(|(_, m)| **m).map(|(i, _)| i).collect();
        let here = self.selected_row;
        let next = if forward {
            rows.iter().position(|r| *r > here).or((!rows.is_empty()).then_some(0))
        } else {
            rows.iter().rposition(|r| *r < here).or(rows.len().checked_sub(1))
        };
        match next {
            Some(i) => {
                self.selected_row = rows[i];
                self.status = format!("outlier {} of {}", i + 1, rows.len());
            }
            None => self.status = String::from("no outliers in these rows"),
        }
    }

    // ----------------------------------------------------------- plotting

    fn column_name(&self, index: usize) -> &str {
        self.view.df.get_column_names()[index].as_str()
    }

    /// Name of the column under the cursor.
    fn cursor_name(&self) -> String {
        self.column_name(self.selected_col).to_string()
    }

    fn toggle_x(&mut self) {
        let name = self.cursor_name();
        if self.view.x.as_ref() == Some(&name) {
            self.view.x = None;
            self.status = String::from("X: row number");
        } else {
            self.status = format!("X: {name}");
            self.view.x = Some(name);
        }
    }

    fn toggle_y(&mut self) {
        let name = self.cursor_name();
        if let Some(pos) = self.view.y.iter().position(|c| *c == name) {
            self.view.y.remove(pos);
            self.status = format!("removed Y: {name}");
        } else if !table::is_number(&self.view.df, &name) {
            self.status = format!("'{name}' is not numeric, so it can't be a Y column");
        } else {
            self.status = format!("added Y: {name}");
            self.view.y.push(name);
        }
    }

    fn start_plot(&mut self) {
        if self.view.df.width() == 0 {
            return;
        }
        let result = drawing::prepare(&self.view, self.plot_kind, &self.cursor_name(), self.window)
            .and_then(|drawing| self.plotter.send(PlotRequest { drawing, source_file: &self.path }));
        self.status = match result {
            Ok(number) => format!("plot {number}: drawing ({})...", self.plot_kind.name()),
            Err(e) => format!("no plot: {e}"),
        };
    }

    /// Called regularly from the main loop: show what Python reported.
    pub fn check_plots(&mut self) {
        if let Some(message) = self.plotter.poll() {
            self.status = message;
        }
    }

    // ------------------------------------------------------------ drawing

    /// Keep the highlighted row and column on screen by moving the visible window.
    fn scroll_to_selection(&mut self) {
        let fit = |offset: &mut usize, selected: usize, visible: usize, total: usize| {
            // After the table got smaller, don't leave empty space at the end.
            *offset = (*offset).min(total.saturating_sub(visible));
            if selected < *offset {
                *offset = selected;
            } else if selected >= *offset + visible {
                *offset = selected + 1 - visible;
            }
        };
        fit(&mut self.row_offset, self.selected_row, self.visible_rows, self.view.df.height());
        fit(&mut self.col_offset, self.selected_col, self.visible_cols, self.view.df.width());
    }

    /// Column title with its plot role, e.g. "[X] time" or "[Y] temp".
    fn header_cell(&self, col: usize) -> Span<'static> {
        let name = self.column_name(col);
        if self.view.x.as_deref() == Some(name) {
            Span::styled(format!("[X] {name}"), Style::new().fg(Color::Cyan))
        } else if self.view.y.iter().any(|y| y == name) {
            Span::styled(format!("[Y] {name}"), Style::new().fg(Color::Yellow))
        } else if self.view.color.as_deref() == Some(name) {
            Span::styled(format!("[C] {name}"), Style::new().fg(Color::Magenta))
        } else {
            Span::raw(name.to_string())
        }
    }

    pub fn draw(&mut self, frame: &mut Frame) {
        let [header_area, main_area, status_area, footer_area] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(frame.area());
        frame.render_widget(Line::from(format!(" {}", self.status)).italic(), status_area);

        if let Mode::Browser(browser) = &mut self.mode {
            frame.render_widget(Line::from(" tui_eda │ open file").bold(), header_area);
            browser.draw(frame, main_area);
            let keys = " ↑↓/jk move · Enter/l open · Backspace/h up a folder · g/G · Esc close";
            frame.render_widget(Line::from(keys).dim(), footer_area);
            return;
        }

        self.draw_header(frame, header_area);
        // On a narrow terminal the table is more useful than the panel.
        let table_area = if self.show_stats && main_area.width >= STATS_WIDTH + 30 {
            let [left, right] =
                Layout::horizontal([Constraint::Min(20), Constraint::Length(STATS_WIDTH)]).areas(main_area);
            self.draw_stats(frame, right);
            left
        } else {
            main_area
        };
        self.draw_table(frame, table_area);

        let footer = match &mut self.mode {
            Mode::Command(prompt) => {
                draw_suggestions(frame, main_area, prompt);
                let text = format!(":{}", prompt.text);
                frame.set_cursor_position((footer_area.x + Line::from(text.as_str()).width() as u16, footer_area.y));
                Line::from(text)
            }
            Mode::Search(text) => {
                let text = format!("/{text}");
                frame.set_cursor_position((footer_area.x + Line::from(text.as_str()).width() as u16, footer_area.y));
                Line::from(text)
            }
            Mode::Plots(list) => {
                draw_plot_types(frame, main_area, list);
                Line::from(" ↑↓ choose · Enter plot · Esc close").dim()
            }
            Mode::Help(scroll) => {
                draw_help(frame, main_area, scroll);
                Line::from(" ↑↓ PgUp PgDn scroll · any other key closes").dim()
            }
            _ => Line::from(" : commands · / search · s stats · f filter · x/y pick · t plot types · p plot · u undo · ? help · q quit").dim(),
        };
        frame.render_widget(footer, footer_area);
    }

    /// File, size, and what was done to it.
    fn draw_header(&self, frame: &mut Frame, area: Rect) {
        let name = self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let sheet = self.options.sheet.as_ref().map(|s| format!(" [{s}]")).unwrap_or_default();
        let (rows, all) = (self.view.df.height(), self.original.df.height());
        let size = match &self.view.summary {
            Some(what) => format!("{what} ({rows} rows)"),
            None if rows != all => format!("{rows} of {all} rows"),
            None => format!("{rows} rows"),
        };
        let mut text = format!(
            " tui_eda │ {name}{sheet} │ {size} × {} cols │ row {} │ plot: {}",
            self.view.df.width(),
            if rows == 0 { 0 } else { self.selected_row + 1 },
            self.plot_kind.name(),
        );
        if !self.view.steps.is_empty() {
            let steps: Vec<&str> = self.view.steps.iter().map(|s| s.name.as_str()).collect();
            text += &format!(" │ {}", steps.join(" > "));
        }
        frame.render_widget(Line::from(text).bold(), area);
    }

    /// The table: only build the rows and columns that are visible.
    fn draw_table(&mut self, frame: &mut Frame, area: Rect) {
        // Minus the border (2) and the column-name row (1).
        self.visible_rows = (area.height as usize).saturating_sub(3).max(1);
        self.visible_cols = (area.width.saturating_sub(2) / (self.col_width + 1)).max(1) as usize;
        self.scroll_to_selection();

        let df = &self.view.df;
        let first_col = self.col_offset;
        let last_col = (first_col + self.visible_cols).min(df.width());
        let first_row = self.row_offset;
        let last_row = (first_row + self.visible_rows).min(df.height());

        let names = Row::new((first_col..last_col).map(|c| self.header_cell(c))).style(Style::new().bold().underlined());

        // Outliers: the cell they are about, or the whole row, in red.
        let marked = |r: usize, c: Option<usize>| {
            self.view.marks.iter().any(|m| {
                let about = m.about.as_ref().and_then(|a| df.get_column_index(a));
                about == c && table::flags(&df.slice(r as i64, 1), &m.flag) == [true]
            })
        };
        let red = Style::new().fg(Color::Red).bold();
        let rows = (first_row..last_row).map(|r| {
            let cells = (first_col..last_col).map(|c| {
                let style = if marked(r, Some(c)) { red } else { Style::new() };
                Span::styled(data::cell_text(df, r, c), style)
            });
            Row::new(cells).style(if marked(r, None) { red } else { Style::new() })
        });

        let widths = vec![Constraint::Length(self.col_width); last_col - first_col];
        let table = Table::new(rows, widths)
            .header(names)
            .block(Block::bordered())
            .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
            .column_highlight_style(Style::new().bg(Color::DarkGray));

        // Highlight positions are relative to the first visible row / column.
        let mut state = TableState::default()
            .with_selected(Some(self.selected_row - first_row))
            .with_selected_column(Some(self.selected_col - first_col));
        frame.render_stateful_widget(table, area, &mut state);
    }

    fn draw_stats(&mut self, frame: &mut Frame, area: Rect) {
        if self.view.df.width() == 0 {
            return;
        }
        let name = self.cursor_name();
        if self.stats.as_ref().is_none_or(|(n, _)| *n != name) {
            self.stats = Some((name.clone(), self.stats_lines(&name)));
        }
        let lines = self.stats.as_ref().map(|s| s.1.clone()).unwrap_or_default();
        frame.render_widget(Paragraph::new(lines).block(Block::bordered().title(format!(" {name} "))), area);
    }

    fn stats_lines(&self, name: &str) -> Vec<Line<'static>> {
        let df = &self.view.df;
        let mut lines: Vec<Line> = match report::describe(df, name) {
            Ok(facts) => facts.into_iter().map(|(n, v)| Line::from(format!("{n:<12} {v}"))).collect(),
            Err(e) => return vec![Line::from(e)],
        };
        lines.push(Line::default());
        if let Ok(v) = table::numbers(df, name) {
            let bars = report::text_histogram(&v, STATS_WIDTH as usize - 2);
            lines.extend(bars.map(|b| Line::from(b).fg(Color::Cyan)));
        } else if !table::is_time(df, name) {
            lines.push(Line::from("most common").bold());
            for (value, n) in table::value_counts(df, name).unwrap_or_default().into_iter().take(12) {
                let short: String = value.chars().take(20).collect();
                lines.push(Line::from(format!("{n:>7}  {short}")));
            }
        }
        lines
    }
}

/// A path as typed, with "~/" for the home folder.
fn typed_path(text: &str) -> PathBuf {
    match (text.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(text),
    }
}

/// The lower part of the screen, cleared, for a list on top of the table.
fn overlay(frame: &mut Frame, area: Rect, lines: usize) -> Rect {
    let height = (lines as u16 + 2).min(area.height);
    let area = Rect { y: area.y + area.height - height, height, ..area };
    frame.render_widget(Clear, area);
    area
}

fn draw_suggestions(frame: &mut Frame, area: Rect, prompt: &Prompt) {
    let matches = prompt.matches();
    if matches.is_empty() {
        return;
    }
    let area = overlay(frame, area, matches.len().min(12));
    let items = matches.iter().map(|c| {
        Line::from(vec![
            Span::from(format!("{:<11}", c.name)).bold(),
            Span::from(format!("{}  ", c.args)).fg(Color::Yellow),
            Span::from(c.help).dim(),
        ])
    });
    let list = List::new(items)
        .block(Block::bordered().title(" commands · Tab completes · ↑↓ choose "))
        .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
    frame.render_stateful_widget(list, area, &mut ListState::default().with_selected(prompt.selected));
}

fn draw_plot_types(frame: &mut Frame, area: Rect, list: &mut ListState) {
    let area = overlay(frame, area, PlotKind::ALL.len());
    let items = PlotKind::ALL.map(|k| {
        let (name, shows, needs) = k.info();
        Line::from(vec![
            Span::from(format!("{name:<10}")).bold(),
            Span::from(format!("{shows:<42}")),
            Span::from(needs).fg(Color::Yellow),
        ])
    });
    let widget = List::new(items)
        .block(Block::bordered().title(" plot types "))
        .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
    frame.render_stateful_widget(widget, area, list);
}

fn draw_help(frame: &mut Frame, area: Rect, scroll: &mut u16) {
    let mut lines: Vec<Line> = vec![Line::from("Keys").bold()];
    lines.extend(KEYS.map(|(key, what)| Line::from(format!("  {key:<18} {what}"))));
    lines.push(Line::from("Commands (type : first)").bold());
    lines.push(Line::from("  They work on the column under the cursor; name another one at the end.").dim());
    for c in ops::COMMANDS.iter().chain(&APP_COMMANDS) {
        lines.push(Line::from(vec![
            Span::from(format!("  {:<11}", c.name)).bold(),
            Span::from(format!("{} ", c.args)).fg(Color::Yellow),
            Span::from(c.help),
        ]));
    }
    let area = overlay(frame, area, lines.len());
    *scroll = (*scroll).min((lines.len() as u16 + 2).saturating_sub(area.height));
    frame.render_widget(Paragraph::new(lines).scroll((*scroll, 0)).block(Block::bordered().title(" help ")), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    fn app() -> App {
        let mut app = App::new();
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/reflow_sample.csv");
        app.open(&file, Options::default()).unwrap();
        app
    }

    fn press(app: &mut App, keys: &str) {
        for c in keys.chars() {
            let code = match c {
                '\n' => KeyCode::Enter,
                '\t' => KeyCode::Tab,
                '\u{1b}' => KeyCode::Esc,
                c => KeyCode::Char(c),
            };
            app.on_key(code.into());
        }
    }

    fn screen(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        terminal.backend().to_string()
    }

    #[test]
    fn commands_change_the_table_and_undo_restores_it() {
        let mut app = app();
        press(&mut app, ":filter Board_C > 100\n");
        let filtered = app.view.df.height();
        assert!(filtered < 240 && filtered > 0, "{}", app.status);
        assert!(screen(&mut app, 120, 30).contains(&format!("{filtered} of 240 rows")));
        press(&mut app, "l:roll mean 5\n");
        assert_eq!(app.cursor_name(), "Zone01_C_mean5");
        press(&mut app, ":overview\n");
        assert_eq!(app.view.df.height(), 30);
        press(&mut app, "u");
        assert_eq!(app.cursor_name(), "Zone01_C_mean5");
        press(&mut app, "uu");
        assert_eq!((app.view.df.height(), app.view.df.width()), (240, 29));
        press(&mut app, "u");
        assert_eq!(app.status, "nothing to undo");
    }

    #[test]
    fn reset_can_be_undone() {
        let mut app = app();
        press(&mut app, ":head 10\n:reset\n");
        assert_eq!(app.view.df.height(), 240);
        press(&mut app, "u");
        assert_eq!((app.view.df.height(), app.view.steps.len()), (10, 1));
    }

    #[test]
    fn suggestions_can_be_picked() {
        let mut app = app();
        press(&mut app, "l:ifor");
        assert!(screen(&mut app, 120, 30).contains("isolation forest"));
        press(&mut app, "\n");
        assert_eq!(app.view.marks.len(), 1, "{}", app.status);
        // A command that needs an argument waits for it.
        press(&mut app, ":clus\n");
        assert!(matches!(&app.mode, Mode::Command(p) if p.text == "cluster "));
        press(&mut app, "3\n");
        assert!(app.status.contains("rows per cluster"), "{}", app.status);
        press(&mut app, ":sort boa\t");
        assert!(matches!(&app.mode, Mode::Command(p) if p.text == "sort Board_C"));
    }

    #[test]
    fn outliers_can_be_visited() {
        let mut app = app();
        press(&mut app, "]");
        assert!(app.status.contains("nothing is marked"));
        press(&mut app, ":zscore 1.5 Board_C\n]");
        let first = app.selected_row;
        assert!(app.view.marked_rows()[first]);
        press(&mut app, "][");
        assert_eq!(app.selected_row, first);
    }

    #[test]
    fn search_finds_and_reports() {
        let mut app = app();
        press(&mut app, "/01:00:33\n");
        assert_eq!((app.selected_row, app.selected_col), (2, 0));
        press(&mut app, "/no such thing\n");
        assert!(app.status.contains("not found"));
    }

    #[test]
    fn every_screen_fits_every_size() {
        for (width, height) in [(200, 60), (80, 24), (30, 10), (5, 5), (1, 1)] {
            for keys in ["", "s", ":", ":fil", "/", "t", "?", "o", ":corr\n", ":rollz\n"] {
                let mut app = app();
                press(&mut app, "l");
                press(&mut app, keys);
                screen(&mut app, width, height);
                press(&mut app, "jjG");
                screen(&mut app, width, height);
            }
        }
    }

    #[test]
    fn the_source_file_is_never_replaced() {
        let mut app = app();
        let file = app.path.clone();
        let before = std::fs::read(&file).unwrap();
        press(&mut app, &format!(":head 3\n:export! {}\n", file.display()));
        assert!(app.status.contains("the file you are looking at"), "{}", app.status);
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }

    #[test]
    fn typing_q_in_a_prompt_does_not_quit() {
        let mut app = app();
        press(&mut app, ":q\u{1b}/q\u{1b}");
        assert!(!app.quit);
        press(&mut app, ":quit\n");
        assert!(app.quit);
    }
}

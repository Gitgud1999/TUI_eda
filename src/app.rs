//! App state, key handling and drawing.

use std::path::PathBuf;

use polars::prelude::DataFrame;
use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent},
    layout::{Constraint, Layout},
    style::{Color, Modifier, Style, Stylize},
    text::Line,
    widgets::{Block, Row, Table, TableState},
};

use crate::data;
use crate::plot::{self, PlotKind, PlotRequest, RunningPlot};

/// How wide each table column is, in terminal cells.
const COL_WIDTH: u16 = 16;

pub struct App {
    pub path: PathBuf,
    pub df: DataFrame,
    /// Highlighted row and column (indexes into the whole DataFrame).
    selected_row: usize,
    selected_col: usize,
    /// First row / column currently visible on screen.
    row_offset: usize,
    col_offset: usize,
    /// How many rows / columns fit on screen; updated every time we draw.
    visible_rows: usize,
    visible_cols: usize,
    // --- plot choices ---
    x_col: Option<usize>,
    y_cols: Vec<usize>,
    plot_kind: PlotKind,
    /// Python plot windows that are still open.
    plots: Vec<RunningPlot>,
    plots_started: usize,
    /// One-line message shown above the key help.
    status: String,
    pub quit: bool,
}

impl App {
    pub fn new(path: PathBuf, df: DataFrame) -> Self {
        App {
            path,
            df,
            selected_row: 0,
            selected_col: 0,
            row_offset: 0,
            col_offset: 0,
            visible_rows: 1,
            visible_cols: 1,
            x_col: None,
            y_cols: Vec::new(),
            plot_kind: PlotKind::Line,
            plots: Vec::new(),
            plots_started: 0,
            status: String::from("x: set X column · y: add/remove Y column · t: plot type · p: plot"),
            quit: false,
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) {
        let last_row = self.df.height().saturating_sub(1);
        let last_col = self.df.width().saturating_sub(1);
        let page = self.visible_rows.max(1);

        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
            // moving around
            KeyCode::Down | KeyCode::Char('j') => self.selected_row = (self.selected_row + 1).min(last_row),
            KeyCode::Up | KeyCode::Char('k') => self.selected_row = self.selected_row.saturating_sub(1),
            KeyCode::PageDown => self.selected_row = (self.selected_row + page).min(last_row),
            KeyCode::PageUp => self.selected_row = self.selected_row.saturating_sub(page),
            KeyCode::Home | KeyCode::Char('g') => self.selected_row = 0,
            KeyCode::End | KeyCode::Char('G') => self.selected_row = last_row,
            KeyCode::Right | KeyCode::Char('l') => self.selected_col = (self.selected_col + 1).min(last_col),
            KeyCode::Left | KeyCode::Char('h') => self.selected_col = self.selected_col.saturating_sub(1),
            // plotting
            KeyCode::Char('x') => self.toggle_x(),
            KeyCode::Char('y') => self.toggle_y(),
            KeyCode::Char('t') => {
                self.plot_kind = self.plot_kind.next();
                self.status = format!("plot type: {}", self.plot_kind.name());
            }
            KeyCode::Char('c') => {
                self.x_col = None;
                self.y_cols.clear();
                self.status = String::from("plot selection cleared");
            }
            KeyCode::Char('p') => self.start_plot(),
            _ => {}
        }
    }

    fn column_name(&self, index: usize) -> &str {
        self.df.get_column_names()[index].as_str()
    }

    fn toggle_x(&mut self) {
        if self.x_col == Some(self.selected_col) {
            self.x_col = None;
            self.status = String::from("X: row number");
        } else {
            self.x_col = Some(self.selected_col);
            self.status = format!("X: {}", self.column_name(self.selected_col));
        }
    }

    fn toggle_y(&mut self) {
        let col = self.selected_col;
        if let Some(pos) = self.y_cols.iter().position(|&c| c == col) {
            self.y_cols.remove(pos);
            self.status = format!("removed Y: {}", self.column_name(col));
            return;
        }
        if !self.df.columns()[col].dtype().is_primitive_numeric() {
            self.status = format!("'{}' is not numeric, so it can't be a Y column", self.column_name(col));
            return;
        }
        self.y_cols.push(col);
        self.status = format!("added Y: {}", self.column_name(col));
    }

    fn start_plot(&mut self) {
        if self.y_cols.is_empty() {
            self.status = String::from("pick at least one Y column first (move to a column, press y)");
            return;
        }
        // Change `self` *before* building `request`: the request borrows
        // column names from `self`, and Rust won't let us modify `self`
        // while that borrow is alive.
        self.plots_started += 1;
        let number = self.plots_started;
        let request = PlotRequest {
            kind: self.plot_kind,
            x: self.x_col.map(|c| self.column_name(c)),
            y: self.y_cols.iter().map(|&c| self.column_name(c)).collect(),
            source_file: &self.path,
        };
        let result = plot::launch(&self.df, &request, number);
        // `request` is no longer used after this point, so the borrow ends
        // and we're allowed to modify `self` again.
        match result {
            Ok(running) => {
                self.status = format!("plot {number} opened ({})", self.plot_kind.name());
                self.plots.push(running);
            }
            Err(e) => self.status = format!("plot failed: {e}"),
        }
    }

    /// Called regularly from the main loop: notice Python processes that
    /// have finished, and report the ones that failed.
    pub fn check_plots(&mut self) {
        let mut i = 0;
        while i < self.plots.len() {
            match self.plots[i].child.try_wait() {
                Ok(None) => i += 1, // still running (window open)
                Ok(Some(exit)) => {
                    let finished = self.plots.remove(i);
                    if !exit.success() {
                        let last_line = std::fs::read_to_string(&finished.log_path)
                            .ok()
                            .and_then(|log| log.lines().last().map(str::to_string))
                            .unwrap_or_default();
                        self.status = format!(
                            "python failed: {last_line}  (full log: {})",
                            finished.log_path.display()
                        );
                    }
                }
                Err(_) => {
                    self.plots.remove(i);
                }
            }
        }
    }

    /// Keep the highlighted row and column on screen by moving the visible window.
    fn scroll_to_selection(&mut self) {
        if self.selected_row < self.row_offset {
            self.row_offset = self.selected_row;
        } else if self.selected_row >= self.row_offset + self.visible_rows {
            self.row_offset = self.selected_row + 1 - self.visible_rows;
        }
        if self.selected_col < self.col_offset {
            self.col_offset = self.selected_col;
        } else if self.selected_col >= self.col_offset + self.visible_cols {
            self.col_offset = self.selected_col + 1 - self.visible_cols;
        }
    }

    /// Column title with its plot role, e.g. "[X] time" or "[Y] temp".
    fn header_label(&self, col: usize) -> String {
        let name = self.column_name(col);
        if self.x_col == Some(col) {
            format!("[X] {name}")
        } else if self.y_cols.contains(&col) {
            format!("[Y] {name}")
        } else {
            name.to_string()
        }
    }

    pub fn draw(&mut self, frame: &mut Frame) {
        let [header_area, table_area, status_area, footer_area] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(frame.area());

        // --- header: file, size, plot settings ---
        let file_name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let header = Line::from(format!(
            " tui_eda │ {} │ {} rows × {} cols │ row {} │ plot: {}",
            file_name,
            self.df.height(),
            self.df.width(),
            self.selected_row + 1,
            self.plot_kind.name(),
        ))
        .bold();
        frame.render_widget(header, header_area);

        // --- table: only build the rows and columns that are visible ---
        // Table area minus the border (2) and the column-name row (1).
        self.visible_rows = (table_area.height as usize).saturating_sub(3).max(1);
        self.visible_cols = ((table_area.width.saturating_sub(2)) / (COL_WIDTH + 1)).max(1) as usize;
        self.scroll_to_selection();

        let first_col = self.col_offset;
        let last_col = (first_col + self.visible_cols).min(self.df.width());
        let first_row = self.row_offset;
        let last_row = (first_row + self.visible_rows).min(self.df.height());

        let names = Row::new((first_col..last_col).map(|c| {
            let style = if self.x_col == Some(c) {
                Style::new().fg(Color::Cyan)
            } else if self.y_cols.contains(&c) {
                Style::new().fg(Color::Yellow)
            } else {
                Style::new()
            };
            ratatui::text::Span::styled(self.header_label(c), style)
        }))
        .style(Style::new().bold().underlined());

        let rows = (first_row..last_row).map(|r| {
            Row::new((first_col..last_col).map(|c| data::cell_text(&self.df, r, c)))
        });

        let widths = vec![Constraint::Length(COL_WIDTH); last_col - first_col];
        let table = Table::new(rows, widths)
            .header(names)
            .block(Block::bordered())
            .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
            .column_highlight_style(Style::new().bg(Color::DarkGray));

        // Highlight positions are relative to the first visible row / column.
        let mut state = TableState::default()
            .with_selected(Some(self.selected_row - first_row))
            .with_selected_column(Some(self.selected_col - first_col));
        frame.render_stateful_widget(table, table_area, &mut state);

        // --- status + key help ---
        frame.render_widget(Line::from(format!(" {}", self.status)).italic(), status_area);
        let footer = Line::from(
            " ↑↓←→/hjkl move · PgUp/PgDn · g/G · x X-col · y Y-col · t type · p plot · c clear · q quit",
        )
        .dim();
        frame.render_widget(footer, footer_area);
    }
}

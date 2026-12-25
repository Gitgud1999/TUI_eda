//! A small file browser: folders plus the files we can open.

use std::path::{Path, PathBuf};

use ratatui::{
    Frame,
    crossterm::event::KeyCode,
    layout::Rect,
    style::{Modifier, Style},
    widgets::{Block, List, ListState},
};

use crate::data;

struct Entry {
    path: PathBuf,
    label: String,
    is_dir: bool,
}

pub struct Browser {
    dir: PathBuf,
    entries: Vec<Entry>,
    state: ListState,
}

/// What the app should do after a key press.
pub enum Action {
    None,
    Open(PathBuf),
    Close,
    Error(String),
}

impl Browser {
    pub fn new(dir: &Path) -> Result<Self, String> {
        let dir = dir.canonicalize().map_err(|e| format!("{}: {e}", dir.display()))?;
        let entries = read_dir(&dir)?;
        let mut state = ListState::default();
        state.select((!entries.is_empty()).then_some(0));
        Ok(Browser { dir, entries, state })
    }

    pub fn on_key(&mut self, key: KeyCode) -> Action {
        match key {
            KeyCode::Esc | KeyCode::Char('q' | 'o') => return Action::Close,
            KeyCode::Down | KeyCode::Char('j') => self.state.select_next(),
            KeyCode::Up | KeyCode::Char('k') => self.state.select_previous(),
            KeyCode::PageDown => self.state.scroll_down_by(10),
            KeyCode::PageUp => self.state.scroll_up_by(10),
            KeyCode::Home | KeyCode::Char('g') => self.state.select_first(),
            KeyCode::End | KeyCode::Char('G') => self.state.select_last(),
            KeyCode::Left | KeyCode::Backspace | KeyCode::Char('h') => {
                if let Some(parent) = self.dir.parent().map(Path::to_path_buf) {
                    return self.go_to(&parent);
                }
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                // The list only clamps its selection when drawn, so use `get`.
                if let Some(entry) = self.state.selected().and_then(|i| self.entries.get(i)) {
                    let path = entry.path.clone();
                    return if entry.is_dir { self.go_to(&path) } else { Action::Open(path) };
                }
            }
            _ => {}
        }
        Action::None
    }

    fn go_to(&mut self, dir: &Path) -> Action {
        match Browser::new(dir) {
            Ok(mut next) => {
                // When going up, stay on the folder we came from.
                if let Some(i) = next.entries.iter().position(|e| e.path == self.dir) {
                    next.state.select(Some(i));
                }
                *self = next;
                Action::None
            }
            Err(e) => Action::Error(e),
        }
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect) {
        let title = if self.entries.is_empty() {
            format!(" {} (no folders or CSV/Excel files) ", self.dir.display())
        } else {
            format!(" {} ", self.dir.display())
        };
        let list = List::new(self.entries.iter().map(|e| e.label.as_str()))
            .block(Block::bordered().title(title))
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
        frame.render_stateful_widget(list, area, &mut self.state);
    }
}

/// Folders first, then supported files, both by name. Hidden ones are skipped.
fn read_dir(dir: &Path) -> Result<Vec<Entry>, String> {
    let listing = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut entries: Vec<Entry> = listing
        .flatten()
        .filter_map(|item| {
            let path = item.path();
            let name = item.file_name().to_string_lossy().into_owned();
            let is_dir = path.is_dir(); // follows links
            if name.starts_with('.') || !(is_dir || data::is_supported(&path)) {
                return None;
            }
            let label = if is_dir { format!("{name}/") } else { name };
            Some(Entry { path, label, is_dir })
        })
        .collect();
    entries.sort_by_key(|e| (!e.is_dir, e.label.to_lowercase()));
    Ok(entries)
}

mod app;
mod browser;
mod data;
mod drawing;
mod maths;
mod ops;
mod outliers;
mod plot;
mod report;
mod session;
mod table;

use std::path::PathBuf;
use std::time::Duration;

use ratatui::crossterm::event::{self, Event, KeyEventKind};

use app::App;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Command line: `tui_eda [file or folder] [Excel sheet]`
    let mut args = std::env::args_os().skip(1);
    let path = args.next().map_or_else(|| PathBuf::from("."), PathBuf::from);
    let sheet = args.next().map(|s| s.to_string_lossy().into_owned());
    if path.as_os_str() == "-h" || path.as_os_str() == "--help" || args.next().is_some() {
        eprintln!("usage: tui_eda [file.csv | file.xlsx | session.eda.json | folder] [sheet name]");
        std::process::exit(2);
    }

    // 2. Load the data *before* taking over the terminal,
    //    so any error prints normally. A folder opens the file browser.
    let mut app = App::new();
    if path.is_dir() {
        app.open_browser(&path);
    } else {
        app.open(&path, data::Options { sheet, skip: 0 })
            .map_err(|e| format!("could not load {}: {e}", path.display()))?;
    }

    // 3. Take over the terminal, run the loop, and always give the terminal back.
    let mut terminal = ratatui::init();
    let result = run(&mut terminal, &mut app);
    ratatui::restore();
    result
}

/// The main loop: draw the screen, handle a key if there is one, repeat.
fn run(terminal: &mut ratatui::DefaultTerminal, app: &mut App) -> Result<(), Box<dyn std::error::Error>> {
    while !app.quit {
        app.check_plots();
        terminal.draw(|frame| app.draw(frame))?;
        // Wait at most 250 ms for a key, so we also wake up regularly
        // to notice when a plot window closes or Python fails.
        // Ignore key-release events (some terminals send both press and release).
        if event::poll(Duration::from_millis(250))?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            app.on_key(key);
        }
    }
    Ok(())
}

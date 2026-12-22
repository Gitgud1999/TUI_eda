mod app;
mod data;
mod plot;

use std::path::PathBuf;
use std::time::Duration;

use ratatui::crossterm::event::{self, Event, KeyEventKind};

use app::App;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 1. Read the file path from the command line: `tui_eda data.csv`
    let Some(path) = std::env::args().nth(1).map(PathBuf::from) else {
        eprintln!("usage: tui_eda <file.csv>");
        std::process::exit(2);
    };

    // 2. Load the data *before* taking over the terminal,
    //    so any error prints normally.
    let df = data::load_csv(&path).map_err(|e| format!("could not load {}: {e}", path.display()))?;
    let mut app = App::new(path, df);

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

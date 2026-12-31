//! Saved sessions: which file was open and every step that was done to it.
//! Opening one loads the file again and repeats the steps, so the data
//! itself is never stored in the session.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::data::{self, Loaded, Options};
use crate::drawing::PlotKind;
use crate::ops::{Step, View};
use crate::table;

const ENDING: &str = ".eda.json";

pub fn is_session(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n.to_string_lossy().ends_with(ENDING))
}

pub struct Session {
    pub file: PathBuf,
    pub options: Options,
    pub original: View,
    pub view: View,
    pub kind: PlotKind,
    pub window: usize,
    /// Something the user should know, such as a step that no longer works.
    pub note: Option<String>,
}

/// Write a session. Other files are never replaced, older sessions are.
pub fn save(path: &Path, file: &Path, options: &Options, view: &View, kind: PlotKind, window: usize) -> Result<(), String> {
    if !is_session(path) {
        return Err(format!("a session name must end in {ENDING}"));
    }
    let ours = std::fs::read_to_string(path).is_ok_and(|t| read(&t).is_ok());
    let file = file.canonicalize().unwrap_or(file.to_path_buf());
    let session = json!({
        "tui_eda_session": 1,
        "file": file,
        "sheet": options.sheet,
        "skip": options.skip,
        "steps": view.steps.iter().map(Step::to_json).collect::<Vec<_>>(),
        "x": view.x,
        "y": view.y,
        "plot": kind.name(),
        "window": window,
    });
    let text = serde_json::to_string_pretty(&session).map_err(|e| e.to_string())?;
    table::create(path, ours)?.write_all(text.as_bytes()).map_err(|e| e.to_string())
}

fn read(text: &str) -> Result<Value, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("not a session file: {e}"))?;
    if v["tui_eda_session"] == 1 { Ok(v) } else { Err("not a tui_eda session file".into()) }
}

pub fn open(path: &Path) -> Result<Session, String> {
    let v = read(&std::fs::read_to_string(path).map_err(|e| e.to_string())?)?;
    let file = PathBuf::from(v["file"].as_str().ok_or("the session names no file")?);
    let options = Options {
        sheet: v["sheet"].as_str().map(String::from),
        skip: v["skip"].as_u64().unwrap_or(0) as usize,
    };
    let Loaded { df, mut note } = data::load(&file, &options).map_err(|e| format!("{}: {e}", file.display()))?;
    let original = View::new(df);
    let mut view = original.clone();
    for (i, step) in v["steps"].as_array().into_iter().flatten().enumerate() {
        let step = Step::from_json(step).ok_or_else(|| format!("step {} is damaged", i + 1))?;
        match view.after(&step) {
            Ok((next, _)) => view = next,
            Err(e) => {
                note = Some(format!("stopped at step {} ({} {}): {e}", i + 1, step.name, step.args));
                break;
            }
        }
    }
    let there = |n: &str| view.df.get_column_index(n).is_some();
    view.x = v["x"].as_str().filter(|n| there(n)).map(String::from);
    let y = v["y"].as_array().into_iter().flatten().filter_map(|n| n.as_str());
    view.y = y.filter(|n| table::is_number(&view.df, n)).map(String::from).collect();
    Ok(Session {
        file,
        options,
        original,
        view,
        kind: v["plot"].as_str().and_then(PlotKind::from_name).unwrap_or(PlotKind::Line),
        window: v["window"].as_u64().unwrap_or(20).max(2) as usize,
        note,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops;

    #[test]
    fn a_session_comes_back_the_same() {
        let dir = std::env::temp_dir().join(format!("tui_eda_session_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/reflow_sample.csv");
        let mut view = View::new(data::load(&file, &Options::default()).unwrap().df);
        view.x = Some("Time".into());
        for line in ["rollz 20 3 Board_C", "resample 1m", "roll mean 5 Zone01_C", "iforest"] {
            view = view.after(&ops::parse(line, &view, "Zone01_C").unwrap()).unwrap().0;
        }
        view.y = vec!["Zone01_C".into()];
        let path = dir.join("s.eda.json");
        for _ in 0..2 {
            save(&path, &file, &Options::default(), &view, PlotKind::Box, 30).unwrap();
        }
        let back = open(&path).unwrap();
        assert_eq!(back.note, None);
        assert!(back.view.df.equals_missing(&view.df));
        assert_eq!((back.view.x, back.view.y, back.view.marks), (view.x.clone(), view.y.clone(), view.marks.clone()));
        assert_eq!((back.kind, back.window), (PlotKind::Box, 30));

        // Something else under that name is left alone.
        let other = dir.join("other.eda.json");
        std::fs::write(&other, "{}").unwrap();
        assert!(save(&other, &file, &Options::default(), &view, PlotKind::Box, 30).is_err());
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "{}");
        assert!(open(&other).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

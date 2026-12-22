//! Data loading. Everything to do with files and Polars lives here,
//! so the UI code never needs to know how a file was read.

use std::path::Path;

use polars::prelude::*;

/// Read a CSV file into a Polars DataFrame.
/// Polars detects the column types (numbers, text, ...) by itself.
pub fn load_csv(path: &Path) -> PolarsResult<DataFrame> {
    CsvReadOptions::default()
        .with_has_header(true)
        .try_into_reader_with_file_path(Some(path.to_path_buf()))?
        .finish()
}

/// Turn one cell into text for the table. Missing values are shown as `·`.
pub fn cell_text(df: &DataFrame, row: usize, col: usize) -> String {
    match df.columns()[col].get(row) {
        Ok(AnyValue::Null) => String::from("·"),
        Ok(value) => value.str_value().into_owned(),
        Err(_) => String::new(),
    }
}

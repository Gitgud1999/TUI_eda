//! Working with whole tables: getting numbers in and out of Polars columns,
//! filtering, grouping, summaries, and writing files.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::path::Path;

use polars::prelude::*;

use crate::data::cell_text;
use crate::maths;

pub const DAY_NS: i64 = 86_400_000_000_000;

fn text<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

// ------------------------------------------------------ columns <-> Rust

pub fn column<'a>(df: &'a DataFrame, name: &str) -> Result<&'a Column, String> {
    df.column(name).map_err(|_| format!("there is no column '{name}'"))
}

pub fn is_number(df: &DataFrame, name: &str) -> bool {
    df.column(name).is_ok_and(|c| c.dtype().is_primitive_numeric())
}

pub fn is_time(df: &DataFrame, name: &str) -> bool {
    df.column(name).is_ok_and(|c| matches!(c.dtype(), DataType::Time | DataType::Date | DataType::Datetime(..)))
}

pub fn number_columns(df: &DataFrame) -> Vec<String> {
    let numeric = |c: &&Column| c.dtype().is_primitive_numeric();
    df.columns().iter().filter(numeric).map(|c| c.name().to_string()).collect()
}

/// A numeric column as plain numbers; missing values become NaN.
pub fn numbers(df: &DataFrame, name: &str) -> Result<Vec<f64>, String> {
    let col = column(df, name)?;
    if !col.dtype().is_primitive_numeric() {
        return Err(format!("'{name}' is not a number column"));
    }
    let series = col.as_materialized_series().cast(&DataType::Float64).map_err(text)?;
    let values = series.f64().map_err(text)?;
    Ok(values.iter().map(|v| v.filter(|v| v.is_finite()).unwrap_or(f64::NAN)).collect())
}

/// A date/time column as nanoseconds. For a time without a date, day 1 is
/// 1970-01-01 and the `<name>_day` column, if there is one, gives later days.
pub fn nanoseconds(df: &DataFrame, name: &str) -> Result<Vec<Option<i64>>, String> {
    let series = column(df, name)?.as_materialized_series();
    if series.dtype() == &DataType::Time {
        let times = series.cast(&DataType::Int64).map_err(text)?;
        let days = match df.column(&format!("{name}_day")) {
            Ok(c) => Some(c.as_materialized_series().cast(&DataType::Int64).map_err(text)?),
            Err(_) => None,
        };
        let day = |i: usize| days.as_ref().and_then(|d| d.i64().ok()?.get(i)).unwrap_or(1);
        return Ok(times.i64().map_err(text)?.iter().enumerate().map(|(i, t)| Some(t? + (day(i) - 1) * DAY_NS)).collect());
    }
    if !is_time(df, name) {
        return Err(format!("'{name}' is not a date or time column"));
    }
    let exact = series.cast(&DataType::Datetime(TimeUnit::Nanoseconds, None)).map_err(text)?;
    let exact = exact.cast(&DataType::Int64).map_err(text)?;
    Ok(exact.i64().map_err(text)?.iter().collect())
}

/// Numbers for an X axis or a sum: numeric columns as they are, dates and
/// times in seconds.
pub fn axis(df: &DataFrame, name: &str) -> Result<Vec<f64>, String> {
    if is_time(df, name) {
        let ns = nanoseconds(df, name)?;
        return Ok(ns.into_iter().map(|t| t.map_or(f64::NAN, |t| t as f64 / 1e9)).collect());
    }
    numbers(df, name)
}

pub fn from_numbers(name: &str, values: Vec<f64>) -> Column {
    let values: Float64Chunked = values.into_iter().map(|v| v.is_finite().then_some(v)).collect();
    values.with_name(name.into()).into_series().into()
}

pub fn from_flags(name: &str, values: Vec<Option<bool>>) -> Column {
    let values: BooleanChunked = values.into_iter().collect();
    values.with_name(name.into()).into_series().into()
}

pub fn from_whole(name: &str, values: Vec<Option<i64>>) -> Column {
    let values: Int64Chunked = values.into_iter().collect();
    values.with_name(name.into()).into_series().into()
}

pub fn from_text(name: &str, values: Vec<String>) -> Column {
    let values: StringChunked = values.into_iter().map(Some).collect();
    values.with_name(name.into()).into_series().into()
}

/// Nanoseconds back into a column of the given date/time type.
fn from_nanoseconds(name: &str, values: Vec<Option<i64>>, dtype: &DataType) -> Result<Column, String> {
    let exact = from_whole(name, values);
    if dtype == &DataType::Time {
        return exact.cast(dtype).map_err(text);
    }
    exact.cast(&DataType::Datetime(TimeUnit::Nanoseconds, None)).and_then(|c| c.cast(dtype)).map_err(text)
}

pub fn build(columns: Vec<Column>) -> Result<DataFrame, String> {
    DataFrame::new(columns.first().map_or(0, Column::len), columns).map_err(text)
}

/// `name`, or `name_2`, `name_3` ... if it's taken.
pub fn free_name(df: &DataFrame, name: &str) -> String {
    let taken = |n: &str| df.get_column_index(n).is_some();
    if !taken(name) {
        return name.to_string();
    }
    (2..).map(|i| format!("{name}_{i}")).find(|n| !taken(n)).expect("there is always a free number")
}

/// Which rows have `true` in this column.
pub fn flags(df: &DataFrame, name: &str) -> Vec<bool> {
    let values = df.column(name).ok().and_then(|c| c.as_materialized_series().bool().ok().cloned());
    values.map(|v| v.iter().map(|b| b == Some(true)).collect()).unwrap_or_else(|| vec![false; df.height()])
}

pub fn keep_rows(df: &DataFrame, keep: Vec<bool>) -> Result<DataFrame, String> {
    let mask: BooleanChunked = keep.into_iter().map(Some).collect();
    df.filter(&mask).map_err(text)
}

pub fn pick_rows(df: &DataFrame, rows: &[usize]) -> Result<DataFrame, String> {
    let rows: IdxCa = rows.iter().map(|&r| Some(r as IdxSize)).collect();
    df.take(&rows).map_err(text)
}

pub fn sort(df: &DataFrame, name: &str, descending: bool) -> Result<DataFrame, String> {
    column(df, name)?;
    let options = SortMultipleOptions::default()
        .with_order_descending(descending)
        .with_nulls_last(true)
        .with_maintain_order(true);
    // A time that runs past midnight has to be sorted by day first.
    let day = format!("{name}_day");
    if df.column(name).is_ok_and(|c| c.dtype() == &DataType::Time) && df.column(&day).is_ok() {
        return df.sort([day.as_str(), name], options).map_err(text);
    }
    df.sort([name], options).map_err(text)
}

// --------------------------------------------------------------- filter

/// Longest first, so that ">=" isn't read as ">".
const OPERATORS: [&str; 10] = [">=", "<=", "!=", "==", ">", "<", "=", "contains ", "is empty", "is filled"];

/// Which rows match, for example `temp > 100 and zone = A`. A condition
/// that starts with an operator is about the column `current`.
pub fn matching(df: &DataFrame, condition: &str, current: &str) -> Result<Vec<bool>, String> {
    let mut keep = vec![true; df.height()];
    for part in split_and(condition) {
        let (name, operator, value) = split_condition(df, part.trim(), current)?;
        for (k, m) in keep.iter_mut().zip(match_one(df, &name, operator, value)?) {
            *k &= m;
        }
    }
    Ok(keep)
}

fn split_and(condition: &str) -> Vec<&str> {
    let lower = condition.to_ascii_lowercase(); // same length in bytes
    let mut parts = Vec::new();
    let mut start = 0;
    while let Some(i) = lower[start..].find(" and ") {
        parts.push(&condition[start..start + i]);
        start += i + 5;
    }
    parts.push(&condition[start..]);
    parts
}

fn split_condition<'a>(df: &DataFrame, part: &'a str, current: &str) -> Result<(String, &'static str, &'a str), String> {
    let operator = |rest: &'a str| {
        let rest = rest.trim_start();
        OPERATORS
            .into_iter()
            .find(|o| rest.get(..o.len()).is_some_and(|r| r.eq_ignore_ascii_case(o)))
            .map(|o| (o.trim(), rest[o.len()..].trim()))
    };
    if let Some((o, value)) = operator(part) {
        return Ok((current.to_string(), o, value));
    }
    // Column names can hold spaces, so try them all and take the longest.
    let mut names: Vec<&str> = df.get_column_names().into_iter().map(|n| n.as_str()).collect();
    names.sort_by_key(|n| std::cmp::Reverse(n.len()));
    names
        .into_iter()
        .filter_map(|n| operator(part.strip_prefix(n)?).map(|(o, value)| (n.to_string(), o, value)))
        .next()
        .ok_or_else(|| format!("can't read '{part}'; try:  filter column > 5   or   filter column contains abc"))
}

fn match_one(df: &DataFrame, name: &str, operator: &str, value: &str) -> Result<Vec<bool>, String> {
    let col = column(df, name)?;
    let missing = col.is_null();
    let index = df.get_column_index(name).expect("the column exists");
    match operator {
        "is empty" => return Ok(missing.iter().map(|m| m == Some(true)).collect()),
        "is filled" => return Ok(missing.iter().map(|m| m == Some(false)).collect()),
        _ if value.is_empty() => return Err(format!("what should '{name}' be compared with?")),
        "contains" => {
            let wanted = value.to_lowercase();
            let hit = |r| !matches!(col.get(r), Ok(AnyValue::Null)) && cell_text(df, r, index).to_lowercase().contains(&wanted);
            return Ok((0..df.height()).map(hit).collect());
        }
        _ => {}
    }
    use std::cmp::Ordering::{Equal, Greater, Less};
    let fits = |order: Option<std::cmp::Ordering>| match operator {
        ">" => order == Some(Greater),
        "<" => order == Some(Less),
        ">=" => matches!(order, Some(Greater | Equal)),
        "<=" => matches!(order, Some(Less | Equal)),
        "!=" => matches!(order, Some(Less | Greater)),
        _ => order == Some(Equal),
    };
    if is_number(df, name) {
        let wanted: f64 = value.parse().map_err(|_| format!("'{value}' is not a number"))?;
        return Ok(numbers(df, name)?.iter().map(|v| fits(v.partial_cmp(&wanted))).collect());
    }
    // Dates and times are written largest unit first, so they sort as text.
    let compare = |r: usize| match col.get(r) {
        Ok(AnyValue::Null) | Err(_) => false,
        Ok(v) => fits(Some(v.str_value().as_ref().cmp(value))),
    };
    Ok((0..df.height()).map(compare).collect())
}

/// The next cell that contains the text, going right and then down, and
/// starting over at the top.
pub fn find_cell(df: &DataFrame, wanted: &str, from: (usize, usize), forward: bool) -> Option<(usize, usize)> {
    let wanted = wanted.to_lowercase();
    let (width, total) = (df.width(), df.width() * df.height());
    let start = from.0 * width + from.1;
    (1..=total)
        .map(|i| if forward { (start + i) % total } else { (start + total - i) % total })
        .map(|cell| (cell / width, cell % width))
        .find(|&(r, c)| cell_text(df, r, c).to_lowercase().contains(&wanted))
}

// ------------------------------------------------------------ summaries

/// One row per column: type, missing values, range, and what stands out.
pub fn overview(df: &DataFrame) -> Result<DataFrame, String> {
    let height = df.height().max(1) as f64;
    let (mut names, mut types, mut notes) = (Vec::new(), Vec::new(), Vec::new());
    let (mut missing, mut unique) = (Vec::new(), Vec::new());
    let mut stats: [Vec<f64>; 5] = Default::default();
    for col in df.columns() {
        let gone = col.null_count();
        let kinds = col.n_unique().map_err(text)? - usize::from(gone > 0);
        names.push(col.name().to_string());
        types.push(type_name(col.dtype()));
        missing.push(Some(gone as i64));
        unique.push(Some(kinds as i64));
        let v = numbers(df, col.name()).unwrap_or_default();
        let (lo, hi) = maths::range(&v);
        let row = [gone as f64 / height * 100.0, lo, maths::mean(&v), hi, maths::std(&v)];
        stats.iter_mut().zip(row).for_each(|(s, v)| s.push(v));
        notes.push(
            if gone == df.height() {
                "empty"
            } else if kinds == 1 {
                "constant"
            } else if gone as f64 / height > 0.5 {
                "mostly missing"
            } else if kinds == df.height() && !col.dtype().is_float() {
                "all different"
            } else {
                ""
            }
            .to_string(),
        );
    }
    let [percent, lo, mean, hi, std] = stats;
    build(vec![
        from_text("column", names),
        from_text("type", types),
        from_whole("missing", missing),
        from_numbers("missing_%", percent),
        from_whole("unique", unique),
        from_numbers("min", lo),
        from_numbers("mean", mean),
        from_numbers("max", hi),
        from_numbers("std", std),
        from_text("note", notes),
    ])
}

pub fn type_name(dtype: &DataType) -> String {
    match dtype {
        DataType::String => "text".into(),
        DataType::Boolean => "true/false".into(),
        DataType::Time => "time".into(),
        DataType::Date => "date".into(),
        DataType::Datetime(..) => "date+time".into(),
        t if t.is_integer() => "whole number".into(),
        t if t.is_float() => "number".into(),
        t => t.to_string(),
    }
}

/// True for every row that is an exact copy of an earlier one.
pub fn repeated(df: &DataFrame) -> Vec<bool> {
    let mut seen = HashSet::new();
    (0..df.height())
        .map(|r| {
            // `{:?}` puts text in quotes, so a missing cell and the text
            // "null", or "a,b" and "a" + "b", stay different.
            let row: Vec<String> = df.columns().iter().map(|c| format!("{:?}", c.get(r))).collect();
            !seen.insert(row.join("\u{1f}"))
        })
        .collect()
}

/// How often each value occurs, most common first. Missing is left out.
pub fn value_counts(df: &DataFrame, name: &str) -> Result<Vec<(String, usize)>, String> {
    let col = column(df, name)?;
    let index = df.get_column_index(name).expect("the column exists");
    let mut counts: HashMap<String, usize> = HashMap::new();
    for r in 0..df.height() {
        if !matches!(col.get(r), Ok(AnyValue::Null)) {
            *counts.entry(cell_text(df, r, index)).or_default() += 1;
        }
    }
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(counts)
}

/// Correlation of every column with every other one.
pub fn correlation(df: &DataFrame, names: &[String]) -> Result<Vec<Vec<f64>>, String> {
    let columns: Vec<Vec<f64>> = names.iter().map(|n| numbers(df, n)).collect::<Result<_, _>>()?;
    Ok(columns.iter().map(|a| columns.iter().map(|b| maths::pearson(a, b)).collect()).collect())
}

pub fn correlation_table(df: &DataFrame, names: &[String]) -> Result<DataFrame, String> {
    let mut columns = vec![from_text("column", names.to_vec())];
    for (name, values) in names.iter().zip(correlation(df, names)?) {
        // A column called "column" would clash with the first one.
        let name = if name == "column" { "column_" } else { name };
        columns.push(from_numbers(name, values));
    }
    build(columns)
}

// ------------------------------------------------------------- grouping

pub const SUMMARIES: [&str; 7] = ["mean", "sum", "min", "max", "median", "std", "count"];

pub fn summarise(values: &[f64], how: &str) -> f64 {
    let v = maths::valid(values);
    match how {
        "count" => v.len() as f64,
        _ if v.is_empty() => f64::NAN,
        "sum" => v.iter().sum(),
        "min" => maths::range(&v).0,
        "max" => maths::range(&v).1,
        "median" => maths::median(&v),
        "std" => maths::std(&v),
        _ => maths::mean(&v),
    }
}

/// One row per different value of `key`, with a summary of every number column.
pub fn group(df: &DataFrame, key: &str, how: &str) -> Result<DataFrame, String> {
    let index = df.get_column_index(key).ok_or_else(|| format!("there is no column '{key}'"))?;
    let mut order: HashMap<String, usize> = HashMap::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for r in 0..df.height() {
        let g = *order.entry(cell_text(df, r, index)).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[g].push(r);
    }
    let first: Vec<usize> = groups.iter().map(|g| g[0]).collect();
    // Taking the key from the data keeps its type.
    let keys = pick_rows(&df.select([key]).map_err(text)?, &first)?;
    let columns = summary_columns(df, &groups, how, &[key.to_string()])?;
    sort(&keys.hstack(&columns).map_err(text)?, key, false)
}

fn summary_columns(df: &DataFrame, groups: &[Vec<usize>], how: &str, skip: &[String]) -> Result<Vec<Column>, String> {
    let names: Vec<String> = number_columns(df).into_iter().filter(|n| !skip.contains(n)).collect();
    let rows = if names.iter().chain(skip).any(|n| n == "rows") { "rows_" } else { "rows" };
    let mut out = vec![from_whole(rows, groups.iter().map(|g| Some(g.len() as i64)).collect())];
    for name in names {
        let v = numbers(df, &name)?;
        let one = |g: &Vec<usize>| summarise(&g.iter().map(|&r| v[r]).collect::<Vec<_>>(), how);
        out.push(from_numbers(&name, groups.iter().map(one).collect()));
    }
    Ok(out)
}

/// "30s", "5m", "1h", "1d" or "500ms" in nanoseconds.
pub fn duration(value: &str) -> Option<i64> {
    let split = value.find(|c: char| c.is_ascii_alphabetic())?;
    let number: f64 = value[..split].trim().parse().ok()?;
    let unit = match &value[split..] {
        "ms" => 1e6,
        "s" => 1e9,
        "m" | "min" => 6e10,
        "h" => 3.6e12,
        "d" => DAY_NS as f64,
        _ => return None,
    };
    let ns = (number * unit).round() as i64;
    (ns > 0).then_some(ns)
}

/// One row per step of time, with a summary of every number column.
pub fn resample(df: &DataFrame, time: &str, step: i64, how: &str) -> Result<DataFrame, String> {
    let dtype = column(df, time)?.dtype().clone();
    if dtype == DataType::Date && step < DAY_NS {
        return Err("dates without a time need steps of at least 1d".into());
    }
    let mut groups: std::collections::BTreeMap<i64, Vec<usize>> = Default::default();
    for (r, t) in nanoseconds(df, time)?.into_iter().enumerate() {
        if let Some(t) = t {
            groups.entry(t.div_euclid(step) * step).or_default().push(r);
        }
    }
    let starts: Vec<i64> = groups.keys().copied().collect();
    let groups: Vec<Vec<usize>> = groups.into_values().collect();
    let day = format!("{time}_day");
    let mut columns = Vec::new();
    if dtype == DataType::Time {
        columns.push(from_nanoseconds(time, starts.iter().map(|t| Some(t.rem_euclid(DAY_NS))).collect(), &dtype)?);
        if starts.last().is_some_and(|t| *t >= DAY_NS) {
            columns.push(from_whole(&day, starts.iter().map(|t| Some(t.div_euclid(DAY_NS) + 1)).collect()));
        }
    } else {
        columns.push(from_nanoseconds(time, starts.into_iter().map(Some).collect(), &dtype)?);
    }
    columns.extend(summary_columns(df, &groups, how, &[time.to_string(), day])?);
    build(columns)
}

// ------------------------------------------------------- comparing files

/// Two tables side by side, one row per column name.
pub fn compare(a: &DataFrame, b: &DataFrame) -> Result<DataFrame, String> {
    let mut names: Vec<String> = a.get_column_names().iter().map(|n| n.to_string()).collect();
    names.extend(b.get_column_names().iter().map(|n| n.to_string()).filter(|n| a.get_column_index(n).is_none()));
    let kind = |df: &DataFrame, n: &str| df.column(n).map_or("(none)".into(), |c| type_name(c.dtype()));
    let gone = |df: &DataFrame, n: &str| df.column(n).ok().map(|c| c.null_count() as i64);
    let stat = |df: &DataFrame, f: fn(&[f64]) -> f64| -> Vec<f64> {
        names.iter().map(|n| numbers(df, n).map_or(f64::NAN, |v| f(&v))).collect()
    };
    let (mean_a, mean_b) = (stat(a, maths::mean), stat(b, maths::mean));
    let change = mean_a.iter().zip(&mean_b).map(|(x, y)| y - x).collect();
    build(vec![
        from_text("column", names.clone()),
        from_text("type_1", names.iter().map(|n| kind(a, n)).collect()),
        from_text("type_2", names.iter().map(|n| kind(b, n)).collect()),
        from_whole("missing_1", names.iter().map(|n| gone(a, n)).collect()),
        from_whole("missing_2", names.iter().map(|n| gone(b, n)).collect()),
        from_numbers("mean_1", mean_a),
        from_numbers("mean_2", mean_b),
        from_numbers("mean_change", change),
        from_numbers("std_1", stat(a, maths::std)),
        from_numbers("std_2", stat(b, maths::std)),
    ])
}

// ---------------------------------------------------------------- files

/// Create a file to write to. An existing one is only replaced on request.
pub fn create(path: &Path, replace: bool) -> Result<File, String> {
    let file = if replace { File::create(path) } else { File::create_new(path) };
    file.map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => {
            format!("{} already exists; add ! after the command to replace it", path.display())
        }
        _ => format!("cannot write {}: {e}", path.display()),
    })
}

/// Write a CSV or Parquet file, depending on the ending.
pub fn export(df: &DataFrame, path: &Path, replace: bool) -> Result<(), String> {
    let mut df = df.clone();
    let ending = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    match ending.as_str() {
        "csv" => CsvWriter::new(&mut create(path, replace)?).finish(&mut df).map_err(text),
        "parquet" => ParquetWriter::new(create(path, replace)?).finish(&mut df).map(|_| ()).map_err(text),
        _ => Err("the file name must end in .csv or .parquet".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> DataFrame {
        build(vec![
            from_text("zone name", ["a", "b", "a", "b"].map(String::from).to_vec()),
            from_numbers("temp", vec![1.0, 2.0, f64::NAN, 40.0]),
            from_numbers("temp max", vec![5.0, 6.0, 7.0, 8.0]),
        ])
        .unwrap()
    }

    #[test]
    fn filters() {
        let df = sample();
        let m = |c: &str| matching(&df, c, "temp");
        assert_eq!(m("temp > 1").unwrap(), [false, true, false, true]);
        assert_eq!(m(">= 2").unwrap(), [false, true, false, true]);
        assert_eq!(m("temp max<=6").unwrap(), [true, true, false, false]);
        assert_eq!(m("temp != 2").unwrap(), [true, false, false, true]);
        assert_eq!(m("temp is empty").unwrap(), [false, false, true, false]);
        assert_eq!(m("zone name = a AND temp is filled").unwrap(), [true, false, false, false]);
        assert_eq!(m("zone name contains B").unwrap(), [false, true, false, true]);
        assert!(m("nope > 1").is_err() && m("temp > hot").is_err() && m("temp >").is_err());
    }

    #[test]
    fn groups_and_counts() {
        let g = group(&sample(), "zone name", "mean").unwrap();
        assert_eq!(numbers(&g, "temp").unwrap(), [1.0, 21.0]);
        assert_eq!(numbers(&g, "rows").unwrap(), [2.0, 2.0]);
        assert_eq!(value_counts(&sample(), "zone name").unwrap(), [("a".to_string(), 2), ("b".to_string(), 2)]);
    }

    #[test]
    fn repeated_rows() {
        let one = sample();
        let two = one.vstack(&one).unwrap();
        assert_eq!(repeated(&two), [false, false, false, false, true, true, true, true]);
    }

    #[test]
    fn resampling_crosses_midnight() {
        let minute = 60_000_000_000;
        let clock = [23 * 60 + 58, 23 * 60 + 59, 0, 1].map(|m| Some(m * minute)).to_vec();
        let df = build(vec![
            from_nanoseconds("t", clock, &DataType::Time).unwrap(),
            from_whole("t_day", vec![Some(1), Some(1), Some(2), Some(2)]),
            from_numbers("v", vec![1.0, 3.0, 5.0, 7.0]),
        ])
        .unwrap();
        let r = resample(&df, "t", duration("2m").unwrap(), "mean").unwrap();
        assert_eq!(numbers(&r, "v").unwrap(), [2.0, 6.0]);
        assert_eq!(numbers(&r, "t_day").unwrap(), [1.0, 2.0]);
        assert_eq!(cell_text(&r, 0, 0), "23:58:00");
        let sorted = sort(&df, "t", true).unwrap();
        assert_eq!(numbers(&sorted, "v").unwrap(), [7.0, 5.0, 3.0, 1.0]);
    }

    #[test]
    fn durations() {
        assert_eq!(duration("30s"), Some(30_000_000_000));
        assert_eq!(duration("1.5h"), Some(5_400_000_000_000));
        assert_eq!((duration("5"), duration("0s"), duration("5x")), (None, None, None));
    }

    #[test]
    fn overview_points_out_constant_columns() {
        let df = build(vec![from_numbers("c", vec![100.0; 3]), from_numbers("d", vec![1.0, f64::NAN, 2.0])]).unwrap();
        let o = overview(&df).unwrap();
        assert_eq!(cell_text(&o, 0, 9), "constant");
        assert_eq!(numbers(&o, "missing").unwrap(), [0.0, 1.0]);
        assert_eq!(numbers(&o, "unique").unwrap(), [1.0, 2.0]);
    }

    #[test]
    fn search_wraps_around() {
        let df = sample();
        assert_eq!(find_cell(&df, "b", (0, 0), true), Some((1, 0)));
        assert_eq!(find_cell(&df, "b", (3, 0), true), Some((1, 0)));
        assert_eq!(find_cell(&df, "b", (1, 0), false), Some((3, 0)));
        assert_eq!(find_cell(&df, "zzz", (0, 0), true), None);
    }

    #[test]
    fn export_never_replaces_by_accident() {
        let dir = std::env::temp_dir().join(format!("tui_eda_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["t.csv", "t.parquet"] {
            let path = dir.join(name);
            export(&sample(), &path, false).unwrap();
            assert!(std::fs::metadata(&path).unwrap().len() > 0);
            assert!(export(&sample(), &path, false).unwrap_err().contains("already exists"));
            export(&sample(), &path, true).unwrap();
        }
        assert!(export(&sample(), &dir.join("t.txt"), false).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

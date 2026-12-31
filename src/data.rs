//! Data loading. Everything to do with files and Polars lives here,
//! so the UI code never needs to know how a file was read.

use std::path::Path;

use calamine::{Data, Reader, open_workbook_auto};
use polars::prelude::*;

/// File types the browser offers. (Other names are still tried as CSV
/// when given on the command line.)
const EXCEL: [&str; 3] = ["xlsx", "xlsm", "xls"];

/// A loaded table, plus an optional remark to show the user.
pub struct Loaded {
    pub df: DataFrame,
    pub note: Option<String>,
}

fn extension(path: &Path) -> String {
    path.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

pub fn is_supported(path: &Path) -> bool {
    let ext = extension(path);
    ext == "csv" || EXCEL.contains(&ext.as_str()) || crate::session::is_session(path)
}

/// How to read a file.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Options {
    /// Excel sheet by name; without it the first sheet that has data is used.
    pub sheet: Option<String>,
    /// Rows to skip above the column names.
    pub skip: usize,
}

/// Load a CSV or Excel file.
pub fn load(path: &Path, options: &Options) -> Result<Loaded, String> {
    let (mut df, mut note) = if is_excel(path) {
        load_excel(path, options)?
    } else if options.sheet.is_some() {
        return Err("a sheet name only makes sense for Excel files".into());
    } else {
        (load_csv(path, options.skip).map_err(|e| e.to_string())?, None)
    };
    parse_time_columns(&mut df).map_err(|e| e.to_string())?;
    let added = add_day_columns(&mut df).map_err(|e| e.to_string())?;
    if !added.is_empty() {
        note = Some(format!("times run past midnight, so I added: {}", added.join(", ")));
    }
    Ok(Loaded { df, note })
}

pub fn is_excel(path: &Path) -> bool {
    EXCEL.contains(&extension(path).as_str())
}

/// The sheet names of an Excel file.
pub fn sheets(path: &Path) -> Result<Vec<String>, String> {
    Ok(open_workbook_auto(path).map_err(|e| e.to_string())?.sheet_names())
}

/// Read a CSV file into a Polars DataFrame.
/// Polars detects the column types (numbers, text, ...) by itself.
fn load_csv(path: &Path, skip: usize) -> PolarsResult<DataFrame> {
    CsvReadOptions::default()
        .with_has_header(true)
        .with_skip_rows(skip)
        // Look at many rows, in case the first decimal number comes late.
        .with_infer_schema_length(Some(10_000))
        .try_into_reader_with_file_path(Some(path.to_path_buf()))?
        .finish()
}

// ---------------------------------------------------------------- Excel

fn load_excel(path: &Path, options: &Options) -> Result<(DataFrame, Option<String>), String> {
    let mut book = open_workbook_auto(path).map_err(|e| e.to_string())?;
    let names = book.sheet_names();

    let (name, range) = if let Some(wanted) = options.sheet.as_deref() {
        if !names.iter().any(|n| n == wanted) {
            return Err(format!("no sheet '{wanted}'; sheets are: {}", names.join(", ")));
        }
        (wanted.to_string(), book.worksheet_range(wanted).map_err(|e| e.to_string())?)
    } else {
        let mut found = None;
        for n in &names {
            // Chart sheets can't be read as a table, so skip what fails.
            if let Ok(range) = book.worksheet_range(n)
                && !range.is_empty()
            {
                found = Some((n.clone(), range));
                break;
            }
        }
        found.ok_or("no sheet with data in this workbook")?
    };

    // The first row that has anything in it holds the column names.
    let mut rows = range.rows().skip(options.skip);
    let header = rows.next().ok_or_else(|| format!("sheet '{name}' is empty"))?;
    let rows: Vec<&[Data]> = rows.collect();

    let mut used: Vec<String> = Vec::new();
    let mut columns: Vec<Column> = Vec::new();
    for (i, title) in header.iter().enumerate() {
        let cells: Vec<&Data> = rows.iter().map(|r| &r[i]).collect();
        let title = title.to_string().trim().to_string();
        if title.is_empty() && cells.iter().all(|c| matches!(c, Data::Empty)) {
            continue; // blank spacer column
        }
        // Polars needs every column name to be present and unique.
        let base = if title.is_empty() { format!("column_{}", i + 1) } else { title };
        let mut unique = base.clone();
        let mut n = 2;
        while used.contains(&unique) {
            unique = format!("{base}_{n}");
            n += 1;
        }
        columns.push(excel_column(&unique, &cells).map_err(|e| e.to_string())?.into());
        used.push(unique);
    }
    let df = DataFrame::new(rows.len(), columns).map_err(|e| e.to_string())?;

    let note = (names.len() > 1).then(|| {
        format!("sheet '{name}' of {} · to pick another, type  :sheet", names.len())
    });
    Ok((df, note))
}

const DAY_MS: f64 = 86_400_000.0;

/// Excel cells have a type each, but a DataFrame column has only one.
/// Pick the type that fits every cell; a mixed column becomes text.
fn excel_column(name: &str, cells: &[&Data]) -> PolarsResult<Series> {
    let filled: Vec<&Data> =
        cells.iter().copied().filter(|c| !matches!(c, Data::Empty | Data::Error(_))).collect();
    let name = PlSmallStr::from(name);

    if !filled.is_empty() {
        if filled.iter().all(|c| matches!(c, Data::Int(_) | Data::Float(_))) {
            let values: Float64Chunked = cells
                .iter()
                .map(|c| match c {
                    Data::Int(v) => Some(*v as f64),
                    Data::Float(v) => Some(*v),
                    _ => None,
                })
                .collect();
            let values = values.with_name(name).into_series();
            // Excel stores 5 as 5.0. Show whole-number columns as integers.
            let whole = |c: &&Data| match c {
                Data::Float(v) => v.fract() == 0.0 && v.abs() < 9e15,
                _ => true,
            };
            return if filled.iter().all(whole) { values.cast(&DataType::Int64) } else { Ok(values) };
        }
        if filled.iter().all(|c| matches!(c, Data::Bool(_))) {
            let values: BooleanChunked =
                cells.iter().map(|c| if let Data::Bool(b) = c { Some(*b) } else { None }).collect();
            return Ok(values.with_name(name).into_series());
        }
        // Excel dates are day counts: the fraction is the time of day,
        // so anything below 1 is a time without a date.
        let day_counts: Option<Vec<f64>> = filled
            .iter()
            .map(|c| if let Data::DateTime(d) = c { Some(d.as_f64()) } else { None })
            .collect();
        if let Some(days) = day_counts {
            if days.iter().all(|d| (0.0..1.0).contains(d)) {
                let ns: Int64Chunked = cells
                    .iter()
                    .map(|c| match c {
                        // Round to ms, and stay below 24:00.
                        Data::DateTime(d) => {
                            Some((d.as_f64() * DAY_MS).round().min(DAY_MS - 1.0) as i64 * 1_000_000)
                        }
                        _ => None,
                    })
                    .collect();
                return ns.with_name(name).into_series().cast(&DataType::Time);
            }
            let is_date = |c: &&Data| matches!(c, Data::DateTime(d) if d.is_datetime());
            if filled.iter().all(is_date) {
                let ms: Int64Chunked = cells
                    .iter()
                    .map(|c| match c {
                        Data::DateTime(d) => d.as_datetime().map(|t| t.and_utc().timestamp_millis()),
                        _ => None,
                    })
                    .collect();
                let datetimes = ms
                    .with_name(name)
                    .into_series()
                    .cast(&DataType::Datetime(TimeUnit::Milliseconds, None))?;
                let only_dates = days.iter().all(|d| d.fract() == 0.0);
                return if only_dates { datetimes.cast(&DataType::Date) } else { Ok(datetimes) };
            }
        }
    }

    let text: StringChunked = cells.iter().map(|c| excel_text(c)).collect();
    Ok(text.with_name(name).into_series())
}

fn excel_text(cell: &Data) -> Option<String> {
    match cell {
        Data::Empty | Data::Error(_) => None,
        Data::DateTime(d) if d.is_duration() => {
            let secs = (d.as_f64() * DAY_MS / 1000.0).round() as i64;
            let sign = if secs < 0 { "-" } else { "" };
            let secs = secs.abs();
            Some(format!("{sign}{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60))
        }
        Data::DateTime(d) => Some(
            d.as_datetime().map(|t| t.to_string()).unwrap_or_else(|| d.as_f64().to_string()),
        ),
        other => Some(other.to_string()),
    }
}

// ---------------------------------------------------------------- times

/// Formats that can only be read one way.
const TIME_FORMATS: [&str; 2] = ["%H:%M:%S%.f", "%H:%M"];
const DATE_FORMATS: [&str; 2] = ["%Y-%m-%d", "%Y/%m/%d"];
const DATETIME_FORMATS: [&str; 6] = [
    "%Y-%m-%d %H:%M:%S%.f",
    "%Y-%m-%dT%H:%M:%S%.f",
    "%Y/%m/%d %H:%M:%S%.f",
    "%Y-%m-%d %H:%M",
    "%Y-%m-%dT%H:%M",
    "%Y/%m/%d %H:%M",
];
/// Day-first and month-first twins: 03/04/2024 could be April 3 or March 4.
const DATE_TWINS: [(&str, &str); 2] = [("%d/%m/%Y", "%m/%d/%Y"), ("%d-%m-%Y", "%m-%d-%Y")];
const DATETIME_TWINS: [(&str, &str); 4] = [
    ("%d/%m/%Y %H:%M:%S%.f", "%m/%d/%Y %H:%M:%S%.f"),
    ("%d-%m-%Y %H:%M:%S%.f", "%m-%d-%Y %H:%M:%S%.f"),
    ("%d/%m/%Y %H:%M", "%m/%d/%Y %H:%M"),
    ("%d-%m-%Y %H:%M", "%m-%d-%Y %H:%M"),
];

#[derive(Clone, Copy)]
enum Kind {
    Time,
    Date,
    Datetime,
}

/// Turn text columns that hold dates or times into real date/time columns.
fn parse_time_columns(df: &mut DataFrame) -> PolarsResult<()> {
    let mut parsed = Vec::new();
    for col in df.columns() {
        if col.dtype() == &DataType::String {
            let text = col.as_materialized_series().str()?;
            if let Some(series) = parse_times(text) {
                parsed.push(series);
            }
        }
    }
    for series in parsed {
        df.with_column(series.into())?; // same name, so this replaces the text
    }
    Ok(())
}

/// `None` means "leave it as text": not every value fits, or the day and
/// month can't be told apart.
fn parse_times(text: &StringChunked) -> Option<Series> {
    let filled = text.drop_nulls();
    if filled.is_empty() {
        return None;
    }
    // Ordinary text columns are ruled out on a few values, not all of them.
    let sample = filled.head(Some(20));
    let parse = |fmt: &str, kind: Kind| {
        parse_as(&sample, fmt, kind).and_then(|_| parse_as(text, fmt, kind))
    };

    let one_way = [
        (&TIME_FORMATS[..], Kind::Time),
        (&DATE_FORMATS[..], Kind::Date),
        (&DATETIME_FORMATS[..], Kind::Datetime),
    ];
    for (formats, kind) in one_way {
        if let Some(found) = formats.iter().find_map(|f| parse(f, kind)) {
            return Some(found);
        }
    }
    for (twins, kind) in [(&DATE_TWINS[..], Kind::Date), (&DATETIME_TWINS[..], Kind::Datetime)] {
        for (day_first, month_first) in twins {
            match (parse(day_first, kind), parse(month_first, kind)) {
                (Some(_), Some(_)) => return None, // could be either: don't guess
                (Some(found), None) | (None, Some(found)) => return Some(found),
                (None, None) => {}
            }
        }
    }
    None
}

/// A clock time that jumps back by more than this means a new day started.
const HALF_DAY: i64 = 12 * 3_600 * 1_000_000_000;

/// A time without a date can't say which day it belongs to. If a log runs
/// past midnight, add a `<name>_day` column (1, 2, ...) next to it. It is
/// made here, while the rows are still in their original order, so it stays
/// right after sorting and filtering. Returns the names of the new columns.
fn add_day_columns(df: &mut DataFrame) -> PolarsResult<Vec<String>> {
    let mut found = Vec::new();
    for (i, column) in df.columns().iter().enumerate() {
        if column.dtype() != &DataType::Time {
            continue;
        }
        let times = column.as_materialized_series().cast(&DataType::Int64)?;
        if let Some(days) = count_days(times.i64()?.iter()) {
            let name = format!("{}_day", column.name());
            let days: Int64Chunked = days.into_iter().collect();
            found.push((i, name.clone(), days.with_name(name.into()).into_series()));
        }
    }
    let mut added = Vec::new();
    for (i, name, days) in found {
        if df.get_column_index(&name).is_none() {
            df.insert_column(i + 1 + added.len(), days.into())?;
            added.push(name);
        }
    }
    Ok(added)
}

/// `None` if there is only one day, or if the times also go back by small
/// steps: then the rows simply aren't in time order.
fn count_days(times: impl Iterator<Item = Option<i64>>) -> Option<Vec<Option<i64>>> {
    let (mut day, mut before) = (1, None);
    let mut days = Vec::new();
    for time in times {
        if let (Some(now), Some(before)) = (time, before)
            && now < before
        {
            if before - now < HALF_DAY {
                return None;
            }
            day += 1;
        }
        before = time.or(before);
        days.push(time.map(|_| day));
    }
    (day > 1).then_some(days)
}

/// Which number comes first in 03/04/2024.
#[derive(Clone, Copy, PartialEq)]
pub enum Order {
    DayFirst,
    MonthFirst,
}

/// Read text as dates or times even if some values don't fit; those become
/// missing. Uses the format that fits the most values. `order` settles
/// dates that can be read both ways. The second result is how many were lost.
pub fn parse_most(text: &StringChunked, order: Option<Order>) -> Result<(Series, usize), String> {
    let filled = text.len() - text.null_count();
    let mut formats: Vec<(&str, Kind)> = Vec::new();
    formats.extend(TIME_FORMATS.map(|f| (f, Kind::Time)));
    formats.extend(DATE_FORMATS.map(|f| (f, Kind::Date)));
    formats.extend(DATETIME_FORMATS.map(|f| (f, Kind::Datetime)));
    let twins = DATE_TWINS.map(|t| (t, Kind::Date)).into_iter().chain(DATETIME_TWINS.map(|t| (t, Kind::Datetime)));
    for ((day, month), kind) in twins {
        if order != Some(Order::MonthFirst) {
            formats.push((day, kind));
        }
        if order != Some(Order::DayFirst) {
            formats.push((month, kind));
        }
    }
    let mut results: Vec<(usize, &str, Series)> = formats
        .into_iter()
        .filter_map(|(f, kind)| parse_loose(text, f, kind).map(|s| (s.len() - s.null_count(), f, s)))
        .collect();
    results.sort_by_key(|r| std::cmp::Reverse(r.0));
    let mut results = results.into_iter();
    match results.next() {
        Some((hits, format, series)) if hits > 0 => {
            if let Some((same, other, _)) = results.next()
                && same == hits
                && (format.starts_with("%d") || format.starts_with("%m"))
                && (other.starts_with("%d") || other.starts_with("%m"))
            {
                return Err("day and month can't be told apart; use  type date dayfirst  or  type date monthfirst".into());
            }
            Ok((series, filled - hits))
        }
        _ => Err("no value looks like a date or time".into()),
    }
}

/// Parse with one format; only succeeds if every non-missing value fits.
fn parse_as(text: &StringChunked, fmt: &str, kind: Kind) -> Option<Series> {
    let series = parse_loose(text, fmt, kind)?;
    (series.null_count() == text.null_count()).then_some(series)
}

/// Parse with one format; values that don't fit become missing.
fn parse_loose(text: &StringChunked, fmt: &str, kind: Kind) -> Option<Series> {
    let series = match kind {
        Kind::Time => text.as_time(Some(fmt), true).ok()?.into_series(),
        Kind::Date => text.as_date(Some(fmt), true).ok()?.into_series(),
        Kind::Datetime => {
            let raise = StringChunked::from_slice(PlSmallStr::EMPTY, &["raise"]);
            text.as_datetime(Some(fmt), TimeUnit::Microseconds, true, false, None, &raise)
                .ok()?
                .into_series()
        }
    };
    // "%Y" also accepts "24", which would become the year 24. Refuse that.
    if !matches!(kind, Kind::Time) && series.null_count() < series.len() {
        const YEAR_1000: i32 = -354_285; // days from 1970
        let days = series.cast(&DataType::Date).ok()?.to_physical_repr().into_owned();
        if days.i32().ok()?.min()? < YEAR_1000 {
            return None;
        }
    }
    Some(series)
}

/// Turn one cell into text for the table. Missing values are shown as `·`.
pub fn cell_text(df: &DataFrame, row: usize, col: usize) -> String {
    match df.columns()[col].get(row) {
        Ok(AnyValue::Null) => String::from("·"),
        // Calculated numbers can have 17 digits; nobody can read those.
        Ok(AnyValue::Float64(v)) => short_number(v),
        Ok(value) => value.str_value().into_owned(),
        Err(_) => String::new(),
    }
}

/// A number with only as many digits as are useful.
pub fn short_number(v: f64) -> String {
    let full = v.to_string();
    if full.len() <= 10 || !v.is_finite() {
        return full;
    }
    let size = v.abs();
    if size != 0.0 && !(1e-3..1e12).contains(&size) {
        return format!("{v:.4e}");
    }
    let digits = if size >= 1000.0 { 2 } else if size >= 1.0 { 4 } else { 6 };
    let text = format!("{v:.digits$}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midnight_starts_a_new_day() {
        let h = |x: f64| Some((x * 3.6e12) as i64);
        let days = count_days([h(22.0), None, h(23.9), h(0.1), h(5.0), h(23.0), h(1.0)].into_iter()).unwrap();
        assert_eq!(days, [Some(1), None, Some(1), Some(2), Some(2), Some(2), Some(3)]);
        assert!(count_days([h(1.0), h(2.0)].into_iter()).is_none());
        // Not in time order: don't invent days.
        assert!(count_days([h(23.0), h(1.0), h(5.0), h(4.0)].into_iter()).is_none());
    }

    #[test]
    fn mostly_good_dates_can_be_forced() {
        let text = |v: &[&str]| StringChunked::from_slice("t".into(), v);
        let (s, lost) = parse_most(&text(&["01:00:03", "broken", "02:00:00"]), None).unwrap();
        assert_eq!((s.dtype(), lost), (&DataType::Time, 1));
        assert!(parse_most(&text(&["03/04/2024"]), None).is_err());
        let (s, _) = parse_most(&text(&["03/04/2024"]), Some(Order::DayFirst)).unwrap();
        assert_eq!(s.get(0).unwrap().str_value(), "2024-04-03");
        assert!(parse_most(&text(&["a", "b"]), None).is_err());
    }

    #[test]
    fn long_numbers_are_shortened() {
        assert_eq!(short_number(25.0), "25");
        assert_eq!(short_number(1253.7), "1253.7");
        assert_eq!(short_number(1.0 / 3.0), "0.333333");
        assert_eq!(short_number(1234.567891234), "1234.57");
        assert_eq!(short_number(0.0000123456789), "1.2346e-5");
    }

    fn parsed(values: &[&str]) -> Option<(DataType, String)> {
        let text = StringChunked::from_slice("t".into(), values);
        parse_times(&text).map(|s| (s.dtype().clone(), s.get(0).unwrap().str_value().into_owned()))
    }

    #[test]
    fn times_and_dates_are_recognised() {
        assert_eq!(parsed(&["01:00:03.252", "23:59:59"]).unwrap(), (DataType::Time, "01:00:03.252".into()));
        assert_eq!(parsed(&["2024-02-12"]).unwrap(), (DataType::Date, "2024-02-12".into()));
        let (dtype, first) = parsed(&["2024-02-12T01:00:03.5"]).unwrap();
        assert!(matches!(dtype, DataType::Datetime(_, None)));
        assert!(first.starts_with("2024-02-12 01:00:03.5"), "{first}");
        assert!(parsed(&["2024-02-12 01:00"]).is_some());
    }

    #[test]
    fn day_and_month_order_is_never_guessed() {
        assert_eq!(parsed(&["03/04/2024", "25/04/2024"]).unwrap().1, "2024-04-03");
        assert_eq!(parsed(&["03/04/2024", "04/25/2024"]).unwrap().1, "2024-03-04");
        assert_eq!(parsed(&["03/04/2024", "05/06/2024"]), None);
    }

    #[test]
    fn other_text_stays_text() {
        assert_eq!(parsed(&["hello", "world"]), None);
        assert_eq!(parsed(&["01:00:03", "broken"]), None);
        assert_eq!(parsed(&["12/25/24"]), None);
        assert_eq!(parsed(&["10-12-24"]), None);
    }

    #[test]
    fn missing_values_are_kept() {
        let text: StringChunked = [Some("01:00:00"), None].into_iter().collect();
        let s = parse_times(&text).unwrap();
        assert_eq!((s.dtype(), s.null_count()), (&DataType::Time, 1));
    }

    #[test]
    fn excel_columns_get_one_type() {
        let col = |cells: &[Data]| excel_column("c", &cells.iter().collect::<Vec<_>>()).unwrap();
        assert_eq!(col(&[Data::Float(5.0), Data::Empty]).dtype(), &DataType::Int64);
        assert_eq!(col(&[Data::Float(5.5), Data::Int(1)]).dtype(), &DataType::Float64);
        assert_eq!(col(&[Data::Bool(true)]).dtype(), &DataType::Boolean);
        assert_eq!(col(&[Data::Float(1.0), Data::String("a".into())]).dtype(), &DataType::String);
        assert_eq!(col(&[Data::Empty]).null_count(), 1);
    }
}

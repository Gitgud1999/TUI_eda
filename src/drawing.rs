//! Everything a plot needs, calculated here so that Python only has to draw:
//! bins, density curves, box sizes, trend lines, correlations and so on.

use polars::prelude::*;
use serde_json::{Value, json};

use crate::data;
use crate::maths::{self, Roll};
use crate::ops::View;
use crate::table;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum PlotKind {
    Line,
    Scatter,
    Bar,
    Hist,
    Box,
    Violin,
    Density,
    Ecdf,
    Qq,
    Heatmap,
    Pair,
    Hist2d,
    Trend,
    Area,
    Panels,
    Twin,
    Band,
    Autocorr,
    Counts,
    Grouped,
}

impl PlotKind {
    pub const ALL: [PlotKind; 20] = [
        PlotKind::Line,
        PlotKind::Scatter,
        PlotKind::Bar,
        PlotKind::Hist,
        PlotKind::Box,
        PlotKind::Violin,
        PlotKind::Density,
        PlotKind::Ecdf,
        PlotKind::Qq,
        PlotKind::Heatmap,
        PlotKind::Pair,
        PlotKind::Hist2d,
        PlotKind::Trend,
        PlotKind::Area,
        PlotKind::Panels,
        PlotKind::Twin,
        PlotKind::Band,
        PlotKind::Autocorr,
        PlotKind::Counts,
        PlotKind::Grouped,
    ];

    pub fn name(self) -> &'static str {
        self.info().0
    }

    pub fn from_name(name: &str) -> Option<PlotKind> {
        Self::ALL.into_iter().find(|k| k.name() == name)
    }

    /// Name, what it shows, and what has to be chosen first.
    pub fn info(self) -> (&'static str, &'static str, &'static str) {
        match self {
            PlotKind::Line => ("line", "values in order", "Y, X optional"),
            PlotKind::Scatter => ("scatter", "one dot per row, can be colored", "Y, X optional"),
            PlotKind::Bar => ("bar", "one bar per row", "Y, X optional"),
            PlotKind::Hist => ("hist", "how values are spread", "Y"),
            PlotKind::Box => ("box", "median, quartiles and outliers", "Y"),
            PlotKind::Violin => ("violin", "box plot with the full shape", "Y"),
            PlotKind::Density => ("density", "smooth histogram", "Y"),
            PlotKind::Ecdf => ("ecdf", "share of rows below each value", "Y"),
            PlotKind::Qq => ("qq", "is it bell-shaped?", "Y"),
            PlotKind::Heatmap => ("heatmap", "correlation between columns", "Y, or none for all"),
            PlotKind::Pair => ("pair", "every column against every other", "2-6 Y"),
            PlotKind::Hist2d => ("hist2d", "where the dots are dense, for many rows", "X and one Y"),
            PlotKind::Trend => ("trend", "scatter with a straight-line fit", "Y, X optional"),
            PlotKind::Area => ("area", "columns stacked on each other", "Y, X optional"),
            PlotKind::Panels => ("panels", "one small plot per column", "Y, X optional"),
            PlotKind::Twin => ("twin", "first Y left axis, others right axis", "2+ Y"),
            PlotKind::Band => ("band", "rolling mean with a 2-std band", "Y, X optional"),
            PlotKind::Autocorr => ("autocorr", "does it repeat? after how many rows?", "Y"),
            PlotKind::Counts => ("counts", "how often each value occurs", "X, or the cursor column"),
            PlotKind::Grouped => ("grouped", "mean of Y for each value of X", "X and Y"),
        }
    }
}

/// A finished plot request, apart from the file names.
pub struct Drawing {
    pub kind: PlotKind,
    pub x: Option<String>,
    pub y: Vec<String>,
    pub data: DataFrame,
    /// Columns that hold a time without a date.
    pub time_of_day: Vec<String>,
    /// Per Y column, the true/false column that marks its outliers.
    pub marks: Vec<Option<String>>,
    pub color: Option<String>,
    /// The calculated parts, depending on the kind.
    pub calc: Value,
}

/// Don't send more dots than this where every dot is drawn many times.
const MAX_PAIR_ROWS: usize = 5000;
/// More points than this in a smooth curve make no visible difference.
const MAX_CURVE: usize = 2000;
const MAX_BARS: usize = 30;

/// Work out a plot. `cursor` is the column under the cursor, used when no
/// Y column was picked; `window` is the number of rows for the rolling band.
pub fn prepare(view: &View, kind: PlotKind, cursor: &str, window: usize) -> Result<Drawing, String> {
    let df = &view.df;
    let mut x = view.x.clone();
    let mut y = view.y.clone();
    if y.is_empty() && kind != PlotKind::Heatmap && kind != PlotKind::Counts && table::is_number(df, cursor) {
        y.push(cursor.to_string());
    }
    match kind {
        PlotKind::Heatmap => {
            y = view.chosen_columns();
            if y.len() < 2 {
                return Err("a heatmap needs at least 2 number columns".into());
            }
        }
        PlotKind::Counts => {}
        PlotKind::Pair if !(2..=6).contains(&y.len()) => return Err("a pair plot needs 2 to 6 Y columns (press y)".into()),
        PlotKind::Twin if y.len() < 2 => return Err("a twin plot needs at least 2 Y columns (press y)".into()),
        PlotKind::Grouped | PlotKind::Hist2d if x.is_none() => {
            return Err(format!("a {} plot needs an X column (press x)", kind.name()));
        }
        _ if y.is_empty() => return Err("pick at least one Y column first (move to a number column, press y)".into()),
        _ => {}
    }

    let values = |name: &String| table::numbers(df, name);
    let each = |f: &dyn Fn(&[f64]) -> Value| -> Result<Value, String> {
        y.iter().map(|n| Ok(f(&values(n)?))).collect::<Result<Vec<Value>, String>>().map(Value::from)
    };
    let mut extra: Vec<Column> = Vec::new();
    let mut rows_used = df.height();
    let calc = match kind {
        PlotKind::Line | PlotKind::Scatter | PlotKind::Bar | PlotKind::Area | PlotKind::Panels | PlotKind::Twin => json!({}),
        PlotKind::Hist => json!({ "hists": each(&histogram)? }),
        PlotKind::Box => json!({ "boxes": each(&box_parts)? }),
        PlotKind::Violin => json!({ "boxes": each(&box_parts)?, "curves": each(&density)? }),
        PlotKind::Density => json!({ "curves": each(&density)? }),
        PlotKind::Ecdf => json!({ "curves": each(&ecdf)? }),
        PlotKind::Qq => json!({ "curves": each(&qq)? }),
        PlotKind::Heatmap => json!({ "matrix": table::correlation(df, &y)? }),
        PlotKind::Pair => {
            rows_used = rows_used.min(MAX_PAIR_ROWS);
            json!({ "hists": each(&histogram)?, "matrix": table::correlation(df, &y)?, "rows": df.height() })
        }
        PlotKind::Hist2d => {
            let name = x.as_ref().expect("checked above");
            y.truncate(1);
            let a = table::axis(df, name)?;
            grid(&a, &table::numbers(df, &y[0])?, table::is_time(df, name))?
        }
        PlotKind::Trend => {
            let a = match &x {
                Some(name) => table::axis(df, name).map_err(|_| format!("a trend needs numbers or times on X, and '{name}' is neither"))?,
                None => (0..df.height()).map(|i| i as f64).collect(),
            };
            let timed = x.as_ref().is_some_and(|n| table::is_time(df, n));
            let mut fits = Vec::new();
            for (i, name) in y.iter().enumerate() {
                let fit = maths::linear_fit(&a, &values(name)?).ok_or("X is the same everywhere, so there is no trend")?;
                let column = format!("__fit_{i}");
                extra.push(table::from_numbers(&column, a.iter().map(|v| fit.slope * v + fit.intercept).collect()));
                // Per second is an awkward unit, so give times per hour.
                let (slope, unit) = if timed { (fit.slope * 3600.0, " per hour") } else { (fit.slope, "") };
                fits.push(json!({
                    "column": column,
                    "label": format!("{name}: {}{unit}, R² {:.3}", data::short_number(slope), fit.r2),
                }));
            }
            json!({ "fits": fits })
        }
        PlotKind::Band => {
            for (i, name) in y.iter().enumerate() {
                let v = values(name)?;
                let mean = maths::rolling(&v, window, Roll::Mean);
                let std = maths::rolling(&v, window, Roll::Std);
                let edge = |k: f64| mean.iter().zip(&std).map(|(m, s)| m + k * s).collect();
                extra.push(table::from_numbers(&format!("__low_{i}"), edge(-2.0)));
                extra.push(table::from_numbers(&format!("__high_{i}"), edge(2.0)));
                extra.push(table::from_numbers(&format!("__mean_{i}"), mean));
            }
            json!({ "window": window })
        }
        PlotKind::Autocorr => {
            let n = df.height();
            json!({
                "bars": each(&|v| json!(maths::autocorr(v, (n / 3).min(500))))?,
                // Values inside this could be chance.
                "chance": 1.96 / (n.max(1) as f64).sqrt(),
            })
        }
        PlotKind::Counts => {
            let name = x.take().unwrap_or(cursor.to_string());
            let counts = table::value_counts(df, &name)?;
            let rest: usize = counts.iter().skip(MAX_BARS).map(|c| c.1).sum();
            let mut names: Vec<String> = counts.iter().take(MAX_BARS).map(|c| c.0.clone()).collect();
            let mut bars: Vec<usize> = counts.iter().take(MAX_BARS).map(|c| c.1).collect();
            if rest > 0 {
                names.push(format!("({} others)", counts.len() - MAX_BARS));
                bars.push(rest);
            }
            json!({ "column": name, "names": names, "counts": bars })
        }
        PlotKind::Grouped => {
            let name = x.as_ref().expect("checked above");
            let groups = table::group(df, name, "mean")?;
            let index = groups.get_column_index(name).expect("the key is kept");
            let shown = groups.height().min(MAX_BARS);
            let names: Vec<String> = (0..shown).map(|r| data::cell_text(&groups, r, index)).collect();
            y.retain(|n| n != name);
            if y.is_empty() {
                return Err("X and Y are the same column".into());
            }
            let bars: Vec<Vec<f64>> = y
                .iter()
                .map(|n| Ok(table::numbers(&groups, n)?[..shown].to_vec()))
                .collect::<Result<_, String>>()?;
            json!({ "names": names, "bars": bars, "groups": groups.height() })
        }
    };

    // The rows themselves are only needed where they are drawn one by one.
    let mut columns: Vec<Column> = Vec::new();
    let mut marks = vec![None; y.len()];
    let clock = |n: &String| df.column(n).is_ok_and(|c| c.dtype() == &DataType::Time);
    // Here only the calculated grid is sent, not the X column itself.
    let mut time_of_day: Vec<String> = x.iter().filter(|n| kind == PlotKind::Hist2d && clock(n)).cloned().collect();
    let mut color = None;
    let by_row = matches!(
        kind,
        PlotKind::Line | PlotKind::Scatter | PlotKind::Bar | PlotKind::Area | PlotKind::Panels
            | PlotKind::Twin | PlotKind::Trend | PlotKind::Band | PlotKind::Pair
    );
    if by_row {
        let mut names = y.clone();
        names.extend(x.clone().filter(|n| kind != PlotKind::Pair && !y.contains(n)));
        if matches!(kind, PlotKind::Scatter | PlotKind::Pair) {
            color = view.color.clone();
            names.extend(color.clone().filter(|n| !names.contains(n)));
        }
        for name in names {
            let (column, clock) = drawable(df, &name)?;
            columns.push(column);
            if clock {
                time_of_day.push(name);
            }
        }
        for (i, name) in y.iter().enumerate() {
            let mut rows = vec![false; df.height()];
            for mark in view.marks.iter().filter(|m| m.about.as_ref().is_none_or(|a| a == name)) {
                rows.iter_mut().zip(table::flags(df, &mark.flag)).for_each(|(r, f)| *r |= f);
            }
            if rows.contains(&true) {
                let column = format!("__mark_{i}");
                columns.push(table::from_flags(&column, rows.into_iter().map(Some).collect()));
                marks[i] = Some(column);
            }
        }
        columns.extend(extra);
    }
    let mut data = table::build(columns)?;
    if rows_used < data.height() {
        let rows: Vec<usize> = (0..rows_used).map(|i| i * data.height() / rows_used).collect();
        data = table::pick_rows(&data, &rows)?;
    }
    Ok(Drawing { kind, x, y, data, time_of_day, marks, color, calc })
}

/// 2000-01-01, the made-up date for times that have none.
const SOME_DAY_NS: i64 = 946_684_800_000_000_000;

/// A column in a type matplotlib can draw. The second result is true if it
/// was a time without a date, which gets a made-up one.
fn drawable(df: &DataFrame, name: &str) -> Result<(Column, bool), String> {
    let column = table::column(df, name)?;
    match column.dtype() {
        DataType::Time => {
            let ns = table::nanoseconds(df, name)?.into_iter().map(|t| Some(t? + SOME_DAY_NS)).collect();
            let column = table::from_whole(name, ns).cast(&DataType::Datetime(TimeUnit::Nanoseconds, None));
            Ok((column.map_err(|e| e.to_string())?, true))
        }
        DataType::String => {
            // Text that is nearly all dates, such as a log with a few broken lines.
            let text = column.as_materialized_series().str().map_err(|e| e.to_string())?;
            let filled = text.len() - text.null_count();
            match data::parse_most(text, None) {
                Ok((dates, lost)) if lost * 5 <= filled => drawable(&table::build(vec![dates.into()])?, name),
                _ => Ok((column.clone(), false)),
            }
        }
        _ => Ok((column.clone(), false)),
    }
}

/// Evenly picked positions, always with the last one.
fn thin(n: usize) -> Vec<usize> {
    if n <= MAX_CURVE {
        return (0..n).collect();
    }
    (0..MAX_CURVE).map(|i| i * (n - 1) / (MAX_CURVE - 1)).collect()
}

fn histogram(v: &[f64]) -> Value {
    let (edges, counts) = maths::histogram(v, None);
    json!({ "edges": edges, "counts": counts })
}

fn density(v: &[f64]) -> Value {
    let (x, y) = maths::density(v, 300);
    json!({ "x": x, "y": y })
}

fn ecdf(v: &[f64]) -> Value {
    let v = maths::sorted(v);
    let at = thin(v.len());
    let x: Vec<f64> = at.iter().map(|&i| v[i]).collect();
    let y: Vec<f64> = at.iter().map(|&i| (i + 1) as f64 / v.len() as f64).collect();
    json!({ "x": x, "y": y })
}

/// Sorted values against where they would be if the data was bell-shaped.
fn qq(v: &[f64]) -> Value {
    let v = maths::sorted(v);
    let (mean, std) = (maths::mean(&v), maths::std(&v));
    let at = thin(v.len());
    let x: Vec<f64> = at.iter().map(|&i| maths::normal_quantile((i as f64 + 0.5) / v.len() as f64)).collect();
    let y: Vec<f64> = at.iter().map(|&i| v[i]).collect();
    let line: Vec<f64> = x.iter().map(|z| mean + std * z).collect();
    json!({ "x": x, "y": y, "line": line })
}

fn box_parts(v: &[f64]) -> Value {
    let v = maths::sorted(v);
    let (q1, q3) = (maths::quantile(&v, 0.25), maths::quantile(&v, 0.75));
    let reach = 1.5 * (q3 - q1);
    let inside: Vec<f64> = v.iter().copied().filter(|x| (q1 - reach..=q3 + reach).contains(x)).collect();
    let outside: Vec<f64> = v.iter().copied().filter(|x| !(q1 - reach..=q3 + reach).contains(x)).collect();
    let dots: Vec<f64> = thin(outside.len()).into_iter().map(|i| outside[i]).collect();
    let (low, high) = maths::range(&inside);
    json!({ "q1": q1, "med": maths::quantile(&v, 0.5), "q3": q3, "low": low, "high": high, "dots": dots })
}

/// Count the rows in each cell of a 50 x 50 grid.
fn grid(a: &[f64], b: &[f64], times: bool) -> Result<Value, String> {
    let (a, b) = maths::pairs(a, b);
    if a.is_empty() || maths::is_constant(&a) || maths::is_constant(&b) {
        return Err("both columns need at least two different values".into());
    }
    const CELLS: usize = 50;
    let edges = |v: &[f64]| -> Vec<f64> {
        let (lo, hi) = maths::range(v);
        (0..=CELLS).map(|i| lo + (hi - lo) * i as f64 / CELLS as f64).collect()
    };
    let (ex, ey) = (edges(&a), edges(&b));
    let cell = |v: f64, e: &[f64]| (((v - e[0]) / (e[CELLS] - e[0]) * CELLS as f64) as usize).min(CELLS - 1);
    let mut counts = vec![vec![0usize; CELLS]; CELLS];
    for (x, y) in a.iter().zip(&b) {
        counts[cell(*y, &ey)][cell(*x, &ex)] += 1;
    }
    Ok(json!({ "x_edges": ex, "y_edges": ey, "counts": counts, "x_is_time": times }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops;

    fn view() -> View {
        let wave: Vec<f64> = (0..200).map(|i| if i == 77 { f64::NAN } else { (i as f64 / 9.0).sin() * 10.0 }).collect();
        let mut v = View::new(
            table::build(vec![
                table::from_text("zone", (0..200).map(|i| format!("z{}", i % 4)).collect()),
                table::from_numbers("a", wave.clone()),
                table::from_numbers("b", wave.iter().enumerate().map(|(i, w)| w + i as f64).collect()),
                table::from_whole("t", (0..200).map(|i| Some(i * 15_000_000_000)).collect()).cast(&DataType::Time).unwrap(),
            ])
            .unwrap(),
        );
        v.x = Some("t".into());
        v.y = vec!["a".into(), "b".into()];
        v
    }

    #[test]
    fn every_kind_can_be_prepared() {
        for kind in PlotKind::ALL {
            let d = prepare(&view(), kind, "zone", 10).unwrap_or_else(|e| panic!("{}: {e}", kind.name()));
            assert_eq!(PlotKind::from_name(kind.name()), Some(kind));
            assert_eq!(d.marks.len(), d.y.len());
        }
    }

    #[test]
    fn missing_choices_are_explained() {
        let mut v = view();
        v.y.clear();
        v.x = None;
        for kind in [PlotKind::Pair, PlotKind::Twin, PlotKind::Grouped, PlotKind::Hist2d, PlotKind::Line] {
            assert!(prepare(&v, kind, "zone", 10).is_err(), "{}", kind.name());
        }
        // The cursor column is used when nothing was picked.
        assert_eq!(prepare(&v, PlotKind::Line, "a", 10).unwrap().y, ["a"]);
    }

    #[test]
    fn empty_and_constant_columns_dont_break_anything() {
        for values in [vec![f64::NAN; 20], vec![5.0; 20]] {
            let mut v = View::new(
                table::build(vec![table::from_numbers("a", values.clone()), table::from_numbers("b", values)]).unwrap(),
            );
            v.x = Some("a".into());
            v.y = vec!["a".into(), "b".into()];
            for kind in PlotKind::ALL {
                let _ = prepare(&v, kind, "a", 10); // an error is fine, a panic is not
            }
        }
    }

    #[test]
    fn outliers_are_sent_along() {
        let v = view();
        let (v, _) = v.after(&ops::parse("zscore 1", &v, "a").unwrap()).unwrap();
        let d = prepare(&v, PlotKind::Line, "a", 10).unwrap();
        assert_eq!(d.marks, [Some("__mark_0".into()), None]);
        assert!(d.data.column("__mark_0").is_ok());
        assert_eq!(d.time_of_day, ["t"]);
    }

    #[test]
    fn nearly_all_dates_are_drawn_as_dates() {
        let mut clock: Vec<String> = (10..30).map(|s| format!("01:00:{s}")).collect();
        clock[3] = "broken".into();
        let df = table::build(vec![table::from_text("t", clock)]).unwrap();
        let (column, time) = drawable(&df, "t").unwrap();
        assert!(time && matches!(column.dtype(), DataType::Datetime(..)));
        assert_eq!(column.null_count(), 1);
    }
}

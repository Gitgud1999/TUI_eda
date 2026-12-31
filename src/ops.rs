//! The commands that change the table. Each one is a `Step`: a name, its
//! arguments and the columns it works on. Steps don't depend on the screen,
//! so a saved session can simply run them again.

use std::path::Path;

use polars::prelude::{Column, DataFrame, DataType};
use serde_json::{Value, json};

use crate::data::{self, Order};
use crate::maths::{self, Roll};
use crate::outliers::{self, Outliers};
use crate::table;

/// Which columns a command works on when none is named.
#[derive(Clone, Copy, PartialEq)]
pub enum Uses {
    /// The whole table.
    Table,
    /// The column under the cursor. Another one can be named at the end.
    Column,
    /// Same, but the arguments are free text, so no name is looked for.
    ColumnThenText,
    /// The Y columns, or all number columns if there are none.
    Columns,
}

pub struct Command {
    pub name: &'static str,
    pub args: &'static str,
    pub help: &'static str,
    pub uses: Uses,
}

const fn cmd(name: &'static str, args: &'static str, help: &'static str, uses: Uses) -> Command {
    Command { name, args, help, uses }
}

pub const COMMANDS: [Command; 33] = [
    // look at the data
    cmd("sort", "[desc]", "sort by this column", Uses::Column),
    cmd("filter", "<condition>", "keep rows, e.g.  temp > 100 and zone = A", Uses::ColumnThenText),
    cmd("overview", "", "one row per column: type, missing, range", Uses::Table),
    cmd("corr", "", "correlation table (Y columns, or all numbers)", Uses::Columns),
    cmd("group", "[mean|sum|min|max|median|std|count]", "one row per value of this column", Uses::Column),
    cmd("counts", "", "how often each value occurs", Uses::Column),
    cmd("compare", "<file>", "compare with another file, column by column", Uses::Table),
    // new columns
    cmd("roll", "<mean|median|std> <rows>", "rolling value over the last rows", Uses::Column),
    cmd("cumsum", "", "running total", Uses::Column),
    cmd("diff", "", "change from the row before", Uses::Column),
    cmd("pct", "", "change from the row before, in percent", Uses::Column),
    cmd("minmax", "", "rescale to 0..1", Uses::Column),
    cmd("decompose", "[period in rows]", "split into trend + repeating pattern + rest", Uses::Column),
    cmd("pca", "[how many]", "principal components (Y columns, or all numbers)", Uses::Columns),
    cmd("cluster", "<how many>", "k-means clusters (Y columns, or all numbers)", Uses::Columns),
    // cleaning
    cmd("fill", "<mean|median|forward|linear|value>", "fill missing values", Uses::Column),
    cmd("dropna", "[any]", "drop rows where this (or any) column is missing", Uses::Column),
    cmd("dedup", "", "drop repeated rows", Uses::Table),
    cmd("type", "<number|whole|text|date> [dayfirst|monthfirst]", "change the column type", Uses::Column),
    cmd("resample", "<30s|5m|1h|1d> [mean|sum|...]", "one row per step of time (uses the X column)", Uses::Table),
    cmd("rename", "<new name>", "rename this column", Uses::ColumnThenText),
    cmd("dropcol", "", "remove this column", Uses::Column),
    // outliers
    cmd("zscore", "[limit 3]", "outliers: distance from the mean", Uses::Column),
    cmd("mad", "[limit 3.5]", "outliers: robust z-score (median)", Uses::Column),
    cmd("iqr", "[limit 1.5]", "outliers: box-plot rule", Uses::Column),
    cmd("rollz", "[rows 20] [limit 3]", "outliers: spikes, ignores slow changes", Uses::Column),
    cmd("mahal", "", "outliers: odd combinations of columns that move together", Uses::Columns),
    cmd("iforest", "[limit 0.6]", "outliers: isolation forest over many columns", Uses::Columns),
    cmd("outliers", "", "keep only the rows marked as outliers", Uses::Table),
    cmd("normal", "", "drop the rows marked as outliers", Uses::Table),
    cmd("clearmarks", "", "remove all outlier columns and marks", Uses::Table),
    // plot choices that belong to the data
    cmd("color", "", "color scatter plots by this column (again: off)", Uses::Column),
    cmd("head", "<rows>", "keep only the first rows", Uses::Table),
];

pub fn find(name: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| c.name == name)
}

#[derive(Clone, PartialEq, Debug)]
pub struct Step {
    pub name: String,
    pub args: String,
    pub columns: Vec<String>,
}

impl Step {
    pub fn to_json(&self) -> Value {
        json!({ "command": self.name, "args": self.args, "columns": self.columns })
    }

    pub fn from_json(v: &Value) -> Option<Step> {
        let columns = v["columns"].as_array()?.iter().map(|c| c.as_str().map(String::from)).collect::<Option<_>>()?;
        Some(Step { name: v["command"].as_str()?.into(), args: v["args"].as_str()?.into(), columns })
    }
}

/// A yes/no column that marks outliers.
#[derive(Clone, PartialEq, Debug)]
pub struct Mark {
    pub flag: String,
    pub score: String,
    /// The column it is about; `None` if it's about the whole row.
    pub about: Option<String>,
}

/// The table as it is now, with the choices that go with it. Copying it is
/// cheap, because Polars columns are shared, so undo just keeps old copies.
#[derive(Clone)]
pub struct View {
    pub df: DataFrame,
    pub x: Option<String>,
    pub y: Vec<String>,
    pub color: Option<String>,
    pub marks: Vec<Mark>,
    /// Columns that were calculated from many others (clusters, components).
    /// They are left out when "all number columns" are used.
    pub derived: Vec<String>,
    /// Set when this is a summary and no longer the data itself.
    pub summary: Option<String>,
    /// Everything that was done to get here.
    pub steps: Vec<Step>,
}

impl View {
    pub fn new(df: DataFrame) -> Self {
        View { df, x: None, y: vec![], color: None, marks: vec![], derived: vec![], summary: None, steps: vec![] }
    }

    /// The Y columns, or all number columns that came with the data.
    pub fn chosen_columns(&self) -> Vec<String> {
        if !self.y.is_empty() {
            return self.y.clone();
        }
        let ours = |n: &String| self.derived.contains(n) || self.marks.iter().any(|m| m.score == *n);
        table::number_columns(&self.df).into_iter().filter(|n| !ours(n) && !self.is_day_column(n)).collect()
    }

    /// True for the `<time>_day` helper made when a log runs past midnight.
    fn is_day_column(&self, name: &str) -> bool {
        name.strip_suffix("_day")
            .and_then(|n| self.df.column(n).ok())
            .is_some_and(|c| c.dtype() == &DataType::Time)
    }

    /// Which rows any outlier check has marked.
    pub fn marked_rows(&self) -> Vec<bool> {
        let mut rows = vec![false; self.df.height()];
        for mark in &self.marks {
            rows.iter_mut().zip(table::flags(&self.df, &mark.flag)).for_each(|(r, f)| *r |= f);
        }
        rows
    }

    /// Forget choices about columns that are gone.
    fn tidy(&mut self) {
        let df = &self.df;
        let there = |n: &String| df.get_column_index(n).is_some();
        self.x.take_if(|n| !there(n));
        self.color.take_if(|n| !there(n));
        self.y.retain(|n| table::is_number(df, n));
        self.derived.retain(there);
        self.marks.retain(|m| there(&m.flag));
    }

    fn add(&mut self, column: Column) -> Result<(), String> {
        self.df.with_column(column).map(|_| ()).map_err(|e| e.to_string())
    }

    fn replace_table(&mut self, df: DataFrame, summary: &str) {
        let steps = std::mem::take(&mut self.steps);
        *self = View { steps, summary: Some(summary.into()), ..View::new(df) };
    }

    /// Run one step. Returns the new view and a line for the status bar.
    pub fn after(&self, step: &Step) -> Result<(View, String), String> {
        let mut next = self.clone();
        let message = next.run(step)?;
        next.tidy();
        next.steps.push(step.clone());
        Ok((next, message))
    }

    fn run(&mut self, step: &Step) -> Result<String, String> {
        let args: Vec<&str> = step.args.split_whitespace().collect();
        let first = args.first().copied();
        let col = step.columns.first().map_or("", String::as_str);
        let before = self.df.height();
        match step.name.as_str() {
            // ------------------------------------------ look at the data
            "sort" => {
                let down = match first {
                    None | Some("asc") => false,
                    Some("desc") => true,
                    Some(other) => return Err(format!("sort {other}? use  sort  or  sort desc")),
                };
                self.df = table::sort(&self.df, col, down)?;
                Ok(format!("sorted by {col}{}", if down { ", largest first" } else { "" }))
            }
            "filter" => {
                let keep = table::matching(&self.df, &step.args, col)?;
                if !keep.contains(&true) {
                    return Err("no row matches".into());
                }
                self.df = table::keep_rows(&self.df, keep)?;
                Ok(format!("kept {} of {before} rows", self.df.height()))
            }
            "head" => {
                let n = need_count(first, 1, "how many rows?")?;
                self.df = self.df.slice(0, n);
                Ok(format!("kept the first {} rows", self.df.height()))
            }
            "overview" => {
                let copies = table::repeated(&self.df).iter().filter(|r| **r).count();
                let result = table::overview(&self.df)?;
                self.replace_table(result, "overview");
                Ok(format!("{before} rows, {copies} repeated · u goes back to the data"))
            }
            "corr" => {
                let result = table::correlation_table(&self.df, at_least(2, step)?)?;
                self.replace_table(result, "correlation");
                Ok("1 = move together, -1 = opposite, 0 = unrelated · u goes back".into())
            }
            "group" => {
                let how = summary_name(first)?;
                let result = table::group(&self.df, col, how)?;
                let groups = result.height();
                self.replace_table(result, &format!("{how} by {col}"));
                Ok(format!("{groups} groups · u goes back to the data"))
            }
            "counts" => {
                let counts = table::value_counts(&self.df, col)?;
                let total: usize = counts.iter().map(|c| c.1).sum();
                let kinds = counts.len();
                let share = counts.iter().map(|c| c.1 as f64 / total as f64 * 100.0).collect();
                let whole = counts.iter().map(|c| Some(c.1 as i64)).collect();
                let result = table::build(vec![
                    table::from_text("value", counts.into_iter().map(|c| c.0).collect()),
                    table::from_whole("count", whole),
                    table::from_numbers("%", share),
                ])?;
                self.replace_table(result, &format!("counts of {col}"));
                Ok(format!("{kinds} different values · u goes back to the data"))
            }
            "compare" => {
                if step.args.is_empty() {
                    return Err("compare with which file?".into());
                }
                let other = data::load(Path::new(&step.args), &Default::default())?.df;
                let rows = other.height();
                self.replace_table(table::compare(&self.df, &other)?, "compare");
                Ok(format!("_1 = this table ({before} rows), _2 = {} ({rows} rows) · u goes back", step.args))
            }
            // ----------------------------------------------- new columns
            "roll" => {
                let kind = match first {
                    Some("mean") => Roll::Mean,
                    Some("median") => Roll::Median,
                    Some("std") => Roll::Std,
                    _ => return Err("use  roll mean 10,  roll median 10  or  roll std 10".into()),
                };
                let window = need_count(args.get(1).copied(), 2, "over how many rows? e.g.  roll mean 10")?;
                self.new_column(col, &format!("{}{window}", args[0]), |v| maths::rolling(v, window, kind))
            }
            "cumsum" => self.new_column(col, "cumsum", maths::cumsum),
            "diff" => self.new_column(col, "diff", maths::diff),
            "pct" => self.new_column(col, "pct", maths::pct_change),
            "minmax" => {
                if maths::is_constant(&table::numbers(&self.df, col)?) {
                    return Err(format!("every value in '{col}' is the same"));
                }
                self.new_column(col, "minmax", maths::min_max)
            }
            "decompose" => self.decompose(col, first),
            "pca" => {
                let columns = self.useful(at_least(2, step)?, 2)?;
                let keep = count(first, 2, 1)?.min(columns.len());
                let (parts, share) = maths::pca(&columns, keep);
                let mut shares = Vec::new();
                for (i, (values, share)) in parts.into_iter().zip(share).enumerate() {
                    let name = table::free_name(&self.df, &format!("PC{}", i + 1));
                    self.add(table::from_numbers(&name, values))?;
                    shares.push(format!("{name} {:.0}%", share * 100.0));
                    self.derived.push(name);
                }
                Ok(format!("from {} columns, share of the variation: {}", columns.len(), shares.join(", ")))
            }
            "cluster" => {
                let k = need_count(first, 2, "how many clusters? e.g.  cluster 3")?;
                if k > 50 {
                    return Err("at most 50 clusters".into());
                }
                let labels = maths::kmeans(&self.useful(at_least(1, step)?, 1)?, k);
                let sizes: Vec<String> = (1..=k as i64)
                    .map(|i| labels.iter().filter(|l| **l == Some(i)).count().to_string())
                    .collect();
                let name = table::free_name(&self.df, "cluster");
                self.add(table::from_whole(&name, labels))?;
                self.derived.push(name.clone());
                Ok(format!("added {name}, rows per cluster: {}", sizes.join(", ")))
            }
            // -------------------------------------------------- cleaning
            "fill" => self.fill(col, &step.args),
            "dropna" => {
                let names: Vec<String> = match first {
                    Some("any") => self.df.get_column_names().iter().map(|n| n.to_string()).collect(),
                    None => vec![col.to_string()],
                    Some(other) => return Err(format!("dropna {other}? use  dropna  or  dropna any")),
                };
                let mut keep = vec![true; before];
                for name in &names {
                    let gone = table::column(&self.df, name)?.is_null();
                    keep.iter_mut().zip(gone.iter()).for_each(|(k, g)| *k &= g != Some(true));
                }
                self.df = table::keep_rows(&self.df, keep)?;
                Ok(format!("dropped {} of {before} rows", before - self.df.height()))
            }
            "dedup" => {
                let keep = table::repeated(&self.df).into_iter().map(|r| !r).collect();
                self.df = table::keep_rows(&self.df, keep)?;
                Ok(format!("dropped {} repeated rows", before - self.df.height()))
            }
            "type" => self.change_type(col, first, args.get(1).copied()),
            "resample" => {
                let size = first.unwrap_or("");
                let length = table::duration(size).ok_or("how long is a step? e.g.  resample 30s  or  resample 5m max")?;
                let how = summary_name(args.get(1).copied())?;
                let time = col.to_string();
                let result = table::resample(&self.df, &time, length, how)?;
                let day_marks = View { df: result, x: Some(time), ..View::new(DataFrame::empty()) };
                *self = View {
                    y: std::mem::take(&mut self.y),
                    steps: std::mem::take(&mut self.steps),
                    summary: Some(format!("{how} per {size}")),
                    ..day_marks
                };
                Ok(format!("{before} rows became {}", self.df.height()))
            }
            "rename" => {
                let new = step.args.trim();
                if new.is_empty() {
                    return Err("what should the new name be?".into());
                }
                if self.df.get_column_index(new).is_some() {
                    return Err(format!("there is already a column '{new}'"));
                }
                table::column(&self.df, col)?;
                self.df.rename(col, new.into()).map_err(|e| e.to_string())?;
                self.rename_choices(col, new);
                Ok(format!("{col} is now {new}"))
            }
            "dropcol" => {
                if self.df.width() == 1 {
                    return Err("this is the last column".into());
                }
                table::column(&self.df, col)?;
                self.df = self.df.drop(col).map_err(|e| e.to_string())?;
                Ok(format!("removed {col}"))
            }
            // -------------------------------------------------- outliers
            "zscore" => {
                let limit = number(first, 3.0)?;
                let found = outliers::z_score(&table::numbers(&self.df, col)?, limit)?;
                self.mark(Some(col), "z", found)
            }
            "mad" => {
                let limit = number(first, 3.5)?;
                let found = outliers::robust_z(&table::numbers(&self.df, col)?, limit)?;
                self.mark(Some(col), "mad", found)
            }
            "iqr" => {
                let limit = number(first, 1.5)?;
                let found = outliers::iqr(&table::numbers(&self.df, col)?, limit)?;
                self.mark(Some(col), "iqr", found)
            }
            "rollz" => {
                let window = count(first, 20, 3)?;
                let limit = number(args.get(1).copied(), 3.0)?;
                let found = outliers::rolling_z(&table::numbers(&self.df, col)?, window, limit)?;
                self.mark(Some(col), "rollz", found)
            }
            "mahal" => {
                let found = outliers::mahalanobis(&self.useful(at_least(2, step)?, 2)?)?;
                self.mark(None, "mahal", found)
            }
            "iforest" => {
                let limit = number(first, 0.6)?;
                let found = outliers::isolation_forest(&self.useful(at_least(1, step)?, 1)?, limit)?;
                self.mark(None, "iforest", found)
            }
            "outliers" | "normal" => {
                if self.marks.is_empty() {
                    return Err("nothing is marked yet; run  rollz,  iforest  or another outlier command first".into());
                }
                let wanted = step.name == "outliers";
                let keep: Vec<bool> = self.marked_rows().into_iter().map(|m| m == wanted).collect();
                if !keep.contains(&true) {
                    return Err("that would leave no rows".into());
                }
                self.df = table::keep_rows(&self.df, keep)?;
                Ok(format!("kept {} of {before} rows", self.df.height()))
            }
            "clearmarks" => {
                for mark in std::mem::take(&mut self.marks) {
                    for name in [mark.flag, mark.score] {
                        if self.df.get_column_index(&name).is_some() {
                            self.df = self.df.drop(&name).map_err(|e| e.to_string())?;
                        }
                    }
                }
                Ok("outlier columns removed".into())
            }
            "color" => {
                table::column(&self.df, col)?;
                if self.color.as_deref() == Some(col) {
                    self.color = None;
                    return Ok("color off".into());
                }
                self.color = Some(col.into());
                Ok(format!("scatter plots are colored by {col}"))
            }
            other => Err(format!("unknown command '{other}'")),
        }
    }

    fn new_column(&mut self, col: &str, ending: &str, f: impl Fn(&[f64]) -> Vec<f64>) -> Result<String, String> {
        let name = table::free_name(&self.df, &format!("{col}_{ending}"));
        let values = f(&table::numbers(&self.df, col)?);
        self.add(table::from_numbers(&name, values))?;
        Ok(format!("added {name}"))
    }

    fn mark(&mut self, about: Option<&str>, ending: &str, found: Outliers) -> Result<String, String> {
        let base = about.map_or(ending.to_string(), |c| format!("{c}_{ending}"));
        let score = table::free_name(&self.df, &base);
        let flag = table::free_name(&self.df, &format!("{score}_outlier"));
        let (n, total) = (found.count(), self.df.height());
        self.add(table::from_numbers(&score, found.scores))?;
        self.add(table::from_flags(&flag, found.flags))?;
        self.marks.push(Mark { flag, score: score.clone(), about: about.map(String::from) });
        let s = if n == 1 { "" } else { "s" };
        Ok(format!("{n} outlier{s} in {total} rows, added {score} · ] and [ jump between them"))
    }

    /// The numbers of these columns, without the constant ones.
    fn useful(&self, names: &[String], least: usize) -> Result<Vec<Vec<f64>>, String> {
        let columns: Vec<Vec<f64>> = names.iter().map(|n| table::numbers(&self.df, n)).collect::<Result<_, _>>()?;
        let keep = outliers::useful(&columns);
        let columns: Vec<Vec<f64>> = columns.into_iter().zip(keep).filter(|(_, k)| *k).map(|(c, _)| c).collect();
        if columns.len() < least {
            return Err(format!("needs at least {least} number column(s) that aren't constant"));
        }
        Ok(columns)
    }

    fn decompose(&mut self, col: &str, period: Option<&str>) -> Result<String, String> {
        let values = table::numbers(&self.df, col)?;
        let period = match period {
            Some(_) => need_count(period, 2, "")?,
            None => maths::find_period(&values).ok_or("found no repeating pattern; give its length in rows, e.g.  decompose 24")?,
        };
        if values.len() < period * 2 {
            return Err(format!("needs at least two full periods ({} rows)", period * 2));
        }
        let parts = maths::decompose(&values, period);
        for (ending, values) in [("trend", parts.trend), ("season", parts.season), ("rest", parts.rest)] {
            let name = table::free_name(&self.df, &format!("{col}_{ending}"));
            self.add(table::from_numbers(&name, values))?;
        }
        Ok(format!("added {col}_trend, _season and _rest, repeating every {period} rows"))
    }

    fn fill(&mut self, col: &str, how: &str) -> Result<String, String> {
        let how = how.trim();
        if how.is_empty() {
            return Err("fill with what? mean, median, forward, linear or a value".into());
        }
        let missing = table::column(&self.df, col)?.null_count();
        if missing == 0 {
            return Ok(format!("nothing is missing in {col}"));
        }
        let filled = if table::is_number(&self.df, col) {
            let v = table::numbers(&self.df, col)?;
            let all = |x: f64| v.iter().map(|&a| if a.is_finite() { a } else { x }).collect();
            table::from_numbers(col, match how {
                "mean" => all(maths::mean(&v)),
                "median" => all(maths::median(&v)),
                "forward" => maths::fill_forward(&v),
                "linear" => maths::fill_linear(&v),
                _ => all(number(Some(how), 0.0)?),
            })
        } else if table::column(&self.df, col)?.dtype() == &DataType::String {
            if ["mean", "median", "linear"].contains(&how) {
                return Err(format!("'{col}' is text; use  fill forward  or  fill <text>"));
            }
            let mut last = None;
            let old = table::column(&self.df, col)?.as_materialized_series().str().map_err(|e| e.to_string())?.clone();
            let new: polars::prelude::StringChunked = old
                .iter()
                .map(|v| {
                    last = v.or(last);
                    if how == "forward" { last } else { v.or(Some(how)) }
                })
                .collect();
            polars::prelude::IntoSeries::into_series(new.with_name(col.into())).into()
        } else {
            return Err(format!("can only fill number and text columns, and '{col}' is neither"));
        };
        let left = filled.null_count();
        self.add(filled)?;
        let rest = if left > 0 { format!(", {left} at the edge stay missing") } else { String::new() };
        Ok(format!("filled {} missing values in {col}{rest}", missing - left))
    }

    fn change_type(&mut self, col: &str, to: Option<&str>, order: Option<&str>) -> Result<String, String> {
        let old = table::column(&self.df, col)?.clone();
        let is_text = old.dtype() == &DataType::String;
        let new = match to {
            Some("number") => old.cast(&DataType::Float64),
            // Through a decimal number, so that the text "5.0" works too.
            Some("whole") => old.cast(&DataType::Float64).and_then(|c| c.cast(&DataType::Int64)),
            Some("text") => old.cast(&DataType::String),
            Some("date") if is_text => {
                let order = match order {
                    None => None,
                    Some("dayfirst") => Some(Order::DayFirst),
                    Some("monthfirst") => Some(Order::MonthFirst),
                    Some(o) => return Err(format!("{o}? use dayfirst or monthfirst")),
                };
                let text = old.as_materialized_series().str().map_err(|e| e.to_string())?;
                Ok(data::parse_most(text, order)?.0.into())
            }
            Some("date") => return Err(format!("'{col}' is not text")),
            _ => return Err("use  type number,  type whole,  type text  or  type date".into()),
        }
        .map_err(|e| e.to_string())?;
        let lost = new.null_count().saturating_sub(old.null_count());
        if lost > 0 && new.null_count() == new.len() {
            return Err("no value fits that type".into());
        }
        let name = table::type_name(new.dtype());
        self.add(new)?;
        let lost = if lost > 0 { format!(", {lost} values didn't fit and are now missing") } else { String::new() };
        Ok(format!("{col} is now {name}{lost}"))
    }

    /// The X column if it holds times, else the first column that does.
    fn time_column(&self) -> Result<String, String> {
        if let Some(x) = self.x.as_ref().filter(|x| table::is_time(&self.df, x)) {
            return Ok(x.clone());
        }
        let names = self.df.get_column_names();
        let found = names.iter().find(|n| table::is_time(&self.df, n));
        found.map(|n| n.to_string()).ok_or("there is no date or time column".into())
    }

    fn rename_choices(&mut self, old: &str, new: &str) {
        let change = |n: &mut String| {
            if n == old {
                *n = new.to_string();
            }
        };
        self.x.iter_mut().for_each(change);
        self.color.iter_mut().for_each(change);
        self.y.iter_mut().for_each(change);
        self.derived.iter_mut().for_each(change);
        for m in &mut self.marks {
            change(&mut m.flag);
            change(&mut m.score);
            m.about.iter_mut().for_each(change);
        }
    }
}

// ------------------------------------------------------------ arguments

/// Turn what was typed into a step. `cursor` is the column under the cursor.
pub fn parse(line: &str, view: &View, cursor: &str) -> Result<Step, String> {
    let line = line.trim();
    let (name, args) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let mut args = args.trim();
    let command = find(name).ok_or_else(|| format!("unknown command '{name}' · ? shows all of them"))?;
    let columns = match command.uses {
        // Written down now, because X may change before a session is replayed.
        Uses::Table if name == "resample" => vec![view.time_column()?],
        Uses::Table => vec![],
        Uses::Columns => view.chosen_columns(),
        Uses::ColumnThenText => vec![cursor.to_string()],
        Uses::Column => {
            // The longest ending that is a column name.
            let starts = std::iter::once(0).chain(args.match_indices(' ').map(|(i, _)| i + 1));
            let named = starts.filter(|&i| view.df.get_column_index(args[i..].trim()).is_some()).min();
            match named {
                Some(i) if !args.is_empty() => {
                    let column = args[i..].trim().to_string();
                    args = args[..i].trim();
                    vec![column]
                }
                _ => vec![cursor.to_string()],
            }
        }
    };
    Ok(Step { name: name.into(), args: args.into(), columns })
}

fn at_least(n: usize, step: &Step) -> Result<&[String], String> {
    if step.columns.len() < n {
        return Err(format!("{} needs at least {n} number column(s); pick them with y", step.name));
    }
    Ok(&step.columns)
}

fn number(arg: Option<&str>, default: f64) -> Result<f64, String> {
    let Some(arg) = arg else { return Ok(default) };
    arg.parse().ok().filter(|v: &f64| v.is_finite()).ok_or_else(|| format!("'{arg}' is not a number"))
}

fn count(arg: Option<&str>, default: usize, least: usize) -> Result<usize, String> {
    let Some(arg) = arg else { return Ok(default) };
    arg.parse()
        .ok()
        .filter(|n| *n >= least)
        .ok_or_else(|| format!("'{arg}' should be a whole number of at least {least}"))
}

fn need_count(arg: Option<&str>, least: usize, question: &str) -> Result<usize, String> {
    if arg.is_none() { Err(question.into()) } else { count(arg, 0, least) }
}

fn summary_name(arg: Option<&str>) -> Result<&str, String> {
    let how = arg.unwrap_or("mean");
    if table::SUMMARIES.contains(&how) { Ok(how) } else { Err(format!("'{how}'? use one of: {}", table::SUMMARIES.join(", "))) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::{build, from_numbers, from_text, numbers};

    fn view() -> View {
        let mut temp: Vec<f64> = (0..60).map(|i| 20.0 + (i % 6) as f64).collect();
        temp[30] = 90.0;
        temp[40] = f64::NAN;
        View::new(
            build(vec![
                from_text("zone", (0..60).map(|i| if i % 2 == 0 { "a" } else { "b" }.to_string()).collect()),
                from_numbers("temp", temp),
                from_numbers("fan speed", (0..60).map(|i| (i * i) as f64).collect()),
                from_numbers("power", vec![100.0; 60]),
            ])
            .unwrap(),
        )
    }

    fn run(v: &View, line: &str) -> Result<(View, String), String> {
        v.after(&parse(line, v, "temp")?)
    }

    #[test]
    fn columns_can_be_named_or_come_from_the_cursor() {
        let v = view();
        let p = |line| parse(line, &v, "temp").unwrap();
        assert_eq!((p("roll mean 5").args, p("roll mean 5").columns), ("mean 5".into(), vec!["temp".into()]));
        assert_eq!((p("roll mean 5 fan speed").args, p("roll mean 5 fan speed").columns[0].clone()), ("mean 5".into(), "fan speed".into()));
        assert_eq!(p("sort").columns, ["temp"]);
        assert_eq!(p("filter temp > 5 and power = 100").args, "temp > 5 and power = 100");
        assert!(parse("nonsense", &v, "temp").is_err());
    }

    #[test]
    fn every_command_runs_or_explains_itself() {
        // Nothing may panic, whatever the arguments are.
        for c in &COMMANDS {
            for args in ["", " 0", " 3", " -1", " mean", " mean 5", " 5m", " x y", " nan", " 99999999", " date", " temp > 1"] {
                for cursor in ["temp", "zone", "power"] {
                    let v = view();
                    let result = parse(&format!("{}{args}", c.name), &v, cursor).and_then(|step| v.after(&step));
                    if let Err(e) = result {
                        assert!(!e.is_empty(), "{}{args}", c.name);
                    }
                }
            }
        }
    }

    #[test]
    fn outliers_can_be_marked_filtered_and_cleared() {
        let v = view();
        let (marked, message) = run(&v, "zscore").unwrap();
        assert!(message.starts_with("1 outlier in 60 rows"), "{message}");
        assert_eq!(marked.marked_rows().iter().position(|m| *m), Some(30));
        assert_eq!(run(&marked, "outliers").unwrap().0.df.height(), 1);
        assert_eq!(run(&marked, "normal").unwrap().0.df.height(), 59);
        let (clear, _) = run(&marked, "clearmarks").unwrap();
        assert_eq!((clear.df.width(), clear.marks.len()), (v.df.width(), 0));
        assert!(run(&v, "outliers").is_err());
        assert!(run(&v, "zscore power").is_err());
    }

    #[test]
    fn scores_are_not_used_as_input_for_the_next_method() {
        let (v, _) = run(&view(), "zscore").unwrap();
        let (v, _) = run(&v, "cluster 2").unwrap();
        assert_eq!(v.chosen_columns(), ["temp", "fan speed", "power"]);
        let (v, message) = run(&v, "iforest").unwrap();
        assert!(message.contains("added iforest"), "{message}");
        assert_eq!(v.marks.last().unwrap().about, None);
    }

    #[test]
    fn choices_follow_the_columns() {
        let mut v = view();
        v.x = Some("fan speed".into());
        v.y = vec!["temp".into()];
        let (v, _) = run(&v, "rename heat").unwrap();
        assert_eq!(v.y, ["heat"]);
        let (v, _) = v.after(&parse("dropcol", &v, "fan speed").unwrap()).unwrap();
        assert_eq!((v.x, v.y.len()), (None, 1));
    }

    #[test]
    fn cleaning() {
        let v = view();
        let (filled, _) = run(&v, "fill linear").unwrap();
        assert_eq!(numbers(&filled.df, "temp").unwrap()[40], 24.0);
        assert_eq!(run(&v, "dropna").unwrap().0.df.height(), 59);
        assert!(run(&v, "type whole").unwrap().1.contains("whole number"));
        assert!(run(&v, "type number zone").is_err());
        assert!(run(&v, "filter temp > 1000").is_err());
        assert_eq!(run(&v, "group mean zone").unwrap().0.df.height(), 2);
    }

    #[test]
    fn steps_survive_json() {
        let s = parse("roll mean 5 fan speed", &view(), "temp").unwrap();
        assert_eq!(Step::from_json(&s.to_json()), Some(s));
    }
}

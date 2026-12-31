//! Describing columns: for the statistics panel and for the HTML report.

use std::fmt::Write as _;

use polars::prelude::DataFrame;

use crate::data::{cell_text, short_number};
use crate::maths;
use crate::ops::View;
use crate::table;

/// Facts about one column, as (name, value).
pub fn describe(df: &DataFrame, name: &str) -> Result<Vec<(String, String)>, String> {
    let col = table::column(df, name)?;
    let (rows, missing) = (df.height(), col.null_count());
    let mut facts = vec![
        ("type", table::type_name(col.dtype())),
        ("rows", rows.to_string()),
        ("missing", format!("{missing} ({:.1}%)", missing as f64 / rows.max(1) as f64 * 100.0)),
        ("unique", (col.n_unique().map_err(|e| e.to_string())? - usize::from(missing > 0)).to_string()),
    ];
    if table::is_number(df, name) {
        let v = table::numbers(df, name)?;
        let s = maths::sorted(&v);
        let q = |p| maths::quantile(&s, p);
        let numbers = [
            ("mean", maths::mean(&v)),
            ("median", q(0.5)),
            ("std", maths::std(&v)),
            ("min", q(0.0)),
            ("25%", q(0.25)),
            ("75%", q(0.75)),
            ("max", q(1.0)),
            ("skew", maths::skew(&v)),
        ];
        facts.extend(numbers.map(|(n, v)| (n, if v.is_finite() { short_number(v) } else { "-".into() })));
        if maths::is_constant(&v) && !s.is_empty() {
            facts.push(("note", "constant".into()));
        }
    } else if table::is_time(df, name) {
        let times = table::nanoseconds(df, name)?;
        let known: Vec<(i64, usize)> = times.iter().enumerate().filter_map(|(i, t)| Some(((*t)?, i))).collect();
        let index = df.get_column_index(name).expect("the column exists");
        if let (Some(first), Some(last)) = (known.iter().min(), known.iter().max()) {
            facts.push(("first", cell_text(df, first.1, index)));
            facts.push(("last", cell_text(df, last.1, index)));
            facts.push(("length", span((last.0 - first.0) as f64 / 1e9)));
            let steps: Vec<f64> = known.windows(2).map(|w| (w[1].0 - w[0].0) as f64 / 1e9).collect();
            if !steps.is_empty() {
                facts.push(("usual step", span(maths::median(&steps))));
                facts.push(("longest gap", span(maths::range(&steps).1)));
            }
        }
    }
    Ok(facts.into_iter().map(|(n, v)| (n.to_string(), v)).collect())
}

/// A number of seconds in the unit that reads best.
fn span(seconds: f64) -> String {
    let (size, unit) = match seconds.abs() {
        s if s >= 172_800.0 => (86_400.0, "days"),
        s if s >= 7200.0 => (3600.0, "h"),
        s if s >= 120.0 => (60.0, "min"),
        _ => (1.0, "s"),
    };
    format!("{} {unit}", short_number((seconds / size * 1000.0).round() / 1000.0))
}

/// A small histogram out of block characters: two rows of text, high bars
/// use both.
pub fn text_histogram(values: &[f64], width: usize) -> [String; 2] {
    const BLOCKS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let (_, counts) = maths::histogram(values, Some(width.max(1)));
    let most = counts.iter().copied().max().unwrap_or(0).max(1);
    let mut rows = [String::new(), String::new()];
    for n in counts {
        // Any bar with something in it stays visible.
        let height = (n * 16).div_ceil(most);
        rows[0].push(BLOCKS[height.saturating_sub(8)]);
        rows[1].push(BLOCKS[height.min(8)]);
    }
    rows
}

// ----------------------------------------------------------------- HTML

/// `<`, `&` and quotes in the data must not turn into HTML.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

const STYLE: &str = "
:root { color-scheme: light dark; --line: #8884; --bar: #3b82c4; }
body { font: 16px/1.5 system-ui, sans-serif; max-width: 70rem; margin: auto; padding: 1rem; }
h1 { margin-bottom: 0; } h2 { margin-top: 2.5rem; }
.scroll { overflow-x: auto; }
table { border-collapse: collapse; font-size: .875rem; }
th, td { padding: .25rem .6rem; border-bottom: 1px solid var(--line); text-align: left; white-space: nowrap; }
.cards { display: grid; grid-template-columns: repeat(auto-fill, minmax(17rem, 1fr)); gap: 1rem; }
.card { border: 1px solid var(--line); border-radius: .5rem; padding: .75rem 1rem; break-inside: avoid; }
.card h3 { margin: 0 0 .5rem; overflow-wrap: anywhere; }
.card table { width: 100%; } .card td:last-child { text-align: right; white-space: normal; overflow-wrap: anywhere; }
svg { width: 100%; height: 5rem; fill: var(--bar); }
.corr td:not(:first-child) { text-align: right; color: #111; }
";

/// One page without scripts or links to other sites, so it is safe to open
/// anywhere and prints well.
pub fn html(view: &View, title: &str) -> Result<String, String> {
    let df = &view.df;
    let copies = table::repeated(df).iter().filter(|r| **r).count();
    let mut out = String::new();
    // Writing to a String can't fail, so the results are ignored.
    let _ = write!(
        out,
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{t}</title><style>{STYLE}</style></head><body>\n<h1>{t}</h1>\n\
         <p>{} rows, {} columns, {copies} repeated rows</p>\n",
        df.height(),
        df.width(),
        t = escape(title),
    );
    if !view.steps.is_empty() {
        out += "<h2>What was done to the data</h2>\n<ol>";
        for s in &view.steps {
            let _ = write!(out, "<li>{} {} <small>{}</small></li>", s.name, escape(&s.args), escape(&s.columns.join(", ")));
        }
        out += "</ol>\n";
    }
    if !view.marks.is_empty() {
        out += "<h2>Outliers</h2>\n<ul>";
        for m in &view.marks {
            let n = table::flags(df, &m.flag).iter().filter(|f| **f).count();
            let _ = write!(out, "<li>{}: {n} rows</li>", escape(&m.score));
        }
        out += "</ul>\n";
    }

    out += "<h2>Overview</h2>\n";
    html_table(&mut out, &table::overview(df)?);

    out += "<h2>Columns</h2>\n<div class=\"cards\">\n";
    for name in df.get_column_names() {
        let _ = write!(out, "<div class=\"card\"><h3>{}</h3>", escape(name));
        if table::is_number(df, name) {
            svg_histogram(&mut out, &table::numbers(df, name)?);
        }
        out += "<table>";
        let mut facts = describe(df, name)?;
        if !table::is_number(df, name) && !table::is_time(df, name) {
            facts.extend(table::value_counts(df, name)?.into_iter().take(5).map(|(v, n)| (format!("“{v}”"), n.to_string())));
        }
        for (fact, value) in facts {
            let _ = write!(out, "<tr><td>{}</td><td>{}</td></tr>", escape(&fact), escape(&value));
        }
        out += "</table></div>\n";
    }
    out += "</div>\n";

    let names = view.chosen_columns();
    if names.len() >= 2 {
        out += "<h2>Correlation</h2>\n<div class=\"scroll\"><table class=\"corr\"><tr><th></th>";
        names.iter().for_each(|n| out += &format!("<th>{}</th>", escape(n)));
        out += "</tr>\n";
        for (name, row) in names.iter().zip(table::correlation(df, &names)?) {
            let _ = write!(out, "<tr><td>{}</td>", escape(name));
            for r in row {
                if r.is_finite() {
                    let (hue, light) = (if r > 0.0 { 12 } else { 210 }, 96.0 - 36.0 * r.abs());
                    let _ = write!(out, "<td style=\"background:hsl({hue} 80% {light:.0}%)\">{r:.2}</td>");
                } else {
                    out += "<td style=\"background:#ddd\">-</td>";
                }
            }
            out += "</tr>\n";
        }
        out += "</table></div>\n";
    }
    out += "</body></html>\n";
    Ok(out)
}

fn html_table(out: &mut String, df: &DataFrame) {
    *out += "<div class=\"scroll\"><table><tr>";
    df.get_column_names().iter().for_each(|n| *out += &format!("<th>{}</th>", escape(n)));
    *out += "</tr>\n";
    for r in 0..df.height() {
        *out += "<tr>";
        (0..df.width()).for_each(|c| *out += &format!("<td>{}</td>", escape(&cell_text(df, r, c))));
        *out += "</tr>\n";
    }
    *out += "</table></div>\n";
}

fn svg_histogram(out: &mut String, values: &[f64]) {
    let (_, counts) = maths::histogram(values, Some(30));
    let most = counts.iter().copied().max().unwrap_or(0).max(1) as f64;
    *out += "<svg viewBox=\"0 0 300 80\" preserveAspectRatio=\"none\" role=\"img\" aria-label=\"histogram\">";
    for (i, n) in counts.into_iter().enumerate() {
        let h = n as f64 / most * 80.0;
        let _ = write!(out, "<rect x=\"{}\" y=\"{:.1}\" width=\"9\" height=\"{h:.1}\"/>", i * 10, 80.0 - h);
    }
    *out += "</svg>";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_cannot_inject_html() {
        let df = table::build(vec![
            table::from_text("<b>name</b>", vec!["<script>alert(1)</script>".into(), "x".into()]),
            table::from_numbers("v", vec![1.0, 2.0]),
        ])
        .unwrap();
        let page = html(&View::new(df), "a & <i>b</i>.csv").unwrap();
        assert!(!page.contains("<script") && !page.contains("<b>name") && !page.contains("<i>b"));
        assert!(page.contains("&lt;script&gt;"));
    }

    #[test]
    fn descriptions() {
        let df = table::build(vec![table::from_numbers("v", vec![1.0, 2.0, 3.0, f64::NAN])]).unwrap();
        let facts = describe(&df, "v").unwrap();
        let get = |n: &str| facts.iter().find(|f| f.0 == n).unwrap().1.clone();
        assert_eq!((get("mean"), get("missing"), get("unique")), ("2".into(), "1 (25.0%)".into(), "3".into()));
        assert_eq!(span(90.0), "90 s");
        assert_eq!(span(5400.0), "90 min");
    }

    #[test]
    fn text_histogram_shows_small_bars() {
        let mut v = vec![0.0; 1000];
        v.push(10.0);
        let [top, bottom] = text_histogram(&v, 10);
        assert_eq!((top.chars().count(), bottom.chars().count()), (10, 10));
        assert_eq!(bottom.chars().last(), Some('▁'));
        assert_eq!(top.chars().next(), Some('█'));
    }
}

//! Finding unusual values. Every method gives each row a score and a yes/no.
//! Rows with missing values get neither.

use crate::maths::{self, Matrix, Rng};

pub struct Outliers {
    pub scores: Vec<f64>,
    pub flags: Vec<Option<bool>>,
}

impl Outliers {
    /// Flag every row where `is_outlier(score)`.
    fn from_scores(scores: Vec<f64>, is_outlier: impl Fn(f64) -> bool) -> Self {
        let flags = scores.iter().map(|&s| (!s.is_nan()).then(|| is_outlier(s))).collect();
        Outliers { scores, flags }
    }

    pub fn count(&self) -> usize {
        self.flags.iter().filter(|f| **f == Some(true)).count()
    }
}

const CONSTANT: &str = "every value is the same, so nothing can stand out";

// ------------------------------------------------------------ one column

/// How many standard deviations a value is from the mean.
pub fn z_score(values: &[f64], limit: f64) -> Result<Outliers, String> {
    if maths::is_constant(values) {
        return Err(CONSTANT.into());
    }
    let (mean, std) = (maths::mean(values), maths::std(values));
    let scores = values.iter().map(|v| (v - mean) / std).collect();
    Ok(Outliers::from_scores(scores, |s| s.abs() > limit))
}

/// Like the z-score, but with the median and the median absolute deviation,
/// so the outliers themselves can't hide by shifting the average.
pub fn robust_z(values: &[f64], limit: f64) -> Result<Outliers, String> {
    if maths::is_constant(values) {
        return Err(CONSTANT.into());
    }
    let median = maths::median(values);
    let away: Vec<f64> = values.iter().map(|v| (v - median).abs()).collect();
    let mad = maths::median(&away);
    if mad == 0.0 {
        return Err("over half of the values are the same; use zscore or iqr instead".into());
    }
    // 0.6745 makes this comparable to a normal z-score.
    let scores = values.iter().map(|v| 0.6745 * (v - median) / mad).collect();
    Ok(Outliers::from_scores(scores, |s| s.abs() > limit))
}

/// Box-plot rule. The score is the distance outside the middle half of the
/// data, counted in box heights (0 = inside the box).
pub fn iqr(values: &[f64], limit: f64) -> Result<Outliers, String> {
    let sorted = maths::sorted(values);
    let (q1, q3) = (maths::quantile(&sorted, 0.25), maths::quantile(&sorted, 0.75));
    let height = q3 - q1;
    if height.is_nan() || height <= 0.0 {
        return Err("the middle half of the values are all the same; use zscore instead".into());
    }
    let scores = values
        .iter()
        .map(|&v| if v > q3 { (v - q3) / height } else if v < q1 { (v - q1) / height } else { v * 0.0 })
        .collect();
    Ok(Outliers::from_scores(scores, |s| s.abs() > limit))
}

/// Compare each value with the `window` rows before it (not including it).
/// This finds spikes while ignoring slow changes such as a warm-up.
///
/// In flat stretches the usual spread is close to zero, and then every tiny
/// wobble would count. So the spread is never taken as less than 5 % of the
/// spread of the whole column.
pub fn rolling_z(values: &[f64], window: usize, limit: f64) -> Result<Outliers, String> {
    if maths::is_constant(values) {
        return Err(CONSTANT.into());
    }
    let least = 0.05 * maths::std(values);
    let means = maths::rolling(values, window, maths::Roll::Mean);
    let stds = maths::rolling(values, window, maths::Roll::Std);
    let scores = (0..values.len())
        .map(|i| if i == 0 { f64::NAN } else { (values[i] - means[i - 1]) / stds[i - 1].max(least) })
        // `max` ignores NaN, so rows without a full window are caught by the mean.
        .collect();
    Ok(Outliers::from_scores(scores, |s| s.abs() > limit))
}

// --------------------------------------------------------- many columns

/// Distance from the centre that takes correlation into account: a row where
/// one column breaks away from the ones it normally follows scores high.
pub fn mahalanobis(columns: &[Vec<f64>]) -> Result<Outliers, String> {
    let (rows, scaled) = maths::standard_rows(columns);
    if rows.len() <= columns.len() {
        return Err(format!("needs more than {} complete rows, found {}", columns.len(), rows.len()));
    }
    let mut m = maths::covariance(&scaled);
    // Columns that move almost together make the matrix impossible to invert;
    // a little extra on the diagonal keeps it stable.
    for (i, row) in m.iter_mut().enumerate() {
        row[i] += 0.01;
    }
    let inverse = maths::invert(&m).ok_or("these columns can't be combined")?;
    let mut scores = vec![f64::NAN; columns[0].len()];
    for (row, &r) in scaled.iter().zip(&rows) {
        let sum: f64 = (0..row.len())
            .map(|i| row[i] * inverse[i].iter().zip(row).map(|(a, b)| a * b).sum::<f64>())
            .sum();
        scores[r] = sum.max(0.0).sqrt();
    }
    // If the data is bell-shaped, 1 row in 1000 is further out than this
    // (chi-square quantile, Wilson-Hilferty approximation).
    let k = columns.len() as f64;
    let c = 2.0 / (9.0 * k);
    let limit = (k * (1.0 - c + maths::normal_quantile(0.999) * c.sqrt()).powi(3)).sqrt();
    Ok(Outliers::from_scores(scores, |s| s > limit))
}

const TREES: usize = 100;
const SAMPLE: usize = 256;

enum Node {
    Leaf { depth: f64 },
    Split { column: usize, at: f64, left: usize, right: usize },
}

/// Isolation forest (Liu, Ting & Zhou, 2008). Random splits separate an
/// unusual row from the rest after only a few steps, so a short path through
/// the trees means "unusual". Scores go from 0 to 1; about 0.5 is normal.
pub fn isolation_forest(columns: &[Vec<f64>], limit: f64) -> Result<Outliers, String> {
    let height = columns.first().map_or(0, Vec::len);
    let rows: Vec<usize> = (0..height).filter(|&r| columns.iter().all(|c| c[r].is_finite())).collect();
    if rows.len() < 8 {
        return Err(format!("needs at least 8 complete rows, found {}", rows.len()));
    }
    let size = rows.len().min(SAMPLE);
    let max_depth = (size as f64).log2().ceil() as usize;
    let mut rng = Rng::new(42);
    let trees: Vec<Vec<Node>> = (0..TREES)
        .map(|_| {
            let mut sample = pick(&rows, size, &mut rng);
            let mut tree = Vec::new();
            grow(&mut tree, columns, &mut sample, 0, max_depth, &mut rng);
            tree
        })
        .collect();

    let usual = average_path(size);
    let score = |row: usize| {
        let total: f64 = trees.iter().map(|t| path_length(t, columns, row)).sum();
        2f64.powf(-(total / TREES as f64) / usual)
    };
    // Scoring goes through every tree for every row, so share it out.
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
    let chunk = rows.len().div_ceil(workers);
    let mut scores = vec![f64::NAN; height];
    std::thread::scope(|scope| {
        let score = &score;
        let jobs: Vec<_> = rows
            .chunks(chunk)
            .map(|part| (part, scope.spawn(move || part.iter().map(|&r| score(r)).collect::<Vec<f64>>())))
            .collect();
        for (part, job) in jobs {
            let done = job.join().expect("scoring does not panic");
            part.iter().zip(done).for_each(|(&r, s)| scores[r] = s);
        }
    });
    Ok(Outliers::from_scores(scores, |s| s > limit))
}

/// `n` different rows, in random order.
fn pick(rows: &[usize], n: usize, rng: &mut Rng) -> Vec<usize> {
    let mut all = rows.to_vec();
    for i in 0..n {
        let j = i + rng.below(all.len() - i);
        all.swap(i, j);
    }
    all.truncate(n);
    all
}

/// Add the node for these rows, and everything below it. Returns its index.
fn grow(tree: &mut Vec<Node>, columns: &[Vec<f64>], rows: &mut [usize], depth: usize, max: usize, rng: &mut Rng) -> usize {
    let me = tree.len();
    tree.push(Node::Leaf { depth: depth as f64 + average_path(rows.len()) });
    if depth >= max || rows.len() <= 1 {
        return me;
    }
    // Only columns that still differ within these rows can be split.
    let ranges: Vec<(usize, f64, f64)> = (0..columns.len())
        .filter_map(|c| {
            let (lo, hi) = rows.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &r| {
                (lo.min(columns[c][r]), hi.max(columns[c][r]))
            });
            (hi > lo).then_some((c, lo, hi))
        })
        .collect();
    if ranges.is_empty() {
        return me;
    }
    let (column, lo, hi) = ranges[rng.below(ranges.len())];
    let at = lo + rng.unit() * (hi - lo);
    // Rows <= `at` go left. The largest value is always > `at`, so neither
    // side is empty.
    let mut middle = 0;
    for i in 0..rows.len() {
        if columns[column][rows[i]] <= at {
            rows.swap(i, middle);
            middle += 1;
        }
    }
    if middle == rows.len() {
        return me; // the range is too small for a number in between
    }
    let (a, b) = rows.split_at_mut(middle);
    let left = grow(tree, columns, a, depth + 1, max, rng);
    let right = grow(tree, columns, b, depth + 1, max, rng);
    tree[me] = Node::Split { column, at, left, right };
    me
}

fn path_length(tree: &[Node], columns: &[Vec<f64>], row: usize) -> f64 {
    let mut i = 0;
    loop {
        match tree[i] {
            Node::Leaf { depth } => return depth,
            Node::Split { column, at, left, right } => i = if columns[column][row] <= at { left } else { right },
        }
    }
}

/// The average number of splits needed to single out one of `n` rows.
fn average_path(n: usize) -> f64 {
    match n {
        0 | 1 => 0.0,
        2 => 1.0,
        _ => {
            let n = n as f64;
            2.0 * ((n - 1.0).ln() + std::f64::consts::EULER_GAMMA) - 2.0 * (n - 1.0) / n
        }
    }
}

/// Columns worth comparing: constant ones say nothing about any row.
pub fn useful(columns: &Matrix) -> Vec<bool> {
    columns.iter().map(|c| !maths::is_constant(c)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAN: f64 = f64::NAN;

    /// Bell-shaped values with a fixed seed.
    fn noise(n: usize, seed: u64) -> Vec<f64> {
        let mut rng = Rng::new(seed);
        (0..n).map(|_| maths::normal_quantile(rng.unit().clamp(1e-6, 1.0 - 1e-6))).collect()
    }

    fn found(o: &Outliers) -> Vec<usize> {
        (0..o.flags.len()).filter(|&i| o.flags[i] == Some(true)).collect()
    }

    #[test]
    fn single_column_methods_find_the_planted_value() {
        let mut v: Vec<f64> = (0..100).map(|i| 20.0 + (i % 7) as f64 * 0.1).collect();
        v[40] = 60.0;
        v[50] = NAN;
        for o in [z_score(&v, 3.0), robust_z(&v, 3.5), iqr(&v, 1.5), rolling_z(&v, 10, 3.0)] {
            let o = o.unwrap();
            assert_eq!(found(&o), [40]);
            assert_eq!(o.flags[50], None);
            assert!(o.scores[50].is_nan());
        }
    }

    #[test]
    fn robust_score_sees_a_group_that_hides_from_the_z_score() {
        let mut v: Vec<f64> = (0..40).map(|i| (i % 5) as f64).collect();
        v.extend([100.0; 8]);
        assert_eq!(z_score(&v, 3.0).unwrap().count(), 0);
        assert_eq!(robust_z(&v, 3.5).unwrap().count(), 8);
    }

    #[test]
    fn constant_columns_are_refused() {
        let v = [100.0; 20];
        assert!(z_score(&v, 3.0).is_err() && robust_z(&v, 3.5).is_err());
        assert!(iqr(&v, 1.5).is_err() && rolling_z(&v, 5, 3.0).is_err());
        assert_eq!(useful(&vec![v.to_vec(), vec![1.0, 2.0]]), [false, true]);
    }

    #[test]
    fn warm_up_is_normal_for_the_rolling_score_but_a_spike_is_not() {
        // Heats up for 60 rows, then stays flat with one spike.
        let mut v: Vec<f64> = (0..300).map(|i| 25.0 + (i.min(60) as f64) * 4.0 + (i % 3) as f64 * 0.1).collect();
        v[200] += 90.0;
        assert_eq!(found(&rolling_z(&v, 20, 3.0).unwrap()), [200]);
        // The plain score flags part of the warm-up.
        assert!(found(&z_score(&v, 3.0).unwrap()).iter().any(|&i| i < 60));
    }

    #[test]
    fn combined_methods_find_a_broken_relationship() {
        // Two columns that move together. In row 123 each value is ordinary
        // by itself, but the combination is not.
        let a = noise(500, 1);
        let small = noise(500, 2);
        let mut b: Vec<f64> = a.iter().zip(&small).map(|(x, e)| x + 0.1 * e).collect();
        let mut a = a;
        (a[123], b[123]) = (1.5, -1.5);
        let m = mahalanobis(&[a.clone(), b.clone()]).unwrap();
        assert!(m.flags[123] == Some(true));
        assert!(m.count() < 10, "{}", m.count());
        assert!(z_score(&a, 3.0).unwrap().flags[123] == Some(false));
    }

    #[test]
    fn isolation_forest_ranks_planted_rows_first() {
        let mut columns = vec![noise(1000, 3), noise(1000, 4), noise(1000, 5)];
        for (row, value) in [(10, 8.0), (500, -9.0), (990, 10.0)] {
            columns.iter_mut().for_each(|c| c[row] = value);
        }
        columns[0][700] = NAN;
        let o = isolation_forest(&columns, 0.6).unwrap();
        let mut order: Vec<usize> = (0..1000).filter(|&i| i != 700).collect();
        order.sort_by(|&i, &j| o.scores[j].total_cmp(&o.scores[i]));
        let mut top = order[..3].to_vec();
        top.sort();
        assert_eq!(top, [10, 500, 990]);
        assert!(top.iter().all(|&i| o.flags[i] == Some(true)));
        assert!(o.count() < 50, "{}", o.count());
        assert_eq!(o.flags[700], None);
        assert!(o.scores.iter().all(|s| s.is_nan() || (0.0..=1.0).contains(s)));
        // Same data, same answer.
        assert_eq!(isolation_forest(&columns, 0.6).unwrap().scores[10], o.scores[10]);
    }

    #[test]
    fn isolation_forest_copes_with_identical_rows() {
        let o = isolation_forest(&[vec![5.0; 50]], 0.6).unwrap();
        assert_eq!(o.count(), 0);
        assert!(isolation_forest(&[vec![1.0; 3]], 0.6).is_err());
    }

    #[test]
    fn average_path_matches_the_paper() {
        assert_eq!(average_path(2), 1.0);
        assert!((average_path(256) - 10.244_770_9).abs() < 1e-4);
    }
}

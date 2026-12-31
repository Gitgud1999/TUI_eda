//! Plain maths on slices of numbers. Nothing here knows about tables, files
//! or the screen. A missing value is always `NaN`, and results that can't be
//! computed are `NaN` too.

/// The values that are not missing.
pub fn valid(values: &[f64]) -> Vec<f64> {
    values.iter().copied().filter(|v| v.is_finite()).collect()
}

/// The values that are not missing, smallest first.
pub fn sorted(values: &[f64]) -> Vec<f64> {
    let mut v = valid(values);
    v.sort_by(f64::total_cmp);
    v
}

pub fn mean(values: &[f64]) -> f64 {
    let (mut sum, mut n) = (0.0, 0usize);
    for v in values.iter().filter(|v| v.is_finite()) {
        sum += v;
        n += 1;
    }
    if n == 0 { f64::NAN } else { sum / n as f64 }
}

/// Sample standard deviation (divides by n - 1).
pub fn std(values: &[f64]) -> f64 {
    let m = mean(values);
    let (mut sum, mut n) = (0.0, 0usize);
    for v in values.iter().filter(|v| v.is_finite()) {
        sum += (v - m) * (v - m);
        n += 1;
    }
    if n < 2 { f64::NAN } else { (sum / (n - 1) as f64).sqrt() }
}

/// True if the spread is only rounding noise, such as a column of all 0.1.
pub fn is_constant(values: &[f64]) -> bool {
    let (lo, hi) = range(values);
    lo.is_nan() || hi - lo <= 1e-12 * lo.abs().max(hi.abs())
}

/// Smallest and largest value; NaN if there are none.
pub fn range(values: &[f64]) -> (f64, f64) {
    values.iter().filter(|v| v.is_finite()).fold((f64::NAN, f64::NAN), |(lo, hi), &v| (lo.min(v), hi.max(v)))
}

/// Quantile of already sorted values, with linear interpolation.
pub fn quantile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let pos = q.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let (lo, hi) = (pos.floor() as usize, pos.ceil() as usize);
    sorted[lo] + (sorted[hi] - sorted[lo]) * (pos - lo as f64)
}

pub fn median(values: &[f64]) -> f64 {
    quantile(&sorted(values), 0.5)
}

/// 0 = symmetric, positive = long tail to the right.
pub fn skew(values: &[f64]) -> f64 {
    let v = valid(values);
    if v.len() < 3 || is_constant(&v) {
        return f64::NAN;
    }
    let (n, m) = (v.len() as f64, mean(&v));
    let m2 = v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / n;
    let m3 = v.iter().map(|x| (x - m).powi(3)).sum::<f64>() / n;
    m3 / m2.powf(1.5)
}

// ------------------------------------------------------------ transforms

#[derive(Clone, Copy, PartialEq)]
pub enum Roll {
    Mean,
    Median,
    Std,
}

/// Rolling value over the current row and the `window - 1` rows before it.
/// Missing until the window is full, or if over half of it is missing.
pub fn rolling(values: &[f64], window: usize, kind: Roll) -> Vec<f64> {
    (0..values.len())
        .map(|i| {
            if window == 0 || i + 1 < window {
                return f64::NAN;
            }
            let part = &values[i + 1 - window..=i];
            if part.iter().filter(|v| v.is_finite()).count() * 2 < window {
                return f64::NAN;
            }
            match kind {
                Roll::Mean => mean(part),
                Roll::Median => median(part),
                Roll::Std => std(part),
            }
        })
        .collect()
}

/// Running total. A missing row stays missing but doesn't stop the total.
pub fn cumsum(values: &[f64]) -> Vec<f64> {
    let mut total = 0.0;
    values
        .iter()
        .map(|v| {
            if v.is_finite() {
                total += v;
                total
            } else {
                f64::NAN
            }
        })
        .collect()
}

pub fn diff(values: &[f64]) -> Vec<f64> {
    step(values, |before, now| now - before)
}

/// Change from the row before, in percent. Missing after a zero.
pub fn pct_change(values: &[f64]) -> Vec<f64> {
    step(values, |before, now| if before == 0.0 { f64::NAN } else { (now - before) / before.abs() * 100.0 })
}

fn step(values: &[f64], f: impl Fn(f64, f64) -> f64) -> Vec<f64> {
    (0..values.len()).map(|i| if i == 0 { f64::NAN } else { f(values[i - 1], values[i]) }).collect()
}

/// Rescale to 0..1. A constant column becomes missing.
pub fn min_max(values: &[f64]) -> Vec<f64> {
    if is_constant(values) {
        return vec![f64::NAN; values.len()];
    }
    let (lo, hi) = range(values);
    values.iter().map(|v| (v - lo) / (hi - lo)).collect()
}

pub fn fill_forward(values: &[f64]) -> Vec<f64> {
    let mut last = f64::NAN;
    values
        .iter()
        .map(|&v| {
            if v.is_finite() {
                last = v;
            }
            last
        })
        .collect()
}

/// Straight lines across gaps. Gaps at the very start or end stay missing.
pub fn fill_linear(values: &[f64]) -> Vec<f64> {
    let mut out = values.to_vec();
    let known: Vec<usize> = (0..values.len()).filter(|&i| values[i].is_finite()).collect();
    for pair in known.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        for (i, gap) in out.iter_mut().enumerate().take(b).skip(a + 1) {
            *gap = values[a] + (values[b] - values[a]) * (i - a) as f64 / (b - a) as f64;
        }
    }
    out
}

// ------------------------------------------------------------- relations

/// Pearson correlation over the rows where both values are present.
pub fn pearson(a: &[f64], b: &[f64]) -> f64 {
    let (x, y) = pairs(a, b);
    if x.len() < 3 || is_constant(&x) || is_constant(&y) {
        return f64::NAN;
    }
    let (mx, my) = (mean(&x), mean(&y));
    let (mut xy, mut xx, mut yy) = (0.0, 0.0, 0.0);
    for (p, q) in x.iter().zip(&y) {
        xy += (p - mx) * (q - my);
        xx += (p - mx).powi(2);
        yy += (q - my).powi(2);
    }
    (xy / (xx * yy).sqrt()).clamp(-1.0, 1.0)
}

/// The rows where both values are present.
pub fn pairs(a: &[f64], b: &[f64]) -> (Vec<f64>, Vec<f64>) {
    a.iter().zip(b).filter(|(x, y)| x.is_finite() && y.is_finite()).map(|(x, y)| (*x, *y)).unzip()
}

pub struct Fit {
    pub slope: f64,
    pub intercept: f64,
    pub r2: f64,
}

/// Least-squares straight line.
pub fn linear_fit(a: &[f64], b: &[f64]) -> Option<Fit> {
    let (x, y) = pairs(a, b);
    if x.len() < 2 || is_constant(&x) {
        return None;
    }
    let (mx, my) = (mean(&x), mean(&y));
    let xy: f64 = x.iter().zip(&y).map(|(p, q)| (p - mx) * (q - my)).sum();
    let xx: f64 = x.iter().map(|p| (p - mx).powi(2)).sum();
    let slope = xy / xx;
    let r = pearson(&x, &y);
    Some(Fit { slope, intercept: my - slope * mx, r2: r * r })
}

/// Correlation of a series with itself, shifted by 0, 1, 2 ... rows.
pub fn autocorr(values: &[f64], max_lag: usize) -> Vec<f64> {
    let m = mean(values);
    let v: Vec<f64> = values.iter().map(|x| if x.is_finite() { x - m } else { 0.0 }).collect();
    let total: f64 = v.iter().map(|x| x * x).sum();
    if is_constant(values) || total == 0.0 {
        return Vec::new();
    }
    (0..=max_lag.min(v.len() - 1))
        .map(|lag| v.iter().zip(&v[lag..]).map(|(a, b)| a * b).sum::<f64>() / total)
        .collect()
}

pub struct Parts {
    pub trend: Vec<f64>,
    pub season: Vec<f64>,
    pub rest: Vec<f64>,
}

/// Split a series into trend + repeating pattern + rest.
pub fn decompose(values: &[f64], period: usize) -> Parts {
    let n = values.len();
    let half = period / 2;
    // Centred moving average. With an even period the two end rows count half.
    let trend: Vec<f64> = (0..n)
        .map(|i| {
            if i < half || i + half >= n {
                return f64::NAN;
            }
            let part = &values[i - half..=i + half];
            if period % 2 == 1 {
                part.iter().sum::<f64>() / period as f64
            } else {
                let ends = (part[0] + part[period]) / 2.0;
                (part[1..period].iter().sum::<f64>() + ends) / period as f64
            }
        })
        .collect();
    let mut pattern: Vec<f64> = (0..period)
        .map(|p| {
            let same: Vec<f64> = (p..n).step_by(period).map(|i| values[i] - trend[i]).collect();
            mean(&same)
        })
        .collect();
    let centre = mean(&pattern);
    pattern.iter_mut().for_each(|p| *p -= centre);
    let season: Vec<f64> = (0..n).map(|i| pattern[i % period]).collect();
    let rest = (0..n).map(|i| values[i] - trend[i] - season[i]).collect();
    Parts { trend, season, rest }
}

/// The most likely length of a repeating pattern: the highest peak in the
/// autocorrelation, after removing the straight-line trend.
pub fn find_period(values: &[f64]) -> Option<usize> {
    let x: Vec<f64> = (0..values.len()).map(|i| i as f64).collect();
    let fit = linear_fit(&x, values)?;
    let flat: Vec<f64> = values.iter().zip(&x).map(|(v, i)| v - fit.slope * i - fit.intercept).collect();
    let max_lag = (values.len() / 3).min(2000);
    let ac = autocorr(&flat, max_lag);
    (2..ac.len().saturating_sub(1))
        .filter(|&i| ac[i] > 0.2 && ac[i] > ac[i - 1] && ac[i] >= ac[i + 1])
        .max_by(|&a, &b| ac[a].total_cmp(&ac[b]))
}

// ---------------------------------------------------------- distributions

/// Bin edges and counts. Without `bins` the Freedman-Diaconis rule decides.
pub fn histogram(values: &[f64], bins: Option<usize>) -> (Vec<f64>, Vec<usize>) {
    let v = sorted(values);
    if v.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let (mut lo, mut hi) = (v[0], v[v.len() - 1]);
    if is_constant(&v) {
        let pad = (lo.abs() * 0.01).max(0.5);
        (lo, hi) = (lo - pad, hi + pad);
    }
    let bins = bins.unwrap_or_else(|| {
        let iqr = quantile(&v, 0.75) - quantile(&v, 0.25);
        let width = 2.0 * iqr / (v.len() as f64).cbrt();
        let by_iqr = if width > 0.0 { ((hi - lo) / width).ceil() } else { 0.0 };
        let sturges = (v.len() as f64).log2().ceil() + 1.0;
        by_iqr.max(sturges).clamp(1.0, 100.0) as usize
    });
    let width = (hi - lo) / bins as f64;
    let edges = (0..=bins).map(|i| lo + width * i as f64).collect();
    let mut counts = vec![0; bins];
    for x in v {
        counts[(((x - lo) / width) as usize).min(bins - 1)] += 1;
    }
    (edges, counts)
}

/// Smooth density curve (Gaussian kernel, Silverman's bandwidth).
pub fn density(values: &[f64], points: usize) -> (Vec<f64>, Vec<f64>) {
    let all = sorted(values);
    if all.len() < 2 || is_constant(&all) {
        return (Vec::new(), Vec::new());
    }
    let iqr = quantile(&all, 0.75) - quantile(&all, 0.25);
    let spread = if iqr > 0.0 { std(&all).min(iqr / 1.34) } else { std(&all) };
    let width = 0.9 * spread * (all.len() as f64).powf(-0.2);
    // A few thousand evenly picked values give the same curve much faster.
    let keep = all.len().min(4000);
    let v: Vec<f64> = (0..keep).map(|i| all[i * all.len() / keep]).collect();
    let (lo, hi) = (all[0] - 3.0 * width, all[all.len() - 1] + 3.0 * width);
    let scale = 1.0 / (v.len() as f64 * width * (2.0 * std::f64::consts::PI).sqrt());
    let xs: Vec<f64> = (0..points).map(|i| lo + (hi - lo) * i as f64 / (points - 1) as f64).collect();
    let ys = xs
        .iter()
        .map(|x| scale * v.iter().map(|c| (-0.5 * ((x - c) / width).powi(2)).exp()).sum::<f64>())
        .collect();
    (xs, ys)
}

/// The value below which a standard normal variable falls with chance `p`
/// (Acklam's approximation, error below 1e-8).
pub fn normal_quantile(p: f64) -> f64 {
    const A: [f64; 6] = [
        -3.969683028665376e1, 2.209460984245205e2, -2.759285104469687e2,
        1.38357751867269e2, -3.066479806614716e1, 2.506628277459239,
    ];
    const B: [f64; 5] = [
        -5.447609879822406e1, 1.615858368580409e2, -1.556989798598866e2,
        6.680131188771972e1, -1.328068155288572e1,
    ];
    const C: [f64; 6] = [
        -7.784894002430293e-3, -3.223964580411365e-1, -2.400758277161838,
        -2.549732539343734, 4.374664141464968, 2.938163982698783,
    ];
    const D: [f64; 4] =
        [7.784695709041462e-3, 3.224671290700398e-1, 2.445134137142996, 3.754408661907416];
    let poly = |c: &[f64], x: f64| c.iter().fold(0.0, |sum, k| sum * x + k);
    if p <= 0.0 {
        f64::NEG_INFINITY
    } else if p >= 1.0 {
        f64::INFINITY
    } else if p < 0.02425 {
        let q = (-2.0 * p.ln()).sqrt();
        poly(&C, q) / (poly(&D, q) * q + 1.0)
    } else if p > 1.0 - 0.02425 {
        -normal_quantile(1.0 - p)
    } else {
        let q = p - 0.5;
        let r = q * q;
        poly(&A, r) * q / (poly(&B, r) * r + 1.0)
    }
}

// -------------------------------------------------------------- matrices

pub type Matrix = Vec<Vec<f64>>;

/// Invert by Gauss-Jordan elimination. `None` if it has no inverse.
pub fn invert(m: &Matrix) -> Option<Matrix> {
    let n = m.len();
    let mut a: Matrix = m
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let mut r = row.clone();
            r.extend((0..n).map(|j| if i == j { 1.0 } else { 0.0 }));
            r
        })
        .collect();
    for col in 0..n {
        let best = (col..n).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[best][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, best);
        let pivot = a[col][col];
        a[col].iter_mut().for_each(|v| *v /= pivot);
        let row = a[col].clone();
        for (i, other) in a.iter_mut().enumerate() {
            if i != col {
                let factor = other[col];
                other.iter_mut().zip(&row).for_each(|(v, r)| *v -= factor * r);
            }
        }
    }
    Some(a.into_iter().map(|r| r[n..].to_vec()).collect())
}

/// Eigenvalues (largest first) and matching eigenvectors of a symmetric
/// matrix, by Jacobi rotations.
pub fn eigen(m: &Matrix) -> (Vec<f64>, Matrix) {
    let n = m.len();
    let mut a = m.clone();
    let mut v: Matrix = (0..n).map(|i| (0..n).map(|j| if i == j { 1.0 } else { 0.0 }).collect()).collect();
    for _ in 0..100 {
        let off: f64 = (0..n).flat_map(|i| (0..i).map(move |j| (i, j))).map(|(i, j)| a[i][j].powi(2)).sum();
        if off < 1e-20 {
            break;
        }
        for p in 0..n {
            for q in p + 1..n {
                if a[p][q].abs() < 1e-15 {
                    continue;
                }
                let theta = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
                let sign = if theta < 0.0 { -1.0 } else { 1.0 };
                let t = sign / (theta.abs() + (theta * theta + 1.0).sqrt());
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                for row in a.iter_mut() {
                    (row[p], row[q]) = (c * row[p] - s * row[q], s * row[p] + c * row[q]);
                }
                for k in 0..n {
                    (a[p][k], a[q][k]) = (c * a[p][k] - s * a[q][k], s * a[p][k] + c * a[q][k]);
                }
                for row in v.iter_mut() {
                    (row[p], row[q]) = (c * row[p] - s * row[q], s * row[p] + c * row[q]);
                }
            }
        }
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&i, &j| a[j][j].total_cmp(&a[i][i]));
    let values = order.iter().map(|&i| a[i][i]).collect();
    let vectors = order.iter().map(|&i| v.iter().map(|row| row[i]).collect()).collect();
    (values, vectors)
}

/// Rows without missing values, each column scaled to mean 0 and std 1.
/// Returns the row numbers and the scaled rows.
pub fn standard_rows(columns: &[Vec<f64>]) -> (Vec<usize>, Matrix) {
    let height = columns.first().map_or(0, Vec::len);
    let rows: Vec<usize> = (0..height).filter(|&r| columns.iter().all(|c| c[r].is_finite())).collect();
    let scale: Vec<(f64, f64)> = columns
        .iter()
        .map(|c| {
            let used: Vec<f64> = rows.iter().map(|&r| c[r]).collect();
            (mean(&used), if is_constant(&used) { 1.0 } else { std(&used) })
        })
        .collect();
    let scaled = rows
        .iter()
        .map(|&r| columns.iter().zip(&scale).map(|(c, (m, s))| (c[r] - m) / s).collect())
        .collect();
    (rows, scaled)
}

/// Covariance of rows whose columns already have mean 0.
pub fn covariance(rows: &Matrix) -> Matrix {
    let n = rows.first().map_or(0, Vec::len);
    let mut m = vec![vec![0.0; n]; n];
    for row in rows {
        for i in 0..n {
            for j in 0..=i {
                m[i][j] += row[i] * row[j];
            }
        }
    }
    let d = rows.len().saturating_sub(1).max(1) as f64;
    for i in 0..n {
        for j in 0..=i {
            m[i][j] /= d;
            m[j][i] = m[i][j];
        }
    }
    m
}

/// Principal components. Returns one column per component and the share of
/// the total variance each one explains.
pub fn pca(columns: &[Vec<f64>], keep: usize) -> (Vec<Vec<f64>>, Vec<f64>) {
    let height = columns.first().map_or(0, Vec::len);
    let (rows, scaled) = standard_rows(columns);
    let (values, vectors) = eigen(&covariance(&scaled));
    let total: f64 = values.iter().sum();
    let keep = keep.min(values.len());
    let mut out = vec![vec![f64::NAN; height]; keep];
    for (axis, column) in vectors.iter().zip(out.iter_mut()) {
        for (row, &r) in scaled.iter().zip(&rows) {
            column[r] = row.iter().zip(axis).map(|(a, b)| a * b).sum();
        }
    }
    (out, values[..keep].iter().map(|v| v / total).collect())
}

/// K-means clusters, numbered from 1 (biggest cluster first).
/// Rows with missing values get none. In a big table the centres are found
/// with an even sample of the rows; every row still gets its nearest centre.
pub fn kmeans(columns: &[Vec<f64>], k: usize) -> Vec<Option<i64>> {
    let mut out = vec![None; columns.first().map_or(0, Vec::len)];
    let (rows, all) = standard_rows(columns);
    if all.is_empty() || k == 0 {
        return out;
    }
    let used = all.len().min(20_000);
    let points: Matrix = (0..used).map(|i| all[i * all.len() / used].clone()).collect();
    let distance = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum::<f64>();
    let nearest_centre = |centres: &Matrix, p: &[f64]| {
        centres
            .iter()
            .enumerate()
            .map(|(i, c)| (i, distance(p, c)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .expect("at least one centre")
    };
    let mut rng = Rng::new(42);
    let mut best: Option<(f64, Matrix)> = None;
    for _ in 0..5 {
        // k-means++: start with centres that are far apart.
        let mut centres = vec![points[rng.below(points.len())].clone()];
        let mut nearest: Vec<f64> = points.iter().map(|p| distance(p, &centres[0])).collect();
        while centres.len() < k {
            let total: f64 = nearest.iter().sum();
            if total <= 0.0 {
                break; // fewer different rows than clusters
            }
            let mut left = rng.unit() * total;
            let pick = nearest.iter().position(|d| { left -= d; left < 0.0 }).unwrap_or(points.len() - 1);
            centres.push(points[pick].clone());
            for (d, p) in nearest.iter_mut().zip(&points) {
                *d = d.min(distance(p, &points[pick]));
            }
        }
        let mut labels = vec![usize::MAX; points.len()];
        let mut error = 0.0;
        for _ in 0..100 {
            let mut changed = false;
            error = 0.0;
            for (label, p) in labels.iter_mut().zip(&points) {
                let (i, d) = nearest_centre(&centres, p);
                error += d;
                changed |= *label != i;
                *label = i;
            }
            if !changed {
                break;
            }
            for (i, centre) in centres.iter_mut().enumerate() {
                let mut sum = vec![0.0; centre.len()];
                let mut n = 0.0;
                for (_, p) in labels.iter().zip(&points).filter(|(l, _)| **l == i) {
                    sum.iter_mut().zip(p).for_each(|(s, v)| *s += v);
                    n += 1.0;
                }
                if n > 0.0 {
                    *centre = sum.into_iter().map(|s| s / n).collect();
                }
            }
        }
        if best.as_ref().is_none_or(|(e, _)| error < *e) {
            best = Some((error, centres));
        }
    }
    let centres = best.expect("five tries were made").1;
    let labels: Vec<usize> = all.iter().map(|p| nearest_centre(&centres, p).0).collect();
    let mut sizes: Vec<(usize, usize)> =
        (0..k).map(|i| (labels.iter().filter(|l| **l == i).count(), i)).collect();
    sizes.sort_by_key(|&(n, i)| (std::cmp::Reverse(n), i));
    for (r, label) in rows.iter().zip(&labels) {
        out[*r] = sizes.iter().position(|(_, i)| i == label).map(|p| p as i64 + 1);
    }
    out
}

/// Small random generator (SplitMix64). The seed is fixed by the caller, so
/// the same data always gives the same answer.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// 0 <= x < 1
    pub fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// A whole number below `n`.
    pub fn below(&mut self, n: usize) -> usize {
        ((self.unit() * n as f64) as usize).min(n.saturating_sub(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAN: f64 = f64::NAN;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn basic_statistics_skip_missing_values() {
        let v = [2.0, 4.0, NAN, 4.0, 4.0, 5.0, 5.0, 7.0, 9.0];
        assert!(close(mean(&v), 5.0));
        assert!(close(std(&v), 2.138089935));
        assert!(close(median(&v), 4.5));
        assert!(close(quantile(&sorted(&v), 0.25), 4.0));
        assert!(close(skew(&v), 0.65625));
        assert!(mean(&[]).is_nan() && std(&[1.0]).is_nan() && median(&[NAN]).is_nan());
    }

    #[test]
    fn transforms() {
        let v = [1.0, 2.0, 4.0, NAN, 8.0];
        assert_eq!(cumsum(&v)[4], 15.0);
        assert_eq!(diff(&v)[1..3], [1.0, 2.0]);
        assert!(diff(&v)[0].is_nan() && diff(&v)[4].is_nan());
        assert_eq!(pct_change(&v)[2], 100.0);
        assert!(pct_change(&[0.0, 5.0])[1].is_nan());
        assert_eq!(fill_forward(&v)[3], 4.0);
        assert_eq!(fill_linear(&v)[3], 6.0);
        assert!(fill_linear(&[NAN, 1.0])[0].is_nan());
        assert_eq!(min_max(&[5.0, 10.0, 15.0]), [0.0, 0.5, 1.0]);
        assert!(min_max(&[5.0, 5.0])[0].is_nan());
        let r = rolling(&v, 2, Roll::Mean);
        assert!(r[0].is_nan());
        assert_eq!(r[1..], [1.5, 3.0, 4.0, 8.0]);
        assert_eq!(rolling(&[1.0, 9.0, 2.0], 3, Roll::Median)[2], 2.0);
    }

    #[test]
    fn correlation_and_line() {
        let x = [1.0, 2.0, 3.0, 4.0];
        let fit = linear_fit(&x, &[3.0, 5.0, 7.0, 9.0]).unwrap();
        assert!(close(fit.slope, 2.0) && close(fit.intercept, 1.0) && close(fit.r2, 1.0));
        assert!(close(pearson(&x, &[4.0, 3.0, 2.0, 1.0]), -1.0));
        assert!(pearson(&x, &[1.0; 4]).is_nan());
    }

    #[test]
    fn normal_quantiles_match_tables() {
        for (p, z) in [(0.5, 0.0), (0.975, 1.959964), (0.999, 3.090232), (0.01, -2.326348)] {
            assert!((normal_quantile(p) - z).abs() < 1e-5, "{p}");
        }
    }

    #[test]
    fn histogram_counts_everything_once() {
        let v: Vec<f64> = (0..1000).map(|i| i as f64).collect();
        let (edges, counts) = histogram(&v, None);
        assert_eq!(counts.iter().sum::<usize>(), 1000);
        assert_eq!(edges.len(), counts.len() + 1);
        assert_eq!(histogram(&[3.0; 7], Some(4)).1.iter().sum::<usize>(), 7);
    }

    #[test]
    fn density_has_area_one() {
        let v: Vec<f64> = (1..500).map(|i| normal_quantile(i as f64 / 500.0)).collect();
        let (x, y) = density(&v, 400);
        let area: f64 = y.iter().sum::<f64>() * (x[1] - x[0]);
        assert!((area - 1.0).abs() < 0.01, "{area}");
    }

    #[test]
    fn inverse_and_eigen() {
        let m = vec![vec![4.0, 1.0], vec![1.0, 3.0]];
        let i = invert(&m).unwrap();
        assert!(close(i[0][0], 3.0 / 11.0) && close(i[0][1], -1.0 / 11.0));
        assert!(invert(&vec![vec![1.0, 2.0], vec![2.0, 4.0]]).is_none());
        let (values, vectors) = eigen(&vec![vec![2.0, 1.0], vec![1.0, 2.0]]);
        assert!(close(values[0], 3.0) && close(values[1], 1.0));
        assert!(close(vectors[0][0], vectors[0][1]));
    }

    #[test]
    fn pca_finds_the_shared_direction() {
        let a: Vec<f64> = (0..50).map(|i| i as f64).collect();
        let b: Vec<f64> = a.iter().map(|x| 2.0 * x + 1.0).collect();
        let (columns, share) = pca(&[a, b], 2);
        assert_eq!(columns.len(), 2);
        assert!(share[0] > 0.999);
    }

    #[test]
    fn kmeans_separates_two_groups() {
        let mut a: Vec<f64> = (0..30).map(|i| (i % 5) as f64).collect();
        a.extend((0..10).map(|i| 100.0 + (i % 5) as f64));
        a.push(NAN);
        let c = kmeans(&[a], 2);
        assert!(c[..30].iter().all(|x| *x == Some(1)));
        assert!(c[30..40].iter().all(|x| *x == Some(2)));
        assert_eq!(c[40], None);
    }

    #[test]
    fn repeating_pattern_is_found() {
        let v: Vec<f64> = (0..240)
            .map(|i| i as f64 * 0.1 + 5.0 * (i as f64 * std::f64::consts::TAU / 24.0).sin())
            .collect();
        assert_eq!(find_period(&v), Some(24));
        let p = decompose(&v, 24);
        assert!((p.trend[120] - 12.0).abs() < 1e-6);
        assert!((p.season[6] - 5.0).abs() < 0.05);
        assert!(p.rest[120].abs() < 0.05);
        assert!(p.trend[0].is_nan());
    }
}

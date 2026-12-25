//! The few statistics the coach uses, written out so each can be checked by hand.
//!
//! Small samples are the rule here (a person has dozens of games, not thousands), so every rate comes with an interval and
//! nothing is declared from a handful of cases.

/// The 97.5th percentile of the standard normal: a 95% two-sided interval.
const Z95: f64 = 1.959_964;

/// The Wilson score interval for `failures` out of `n`, at 95%. Unlike the textbook ±1.96·√(p(1−p)/n) it behaves at the edges
/// (0 or all, and small `n`): it never leaves 0..1 and it is not zero-width when nothing has failed yet.
pub fn wilson(failures: u32, n: u32) -> Option<(f64, f64)> {
    if n == 0 {
        return None;
    }
    let (k, n) = (f64::from(failures.min(n)), f64::from(n));
    let p = k / n;
    let z2 = Z95 * Z95;
    let centre = (p + z2 / (2.0 * n)) / (1.0 + z2 / n);
    let half = Z95 * (p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt() / (1.0 + z2 / n);
    Some(((centre - half).max(0.0), (centre + half).min(1.0)))
}

/// One-sided p-value: if the true rate were `reference`, how likely is a result at least this bad (`failures` or more out of
/// `n`)? Exact for small `n`; the normal approximation with continuity correction beyond 400 (where the exact sum would
/// underflow).
pub fn p_at_least(failures: u32, n: u32, reference: f64) -> f64 {
    if failures == 0 {
        return 1.0;
    }
    let p0 = reference.clamp(1e-9, 1.0 - 1e-9);
    if n > 400 {
        let (nf, mean) = (f64::from(n), f64::from(n) * p0);
        let sd = (nf * p0 * (1.0 - p0)).sqrt();
        let z = (f64::from(failures) - 0.5 - mean) / sd;
        return 1.0 - normal_cdf(z);
    }
    // P(X >= k) = 1 - sum_{i<k} pmf(i), built up from pmf(0).
    let ratio = p0 / (1.0 - p0);
    let mut pmf = (1.0 - p0).powi(n as i32);
    let mut below = 0.0;
    for i in 0..failures.min(n + 1) {
        below += pmf;
        pmf *= f64::from(n - i) / f64::from(i + 1) * ratio;
    }
    (1.0 - below).clamp(0.0, 1.0)
}

/// The standard normal's cumulative distribution (Abramowitz and Stegun 26.2.17, error under 1e-7).
fn normal_cdf(z: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.231_641_9 * z.abs());
    let poly = t
        * (0.319_381_530
            + t * (-0.356_563_782
                + t * (1.781_477_937 + t * (-1.821_255_978 + t * 1.330_274_429))));
    let tail = (-z * z / 2.0).exp() / (2.0 * std::f64::consts::PI).sqrt() * poly;
    if z >= 0.0 { 1.0 - tail } else { tail }
}

/// Benjamini–Hochberg: which of these p-values may be called findings while keeping the expected share of false ones among
/// them at or below `q`. Many categories times many contexts are tested at once, and at a plain 5% a few would "show up" by chance
/// alone. Returns one flag per input, in order.
pub fn benjamini_hochberg(p_values: &[f64], q: f64) -> Vec<bool> {
    let m = p_values.len();
    let mut order: Vec<usize> = (0..m).collect();
    order.sort_by(|a, b| p_values[*a].total_cmp(&p_values[*b]));
    // The largest rank k with p_(k) <= k/m * q; everything up to it is rejected.
    let mut cutoff = 0;
    for (rank, &i) in order.iter().enumerate() {
        if p_values[i] <= (rank + 1) as f64 / m as f64 * q {
            cutoff = rank + 1;
        }
    }
    let mut out = vec![false; m];
    for &i in order.iter().take(cutoff) {
        out[i] = true;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wilson_matches_a_hand_worked_value() {
        // 10 of 20: centre 0.5, interval about 0.299 to 0.701.
        let (lo, hi) = wilson(10, 20).unwrap();
        assert!(
            (lo - 0.299).abs() < 0.002 && (hi - 0.701).abs() < 0.002,
            "{lo} {hi}"
        );
        assert!(wilson(0, 0).is_none());
    }

    #[test]
    fn wilson_stays_inside_zero_and_one_and_is_not_zero_width_at_the_edges() {
        let (lo, hi) = wilson(0, 10).unwrap();
        assert_eq!(lo, 0.0);
        assert!(
            hi > 0.2,
            "nothing failed in ten tries does not mean it never fails: {hi}"
        );
        let (lo, hi) = wilson(10, 10).unwrap();
        assert!(lo < 0.8 && (hi - 1.0).abs() < 1e-9);
    }

    #[test]
    fn more_data_narrows_the_interval() {
        let narrow = wilson(100, 200).map(|(l, h)| h - l).unwrap();
        let wide = wilson(5, 10).map(|(l, h)| h - l).unwrap();
        assert!(narrow < wide / 3.0);
    }

    #[test]
    fn the_tail_probability_matches_a_hand_worked_value() {
        // 8 or more heads in 10 fair tosses: (45 + 10 + 1) / 1024.
        assert!((p_at_least(8, 10, 0.5) - 56.0 / 1024.0).abs() < 1e-9);
        assert_eq!(p_at_least(0, 10, 0.5), 1.0);
        assert!((p_at_least(10, 10, 0.5) - 1.0 / 1024.0).abs() < 1e-9);
    }

    #[test]
    fn the_normal_approximation_agrees_with_the_exact_sum_where_both_work() {
        // Exact at n = 400 against the approximation's own formula one step further (n = 401 uses it).
        let exact = p_at_least(220, 400, 0.5);
        let approx = p_at_least(221, 401, 0.5);
        assert!((exact - approx).abs() < 0.02, "{exact} {approx}");
        assert!(
            p_at_least(1500, 3000, 0.5) > 0.4,
            "right on the mean is unremarkable"
        );
        assert!(p_at_least(1700, 3000, 0.5) < 1e-6);
    }

    #[test]
    fn benjamini_hochberg_keeps_the_strong_ones_and_drops_the_chance_ones() {
        // One in twenty tests at 5% is expected to look significant by chance: 0.04 alone must not survive.
        let mut p = vec![0.9; 19];
        p.push(0.04);
        assert!(
            benjamini_hochberg(&p, 0.10).iter().all(|r| !r),
            "a lone 0.04 among 20 is chance"
        );
        let mut p = vec![0.9; 17];
        p.extend([0.0001, 0.0004, 0.003]);
        let kept = benjamini_hochberg(&p, 0.10);
        assert_eq!(kept.iter().filter(|r| **r).count(), 3);
        assert!(kept[17] && kept[18] && kept[19]);
        assert!(benjamini_hochberg(&[], 0.1).is_empty());
    }
}

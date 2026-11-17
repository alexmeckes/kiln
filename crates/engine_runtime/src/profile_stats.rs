//! Exact timing statistics shared by `engine profile` and the phone-side headless profile runner
//! (`engine_desktop`'s lab), so a CLI report and a device report summarize the same samples with
//! the same rules.
//!
//! The median of an even count is the mean of the two middle values; every percentile is
//! nearest-rank, `sorted[ceil(percent * n / 100) - 1]`. Nothing here reads a clock.
use serde::Serialize;

/// One timing series, in the field names `engine profile` prints under `timings`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Statistics {
    pub count: usize,
    pub total_ms: f64,
    pub min_ms: f64,
    pub median_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
}

/// Nearest-rank percentile (`percent` 1..=100) of an ascending, non-empty slice.
pub fn nearest_rank(sorted: &[f64], percent: u32) -> f64 {
    let rank = (sorted.len() * percent as usize).div_ceil(100);
    sorted[rank.clamp(1, sorted.len()) - 1]
}

/// Sort `values` ascending (`f64::total_cmp`) and summarize them; `None` for an empty series.
pub fn statistics(values: &mut [f64]) -> Option<Statistics> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let count = values.len();
    let median = if count.is_multiple_of(2) {
        (values[count / 2 - 1] + values[count / 2]) / 2.
    } else {
        values[count / 2]
    };
    Some(Statistics {
        count,
        total_ms: values.iter().sum(),
        min_ms: values[0],
        median_ms: median,
        p95_ms: nearest_rank(values, 95),
        max_ms: values[count - 1],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The values the CLI's former private `Measurements::statistics` produced for these series,
    /// worked out by hand from its rules.
    #[test]
    fn matches_the_values_of_the_former_cli_code() {
        assert_eq!(statistics(&mut []), None);
        let one = statistics(&mut [7.5]).unwrap();
        assert_eq!(
            one,
            Statistics {
                count: 1,
                total_ms: 7.5,
                min_ms: 7.5,
                median_ms: 7.5,
                p95_ms: 7.5,
                max_ms: 7.5
            }
        );
        // Even count: median is the mean of the two middle values; ceil(0.95 * 4) = 4.
        let even = statistics(&mut [4., 1., 3., 2.]).unwrap();
        assert_eq!(
            (even.median_ms, even.p95_ms, even.total_ms, even.min_ms),
            (2.5, 4., 10., 1.)
        );
        // Odd count with ties: the median is the middle value, ceil(0.95 * 5) = 5.
        let odd = statistics(&mut [2., 9., 2., 2., 5.]).unwrap();
        assert_eq!((odd.median_ms, odd.p95_ms, odd.max_ms), (2., 9., 9.));
        // 20 values: ceil(0.95 * 20) = 19, the second largest; 21 values: ceil(19.95) = 20.
        let mut twenty: Vec<f64> = (1..=20).rev().map(f64::from).collect();
        let stats = statistics(&mut twenty).unwrap();
        assert_eq!((stats.p95_ms, stats.median_ms), (19., 10.5));
        let mut twenty_one: Vec<f64> = (1..=21).map(f64::from).collect();
        assert_eq!(statistics(&mut twenty_one).unwrap().p95_ms, 20.);
        // 100 values: the 95th.
        let mut hundred: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(statistics(&mut hundred).unwrap().p95_ms, 95.);
    }

    #[test]
    fn nearest_rank_picks_the_ceiling_rank() {
        let sorted = [1., 2., 3., 4., 5., 6., 7., 8., 9., 10.];
        assert_eq!(nearest_rank(&sorted, 50), 5.);
        assert_eq!(nearest_rank(&sorted, 95), 10.);
        assert_eq!(nearest_rank(&sorted, 99), 10.);
        assert_eq!(nearest_rank(&sorted, 10), 1.);
        assert_eq!(nearest_rank(&sorted, 11), 2.);
    }

    #[test]
    fn serializes_with_the_cli_field_names() {
        let value = serde_json::to_value(statistics(&mut [1., 2.]).unwrap()).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"count":2,"total_ms":3.0,"min_ms":1.0,"median_ms":1.5,"p95_ms":2.0,"max_ms":2.0})
        );
    }
}

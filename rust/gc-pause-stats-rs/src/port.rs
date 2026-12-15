//! The Rust port of the pause statistics of
//! `base-api/src/main/java/com/tonic/services/profiler/gc/GCPauseAnalyzer.java`:
//! `getStatistics()`'s arithmetic, factored into `statisticsOf(long[])` so the seam and
//! production share one entry point.
//!
//! Production code (`rust/host/jni`) calls [`gc_statistics`]; the seam export
//! [`stats_scenario`] is a thin adapter over it. The result is
//! `{count, total, average, p95, p99, longestIndex}` with wrapping `long` arithmetic
//! throughout, exactly as the Java original computes it.

#![forbid(unsafe_code)]

/// Port of `GCPauseAnalyzer.statisticsOf(long[])` (`GCPauseAnalyzer.java`, the body
/// `getStatistics()` used to inline): `{count, total, average, p95, p99, longestIndex}`.
///
/// The total wraps like a Java `long`; the average is the truncating `total / count`;
/// the percentiles read a sorted copy at `(int) Math.ceil(f * len) - 1` clamped to the
/// array; the longest index is the first one achieving the maximum (strict `>` scan).
/// An empty input gives `{0, 0, 0, 0, 0, -1}`.
pub fn gc_statistics(durations_ms: &[i64]) -> Vec<i64> {
    if durations_ms.is_empty() {
        return vec![0, 0, 0, 0, 0, -1];
    }
    let mut total: i64 = 0;
    let mut longest_index = 0usize;
    for (index, &duration) in durations_ms.iter().enumerate() {
        total = total.wrapping_add(duration);
        if duration > durations_ms[longest_index] {
            longest_index = index;
        }
    }
    let mut sorted = durations_ms.to_vec();
    sorted.sort_unstable();
    let count = durations_ms.len() as i64;
    vec![
        count,
        total,
        total.wrapping_div(count),
        percentile(&sorted, 0.95),
        percentile(&sorted, 0.99),
        longest_index as i64,
    ]
}

/// Port of `percentile(long[], double)` (`GCPauseAnalyzer.java`): the element at
/// `(int) Math.ceil(fraction * len) - 1`, clamped into `[0, len - 1]`.
fn percentile(sorted: &[i64], fraction: f64) -> i64 {
    let index = (fraction * sorted.len() as f64).ceil() as i32 as i64 - 1;
    let clamped = index.clamp(0, sorted.len() as i64 - 1);
    sorted[clamped as usize]
}

/// Port of `statsScenario` (`base-api/src/main/java/com/tonic/seams/GcStatsSeam.java:9`).
pub fn stats_scenario(durations_ms: Vec<i64>) -> Result<Vec<i64>, String> {
    Ok(gc_statistics(&durations_ms))
}

#[cfg(test)]
mod tests {
    use super::gc_statistics;

    #[test]
    fn hand_cases() {
        assert_eq!(gc_statistics(&[]), vec![0, 0, 0, 0, 0, -1]);
        assert_eq!(gc_statistics(&[7]), vec![1, 7, 7, 7, 7, 0]);
        // The first index wins a tie for the longest pause.
        assert_eq!(gc_statistics(&[1, 9, 9, 5]), vec![4, 24, 6, 9, 9, 1]);
        assert_eq!(gc_statistics(&[9, 1, 9]), vec![3, 19, 6, 9, 9, 0]);
        // The total wraps; the average truncates toward zero.
        assert_eq!(
            gc_statistics(&[i64::MAX, 1]),
            vec![2, i64::MIN, i64::MIN / 2, i64::MAX, i64::MAX, 0]
        );
        assert_eq!(gc_statistics(&[-5, 0]), vec![2, -5, -2, 0, 0, 1]);
        // Percentile boundaries: ceil(0.95 * 20) - 1 = 18, ceil(0.99 * 100) - 1 = 98.
        assert_eq!(gc_statistics(&(0..20).collect::<Vec<_>>())[3], 18);
        assert_eq!(
            gc_statistics(&(0..100).collect::<Vec<_>>()),
            vec![100, 4950, 49, 94, 98, 99]
        );
    }
}

//! The Rust port of the frame-time kernel of
//! `base-api/src/main/java/com/tonic/services/profiler/frames/FrameProfiler.java`:
//! `lastSecond`, `frameTimes`, `percentile` and `round`, moved unchanged into
//! `FrameStats` behind `frameTimes(long[], long)`.
//!
//! Production code (`rust/host/jni`) calls [`frame_times_window`] and [`round`]; the seam
//! export [`frame_times`] returns `Double.doubleToRawLongBits` of each value instead, so
//! the comparison stays exact with no float tolerance (ADR-008). All `long` arithmetic
//! wraps as Java's does.

#![forbid(unsafe_code)]

/// One second in nanoseconds (`FrameProfiler.SECOND`).
const SECOND: i64 = 1_000_000_000;

/// Port of `FrameStats.frameTimes(long[], long)`: `{lastSecondFps}` for a window of
/// fewer than two stamps, else `{lastSecondFps, avg, p50, p90, p95, p99, max,
/// onePercentLowFps}` with the frame times in milliseconds.
pub fn frame_times_window(window: &[i64], now: i64) -> Vec<f64> {
    let last_second_fps = last_second(window, now);
    if window.len() < 2 {
        return vec![last_second_fps];
    }
    let mut intervals: Vec<i64> = Vec::with_capacity(window.len() - 1);
    let mut sum: i64 = 0;
    for index in 1..window.len() {
        let interval = window[index].wrapping_sub(window[index - 1]);
        intervals.push(interval);
        sum = sum.wrapping_add(interval);
    }
    intervals.sort_unstable();
    let one_percent = (intervals.len() / 100).max(1);
    let mut slowest: i64 = 0;
    for &interval in &intervals[intervals.len() - one_percent..] {
        slowest = slowest.wrapping_add(interval);
    }
    vec![
        last_second_fps,
        round(sum as f64 / 1e6 / intervals.len() as f64),
        percentile(&intervals, 0.50),
        percentile(&intervals, 0.90),
        percentile(&intervals, 0.95),
        percentile(&intervals, 0.99),
        round(intervals[intervals.len() - 1] as f64 / 1e6),
        round(one_percent as f64 * 1e9 / slowest as f64),
    ]
}

/// Port of `FrameStats.lastSecond(long[], long)`: stamps walk back from the newest while
/// `now - stamp <= SECOND` (wrapping subtraction).
fn last_second(window: &[i64], now: i64) -> f64 {
    let mut count = 0i64;
    let mut index = window.len();
    while index > 0 {
        index -= 1;
        if now.wrapping_sub(window[index]) <= SECOND {
            count += 1;
        } else {
            break;
        }
    }
    count as f64
}

/// Port of `FrameStats.percentile(long[], double)`: index
/// `(int) Math.min(len - 1, Math.round(fraction * (len - 1)))` into the sorted intervals.
fn percentile(sorted: &[i64], fraction: f64) -> f64 {
    let rounded = java_round(fraction * (sorted.len() - 1) as f64);
    let index = rounded.min(sorted.len() as i64 - 1);
    round(sorted[index as usize] as f64 / 1e6)
}

/// Port of `FrameStats.round(double)`: `Math.round(value * 100) / 100.0`.
pub fn round(value: f64) -> f64 {
    java_round(value * 100.0) as f64 / 100.0
}

/// JDK 11 `Math.round(double)`: round half up (toward positive infinity), `NaN` to 0,
/// saturating at the `long` bounds. It is not `(long) floor(a + 0.5)`: that form errs at
/// `0.49999999999999994` and at `2^53 - 1`, where the JDK returns 0 and `2^53 - 1`. This
/// form (truncate, then compare the exact fractional part against one half) matches the
/// JDK on every probed value: all `fraction * (len - 1)` products for `len <= 65536`,
/// millions of `interval / 1e6` shapes, and arbitrary bit patterns.
fn java_round(value: f64) -> i64 {
    if value.is_nan() {
        return 0;
    }
    if value >= 9223372036854775808.0 {
        return i64::MAX;
    }
    if value <= -9223372036854775808.0 {
        return i64::MIN;
    }
    let whole = value as i64;
    let fraction = value - whole as f64;
    if fraction >= 0.5 {
        whole.wrapping_add(1)
    } else if fraction < -0.5 {
        whole.wrapping_sub(1)
    } else {
        whole
    }
}

/// Port of `frameTimes` (`base-api/src/main/java/com/tonic/seams/FrameStatsSeam.java:9`):
/// the raw bits of [`frame_times_window`]'s values.
pub fn frame_times(window: Vec<i64>, now: i64) -> Result<Vec<i64>, String> {
    Ok(frame_times_window(&window, now)
        .iter()
        .map(|value| value.to_bits() as i64)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::{SECOND, frame_times_window, java_round};

    #[test]
    fn hand_cases() {
        // Intervals of 1ms and 2ms; every stamp inside the last second.
        assert_eq!(
            frame_times_window(&[0, 1_000_000, 3_000_000], 3_000_000),
            vec![3.0, 1.5, 2.0, 2.0, 2.0, 2.0, 2.0, 500.0]
        );
        // Equal stamps: the slowest sum is 0, so onePercentLowFps rounds +infinity.
        assert_eq!(
            frame_times_window(&[5, 5], 5),
            vec![2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, i64::MAX as f64 / 100.0]
        );
        assert_eq!(frame_times_window(&[], 0), vec![0.0]);
        assert_eq!(frame_times_window(&[100], 100 + SECOND), vec![1.0]);
        assert_eq!(frame_times_window(&[100], 100 + SECOND + 1), vec![0.0]);
        // now - stamp wraps: LONG_MIN - LONG_MAX wraps to 1, inside the last second.
        assert_eq!(frame_times_window(&[i64::MAX], i64::MIN), vec![1.0]);
        // The JDK's round at the values floor(a + 0.5) gets wrong.
        assert_eq!(java_round(0.49999999999999994), 0);
        assert_eq!(java_round(9007199254740991.0), 9007199254740991);
    }
}

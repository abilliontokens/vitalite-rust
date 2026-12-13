//! The Rust port of `base-api/src/main/java/com/tonic/seams/LogTeeSeam.java`: the pure calendar
//! and rotation rules of `LogFileManager` and `TimestampedOutputStream`.
//!
//! Production code (`rust/host/app`) calls the typed `pub` functions below; the seam exports
//! (`file_name`, `timestamp`, `rotate_needed`) are thin adapters over them.
//!
//! The Java originals format with `DateTimeFormatter` patterns whose year letters are
//! `yyyy`, i.e. *year-of-era* padded to four digits with an explicit `+` once it needs more
//! (`SignStyle.EXCEEDS_PAD`), and they read instants through `Instant.ofEpochMilli`, which
//! floors toward negative infinity. Both are reproduced here for every `i64` millisecond value.

#![forbid(unsafe_code)]

use std::fmt::Write;

/// Largest log file that is kept; a file strictly larger than this rotates
/// (`LogFileManager.MAX_FILE_SIZE_BYTES`).
pub const MAX_FILE_SIZE_BYTES: i64 = 10 * 1024 * 1024;

const MILLIS_PER_SECOND: i64 = 1_000;
const SECONDS_PER_DAY: i64 = 86_400;

/// What `LogFileManager.checkRotationActionAt` decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RotationAction {
    /// Keep writing to the current file.
    None,
    /// The UTC date differs from the current file's date: reset the rotation index.
    DateChanged,
    /// The file is larger than [`MAX_FILE_SIZE_BYTES`]: bump the rotation index.
    SizeExceeded,
}

/// Appends `year` as `DateTimeFormatter`'s `yyyy` prints it: the year of era (`1 - year` for
/// years before 1), at least four digits, and a leading `+` from five digits on.
fn push_year_of_era(out: &mut String, year: i32) {
    let year = i64::from(year);
    let year_of_era = if year >= 1 { year } else { 1 - year };
    if year_of_era >= 10_000 {
        out.push('+');
        let _ = write!(out, "{year_of_era}");
    } else {
        let _ = write!(out, "{year_of_era:04}");
    }
}

/// `LogFileManager.formatLogFileNameAt` for an already split UTC date: `vitalite-yyyy-MM-dd.log`,
/// with `-<rotation>` before the extension only for a positive rotation.
pub fn format_log_file_name_ymd(year: i32, month: u32, day: u32, rotation: i32) -> String {
    let mut name = String::with_capacity(32);
    name.push_str("vitalite-");
    push_year_of_era(&mut name, year);
    let _ = write!(name, "-{month:02}-{day:02}");
    if rotation > 0 {
        let _ = write!(name, "-{rotation}");
    }
    name.push_str(".log");
    name
}

/// `TimestampedOutputStream.formatTimestampAt` for an already split UTC date and time:
/// `[yyyy-MM-dd HH:mm:ss] ` (the trailing space is part of the prefix).
pub fn format_timestamp_ymdhms(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
) -> String {
    let mut text = String::with_capacity(24);
    text.push('[');
    push_year_of_era(&mut text, year);
    let _ = write!(
        text,
        "-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}] "
    );
    text
}

/// `LogFileManager.checkRotationActionAt` on split dates: a different UTC date (in either
/// direction) wins over the size check, and the size must be strictly above the limit.
pub fn check_rotation_ymd(
    file_size_bytes: i64,
    last_ymd: (i32, u32, u32),
    now_ymd: (i32, u32, u32),
) -> RotationAction {
    if now_ymd != last_ymd {
        RotationAction::DateChanged
    } else if file_size_bytes > MAX_FILE_SIZE_BYTES {
        RotationAction::SizeExceeded
    } else {
        RotationAction::None
    }
}

/// Splits epoch milliseconds into the UTC `(year, month, day, hour, minute, second)` that
/// `Instant.ofEpochMilli(ms).atOffset(UTC)` has: sub-second parts are floored toward negative
/// infinity, so `-1` is `1969-12-31 23:59:59`. The date uses Howard Hinnant's `civil_from_days`.
pub fn epoch_millis_to_utc_ymdhms(epoch_millis: i64) -> (i32, u32, u32, u32, u32, u32) {
    let epoch_seconds = epoch_millis.div_euclid(MILLIS_PER_SECOND);
    let days = epoch_seconds.div_euclid(SECONDS_PER_DAY);
    let second_of_day = epoch_seconds.rem_euclid(SECONDS_PER_DAY);

    // civil_from_days: shift the epoch to 0000-03-01 so leap days fall at the end of a year.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);

    // Every i64 millisecond value lies within about +-292 million years, far inside i32; the
    // remaining values are calendar fields and times of day, all below 100_000.
    (
        year as i32,
        month as u32,
        day as u32,
        (second_of_day / 3_600) as u32,
        (second_of_day % 3_600 / 60) as u32,
        (second_of_day % 60) as u32,
    )
}

/// Port of `fileName` (`base-api/src/main/java/com/tonic/seams/LogTeeSeam.java:10`).
pub fn file_name(epoch_millis: i64, rotation: i64) -> Result<String, String> {
    let rotation = i32::try_from(rotation)
        .map_err(|_| format!("rotation {rotation} does not fit a Java int"))?;
    let (year, month, day, _, _, _) = epoch_millis_to_utc_ymdhms(epoch_millis);
    Ok(format_log_file_name_ymd(year, month, day, rotation))
}

/// Port of `timestamp` (`base-api/src/main/java/com/tonic/seams/LogTeeSeam.java:14`).
pub fn timestamp(epoch_millis: i64) -> Result<String, String> {
    let (year, month, day, hour, minute, second) = epoch_millis_to_utc_ymdhms(epoch_millis);
    Ok(format_timestamp_ymdhms(
        year, month, day, hour, minute, second,
    ))
}

/// Port of `rotateNeeded` (`base-api/src/main/java/com/tonic/seams/LogTeeSeam.java:18`).
pub fn rotate_needed(
    size: i64,
    last_rotation_millis: i64,
    now_millis: i64,
) -> Result<String, String> {
    let (last_year, last_month, last_day, ..) = epoch_millis_to_utc_ymdhms(last_rotation_millis);
    let (now_year, now_month, now_day, ..) = epoch_millis_to_utc_ymdhms(now_millis);
    let action = check_rotation_ymd(
        size,
        (last_year, last_month, last_day),
        (now_year, now_month, now_day),
    );
    let (rotate, reset_index) = match action {
        RotationAction::None => (false, false),
        RotationAction::DateChanged => (true, true),
        RotationAction::SizeExceeded => (true, false),
    };
    Ok(format!(
        "{{\"rotate\":{rotate},\"resetIndex\":{reset_index}}}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400_000;

    /// Independent inverse used to check the split: Hinnant's `days_from_civil`.
    fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
        let y = if month <= 2 { year - 1 } else { year };
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let mp = (month + 9) % 12;
        let doy = (153 * mp + 2) / 5 + day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    fn split(ms: i64) -> (i32, u32, u32, u32, u32, u32) {
        epoch_millis_to_utc_ymdhms(ms)
    }

    #[test]
    fn epoch_zero_and_negative_millis_floor_toward_negative_infinity() {
        assert_eq!(split(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(split(999), (1970, 1, 1, 0, 0, 0));
        assert_eq!(split(1_000), (1970, 1, 1, 0, 0, 1));
        assert_eq!(split(-1), (1969, 12, 31, 23, 59, 59));
        assert_eq!(split(-999), (1969, 12, 31, 23, 59, 59));
        assert_eq!(split(-1_000), (1969, 12, 31, 23, 59, 59));
        assert_eq!(split(-1_001), (1969, 12, 31, 23, 59, 58));
        assert_eq!(split(-DAY), (1969, 12, 31, 0, 0, 0));
        assert_eq!(split(-DAY - 1), (1969, 12, 30, 23, 59, 59));
    }

    #[test]
    fn leap_and_century_rules() {
        let at = |y, m, d| days_from_civil(y, m, d) * DAY;
        assert_eq!(split(at(2024, 2, 29)), (2024, 2, 29, 0, 0, 0));
        assert_eq!(split(at(2024, 3, 1) - 1), (2024, 2, 29, 23, 59, 59));
        assert_eq!(split(at(2025, 3, 1) - 1), (2025, 2, 28, 23, 59, 59));
        assert_eq!(split(at(2025, 3, 1)), (2025, 3, 1, 0, 0, 0));
        // 2100 is divisible by 100 but not 400: no Feb 29
        assert_eq!(split(at(2100, 3, 1) - 1), (2100, 2, 28, 23, 59, 59));
        assert_eq!(split(at(2100, 3, 1)), (2100, 3, 1, 0, 0, 0));
        // 2000 is divisible by 400: Feb 29 exists
        assert_eq!(split(at(2000, 2, 29)), (2000, 2, 29, 0, 0, 0));
        assert_eq!(split(at(2000, 3, 1) - 1), (2000, 2, 29, 23, 59, 59));
        // 1900 before the epoch is not leap either
        assert_eq!(split(at(1900, 3, 1) - 1), (1900, 2, 28, 23, 59, 59));
    }

    #[test]
    fn year_boundaries() {
        let at = |y, m, d| days_from_civil(y, m, d) * DAY;
        assert_eq!(split(at(2000, 1, 1) - 1), (1999, 12, 31, 23, 59, 59));
        assert_eq!(split(at(2000, 1, 1)), (2000, 1, 1, 0, 0, 0));
        assert_eq!(split(at(2025, 1, 1) - 1), (2024, 12, 31, 23, 59, 59));
        assert_eq!(split(at(2500, 1, 1)), (2500, 1, 1, 0, 0, 0));
    }

    #[test]
    fn split_inverts_days_from_civil_over_many_centuries() {
        for days in (-800_000_i64..=800_000).step_by(7) {
            let (y, m, d, h, mi, s) = split(days * DAY + 12 * 3_600_000 + 34 * 60_000 + 56_789);
            assert_eq!(
                days_from_civil(i64::from(y), i64::from(m), i64::from(d)),
                days
            );
            assert_eq!((h, mi, s), (12, 34, 56));
        }
    }

    #[test]
    fn extreme_instants_do_not_overflow() {
        assert_eq!(split(i64::MAX), (292_278_994, 8, 17, 7, 12, 55));
        assert_eq!(split(i64::MIN), (-292_275_055, 5, 16, 16, 47, 4));
    }

    #[test]
    fn file_names_apply_a_suffix_only_for_positive_rotations() {
        assert_eq!(
            format_log_file_name_ymd(1970, 1, 1, 0),
            "vitalite-1970-01-01.log"
        );
        assert_eq!(
            format_log_file_name_ymd(1970, 1, 1, 1),
            "vitalite-1970-01-01-1.log"
        );
        assert_eq!(
            format_log_file_name_ymd(2024, 2, 29, 10),
            "vitalite-2024-02-29-10.log"
        );
        assert_eq!(
            format_log_file_name_ymd(2024, 2, 29, -1),
            "vitalite-2024-02-29.log"
        );
        assert_eq!(
            format_log_file_name_ymd(2024, 2, 29, i32::MIN),
            "vitalite-2024-02-29.log"
        );
        assert_eq!(
            format_log_file_name_ymd(2024, 2, 29, i32::MAX),
            "vitalite-2024-02-29-2147483647.log"
        );
    }

    #[test]
    fn years_print_as_year_of_era_like_yyyy() {
        assert_eq!(
            format_log_file_name_ymd(1, 1, 1, 0),
            "vitalite-0001-01-01.log"
        );
        // year 0 is 1 BCE and year -1 is 2 BCE: `yyyy` has no sign for them
        assert_eq!(
            format_log_file_name_ymd(0, 12, 31, 0),
            "vitalite-0001-12-31.log"
        );
        assert_eq!(
            format_log_file_name_ymd(-1, 1, 1, 0),
            "vitalite-0002-01-01.log"
        );
        assert_eq!(
            format_log_file_name_ymd(9999, 12, 31, 0),
            "vitalite-9999-12-31.log"
        );
        assert_eq!(
            format_log_file_name_ymd(10_000, 1, 1, 0),
            "vitalite-+10000-01-01.log"
        );
        assert_eq!(
            format_timestamp_ymdhms(-9_999, 1, 1, 0, 0, 0),
            "[+10000-01-01 00:00:00] "
        );
    }

    #[test]
    fn timestamps_pad_every_field() {
        assert_eq!(
            format_timestamp_ymdhms(1970, 1, 1, 0, 0, 0),
            "[1970-01-01 00:00:00] "
        );
        assert_eq!(
            format_timestamp_ymdhms(2024, 2, 29, 23, 59, 59),
            "[2024-02-29 23:59:59] "
        );
        assert_eq!(
            format_timestamp_ymdhms(2024, 6, 5, 4, 3, 2),
            "[2024-06-05 04:03:02] "
        );
    }

    #[test]
    fn seam_exports_match_known_java_outputs() {
        assert_eq!(timestamp(0).as_deref(), Ok("[1970-01-01 00:00:00] "));
        assert_eq!(timestamp(-1).as_deref(), Ok("[1969-12-31 23:59:59] "));
        assert_eq!(timestamp(999).as_deref(), Ok("[1970-01-01 00:00:00] "));
        assert_eq!(file_name(0, -5).as_deref(), Ok("vitalite-1970-01-01.log"));
        assert_eq!(file_name(-1, 2).as_deref(), Ok("vitalite-1969-12-31-2.log"));
        assert!(file_name(0, i64::from(i32::MAX) + 1).is_err());
    }

    #[test]
    fn size_must_be_strictly_above_the_limit() {
        let day = (2024, 6, 15);
        assert_eq!(check_rotation_ymd(0, day, day), RotationAction::None);
        assert_eq!(check_rotation_ymd(-1, day, day), RotationAction::None);
        assert_eq!(check_rotation_ymd(i64::MIN, day, day), RotationAction::None);
        assert_eq!(
            check_rotation_ymd(MAX_FILE_SIZE_BYTES - 1, day, day),
            RotationAction::None
        );
        assert_eq!(
            check_rotation_ymd(MAX_FILE_SIZE_BYTES, day, day),
            RotationAction::None
        );
        assert_eq!(
            check_rotation_ymd(MAX_FILE_SIZE_BYTES + 1, day, day),
            RotationAction::SizeExceeded
        );
    }

    #[test]
    fn any_date_change_wins_over_size() {
        let before = (2024, 6, 15);
        let after = (2024, 6, 16);
        assert_eq!(
            check_rotation_ymd(0, before, after),
            RotationAction::DateChanged
        );
        // a backward jump to another day also resets
        assert_eq!(
            check_rotation_ymd(0, after, before),
            RotationAction::DateChanged
        );
        assert_eq!(
            check_rotation_ymd(MAX_FILE_SIZE_BYTES + 1, before, after),
            RotationAction::DateChanged
        );
        // same day and month, different year
        assert_eq!(
            check_rotation_ymd(0, (2024, 6, 15), (2025, 6, 15)),
            RotationAction::DateChanged
        );
    }

    #[test]
    fn rotate_needed_reports_the_three_outcomes_as_json() {
        let end_of_day = days_from_civil(2024, 6, 15) * DAY + DAY - 1;
        let next_midnight = end_of_day + 1;
        assert_eq!(
            rotate_needed(MAX_FILE_SIZE_BYTES, end_of_day, end_of_day).as_deref(),
            Ok("{\"rotate\":false,\"resetIndex\":false}")
        );
        assert_eq!(
            rotate_needed(MAX_FILE_SIZE_BYTES + 1, end_of_day, end_of_day).as_deref(),
            Ok("{\"rotate\":true,\"resetIndex\":false}")
        );
        assert_eq!(
            rotate_needed(0, end_of_day, next_midnight).as_deref(),
            Ok("{\"rotate\":true,\"resetIndex\":true}")
        );
        assert_eq!(
            rotate_needed(MAX_FILE_SIZE_BYTES + 1, end_of_day, next_midnight).as_deref(),
            Ok("{\"rotate\":true,\"resetIndex\":true}")
        );
        assert_eq!(
            rotate_needed(0, next_midnight, end_of_day).as_deref(),
            Ok("{\"rotate\":true,\"resetIndex\":true}")
        );
    }
}

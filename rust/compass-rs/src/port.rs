//! Native gate port of the `Compass` int helpers
//! (`api/src/main/java/com/tonic/services/pathfinder/sailing/sea/Compass.java`
//! lines 38-67).
//!
//! The arithmetic itself lives in the one shared source,
//! `src/compass.rs` in this crate, which `rust/bytecode/src/lib.rs`
//! mounts by path as the JVM class `bytecode_spike.compass`; only
//! the i64 widening the bridge needs is here. `bearing` (atan2) and
//! `name` (String table) stay Java.

#![forbid(unsafe_code)]

#[path = "compass.rs"]
mod compass;

fn wrap(v: i64) -> i32 {
    v as i32
}

/// Port of `of` (`api/src/main/java/com/tonic/seams/CompassSeam.java:17`).
pub fn of(bearing: i64) -> Result<i64, String> {
    Ok(compass::of(wrap(bearing)) as i64)
}

/// Port of `bearingOf` (`api/src/main/java/com/tonic/seams/CompassSeam.java:21`).
pub fn bearing_of(heading: i64) -> Result<i64, String> {
    Ok(compass::bearingOf(wrap(heading)) as i64)
}

/// Port of `shortestArc` (`api/src/main/java/com/tonic/seams/CompassSeam.java:25`).
pub fn shortest_arc(from: i64, to: i64) -> Result<i64, String> {
    Ok(compass::shortestArc(wrap(from), wrap(to)) as i64)
}

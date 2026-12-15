//! Native gate port of the `Compass` int helpers
//! (`api/src/main/java/com/tonic/services/pathfinder/sailing/sea/Compass.java`
//! lines 38-67).
//!
//! The production bytecode exports in `rust/bytecode/src/lib.rs`
//! (`pub mod compass`) carry the same arithmetic with i32 types; this
//! i64-shaped copy is what `rust-anything gate` measures, and the JVM
//! differential ties the two together. `bearing` (atan2) and `name`
//! (String table) stay Java.

#![forbid(unsafe_code)]

fn wrap(v: i64) -> i32 {
    v as i32
}

/// Port of `of` (`api/src/main/java/com/tonic/seams/CompassSeam.java:16`).
pub fn of(bearing: i64) -> Result<i64, String> {
    Ok(((wrap(bearing).wrapping_add(64) & 2047) / 128) as i64)
}

/// Port of `bearingOf` (`api/src/main/java/com/tonic/seams/CompassSeam.java:20`).
pub fn bearing_of(heading: i64) -> Result<i64, String> {
    Ok((wrap(heading).wrapping_mul(128) & 2047) as i64)
}

/// Port of `shortestArc` (`api/src/main/java/com/tonic/seams/CompassSeam.java:24`).
pub fn shortest_arc(from: i64, to: i64) -> Result<i64, String> {
    let arc = wrap(to).wrapping_sub(wrap(from)) & 2047;
    if arc > 1024 {
        Ok(0i32.wrapping_sub(2048i32.wrapping_sub(arc)) as i64)
    } else {
        Ok(arc as i64)
    }
}

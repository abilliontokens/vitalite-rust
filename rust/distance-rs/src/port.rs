//! Native gate port of `Distance`'s int overloads
//! (`api/src/main/java/com/tonic/util/Distance.java` int forms).
//!
//! The arithmetic itself lives in the one shared source,
//! `src/distance.rs` in this crate, which `rust/bytecode/src/lib.rs`
//! mounts by path as the JVM class `bytecode_spike.distance`; only
//! the i64 widening the bridge needs is here.

#![forbid(unsafe_code)]

#[path = "distance.rs"]
mod distance;

fn wrap(v: i64) -> i32 {
    v as i32
}

/// Port of `euclidean` (`api/src/main/java/com/tonic/seams/DistanceSeam.java:16`).
pub fn euclidean(x1: i64, y1: i64, x2: i64, y2: i64) -> Result<i64, String> {
    Ok(distance::euclidean(wrap(x1), wrap(y1), wrap(x2), wrap(y2)) as i64)
}

/// Port of `manhattan` (`api/src/main/java/com/tonic/seams/DistanceSeam.java:20`).
pub fn manhattan(x1: i64, y1: i64, x2: i64, y2: i64) -> Result<i64, String> {
    Ok(distance::manhattan(wrap(x1), wrap(y1), wrap(x2), wrap(y2)) as i64)
}

/// Port of `chebyshev` (`api/src/main/java/com/tonic/seams/DistanceSeam.java:24`).
pub fn chebyshev(x1: i64, y1: i64, x2: i64, y2: i64) -> Result<i64, String> {
    Ok(distance::chebyshev(wrap(x1), wrap(y1), wrap(x2), wrap(y2)) as i64)
}

/// Port of `diagonal` (`api/src/main/java/com/tonic/seams/DistanceSeam.java:28`).
pub fn diagonal(x1: i64, y1: i64, x2: i64, y2: i64) -> Result<i64, String> {
    Ok(distance::diagonal(wrap(x1), wrap(y1), wrap(x2), wrap(y2)) as i64)
}

/// Port of `euclideanSquared` (`api/src/main/java/com/tonic/seams/DistanceSeam.java:32`).
pub fn euclidean_squared(x1: i64, y1: i64, x2: i64, y2: i64) -> Result<i64, String> {
    Ok(distance::euclideanSquared(wrap(x1), wrap(y1), wrap(x2), wrap(y2)) as i64)
}

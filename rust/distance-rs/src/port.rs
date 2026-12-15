//! Native gate port of `Distance`'s int overloads
//! (`api/src/main/java/com/tonic/util/Distance.java` int forms).
//!
//! The production bytecode exports in `rust/bytecode/src/lib.rs`
//! (`pub mod distance`) carry the same arithmetic with i32 types and
//! the `sqrtf64` intrinsic; this i64-shaped copy is what
//! `rust-anything gate` measures, and the JVM differential ties the
//! two together.

#![forbid(unsafe_code)]

fn abs_wrap(v: i32) -> i32 {
    if v < 0 { 0i32.wrapping_sub(v) } else { v }
}

fn wrap(v: i64) -> i32 {
    v as i32
}

/// Port of `euclidean` (`api/src/main/java/com/tonic/seams/DistanceSeam.java:16`).
pub fn euclidean(x1: i64, y1: i64, x2: i64, y2: i64) -> Result<i64, String> {
    let (x1, y1, x2, y2) = (wrap(x1), wrap(y1), wrap(x2), wrap(y2));
    let dx = x2.wrapping_sub(x1);
    let dy = y2.wrapping_sub(y1);
    let sum = dx.wrapping_mul(dx).wrapping_add(dy.wrapping_mul(dy));
    Ok((sum as f64).sqrt() as i32 as i64)
}

/// Port of `manhattan` (`api/src/main/java/com/tonic/seams/DistanceSeam.java:20`).
pub fn manhattan(x1: i64, y1: i64, x2: i64, y2: i64) -> Result<i64, String> {
    let (x1, y1, x2, y2) = (wrap(x1), wrap(y1), wrap(x2), wrap(y2));
    Ok(abs_wrap(x2.wrapping_sub(x1)).wrapping_add(abs_wrap(y2.wrapping_sub(y1))) as i64)
}

/// Port of `chebyshev` (`api/src/main/java/com/tonic/seams/DistanceSeam.java:24`).
pub fn chebyshev(x1: i64, y1: i64, x2: i64, y2: i64) -> Result<i64, String> {
    let (x1, y1, x2, y2) = (wrap(x1), wrap(y1), wrap(x2), wrap(y2));
    let dx = abs_wrap(x2.wrapping_sub(x1));
    let dy = abs_wrap(y2.wrapping_sub(y1));
    Ok(if dx >= dy { dx } else { dy } as i64)
}

/// Port of `diagonal` (`api/src/main/java/com/tonic/seams/DistanceSeam.java:28`).
pub fn diagonal(x1: i64, y1: i64, x2: i64, y2: i64) -> Result<i64, String> {
    let (x1, y1, x2, y2) = (wrap(x1), wrap(y1), wrap(x2), wrap(y2));
    let dx = abs_wrap(x2.wrapping_sub(x1));
    let dy = abs_wrap(y2.wrapping_sub(y1));
    let d: f64 = 1.0;
    let d2: f64 = 2.0f64.sqrt();
    let min = if dx <= dy { dx } else { dy };
    Ok((d * dx.wrapping_add(dy) as f64 + (d2 - 2.0 * d) * min as f64) as i32 as i64)
}

/// Port of `euclideanSquared` (`api/src/main/java/com/tonic/seams/DistanceSeam.java:32`).
pub fn euclidean_squared(x1: i64, y1: i64, x2: i64, y2: i64) -> Result<i64, String> {
    let (x1, y1, x2, y2) = (wrap(x1), wrap(y1), wrap(x2), wrap(y2));
    let dx = x2.wrapping_sub(x1);
    let dy = y2.wrapping_sub(y1);
    Ok(dx.wrapping_mul(dx).wrapping_add(dy.wrapping_mul(dy)) as i64)
}

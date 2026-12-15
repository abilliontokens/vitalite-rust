//! Native gate port of the `WorldPointUtil` packing helpers
//! (`api/src/main/java/com/tonic/util/WorldPointUtil.java` lines 171-261).
//!
//! The production bytecode exports in `rust/bytecode/src/lib.rs`
//! (`pub mod worldpoint`) carry the same arithmetic with i32 types;
//! this i64-shaped copy is what `rust-anything gate` measures, and the
//! JVM differential ties the two together. `fromCompressed` and
//! `fromJagexCoord` return `WorldPoint`, which the bridge scanner
//! refuses transitively, so they stay out of this crate and are
//! covered by the facade differential instead; their arithmetic is
//! exactly the getters ported here (and `jagexX`/`jagexY`/`jagexPlane`
//! in the bytecode module).

#![forbid(unsafe_code)]

fn wrap(v: i64) -> i32 {
    v as i32
}

/// Port of `compress` (`api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java:18`).
pub fn compress(x: i64, y: i64, z: i64) -> Result<i64, String> {
    let (x, y, z) = (wrap(x), wrap(y), wrap(z));
    Ok((x | (y << 14) | (z << 29)) as i64)
}

/// Port of `compressedX` (`api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java:22`).
pub fn compressed_x(compressed: i64) -> Result<i64, String> {
    Ok((wrap(compressed) & 0x3FFF) as i64)
}

/// Port of `compressedY` (`api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java:26`).
pub fn compressed_y(compressed: i64) -> Result<i64, String> {
    Ok((((wrap(compressed) as u32) >> 14) & 0x7FFF) as i64)
}

/// Port of `compressedPlane` (`api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java:30`).
pub fn compressed_plane(compressed: i64) -> Result<i64, String> {
    Ok((((wrap(compressed) as u32) >> 29) & 7) as i64)
}

/// Port of `dx` (`api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java:34`).
pub fn dx(compressed: i64, n: i64) -> Result<i64, String> {
    Ok(wrap(compressed).wrapping_add(wrap(n)) as i64)
}

/// Port of `dy` (`api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java:38`).
pub fn dy(compressed: i64, n: i64) -> Result<i64, String> {
    Ok(wrap(compressed).wrapping_add(wrap(n) << 14) as i64)
}

/// Port of `dxy` (`api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java:42`).
pub fn dxy(compressed: i64, nx: i64, ny: i64) -> Result<i64, String> {
    let c = wrap(compressed);
    Ok(c.wrapping_add(wrap(nx)).wrapping_add(wrap(ny) << 14) as i64)
}

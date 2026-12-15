//! Native gate port of the `WorldPointUtil` packing helpers
//! (`api/src/main/java/com/tonic/util/WorldPointUtil.java` lines 171-261).
//!
//! The arithmetic itself lives in the one shared source,
//! `src/worldpoint.rs` in this crate, which `rust/bytecode/src/lib.rs`
//! mounts by path as the JVM class `bytecode_spike.worldpoint`; only
//! the i64 widening the bridge needs is here. `fromCompressed` and
//! `fromJagexCoord` return `WorldPoint`, so they stay out of this
//! crate; their scalar steps are the getters ported here plus
//! `jagexX`/`jagexY`/`jagexPlane` below.

#![forbid(unsafe_code)]

#[path = "worldpoint.rs"]
mod worldpoint;

fn wrap(v: i64) -> i32 {
    v as i32
}

/// Port of `compress` (`api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java:18`).
pub fn compress(x: i64, y: i64, z: i64) -> Result<i64, String> {
    Ok(worldpoint::compress(wrap(x), wrap(y), wrap(z)) as i64)
}

/// Port of `compressedX` (`api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java:22`).
pub fn compressed_x(compressed: i64) -> Result<i64, String> {
    Ok(worldpoint::getCompressedX(wrap(compressed)) as i64)
}

/// Port of `compressedY` (`api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java:26`).
pub fn compressed_y(compressed: i64) -> Result<i64, String> {
    Ok(worldpoint::getCompressedY(wrap(compressed)) as i64)
}

/// Port of `compressedPlane` (`api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java:30`).
pub fn compressed_plane(compressed: i64) -> Result<i64, String> {
    Ok(worldpoint::getCompressedPlane(wrap(compressed)) as i64)
}

/// Port of `dx` (`api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java:34`).
pub fn dx(compressed: i64, n: i64) -> Result<i64, String> {
    Ok(worldpoint::dx(wrap(compressed), wrap(n)) as i64)
}

/// Port of `dy` (`api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java:38`).
pub fn dy(compressed: i64, n: i64) -> Result<i64, String> {
    Ok(worldpoint::dy(wrap(compressed), wrap(n)) as i64)
}

/// Port of `dxy` (`api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java:42`).
pub fn dxy(compressed: i64, nx: i64, ny: i64) -> Result<i64, String> {
    Ok(worldpoint::dxy(wrap(compressed), wrap(nx), wrap(ny)) as i64)
}

/// Port of `jagexX` (`api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java`)
/// — the x extraction of `fromJagexCoord`.
pub fn jagex_x(c: i64) -> Result<i64, String> {
    Ok(worldpoint::jagexX(wrap(c)) as i64)
}

/// Port of `jagexY` (`api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java`)
/// — the y extraction of `fromJagexCoord`.
pub fn jagex_y(c: i64) -> Result<i64, String> {
    Ok(worldpoint::jagexY(wrap(c)) as i64)
}

/// Port of `jagexPlane` (`api/src/main/java/com/tonic/seams/WorldPointUtilSeam.java`)
/// — the plane extraction of `fromJagexCoord`.
pub fn jagex_plane(c: i64) -> Result<i64, String> {
    Ok(worldpoint::jagexPlane(wrap(c)) as i64)
}

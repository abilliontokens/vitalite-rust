//! `WorldPointUtil` packing helpers (`api/.../util/WorldPointUtil.java`
//! compress/fromCompressed/getCompressedX/Y/Plane/dx/dy/dxy at lines
//! 171-261 and fromJagexCoord at 301-304), scalar forms only: the
//! `WorldPoint`-taking original extracts x/y/plane in Java first.
//!
//! One source, two builds: this crate's `src/port.rs` includes this
//! file for the native gate, and `rust/bytecode/src/lib.rs` mounts it
//! by path as the JVM class `bytecode_spike.worldpoint`. Function
//! names keep the Java spellings so the generated class matches the
//! facade's method names.

#![allow(non_snake_case)]

/// `x | y << 14 | z << 29` with wrapping `int` shifts (Java shift
/// counts mask to 0..31; the constants here are already in range).
pub fn compress(x: i32, y: i32, z: i32) -> i32 {
    x | (y << 14) | (z << 29)
}

/// `(short) (compressed & 0x3FFF)`.
pub fn getCompressedX(compressed: i32) -> i16 {
    (compressed & 0x3FFF) as i16
}

/// `(short) ((compressed >>> 14) & 0x7FFF)`.
pub fn getCompressedY(compressed: i32) -> i16 {
    (((compressed as u32) >> 14) & 0x7FFF) as i16
}

/// `(byte) ((compressed >>> 29) & 7)`.
pub fn getCompressedPlane(compressed: i32) -> i8 {
    (((compressed as u32) >> 29) & 7) as i8
}

/// `compressed + n`.
pub fn dx(compressed: i32, n: i32) -> i32 {
    compressed.wrapping_add(n)
}

/// `compressed + (n << 14)`.
pub fn dy(compressed: i32, n: i32) -> i32 {
    compressed.wrapping_add(n << 14)
}

/// `compressed + nx + (ny << 14)`.
pub fn dxy(compressed: i32, nx: i32, ny: i32) -> i32 {
    compressed.wrapping_add(nx).wrapping_add(ny << 14)
}

/// `(c >>> 14) & 0x3FFF` (the x of `fromJagexCoord`).
pub fn jagexX(c: i32) -> i32 {
    (((c as u32) >> 14) & 0x3FFF) as i32
}

/// `c & 0x3FFF` (the y of `fromJagexCoord`).
pub fn jagexY(c: i32) -> i32 {
    c & 0x3FFF
}

/// `(c >>> 28) & 0x3` (the plane of `fromJagexCoord`).
pub fn jagexPlane(c: i32) -> i32 {
    (((c as u32) >> 28) & 3) as i32
}

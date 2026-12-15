//! `Compass` int helpers (`api/.../sailing/sea/Compass.java` lines
//! 38-67). `bearing` (atan2) and `name` (String table) stay Java.
//!
//! One source, two builds: `rust/bytecode/src/lib.rs` mounts this file
//! as `pub mod compass` for the JVM classes, and compass-rs's
//! `src/port.rs` includes it by path for the native gate. Function
//! names keep the Java spellings so the generated class matches the
//! facade's method names.

#![allow(non_snake_case)]

/// `((bearing + 64) & 2047) / 128` with wrapping `int` addition.
pub fn of(bearing: i32) -> i32 {
    (bearing.wrapping_add(64) & 2047) / 128
}

/// `(heading * 128) & 2047`.
pub fn bearingOf(heading: i32) -> i32 {
    heading.wrapping_mul(128) & 2047
}

/// Signed shortest turn in -1023..1024.
pub fn shortestArc(from: i32, to: i32) -> i32 {
    let arc = to.wrapping_sub(from) & 2047;
    if arc > 1024 {
        0i32.wrapping_sub(2048i32.wrapping_sub(arc))
    } else {
        arc
    }
}

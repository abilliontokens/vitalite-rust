//! `Distance` int overloads (`api/.../util/Distance.java` int forms).
//!
//! One source, two builds: `rust/bytecode/src/lib.rs` mounts this file
//! as `pub mod distance` for the JVM classes, and distance-rs's
//! `src/port.rs` includes it by path for the native gate. The only
//! backend-specific piece is the square root: the JVM target
//! (`target_os = "jvm"`, the custom `jvm-unknown-jvm` spec) lowers
//! `core::intrinsics::sqrtf64` to the allowed
//! `org/rustlang/runtime/Intrinsics.sqrtf64`, while a native build
//! uses `f64::sqrt`. The `#![feature(core_intrinsics)]` needed by the
//! former lives only in the bytecode crate root, so this file (and
//! the gate crates) still build on stable.

#![allow(non_snake_case, unexpected_cfgs)]

#[cfg(target_os = "jvm")]
use core::intrinsics::sqrtf64;
#[cfg(not(target_os = "jvm"))]
fn sqrtf64(v: f64) -> f64 {
    v.sqrt()
}

/// 0 - v when negative: identical to `Math.abs` for every `i32`,
/// including `MIN_VALUE` (which stays `MIN_VALUE`).
#[inline(always)]
fn abs_wrap(v: i32) -> i32 {
    if v < 0 { 0i32.wrapping_sub(v) } else { v }
}

/// `(int) Math.sqrt(dx*dx + dy*dy)` with wrapping `int` arithmetic.
pub fn euclidean(x1: i32, y1: i32, x2: i32, y2: i32) -> i32 {
    let dx = x2.wrapping_sub(x1);
    let dy = y2.wrapping_sub(y1);
    let sum = dx.wrapping_mul(dx).wrapping_add(dy.wrapping_mul(dy));
    sqrtf64(sum as f64) as i32
}

/// `Math.abs(x2-x1) + Math.abs(y2-y1)` with wrapping `int` arithmetic.
pub fn manhattan(x1: i32, y1: i32, x2: i32, y2: i32) -> i32 {
    abs_wrap(x2.wrapping_sub(x1)).wrapping_add(abs_wrap(y2.wrapping_sub(y1)))
}

/// `Math.max(Math.abs(x2-x1), Math.abs(y2-y1))`.
pub fn chebyshev(x1: i32, y1: i32, x2: i32, y2: i32) -> i32 {
    let dx = abs_wrap(x2.wrapping_sub(x1));
    let dy = abs_wrap(y2.wrapping_sub(y1));
    if dx >= dy { dx } else { dy }
}

/// `(int) (D * (dx + dy) + (D2 - 2*D) * Math.min(dx, dy))`, `D = 1.0`,
/// `D2 = Math.sqrt(2)`, with wrapping `int` arithmetic before widening.
pub fn diagonal(x1: i32, y1: i32, x2: i32, y2: i32) -> i32 {
    let dx = abs_wrap(x2.wrapping_sub(x1));
    let dy = abs_wrap(y2.wrapping_sub(y1));
    let d: f64 = 1.0;
    let d2: f64 = sqrtf64(2.0);
    let min = if dx <= dy { dx } else { dy };
    (d * dx.wrapping_add(dy) as f64 + (d2 - 2.0 * d) * min as f64) as i32
}

/// `dx*dx + dy*dy` with wrapping `int` arithmetic.
pub fn euclideanSquared(x1: i32, y1: i32, x2: i32, y2: i32) -> i32 {
    let dx = x2.wrapping_sub(x1);
    let dy = y2.wrapping_sub(y1);
    dx.wrapping_mul(dx).wrapping_add(dy.wrapping_mul(dy))
}

//! Phase 7 helpers compiled to JVM bytecode by `rustc_codegen_jvm`
//! (pinned nightly-2026-10-23, backend commit 67e89c1b).
//!
//! Every group is a `pub mod` so it lowers to its own class
//! (`bytecode_spike::<group>`) and its Java facade can check that one
//! class's presence independently: a group that fails the
//! constant-pool scan stays Java without blocking the others.
//!
//! Backend traps designed around (each forced by an observed scan
//! failure in the spike):
//! - free functions only, no `pub struct` wrappers (a wrapper emits a
//!   dead `Pointer.copyManagedValue` reference into `org/rustlang/core`);
//! - no `wrapping_abs`/`wrapping_neg` (they call `org/rustlang/core/num`):
//!   hand-written via `wrapping_sub` from zero, identical to Java
//!   `Math.abs`/`-x` including `MIN_VALUE`;
//! - no `f64::sqrt`/`f64::abs` method calls (they call
//!   `org/rustlang/std/f64` wrappers): `core::intrinsics::sqrtf64` lowers
//!   to the allowed `Intrinsics.sqrtf64`;
//! - scalars only: slice/array parameters, fixed-size array values and
//!   static-table indexing all pull `Pointer`/`SliceView`/`Utf8View`
//!   into the generated class (probed 2026-12-15), so array-shaped
//!   originals are ported as scalar step functions driven by their
//!   Java facade loop.
//!
//! Java `int`/`long` arithmetic wraps; every operation that can
//! overflow uses `wrapping_*` so results match in both profiles.

#![feature(core_intrinsics)]

/// `Distance` int overloads (`api/.../util/Distance.java:44-158` int
/// forms at lines 51-56, 85-88, 117-120, 151-158, 188-193).
pub mod distance {
    use core::intrinsics::sqrtf64;

    /// 0 - v when negative: identical to `Math.abs` for every `i32`,
    /// including `MIN_VALUE` (which stays `MIN_VALUE`).
    #[inline(always)]
    fn abs_wrap(v: i32) -> i32 {
        if v < 0 {
            0i32.wrapping_sub(v)
        } else {
            v
        }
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
}

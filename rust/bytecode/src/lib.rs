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

/// `WorldPointUtil` packing helpers (`api/.../util/WorldPointUtil.java`
/// compress/fromCompressed/getCompressedX/Y/Plane/dx/dy/dxy at lines
/// 171-261 and fromJagexCoord at 301-304), scalar forms only: the
/// `WorldPoint`-taking original extracts x/y/plane in Java first.
pub mod worldpoint {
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
}

/// `Compass` int helpers (`api/.../sailing/sea/Compass.java` lines
/// 38-67). `bearing` (atan2) and `name` (String table) stay Java.
pub mod compass {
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
}

/// `VarInt` (`api/.../objects/VarInt.java` lines 17-80). The stream
/// loops stay in the Java facade (streams are objects); the byte
/// computation, shifting and size loops are scalar functions here.
pub mod varint {
    fn var_long_size_u(mut v: u64) -> i32 {
        let mut size = 1i32;
        while v & !0x7Fu64 != 0 {
            size += 1;
            v >>= 7;
        }
        size
    }

    /// `varLongSize(value & 0xFFFFFFFFL)` for an `int` value.
    pub fn varIntSize(value: i32) -> i32 {
        var_long_size_u(value as u32 as u64)
    }

    /// Byte count of the unsigned LEB128 form, sign bits included
    /// (a negative long takes 10 bytes, as in the original loop).
    pub fn varLongSize(value: i64) -> i32 {
        var_long_size_u(value as u64)
    }

    /// The next byte to write: terminal byte when no bits above bit 6
    /// remain, else `(value & 0x7F) | 0x80`.
    pub fn encodeByte(value: i64) -> i32 {
        let v = value as u64;
        if v & !0x7Fu64 == 0 {
            (v & 0xFF) as i32
        } else {
            ((v & 0x7F) | 0x80) as i32
        }
    }

    /// `value >>> 7`.
    pub fn encodeNext(value: i64) -> i64 {
        ((value as u64) >> 7) as i64
    }

    /// `result | ((b & 0x7F) << shift)` with the shift masked to 0..63
    /// exactly as a Java `long` shift behaves.
    pub fn decodeStep(result: i64, shift: i32, b: i32) -> i64 {
        result | (((b & 0x7F) as i64) << (shift & 63))
    }
}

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

/// `TextUtil` codec steps (`base-api/.../util/TextUtil.java` lines
/// 5-177). The array/string loops stay in the Java facade so every
/// bounds and null check fires at the original site; each step here is
/// the original loop body's pure computation on scalars.
pub mod textutil {
    /// One cp1252 decode step: byte 0 is skipped (-1), bytes 128..159 go
    /// through the extension table (zero entries become '?'), every
    /// other byte is its own char.
    pub fn cp1252ByteToChar(b: i32) -> i32 {
        if b == 0 {
            -1
        } else if b >= 128 && b < 160 {
            match b {
                128 => 0x20AC,
                129 => 63,
                130 => 0x201A,
                131 => 0x0192,
                132 => 0x201E,
                133 => 0x2026,
                134 => 0x2020,
                135 => 0x2021,
                136 => 0x02C6,
                137 => 0x2030,
                138 => 0x0160,
                139 => 0x2039,
                140 => 0x0152,
                141 => 63,
                142 => 0x017D,
                143 => 63,
                144 => 63,
                145 => 0x2018,
                146 => 0x2019,
                147 => 0x201C,
                148 => 0x201D,
                149 => 0x2022,
                150 => 0x2013,
                151 => 0x2014,
                152 => 0x02DC,
                153 => 0x2122,
                154 => 0x0161,
                155 => 0x203A,
                156 => 0x0153,
                157 => 63,
                158 => 0x017E,
                _ => 0x0178,
            }
        } else {
            b
        }
    }

    /// One cp1252 encode step: the original if-chain from the extension
    /// chars to their byte values (returned as the signed byte widened
    /// to int, exactly as assigned into the Java `byte[]`).
    pub fn cp1252CharToByte(c: i32) -> i32 {
        if (c <= 0 || c >= 128) && (c < 160 || c > 255) {
            match c {
                8364 => -128,
                8218 => -126,
                402 => -125,
                8222 => -124,
                8230 => -123,
                8224 => -122,
                8225 => -121,
                710 => -120,
                8240 => -119,
                352 => -118,
                8249 => -117,
                338 => -116,
                381 => -114,
                8216 => -111,
                8217 => -110,
                8220 => -109,
                8221 => -108,
                8226 => -107,
                8211 => -106,
                8212 => -105,
                732 => -104,
                8482 => -103,
                353 => -102,
                8250 => -101,
                339 => -100,
                382 => -98,
                376 => -97,
                _ => 63,
            }
        } else {
            c
        }
    }

    /// One UTF-8 decode step over up to four peeked bytes: returns the
    /// code point (or 65533) in the low 32 bits and the consumed byte
    /// count in bits 32.. The 4-byte branch keeps the original's
    /// both-branches-65533 quirk. `avail` is the window bytes remaining
    /// including `b1`; peeked bytes beyond the window or the array are
    /// passed as 0 by the facade and only consulted under the same
    /// `avail` guards as the original's reads.
    pub fn utf8DecodeOne(b1: i32, b2: i32, b3: i32, b4: i32, avail: i32) -> i64 {
        let (cp, consumed): (i32, i32) = if b1 < 128 {
            (b1, 1)
        } else if b1 < 192 {
            (65533, 1)
        } else if b1 < 224 {
            if avail >= 2 && b2 & 192 == 128 {
                let cp = ((b1 & 31) << 6) | (b2 & 63);
                if cp < 128 { (65533, 2) } else { (cp, 2) }
            } else {
                (65533, 1)
            }
        } else if b1 < 240 {
            if avail >= 3 && b2 & 192 == 128 && b3 & 192 == 128 {
                let cp = ((b1 & 15) << 12) | ((b2 & 63) << 6) | (b3 & 63);
                if cp < 2048 { (65533, 3) } else { (cp, 3) }
            } else {
                (65533, 1)
            }
        } else if b1 < 248 {
            if avail >= 4 && b2 & 192 == 128 && b3 & 192 == 128 && b4 & 192 == 128 {
                (65533, 4)
            } else {
                (65533, 1)
            }
        } else {
            (65533, 1)
        };
        (cp as i64 & 0xFFFF_FFFF) | ((consumed as i64) << 32)
    }

    /// One UTF-8 encode step for a single UTF-16 code unit: the encoded
    /// bytes little-endian in bits 0..24 and their count in bits 24...
    pub fn utf8EncodeChar(c: i32) -> i64 {
        if c <= 0x7F {
            (c as i64 & 0xFF) | (1 << 24)
        } else if c <= 0x7FF {
            (((0xC0 | (c >> 6)) & 0xFF) as i64)
                | ((((0x80 | (c & 63)) & 0xFF) as i64) << 8)
                | (2 << 24)
        } else {
            (((0xE0 | (c >> 12)) & 0xFF) as i64)
                | ((((0x80 | ((c >> 6) & 63)) & 0xFF) as i64) << 8)
                | ((((0x80 | (c & 63)) & 0xFF) as i64) << 16)
                | (3 << 24)
        }
    }
}

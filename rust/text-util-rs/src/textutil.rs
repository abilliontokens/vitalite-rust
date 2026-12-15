//! `TextUtil` codec steps (`base-api/.../util/TextUtil.java` lines
//! 5-177). The array/string loops stay in the Java facade so every
//! bounds and null check fires at the original site; each step here
//! is the original loop body's pure computation on scalars.
//!
//! One source, two builds: this crate's `src/port.rs` includes this
//! file for the native gate (its loops call these steps), and
//! `rust/bytecode/src/lib.rs` mounts it by path as the JVM class
//! `bytecode_spike.textutil`. Function names keep the Java spellings
//! so the generated class matches the facade's method names.

#![allow(non_snake_case, clippy::manual_range_contains)]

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
/// count in bits 32... The 4-byte branch keeps the original's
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
        (((0xC0 | (c >> 6)) & 0xFF) as i64) | ((((0x80 | (c & 63)) & 0xFF) as i64) << 8) | (2 << 24)
    } else {
        (((0xE0 | (c >> 12)) & 0xFF) as i64)
            | ((((0x80 | ((c >> 6) & 63)) & 0xFF) as i64) << 8)
            | ((((0x80 | (c & 63)) & 0xFF) as i64) << 16)
            | (3 << 24)
    }
}

//! `VarInt` (`api/.../objects/VarInt.java` lines 17-80). The stream
//! loops stay in the Java facade (streams are objects); the byte
//! computation, shifting and size loops are scalar functions here.
//!
//! One source, two builds: this crate's `src/port.rs` includes this
//! file for the native gate, and `rust/bytecode/src/lib.rs` mounts it
//! by path as the JVM class `bytecode_spike.varint`. Function names
//! keep the Java spellings so the generated class matches the
//! facade's method names.

#![allow(non_snake_case)]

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

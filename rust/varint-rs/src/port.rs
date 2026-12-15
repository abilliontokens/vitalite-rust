//! Native gate port of `VarInt`'s size functions
//! (`api/src/main/java/com/tonic/services/pathfinder/objects/VarInt.java`
//! lines 66-80).
//!
//! The production bytecode exports in `rust/bytecode/src/lib.rs`
//! (`pub mod varint`) carry the same loops; this i64-shaped copy is
//! what `rust-anything gate` measures, and the JVM differential ties
//! the two together. The stream-based encode/decode exports stay out
//! of this crate (the bridge scanner refuses the `DataInputStream` /
//! `DataOutputStream` calls transitively) and are covered by the
//! facade differential instead, byte for byte and exception for
//! exception.

#![forbid(unsafe_code)]

fn var_long_size_u(mut v: u64) -> i64 {
    let mut size = 1i64;
    while v & !0x7Fu64 != 0 {
        size += 1;
        v >>= 7;
    }
    size
}

/// Port of `varIntSize` (`api/src/main/java/com/tonic/seams/VarIntSeam.java:44`).
pub fn var_int_size(value: i64) -> Result<i64, String> {
    Ok(var_long_size_u(value as i32 as u32 as u64))
}

/// Port of `varLongSize` (`api/src/main/java/com/tonic/seams/VarIntSeam.java:48`).
pub fn var_long_size(value: i64) -> Result<i64, String> {
    Ok(var_long_size_u(value as u64))
}

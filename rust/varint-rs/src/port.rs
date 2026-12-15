//! Native gate port of `VarInt`'s size functions
//! (`api/src/main/java/com/tonic/services/pathfinder/objects/VarInt.java`
//! lines 66-80) and the scalar steps of its stream loops.
//!
//! The arithmetic itself lives in the one shared source,
//! `src/varint.rs` in this crate, which `rust/bytecode/src/lib.rs`
//! mounts by path as the JVM class `bytecode_spike.varint`; only the
//! i64 widening the bridge needs is here. The stream-based
//! encode/decode exports stay out of this crate (the bridge scanner
//! refuses the `DataInputStream` / `DataOutputStream` calls
//! transitively) and are covered by the facade differential instead.

#![forbid(unsafe_code)]

#[path = "varint.rs"]
mod varint;

fn wrap(v: i64) -> i32 {
    v as i32
}

/// Port of `varIntSize` (`api/src/main/java/com/tonic/seams/VarIntSeam.java:44`).
pub fn var_int_size(value: i64) -> Result<i64, String> {
    Ok(varint::varIntSize(wrap(value)) as i64)
}

/// Port of `varLongSize` (`api/src/main/java/com/tonic/seams/VarIntSeam.java:48`).
pub fn var_long_size(value: i64) -> Result<i64, String> {
    Ok(varint::varLongSize(value) as i64)
}

/// Port of `encodeByte` (`api/src/main/java/com/tonic/seams/VarIntSeam.java`)
/// — the next byte of `writeVarLong`.
pub fn encode_byte(value: i64) -> Result<i64, String> {
    Ok(varint::encodeByte(value) as i64)
}

/// Port of `encodeNext` (`api/src/main/java/com/tonic/seams/VarIntSeam.java`)
/// — `value >>> 7` in `writeVarLong`.
pub fn encode_next(value: i64) -> Result<i64, String> {
    Ok(varint::encodeNext(value))
}

/// Port of `decodeStep` (`api/src/main/java/com/tonic/seams/VarIntSeam.java`)
/// — one `(b & 0x7F) << shift` step of `readVarLong`.
pub fn decode_step(result: i64, shift: i64, b: i64) -> Result<i64, String> {
    Ok(varint::decodeStep(result, wrap(shift), wrap(b)))
}

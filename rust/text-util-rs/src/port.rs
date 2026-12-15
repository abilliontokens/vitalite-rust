//! Native gate port of the `TextUtil` codecs
//! (`base-api/src/main/java/com/tonic/util/TextUtil.java` lines 5-177),
//! including the seam's JSON envelope and Java exception fabrication.
//!
//! The per-element steps live in the one shared source,
//! `src/textutil.rs` in this crate, which `rust/bytecode/src/lib.rs`
//! mounts by path as the JVM class `bytecode_spike.textutil`; the
//! loops, destination handling and exception sites below call those
//! steps so bounds fire at the original indexes. This i64-shaped
//! copy is what `rust-anything gate` measures, and the JVM
//! differential ties the two together.

#![forbid(unsafe_code)]

#[path = "textutil.rs"]
mod textutil;

const AIOOBE: &str = "java.lang.ArrayIndexOutOfBoundsException";
const NEG_SIZE: &str = "java.lang.NegativeArraySizeException";
const SIOOBE: &str = "java.lang.StringIndexOutOfBoundsException";
const OOM: &str = "java.lang.OutOfMemoryError";
const MAX_SEAM_DEST: i32 = 1_000_000;
/// HotSpot's char-array VM limit on Temurin 11: `new char[n]` fails with
/// "Requested array size exceeds VM limit" above Integer.MAX_VALUE - 2
/// (probed 2026-12-15: 2147483645 allocates, 2147483646 fails).
const MAX_CHAR_ARRAY: i32 = 2_147_483_645;

fn wrap(v: i64) -> i32 {
    v as i32
}

/// SeamJson.escapeString over UTF-16 code units.
fn escape_units(units: &[u16]) -> String {
    let mut out = String::from("\"");
    for &c in units {
        if c == b'"' as u16 {
            out.push_str("\\\"");
        } else if c == b'\\' as u16 {
            out.push_str("\\\\");
        } else if !(0x20..=0x7E).contains(&c) {
            out.push_str(&format!("\\u{c:04x}"));
        } else {
            out.push(c as u8 as char);
        }
    }
    out.push('"');
    out
}

fn err_env(class: &str, message: Option<String>) -> String {
    let msg = match &message {
        Some(m) => escape_units(&m.encode_utf16().collect::<Vec<u16>>()),
        None => "null".to_string(),
    };
    let class_units: Vec<u16> = class.encode_utf16().collect();
    format!(
        "{{\"error\":{{\"class\":{},\"message\":{}}}}}",
        escape_units(&class_units),
        msg
    )
}

fn aioobe(index: i32, len: i64) -> String {
    err_env(
        AIOOBE,
        Some(format!("Index {index} out of bounds for length {len}")),
    )
}

/// The `new char[length]` allocation both decoders start with.
fn alloc_check(length: i32) -> Option<String> {
    if length < 0 {
        Some(err_env(NEG_SIZE, Some(length.to_string())))
    } else if length > MAX_CHAR_ARRAY {
        Some(err_env(
            OOM,
            Some("Requested array size exceeds VM limit".to_string()),
        ))
    } else {
        None
    }
}

fn byte_at(bytes: &[i64], index: i32) -> Result<i32, String> {
    if index < 0 || index as i64 >= bytes.len() as i64 {
        Err(aioobe(index, bytes.len() as i64))
    } else {
        Ok((bytes[index as usize] as i32) & 0xFF)
    }
}

fn byte_list(bytes: &[i32]) -> String {
    let parts: Vec<String> = bytes.iter().map(i32::to_string).collect();
    format!("[{}]", parts.join(","))
}

/// Port of `decodeCp1252` (`base-api/src/main/java/com/tonic/seams/TextUtilSeam.java:23`).
pub fn decode_cp1252(bytes: Vec<i64>, offset: i64, length: i64) -> Result<String, String> {
    let (offset, length) = (wrap(offset), wrap(length));
    if let Some(e) = alloc_check(length) {
        return Ok(e);
    }
    let mut chars: Vec<u16> = Vec::new();
    let mut i = 0i32;
    while i < length {
        match byte_at(&bytes, offset.wrapping_add(i)) {
            Ok(b) => {
                let c = textutil::cp1252ByteToChar(b);
                if c != -1 {
                    chars.push(c as u16);
                }
            }
            Err(e) => return Ok(e),
        }
        i += 1;
    }
    Ok(format!("{{\"value\":{}}}", escape_units(&chars)))
}

/// Port of `decodeUtf8` (`base-api/src/main/java/com/tonic/seams/TextUtilSeam.java:31`).
pub fn decode_utf8(bytes: Vec<i64>, offset: i64, length: i64) -> Result<String, String> {
    let (offset, length) = (wrap(offset), wrap(length));
    if let Some(e) = alloc_check(length) {
        return Ok(e);
    }
    let end = offset.wrapping_add(length);
    let mut chars: Vec<u16> = Vec::new();
    let mut byte_index = offset;
    while byte_index < end {
        let avail = end.wrapping_sub(byte_index);
        let b1 = match byte_at(&bytes, byte_index) {
            Ok(v) => v,
            Err(e) => return Ok(e),
        };
        let mut peeked = [0i32; 3];
        for (slot, delta) in [(0usize, 1i32), (1, 2), (2, 3)] {
            let need = delta + 1;
            if avail < need {
                continue;
            }
            let idx = byte_index.wrapping_add(delta);
            if idx < 0 {
                return Ok(aioobe(idx, bytes.len() as i64));
            }
            if idx as i64 >= bytes.len() as i64 {
                continue;
            }
            peeked[slot] = (bytes[idx as usize] as i32) & 0xFF;
        }
        let (b2, b3, b4) = (peeked[0], peeked[1], peeked[2]);
        let packed = textutil::utf8DecodeOne(b1, b2, b3, b4, avail);
        let cp = (packed & 0xFFFF_FFFF) as i32;
        let consumed = (packed >> 32) as i32;
        chars.push(cp as u16);
        byte_index = byte_index.wrapping_add(consumed);
    }
    Ok(format!("{{\"value\":{}}}", escape_units(&chars)))
}

/// Port of `encodeCp1252` (`base-api/src/main/java/com/tonic/seams/TextUtilSeam.java:39`).
pub fn encode_cp1252(str: String, start: i64, end: i64) -> Result<String, String> {
    let (start, end) = (wrap(start), wrap(end));
    let count = end.wrapping_sub(start);
    let units: Vec<u16> = str.encode_utf16().collect();
    let dest_size: i32 = if count > MAX_SEAM_DEST {
        units.len() as i32 + 1
    } else {
        count.max(0)
    };
    let latin1 = units.iter().all(|&u| u <= 0xFF);
    let mut written: Vec<i32> = Vec::new();
    let mut i = 0i32;
    while i < count {
        let idx = start.wrapping_add(i);
        if idx < 0 || idx as usize >= units.len() {
            let msg = if latin1 {
                format!("String index out of range: {idx}")
            } else {
                format!("index {idx},length {}", units.len())
            };
            return Ok(err_env(SIOOBE, Some(msg)));
        }
        if i >= dest_size {
            return Ok(aioobe(i, dest_size as i64));
        }
        written.push(textutil::cp1252CharToByte(units[idx as usize] as i32) as i8 as i32);
        i += 1;
    }
    Ok(format!(
        "{{\"count\":{count},\"bytes\":{}}}",
        byte_list(&written)
    ))
}

/// Port of `encodeUtf8` (`base-api/src/main/java/com/tonic/seams/TextUtilSeam.java:54`).
pub fn encode_utf8(str: String) -> Result<String, String> {
    let mut written: Vec<i32> = Vec::new();
    for c in str.encode_utf16() {
        let packed = textutil::utf8EncodeChar(c as i32);
        let count = (packed >> 24) as i32;
        for k in 0..count {
            written.push((((packed >> (8 * k)) & 0xFF) as u8 as i8) as i32);
        }
    }
    Ok(format!(
        "{{\"count\":{},\"bytes\":{}}}",
        written.len(),
        byte_list(&written)
    ))
}

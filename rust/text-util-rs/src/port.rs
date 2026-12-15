//! Native gate port of the `TextUtil` codecs
//! (`base-api/src/main/java/com/tonic/util/TextUtil.java` lines 5-177),
//! including the seam's JSON envelope and Java exception fabrication.
//!
//! The production bytecode exports in `rust/bytecode/src/lib.rs`
//! (`pub mod textutil`) carry the same per-element steps; the loops,
//! destination handling and exception sites stay in the Java facade so
//! bounds fire at the original indexes. This i64-shaped copy is what
//! `rust-anything gate` measures, and the JVM differential ties the
//! two together.

#![forbid(unsafe_code)]

const AIOOBE: &str = "java.lang.ArrayIndexOutOfBoundsException";
const NEG_SIZE: &str = "java.lang.NegativeArraySizeException";
const SIOOBE: &str = "java.lang.StringIndexOutOfBoundsException";
const OOM: &str = "java.lang.OutOfMemoryError";
const MAX_SEAM_DEST: i32 = 1_000_000;
/// HotSpot's char-array VM limit on Temurin 11: `new char[n]` fails with
/// "Requested array size exceeds VM limit" above Integer.MAX_VALUE - 2
/// (probed 2026-12-15: 2147483645 allocates, 2147483646 fails).
const MAX_CHAR_ARRAY: i32 = 2_147_483_645;
const CP1252_EXT: [i32; 32] = [
    0x20AC, 0, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039,
    0x0152, 0, 0x017D, 0, 0, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC,
    0x2122, 0x0161, 0x203A, 0x0153, 0, 0x017E, 0x0178,
];
const CP1252_ENC: [(i32, i32); 27] = [
    (8364, -128),
    (8218, -126),
    (402, -125),
    (8222, -124),
    (8230, -123),
    (8224, -122),
    (8225, -121),
    (710, -120),
    (8240, -119),
    (352, -118),
    (8249, -117),
    (338, -116),
    (381, -114),
    (8216, -111),
    (8217, -110),
    (8220, -109),
    (8221, -108),
    (8226, -107),
    (8211, -106),
    (8212, -105),
    (732, -104),
    (8482, -103),
    (353, -102),
    (8250, -101),
    (339, -100),
    (382, -98),
    (376, -97),
];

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

fn cp1252_byte_to_char(b: i32) -> i32 {
    if b == 0 {
        -1
    } else if (128..160).contains(&b) {
        let v = CP1252_EXT[(b - 128) as usize];
        if v == 0 { 63 } else { v }
    } else {
        b
    }
}

fn cp1252_char_to_byte(c: i32) -> i32 {
    if c == 0 || (128..160).contains(&c) || c > 255 {
        CP1252_ENC
            .iter()
            .find(|(ch, _)| *ch == c)
            .map_or(63, |(_, byte)| *byte)
    } else {
        c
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
                let c = cp1252_byte_to_char(b);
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
        written.push(cp1252_char_to_byte(units[idx as usize] as i32) as i8 as i32);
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
        let c = c as i32;
        if c <= 0x7F {
            written.push(c as i8 as i32);
        } else if c <= 0x7FF {
            written.push((((0xC0 | (c >> 6)) & 0xFF) as u8 as i8) as i32);
            written.push((((0x80 | (c & 63)) & 0xFF) as u8 as i8) as i32);
        } else {
            written.push((((0xE0 | (c >> 12)) & 0xFF) as u8 as i8) as i32);
            written.push((((0x80 | ((c >> 6) & 63)) & 0xFF) as u8 as i8) as i32);
            written.push((((0x80 | (c & 63)) & 0xFF) as u8 as i8) as i32);
        }
    }
    Ok(format!(
        "{{\"count\":{},\"bytes\":{}}}",
        written.len(),
        byte_list(&written)
    ))
}

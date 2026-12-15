//! Rust port of the plugin hub: manifest fetch/cache, state file, jar download verify,
//! ECDSA signature verification, version comparison and repository address handling.
//! The scenario exports mirror `com.tonic.seams.HubSeam`; the typed entries below them
//! (`fetch_manifest`, `read_hub_state`, `download_to_file`, `verify_signature`,
//! `compare_versions`, `runs_on_version`, `resolve_repo`, `repo_label`, `sha256_file`)
//! are the production-shaped surface the scenario exports exercise.

#![forbid(unsafe_code)]

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

// ---------------------------------------------------------------- Java-string helpers

/// A Java `String` as UTF-16 code units (lone surrogates preserved).
pub type JStr = Vec<u16>;

fn ju(s: &str) -> JStr {
    s.encode_utf16().collect()
}

fn is_ascii_digit_u16(c: u16) -> bool {
    (0x30..=0x39).contains(&c)
}

fn is_ascii_alnum_u16(c: u16) -> bool {
    is_ascii_digit_u16(c) || (0x41..=0x5A).contains(&c) || (0x61..=0x7A).contains(&c)
}

fn escape_seam(units: &[u16]) -> String {
    let mut out = String::with_capacity(units.len() * 2 + 2);
    out.push('"');
    for &c in units {
        match c {
            0x22 => out.push_str("\\\""),
            0x5C => out.push_str("\\\\"),
            0x20..=0x7E => {
                let _ = write!(out, "{}", c as u8 as char);
            }
            _ => {
                let _ = write!(out, "\\u{:04x}", c);
            }
        }
    }
    out.push('"');
    out
}

fn escape_opt(units: Option<&[u16]>) -> String {
    match units {
        Some(u) => escape_seam(u),
        None => "null".to_string(),
    }
}

/// UTF-16 units to UTF-8 bytes the way Java encodes a `String` (paired surrogates combine,
/// lone surrogates become `?`).
fn encode_units_utf8(units: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let u = units[i];
        if (0xD800..0xDC00).contains(&u)
            && i + 1 < units.len()
            && (0xDC00..0xE000).contains(&units[i + 1])
        {
            let scalar = 0x10000 + (((u - 0xD800) as u32) << 10) + (units[i + 1] - 0xDC00) as u32;
            let mut buf = [0u8; 4];
            if let Some(ch) = char::from_u32(scalar) {
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
            i += 2;
        } else if (0xD800..0xE000).contains(&u) {
            out.push(b'?');
            i += 1;
        } else {
            let mut buf = [0u8; 4];
            if let Some(ch) = char::from_u32(u as u32) {
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
            i += 1;
        }
    }
    out
}

/// Strict UTF-8 encoding as `Files.writeString` performs it: a lone surrogate is
/// unmappable (`Err` carries the JDK malformed length, 1 per lone surrogate).
fn encode_units_utf8_strict(units: &[u16]) -> Result<Vec<u8>, usize> {
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let u = units[i];
        if (0xD800..0xDC00).contains(&u) && (0xDC00..0xE000).contains(&units[i + 1]) {
            let scalar = 0x10000 + (((u - 0xD800) as u32) << 10) + (units[i + 1] - 0xDC00) as u32;
            let mut buf = [0u8; 4];
            if let Some(ch) = char::from_u32(scalar) {
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
            i += 2;
        } else if (0xD800..0xE000).contains(&u) {
            return Err(1);
        } else {
            let mut buf = [0u8; 4];
            if let Some(ch) = char::from_u32(u as u32) {
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
            i += 1;
        }
    }
    Ok(out)
}

fn decode_java_utf8_lossy(bytes: &[u8]) -> JStr {
    String::from_utf8_lossy(bytes).encode_utf16().collect()
}

/// Strict UTF-8 decode; on failure the JDK `MalformedInputException` length
/// (`Input length = N`) as `StringCoding.decodeUTF8_0` (no-replace) computes it:
/// 1 for a bad 2-byte continuation or a sequence cut off by end of input, 2 for a
/// malformed second byte of a truncated 3-byte sequence, 3/4 for a malformed
/// complete 3/4-byte sequence.
fn decode_utf8_strict(bytes: &[u8]) -> Result<String, usize> {
    fn cont(b: u8) -> bool {
        b & 0xC0 == 0x80
    }
    fn malformed3_2(b1: u8, b2: u8) -> bool {
        (b1 == 0xE0 && (b2 & 0xE0) == 0x80) || !cont(b2)
    }
    let mut i = 0usize;
    while i < bytes.len() {
        let b1 = bytes[i];
        if b1 < 0x80 {
            i += 1;
            continue;
        }
        if (0xC2..=0xDF).contains(&b1) {
            if i + 1 < bytes.len() {
                if !cont(bytes[i + 1]) {
                    return Err(1);
                }
                i += 2;
            } else {
                return Err(1);
            }
        } else if (0xE0..=0xEF).contains(&b1) {
            if i + 2 < bytes.len() {
                let (b2, b3) = (bytes[i + 1], bytes[i + 2]);
                let malformed = (b1 == 0xE0 && (b2 & 0xE0) == 0x80) || !cont(b2) || !cont(b3);
                if malformed {
                    return Err(3);
                }
                let cp = (u32::from(b1 & 0x0F) << 12)
                    | (u32::from(b2 & 0x3F) << 6)
                    | u32::from(b3 & 0x3F);
                if (0xD800..0xE000).contains(&cp) {
                    return Err(3);
                }
                i += 3;
            } else if i + 1 < bytes.len() && malformed3_2(b1, bytes[i + 1]) {
                return Err(2);
            } else {
                return Err(1);
            }
        } else if (0xF0..=0xF7).contains(&b1) {
            if i + 3 < bytes.len() {
                let (b2, b3, b4) = (bytes[i + 1], bytes[i + 2], bytes[i + 3]);
                let cp = (u32::from(b1 & 0x07) << 18)
                    | (u32::from(b2 & 0x3F) << 12)
                    | (u32::from(b3 & 0x3F) << 6)
                    | u32::from(b4 & 0x3F);
                if !cont(b2) || !cont(b3) || !cont(b4) || !(0x10000..=0x10FFFF).contains(&cp) {
                    return Err(4);
                }
                i += 4;
            } else {
                return Err(1);
            }
        } else {
            return Err(1);
        }
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => Ok(s.to_string()),
        Err(_) => Err(1),
    }
}

fn us_ascii_decode(bytes: &[u8]) -> JStr {
    bytes
        .iter()
        .map(|&b| if b < 128 { b as u16 } else { 0xFFFD })
        .collect()
}

fn us_ascii_encode(units: &[u16]) -> Vec<u8> {
    units
        .iter()
        .map(|&u| if u < 128 { u as u8 } else { b'?' })
        .collect()
}

/// `String.trim()`: code units up to `U+0020` from both ends.
fn java_trim(units: &[u16]) -> &[u16] {
    let mut a = 0;
    let mut b = units.len();
    while a < b && units[a] <= 0x20 {
        a += 1;
    }
    while b > a && units[b - 1] <= 0x20 {
        b -= 1;
    }
    &units[a..b]
}

fn units_eq_ignore_ascii(a: &[u16], b: &str) -> bool {
    let bu: Vec<u16> = b.encode_utf16().collect();
    a.len() == bu.len()
        && a.iter().zip(bu.iter()).all(|(&x, &y)| {
            if x < 128 && y < 128 {
                (x as u8).eq_ignore_ascii_case(&(y as u8))
            } else {
                x == y
            }
        })
}

fn replace_units(hay: &[u16], needle: &[u16], repl: &[u16]) -> JStr {
    if needle.is_empty() {
        return hay.to_vec();
    }
    let mut out = Vec::with_capacity(hay.len());
    let mut i = 0;
    while i < hay.len() {
        if i + needle.len() <= hay.len() && &hay[i..i + needle.len()] == needle {
            out.extend_from_slice(repl);
            i += needle.len();
        } else {
            out.push(hay[i]);
            i += 1;
        }
    }
    out
}

fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(64);
    for b in digest.iter() {
        let _ = write!(out, "{b:02x}");
    }
    out
}

// ---------------------------------------------------------------- Base64 (JDK basic decoder)

/// `Base64.getDecoder().decode`, with the JDK's error texts. Values are code units/bytes.
fn b64_decode_vals(vals: &[u32]) -> Result<Vec<u8>, String> {
    let iae = |m: String| m;
    let illegal = |c: u32| iae(format!("Illegal base64 character {c:x}"));
    let wrong_ending = || iae("Input byte array has wrong 4-byte ending unit".to_string());
    let last_unit = || iae("Last unit does not have enough valid bits".to_string());
    fn sextet(c: u32) -> Option<u32> {
        match c {
            65..=90 => Some(c - 65),
            97..=122 => Some(c - 97 + 26),
            48..=57 => Some(c - 48 + 52),
            43 => Some(62),
            47 => Some(63),
            _ => None,
        }
    }
    if vals.len() == 1 {
        return Err(iae(
            "Input byte[] should at least have 2 bytes for base64 bytes".to_string(),
        ));
    }
    let mut out = Vec::new();
    let mut i = 0;
    while vals.len() - i >= 4 {
        let (a, b, c, d) = (vals[i], vals[i + 1], vals[i + 2], vals[i + 3]);
        let s0 = match sextet(a) {
            Some(v) => v,
            None if a == 61 => return Err(wrong_ending()),
            None => return Err(illegal(a)),
        };
        if b == 61 {
            return Err(last_unit());
        }
        let s1 = sextet(b).ok_or_else(|| illegal(b))?;
        if c == 61 {
            if d != 61 {
                return Err(wrong_ending());
            }
            out.push(((s0 << 2) | (s1 >> 4)) as u8);
            if i + 4 < vals.len() {
                return Err(iae(format!(
                    "Input byte array has incorrect ending byte at {}",
                    i + 4
                )));
            }
            return Ok(out);
        }
        let s2 = sextet(c).ok_or_else(|| illegal(c))?;
        if d == 61 {
            out.push(((s0 << 2) | (s1 >> 4)) as u8);
            out.push((((s1 & 0xF) << 4) | (s2 >> 2)) as u8);
            if i + 4 < vals.len() {
                return Err(iae(format!(
                    "Input byte array has incorrect ending byte at {}",
                    i + 4
                )));
            }
            return Ok(out);
        }
        let s3 = sextet(d).ok_or_else(|| illegal(d))?;
        out.push(((s0 << 2) | (s1 >> 4)) as u8);
        out.push((((s1 & 0xF) << 4) | (s2 >> 2)) as u8);
        out.push((((s2 & 0x3) << 6) | s3) as u8);
        i += 4;
    }
    let rest = &vals[i..];
    if rest.is_empty() {
        return Ok(out);
    }
    let s0 = match sextet(rest[0]) {
        Some(v) => v,
        None if rest[0] == 61 => return Err(wrong_ending()),
        None => return Err(illegal(rest[0])),
    };
    if rest.len() == 1 {
        return Err(last_unit());
    }
    if rest[1] == 61 {
        return Err(last_unit());
    }
    let s1 = sextet(rest[1]).ok_or_else(|| illegal(rest[1]))?;
    if rest.len() == 2 {
        out.push(((s0 << 2) | (s1 >> 4)) as u8);
        return Ok(out);
    }
    if rest[2] == 61 {
        return Err(wrong_ending());
    }
    let s2 = sextet(rest[2]).ok_or_else(|| illegal(rest[2]))?;
    out.push(((s0 << 2) | (s1 >> 4)) as u8);
    out.push((((s1 & 0xF) << 4) | (s2 >> 2)) as u8);
    Ok(out)
}

fn b64_decode_str(s: &str) -> Result<Vec<u8>, String> {
    let vals: Vec<u32> = s.encode_utf16().map(u32::from).collect();
    b64_decode_vals(&vals)
}

fn b64_decode_units(units: &[u16]) -> Result<Vec<u8>, String> {
    let vals: Vec<u32> = units.iter().map(|&u| u32::from(u)).collect();
    b64_decode_vals(&vals)
}

fn b64_encode(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

// ---------------------------------------------------------------- Java errors

#[derive(Debug, Clone)]
pub struct JavaError {
    pub class: String,
    pub message: Option<String>,
    /// Head EOF before any response byte on a fresh connection (retry marker).
    zero_eof: bool,
}

impl JavaError {
    fn new(class: &str, message: Option<String>) -> Self {
        JavaError {
            class: class.to_string(),
            message,
            zero_eof: false,
        }
    }
    fn io(message: String) -> Self {
        JavaError::new("java.io.IOException", Some(message))
    }
    fn iae(message: String) -> Self {
        JavaError::new("java.lang.IllegalArgumentException", Some(message))
    }
    fn ise(message: JStr) -> Self {
        JavaError {
            class: "java.lang.IllegalStateException".to_string(),
            message: Some(String::from_utf16_lossy(&message)),
            zero_eof: false,
        }
    }
    fn message_units(&self) -> Option<JStr> {
        self.message.as_ref().map(|m| ju(m))
    }
}

fn err_json(e: &JavaError) -> String {
    format!(
        "{{\"class\":{},\"message\":{}}}",
        escape_seam(&ju(&e.class)),
        escape_opt(e.message_units().as_deref())
    )
}

fn io_reason(e: &io::Error) -> String {
    let text = e.to_string();
    match text.rfind(" (os error") {
        Some(at) => text[..at].to_string(),
        None => text,
    }
}

/// A `java.nio.file` failure text: `{path}: {reason}`, or just `{path}` for a missing file.
fn fs_error(path: &Path, e: &io::Error) -> JavaError {
    let p = path.to_string_lossy().into_owned();
    if p.starts_with("\\\\") {
        JavaError::new(
            "java.nio.file.FileSystemException",
            Some(format!("{p}: {}\r\n", io_reason(e))),
        )
    } else if e.kind() == io::ErrorKind::IsADirectory
        || (e.kind() == io::ErrorKind::PermissionDenied && path.is_dir())
    {
        JavaError::new("java.nio.file.AccessDeniedException", Some(p))
    } else if e.kind() == io::ErrorKind::NotFound {
        JavaError::new("java.nio.file.NoSuchFileException", Some(p))
    } else if e.kind() == io::ErrorKind::PermissionDenied {
        JavaError::new(
            "java.nio.file.AccessDeniedException",
            Some(format!("{p}: Access is denied")),
        )
    } else {
        JavaError::new(
            "java.nio.file.FileSystemException",
            Some(format!("{p}: {}", io_reason(e))),
        )
    }
}

// ---------------------------------------------------------------- scenario parsing

struct Invalid(&'static str);

type SResult<T> = Result<T, Invalid>;

fn parse_scenario(text: &str) -> SResult<Map<String, Value>> {
    let value: Value = serde_json::from_str(text).map_err(|_| Invalid("scenario"))?;
    match value {
        Value::Object(map) => Ok(map),
        _ => Err(Invalid("scenario")),
    }
}

fn opt_bool(obj: &Map<String, Value>, name: &'static str) -> SResult<bool> {
    match obj.get(name) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(Invalid(name)),
    }
}

fn opt_string(obj: &Map<String, Value>, name: &'static str) -> SResult<Option<String>> {
    match obj.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(Invalid(name)),
    }
}

/// Truncates a JSON number literal toward zero modulo 2^bits, the way
/// `LazilyParsedNumber.longValue`/`intValue` resolve through `BigDecimal`.
fn decimal_trunc(lit: &str, bits: u32) -> Option<u64> {
    let bytes = lit.as_bytes();
    let mut i = 0usize;
    let neg = bytes.get(i) == Some(&b'-');
    if neg {
        i += 1;
    }
    let int_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let int_part = &lit[int_start..i];
    let mut frac_part = "";
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        let frac_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        frac_part = &lit[frac_start..i];
    }
    let mut exp: i64 = 0;
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        i += 1;
        let exp_neg = bytes.get(i) == Some(&b'-');
        if exp_neg || bytes.get(i) == Some(&b'+') {
            i += 1;
        }
        let exp_start = i;
        let mut acc: i64 = 0;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            acc = acc
                .saturating_mul(10)
                .saturating_add(i64::from(bytes[i] - b'0'));
            if acc > 1_000_000 {
                acc = 1_000_000;
            }
            i += 1;
        }
        if i == exp_start {
            return None;
        }
        exp = if exp_neg { -acc } else { acc };
    }
    if i != bytes.len() || (int_part.is_empty() && frac_part.is_empty()) {
        return None;
    }
    let mask: u64 = if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    };
    let mut digits: Vec<u8> = Vec::with_capacity(int_part.len() + frac_part.len());
    digits.extend_from_slice(int_part.as_bytes());
    digits.extend_from_slice(frac_part.as_bytes());
    let shift: i64 = exp - frac_part.len() as i64;
    let mut acc: u64 = 0;
    if shift >= 0 {
        for &d in &digits {
            acc = acc.wrapping_mul(10).wrapping_add(u64::from(d - b'0')) & mask;
        }
        for _ in 0..shift.min(1_000_000) {
            acc = acc.wrapping_mul(10) & mask;
            if acc == 0 {
                break;
            }
        }
    } else {
        let keep = digits.len() as i64 + shift;
        if keep > 0 {
            for &d in &digits[..keep as usize] {
                acc = acc.wrapping_mul(10).wrapping_add(u64::from(d - b'0')) & mask;
            }
        }
    }
    if neg {
        acc = 0u64.wrapping_sub(acc) & mask;
    }
    Some(acc)
}

/// `JsonPrimitive.getAsLong` on a JSON number (truncating, wrapping).
fn json_long(value: &Value) -> Option<i64> {
    let literal = value.as_number()?.to_string();
    decimal_trunc(&literal, 64).map(|u| u as i64)
}

/// `JsonPrimitive.getAsInt` on a JSON number (truncating, wrapping), widened to i64.
fn json_int(value: &Value) -> Option<i64> {
    let literal = value.as_number()?.to_string();
    decimal_trunc(&literal, 32).map(|u| u as u32 as i32 as i64)
}

fn opt_long(obj: &Map<String, Value>, name: &'static str) -> SResult<i64> {
    match obj.get(name) {
        None | Some(Value::Null) => Ok(0),
        Some(v) if v.is_number() => json_long(v).ok_or(Invalid(name)),
        Some(_) => Err(Invalid(name)),
    }
}

fn opt_timeout(obj: &Map<String, Value>) -> SResult<i64> {
    if obj.contains_key("timeoutSeconds") {
        opt_long(obj, "timeoutSeconds")
    } else {
        Ok(60)
    }
}

fn reject_double_slash_path(url: &str) -> SResult<()> {
    let double_slash = url.find("://").is_some_and(|scheme_end| {
        url[scheme_end + 3..]
            .find('/')
            .is_some_and(|rel| url[scheme_end + 3 + rel..].starts_with("//"))
    });
    if double_slash {
        return Err(Invalid("url"));
    }
    Ok(())
}

fn opt_bytes(obj: &Map<String, Value>, name: &'static str) -> SResult<Option<Vec<u8>>> {
    match opt_string(obj, name)? {
        None => Ok(None),
        Some(text) => b64_decode_str(&text).map(Some).map_err(|_| Invalid(name)),
    }
}

fn invalid_json(field: &str) -> String {
    format!("{{\"invalidInput\":{}}}", escape_seam(&ju(field)))
}

// ---------------------------------------------------------------- scripted server

#[derive(Clone)]
struct SRoute {
    path: String,
    status: i64,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    body_is_text: bool,
    raw: Option<Vec<u8>>,
    delay_ms: i64,
    split_at: i64,
    split_delay_ms: i64,
}

struct ScriptedServer {
    port: u16,
    log: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl ScriptedServer {
    fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
    fn stop(mut self) -> Vec<String> {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        match self.log.lock() {
            Ok(log) => log.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

fn parse_server(obj: &Map<String, Value>) -> SResult<Option<(bool, Vec<SRoute>)>> {
    let root = match obj.get("server") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Object(map)) => map,
        Some(_) => return Err(Invalid("server")),
    };
    if let Some(refuse) = root.get("refuse")
        && !matches!(refuse, Value::Bool(_))
    {
        return Err(Invalid("server"));
    }
    if let Some(routes_value) = root.get("routes") {
        let routes = routes_value.as_array().ok_or(Invalid("server"))?;
        for el in routes {
            let route = el.as_object().ok_or(Invalid("server"))?;
            if let Some(path) = route.get("path")
                && !matches!(path, Value::String(_))
            {
                return Err(Invalid("server"));
            }
            if let Some(status) = route.get("status")
                && !status.is_number()
            {
                return Err(Invalid("server"));
            }
            if let Some(headers) = route.get("headers") {
                let headers = headers.as_object().ok_or(Invalid("server"))?;
                for value in headers.values() {
                    if !matches!(value, Value::String(_)) {
                        return Err(Invalid("server"));
                    }
                }
            }
            if let Some(body_b64) = route.get("bodyBase64")
                && !body_b64.is_null()
            {
                let text = body_b64.as_str().ok_or(Invalid("server"))?;
                b64_decode_str(text).map_err(|_| Invalid("server"))?;
            }
            if let Some(body) = route.get("body")
                && !body.is_null()
                && !matches!(body, Value::String(_))
            {
                return Err(Invalid("server"));
            }
            if let Some(raw_b64) = route.get("rawBase64")
                && !raw_b64.is_null()
            {
                let text = raw_b64.as_str().ok_or(Invalid("server"))?;
                b64_decode_str(text).map_err(|_| Invalid("server"))?;
            }
            for num_field in ["delayMs", "splitAt", "splitDelayMs"] {
                if let Some(v) = route.get(num_field)
                    && !v.is_number()
                {
                    return Err(Invalid("server"));
                }
            }
        }
    }
    let refuse = matches!(root.get("refuse"), Some(Value::Bool(true)));
    let mut routes = Vec::new();
    if let Some(Value::Array(items)) = root.get("routes") {
        for el in items {
            let Some(route) = el.as_object() else {
                return Err(Invalid("server"));
            };
            let path = route
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("/")
                .to_string();
            let status = match route.get("status") {
                None | Some(Value::Null) => 200,
                Some(v) => json_int(v).ok_or(Invalid("server"))?,
            };
            if !(100..=999).contains(&status) {
                return Err(Invalid("server"));
            }
            let mut headers = Vec::new();
            if let Some(Value::Object(map)) = route.get("headers") {
                for (k, v) in map {
                    if let Some(text) = v.as_str() {
                        headers.push((k.clone(), text.to_string()));
                    }
                }
            }
            let raw: Option<Vec<u8>> = match route.get("rawBase64") {
                Some(Value::String(text)) => {
                    Some(b64_decode_str(text).map_err(|_| Invalid("server"))?)
                }
                _ => None,
            };
            let (body, body_is_text) = if raw.is_some() {
                (Vec::new(), false)
            } else {
                match route.get("bodyBase64") {
                    Some(Value::String(text)) => {
                        (b64_decode_str(text).map_err(|_| Invalid("server"))?, false)
                    }
                    _ => match route.get("body") {
                        Some(Value::String(text)) => (text.clone().into_bytes(), true),
                        _ => (Vec::new(), false),
                    },
                }
            };
            let delay_ms = route.get("delayMs").and_then(json_long).unwrap_or(0);
            let split_at = route.get("splitAt").and_then(json_long).unwrap_or(-1);
            let split_delay_ms = route.get("splitDelayMs").and_then(json_long).unwrap_or(0);
            routes.push(SRoute {
                path,
                status,
                headers,
                body,
                body_is_text,
                raw,
                delay_ms,
                split_at,
                split_delay_ms,
            });
        }
    }
    Ok(Some((refuse, routes)))
}

fn start_server(refuse: bool, routes: Vec<SRoute>) -> io::Result<ScriptedServer> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    if refuse {
        drop(listener);
        return Ok(ScriptedServer {
            port,
            log: Arc::new(Mutex::new(Vec::new())),
            stop: Arc::new(AtomicBool::new(false)),
            handle: None,
        });
    }
    let log = Arc::new(Mutex::new(Vec::new()));
    let thread_log = Arc::clone(&log);
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let base = format!("http://127.0.0.1:{port}");
    let handle = thread::Builder::new()
        .name("hub-seam-server".to_string())
        .spawn(move || {
            serve_listener(listener, base, routes, thread_log, thread_stop);
        })?;
    Ok(ScriptedServer {
        port,
        log,
        stop,
        handle: Some(handle),
    })
}

fn serve_listener(
    listener: TcpListener,
    base: String,
    routes: Vec<SRoute>,
    log: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
) {
    let _ = listener.set_nonblocking(true);
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                let base = base.clone();
                let routes = routes.clone();
                let log = Arc::clone(&log);
                let _ = thread::Builder::new()
                    .name("hub-seam-conn".to_string())
                    .spawn(move || {
                        let mut stream = stream;
                        let _ = stream.set_nodelay(true);
                        let _ = stream.set_nonblocking(false);
                        handle_connection(&mut stream, &base, &routes, &log);
                        let _ = stream.shutdown(Shutdown::Write);
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
                        let mut sink = [0u8; 1024];
                        loop {
                            match stream.read(&mut sink) {
                                Ok(0) | Err(_) => break,
                                Ok(_) => continue,
                            }
                        }
                    });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(2))
            }
            Err(_) => return,
        }
    }
}

fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn handle_connection(
    stream: &mut TcpStream,
    base: &str,
    routes: &[SRoute],
    log: &Arc<Mutex<Vec<String>>>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(at) = find_bytes(&buffer, b"\r\n\r\n") {
            break at;
        }
        if buffer.len() > 65536 {
            return;
        }
        match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
            Err(_) => return,
        }
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let mut parts = head.splitn(3, ' ');
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("").to_string();
    let raw_path = target.split('?').next().unwrap_or("").to_string();
    if let Ok(mut guard) = log.lock() {
        guard.push(format!("{method} {raw_path}"));
    }
    let Some(route) = routes.iter().find(|r| r.path == raw_path) else {
        let response = build_response_bytes(404, &[], b"not found");
        write_split(stream, &response, -1, 0);
        return;
    };
    if route.delay_ms > 0 {
        thread::sleep(Duration::from_millis(route.delay_ms as u64));
    }
    if let Some(raw) = &route.raw {
        let response = replace_bytes(raw, b"{BASE}", base.as_bytes());
        write_split(stream, &response, route.split_at, route.split_delay_ms);
        return;
    }
    let headers: Vec<(String, String)> = route
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), v.replace("{BASE}", base)))
        .collect();
    let body: Vec<u8> = if route.body_is_text {
        String::from_utf8_lossy(&route.body)
            .replace("{BASE}", base)
            .into_bytes()
    } else {
        route.body.clone()
    };
    let response = build_response_bytes(route.status, &headers, &body);
    write_split(stream, &response, route.split_at, route.split_delay_ms);
}

fn latin1_bytes(s: &str) -> Vec<u8> {
    ju(s)
        .iter()
        .map(|&u| if u < 256 { u as u8 } else { b'?' })
        .collect()
}

fn build_response_bytes(status: i64, headers: &[(String, String)], body: &[u8]) -> Vec<u8> {
    let reason = reason_phrase(status);
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    let no_body = status == 204 || status == 304 || (100..200).contains(&status);
    if !no_body {
        head.push_str(&format!("Content-length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    let mut out = latin1_bytes(&head);
    if !no_body {
        out.extend_from_slice(body);
    }
    out
}

fn write_split(stream: &mut TcpStream, bytes: &[u8], split_at: i64, split_delay_ms: i64) {
    if split_at >= 0 && (split_at as usize) < bytes.len() {
        let at = split_at as usize;
        let _ = stream.write_all(&bytes[..at]);
        let _ = stream.flush();
        if split_delay_ms > 0 {
            thread::sleep(Duration::from_millis(split_delay_ms as u64));
        }
        let _ = stream.write_all(&bytes[at..]);
    } else {
        let _ = stream.write_all(bytes);
    }
    let _ = stream.flush();
}

fn reason_phrase(status: i64) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "",
    }
}
// ---------------------------------------------------------------- URL parsing (JDK subset)

struct UrlParts {
    scheme: String,
    authority: String,
    has_authority: bool,
    bracketed: bool,
    host: String,
    port: u16,
    port_overflow: Option<String>,
    registry: bool,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
}

impl UrlParts {
    fn port_effective(&self) -> u16 {
        self.port
    }
    fn host_header(&self) -> String {
        let default_port = if self.scheme == "https" { 443 } else { 80 };
        let host = if self.bracketed || self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port != default_port {
            format!("{host}:{}", self.port)
        } else {
            host
        }
    }
}

/// Non-ASCII chars `java.net.URI`'s scan rejects in escaped components (path,
/// query, fragment, opaque part): `scanEscape` accepts a char only when
/// `c > 128 && !Character.isSpaceChar(c) && !Character.isISOControl(c)` under
/// JDK 11's Unicode 10.0 tables. Ranges generated by UriTableGen.java, a
/// throwaway emitter run on JDK 11.0.32.1+1 probing `URI.create` for every
/// char >= 0x80 in path and query positions (identical reject sets).
const URI_NONASCII_REJECT: &[(u16, u16)] = &[
    (0x0080, 0x00A0),
    (0x1680, 0x1680),
    (0x2000, 0x200A),
    (0x2028, 0x2029),
    (0x202F, 0x202F),
    (0x205F, 0x205F),
    (0x3000, 0x3000),
];

fn uri_nonascii_rejected(u: u16) -> bool {
    URI_NONASCII_REJECT
        .iter()
        .any(|&(lo, hi)| u >= lo && u <= hi)
}

#[derive(Clone, Copy, PartialEq)]
enum UriMask {
    Path,
    Uric,
    UserInfo,
    RegName,
    Server,
    ServerPercent,
    ScopeId,
    Digit,
    Alpha,
    Alnum,
    Hex,
}

/// ASCII membership for JDK `URI` mask pairs (chars >= 128 never match).
fn uri_mask_ascii(mask: UriMask, u: u16) -> bool {
    if u >= 128 {
        return false;
    }
    let c = u as u8;
    let alnum = c.is_ascii_alphanumeric();
    let mark = matches!(
        c,
        b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
    );
    match mask {
        UriMask::Digit => c.is_ascii_digit(),
        UriMask::Alpha => c.is_ascii_alphabetic(),
        UriMask::Alnum => alnum,
        UriMask::Hex => c.is_ascii_hexdigit(),
        UriMask::Path => {
            alnum
                || mark
                || matches!(
                    c,
                    b':' | b'@' | b'&' | b'=' | b'+' | b'$' | b',' | b';' | b'/'
                )
        }
        UriMask::Uric => {
            alnum
                || mark
                || matches!(
                    c,
                    b';' | b'/'
                        | b'?'
                        | b':'
                        | b'@'
                        | b'&'
                        | b'='
                        | b'+'
                        | b'$'
                        | b','
                        | b'['
                        | b']'
                )
        }
        UriMask::UserInfo => {
            alnum || mark || matches!(c, b';' | b':' | b'&' | b'=' | b'+' | b'$' | b',')
        }
        UriMask::RegName => {
            alnum || mark || matches!(c, b'$' | b',' | b';' | b':' | b'@' | b'&' | b'=' | b'+')
        }
        UriMask::Server => {
            alnum
                || mark
                || matches!(
                    c,
                    b';' | b':' | b'&' | b'=' | b'+' | b'$' | b',' | b'.' | b'@' | b'[' | b']'
                )
        }
        UriMask::ServerPercent => {
            alnum
                || mark
                || matches!(
                    c,
                    b';' | b':'
                        | b'&'
                        | b'='
                        | b'+'
                        | b'$'
                        | b','
                        | b'.'
                        | b'@'
                        | b'['
                        | b']'
                        | b'%'
                )
        }
        UriMask::ScopeId => alnum || c == b'_' || c == b'.',
    }
}

/// JDK `Parser.scan(start, end, lowMask, highMask)`: mask chars advance; when
/// `escape` (the L_ESCAPED bit), `%` needs a hex pair and visible non-ASCII
/// chars (above 128, not space/control per the generated table) advance too.
fn uri_scan_mask(
    units: &[u16],
    start: usize,
    end: usize,
    mask: UriMask,
    escape: bool,
    url: &str,
) -> Result<usize, JavaError> {
    let mut i = start;
    while i < end {
        let u = units[i];
        if u < 128 && uri_mask_ascii(mask, u) {
            i += 1;
            continue;
        }
        if escape {
            if u == b'%' as u16 {
                if i + 2 < end
                    && uri_mask_ascii(UriMask::Hex, units[i + 1])
                    && uri_mask_ascii(UriMask::Hex, units[i + 2])
                {
                    i += 3;
                    continue;
                }
                return Err(JavaError::iae(format!(
                    "Malformed escape pair at index {i}: {url}"
                )));
            }
            if u > 128 && !uri_nonascii_rejected(u) {
                i += 1;
                continue;
            }
        }
        break;
    }
    Ok(i)
}

fn uri_scan_plain(units: &[u16], start: usize, end: usize, mask: UriMask) -> usize {
    let mut i = start;
    while i < end && units[i] < 128 && uri_mask_ascii(mask, units[i]) {
        i += 1;
    }
    i
}

fn uri_check_chars(
    units: &[u16],
    start: usize,
    end: usize,
    mask: UriMask,
    escape: bool,
    what: &str,
    url: &str,
) -> Result<(), JavaError> {
    let p = uri_scan_mask(units, start, end, mask, escape, url)?;
    if p < end {
        Err(JavaError::iae(format!(
            "Illegal character in {what} at index {p}: {url}"
        )))
    } else {
        Ok(())
    }
}

fn uri_units_string(units: &[u16]) -> String {
    units
        .iter()
        .map(|&u| char::from_u32(u32::from(u)).unwrap_or('\u{FFFD}'))
        .collect()
}

/// JDK `scanIPv4Address(start, n, strict)`; -1 when the interval does not
/// start with an IPv4 address, `Malformed IPv4 address` otherwise.
#[allow(clippy::never_loop)] // mirrors the JDK's for(;;) scan loop shape
fn uri_scan_ipv4(
    units: &[u16],
    start: usize,
    end: usize,
    strict: bool,
    url: &str,
) -> Result<isize, JavaError> {
    let m = {
        let mut i = start;
        while i < end
            && units[i] < 128
            && (uri_mask_ascii(UriMask::Digit, units[i]) || units[i] == b'.' as u16)
        {
            i += 1;
        }
        i
    };
    if m <= start || (strict && m != end) {
        return Ok(-1);
    }
    fn scan_byte(units: &[u16], start: usize, end: usize) -> usize {
        let q = uri_scan_plain(units, start, end, UriMask::Digit);
        if q <= start {
            return q;
        }
        let mut value: u64 = 0;
        for &u in &units[start..q] {
            value = value
                .saturating_mul(10)
                .saturating_add(u64::from(u - b'0' as u16));
            if value > 255 {
                return start;
            }
        }
        q
    }
    fn scan_dot(units: &[u16], p: usize, m: usize) -> usize {
        if p < m && units[p] == b'.' as u16 {
            p + 1
        } else {
            p
        }
    }
    let mut p = start;
    let mut q: usize;
    loop {
        q = scan_byte(units, p, m);
        if q <= p {
            break;
        }
        p = q;
        q = scan_dot(units, p, m);
        if q <= p {
            break;
        }
        p = q;
        q = scan_byte(units, p, m);
        if q <= p {
            break;
        }
        p = q;
        q = scan_dot(units, p, m);
        if q <= p {
            break;
        }
        p = q;
        q = scan_byte(units, p, m);
        if q <= p {
            break;
        }
        p = q;
        q = scan_dot(units, p, m);
        if q <= p {
            break;
        }
        p = q;
        q = scan_byte(units, p, m);
        if q <= p {
            break;
        }

        if q < m {
            break;
        }
        return Ok(q as isize);
    }
    Err(JavaError::iae(format!(
        "Malformed IPv4 address at index {q}: {url}"
    )))
}

fn uri_parse_ipv4(units: &[u16], start: usize, end: usize) -> isize {
    let p = uri_scan_ipv4(units, start, end, false, "").unwrap_or(-1);
    if p > start as isize && (p as usize) < end && units[p as usize] != b':' as u16 {
        return -1;
    }
    p
}

fn uri_take_ipv4(
    units: &[u16],
    start: usize,
    end: usize,
    expected: &str,
    url: &str,
) -> Result<usize, JavaError> {
    let p = uri_scan_ipv4(units, start, end, true, url)?;
    if p <= start as isize {
        return Err(JavaError::iae(format!(
            "Expected {expected} at index {start}: {url}"
        )));
    }
    Ok(p as usize)
}

/// JDK `parseHostname` (with `skipParseException`, partial consumption is
/// returned instead of failing on the first illegal character).
fn uri_parse_hostname(
    units: &[u16],
    start: usize,
    end: usize,
    skip: bool,
    url: &str,
) -> Result<usize, JavaError> {
    fn scan_alnum_dash(units: &[u16], start: usize, end: usize) -> usize {
        let mut i = start;
        while i < end
            && units[i] < 128
            && (uri_mask_ascii(UriMask::Alnum, units[i]) || units[i] == b'-' as u16)
        {
            i += 1;
        }
        i
    }
    let mut p = start;
    let mut l: isize = -1;
    loop {
        let q = uri_scan_plain(units, p, end, UriMask::Alnum);
        if q <= p {
            break;
        }
        l = p as isize;
        p = q;
        let q2 = scan_alnum_dash(units, p, end);
        if q2 > p {
            if units[q2 - 1] == b'-' as u16 {
                return Err(JavaError::iae(format!(
                    "Illegal character in hostname at index {}: {url}",
                    q2 - 1
                )));
            }
            p = q2;
        }
        let q3 = if p < end && units[p] == b'.' as u16 {
            p + 1
        } else {
            p
        };
        if q3 <= p {
            break;
        }
        p = q3;
        if p >= end {
            break;
        }
    }
    if p < end && units[p] != b':' as u16 {
        if skip {
            return Ok(p);
        }
        return Err(JavaError::iae(format!(
            "Illegal character in hostname at index {p}: {url}"
        )));
    }
    if l < 0 {
        return Err(JavaError::iae(format!(
            "Expected hostname at index {start}: {url}"
        )));
    }
    if l > start as isize && !uri_mask_ascii(UriMask::Alpha, units[l as usize]) {
        return Err(JavaError::iae(format!(
            "Illegal character in hostname at index {l}: {url}"
        )));
    }
    Ok(p)
}

fn uri_scan_hex_seq(
    units: &[u16],
    start: usize,
    end: usize,
    count: &mut u32,
    url: &str,
) -> Result<isize, JavaError> {
    let mut p = start;
    let q = uri_scan_plain(units, p, end, UriMask::Hex);
    if q <= p {
        return Ok(-1);
    }
    if q < end && units[q] == b'.' as u16 {
        return Ok(-1);
    }
    if q > p + 4 {
        return Err(JavaError::iae(format!(
            "IPv6 hexadecimal digit sequence too long at index {p}: {url}"
        )));
    }
    *count += 2;
    p = q;
    while p < end {
        if units[p] != b':' as u16 {
            break;
        }
        if p + 1 < end && units[p + 1] == b':' as u16 {
            break;
        }
        p += 1;
        let q = uri_scan_plain(units, p, end, UriMask::Hex);
        if q <= p {
            return Err(JavaError::iae(format!(
                "Expected digits for an IPv6 address at index {p}: {url}"
            )));
        }
        if q < end && units[q] == b'.' as u16 {
            p -= 1;
            break;
        }
        if q > p + 4 {
            return Err(JavaError::iae(format!(
                "IPv6 hexadecimal digit sequence too long at index {p}: {url}"
            )));
        }
        *count += 2;
        p = q;
    }
    Ok(p as isize)
}

fn uri_scan_hex_post(
    units: &[u16],
    start: usize,
    end: usize,
    count: &mut u32,
    url: &str,
) -> Result<usize, JavaError> {
    if start == end {
        return Ok(start);
    }
    let q = uri_scan_hex_seq(units, start, end, count, url)?;
    if q > start as isize {
        let mut p = q as usize;
        if p < end && units[p] == b':' as u16 {
            p += 1;
            p = uri_take_ipv4(units, p, end, "hex digits or IPv4 address", url)?;
            *count += 4;
        }
        Ok(p)
    } else {
        let p = uri_take_ipv4(units, start, end, "hex digits or IPv4 address", url)?;
        *count += 4;
        Ok(p)
    }
}

/// JDK `parseIPv6Reference`.
fn uri_parse_ipv6(units: &[u16], start: usize, end: usize, url: &str) -> Result<usize, JavaError> {
    let mut count: u32 = 0;
    let mut compressed = false;
    let mut p = start;
    let at_colons = |i: usize| -> bool {
        i + 1 < end && units[i] == b':' as u16 && units[i + 1] == b':' as u16
    };
    let q = uri_scan_hex_seq(units, p, end, &mut count, url)?;
    if q > start as isize {
        p = q as usize;
        if at_colons(p) {
            compressed = true;
            p = uri_scan_hex_post(units, p + 2, end, &mut count, url)?;
        } else if p < end && units[p] == b':' as u16 {
            p = uri_take_ipv4(units, p + 1, end, "IPv4 address", url)?;
            count += 4;
        }
    } else if at_colons(p) {
        compressed = true;
        p = uri_scan_hex_post(units, p + 2, end, &mut count, url)?;
    }
    if p < end {
        return Err(JavaError::iae(format!(
            "Malformed IPv6 address at index {start}: {url}"
        )));
    }
    if count > 16 {
        return Err(JavaError::iae(format!(
            "IPv6 address too long at index {start}: {url}"
        )));
    }
    if !compressed && count < 16 {
        return Err(JavaError::iae(format!(
            "IPv6 address too short at index {start}: {url}"
        )));
    }
    if compressed && count == 16 {
        return Err(JavaError::iae(format!(
            "Malformed IPv6 address at index {start}: {url}"
        )));
    }
    Ok(p)
}

struct AuthInfo {
    host: Option<String>,
    bracketed: bool,
    port: i32,
}

/// JDK `parseServer`: `[<userinfo>@]<host>[:<port>]` over the authority range.
fn uri_parse_server(
    units: &[u16],
    start: usize,
    end: usize,
    skip: bool,
    url: &str,
) -> Result<(AuthInfo, usize), JavaError> {
    let mut p = start;
    if let Some(at) = (p..end).find(|&k| units[k] == b'@' as u16) {
        uri_check_chars(units, p, at, UriMask::UserInfo, true, "user info", url)?;
        p = at + 1;
    }
    let (host, bracketed): (Option<String>, bool);
    if p < end && units[p] == b'[' as u16 {
        let hs = p + 1;
        let close = (hs..end).find(|&k| units[k] == b']' as u16);
        match close {
            Some(q) if q > hs => {
                match (hs..q).find(|&k| units[k] == b'%' as u16) {
                    Some(r) => {
                        uri_parse_ipv6(units, hs, r, url)?;
                        if r + 1 == q {
                            return Err(JavaError::iae(format!("scope id expected: {url}")));
                        }
                        uri_check_chars(units, r + 1, q, UriMask::ScopeId, false, "scope id", url)?;
                    }
                    None => {
                        uri_parse_ipv6(units, hs, q, url)?;
                    }
                }
                host = Some(uri_units_string(&units[hs..q]));
                bracketed = true;
                p = q + 1;
            }
            _ => {
                let bad = close.unwrap_or(end);
                return Err(JavaError::iae(format!(
                    "Expected closing bracket for IPv6 address at index {bad}: {url}"
                )));
            }
        }
    } else {
        let hstart = p;
        let mut q = uri_parse_ipv4(units, p, end);
        if q <= p as isize {
            q = uri_parse_hostname(units, p, end, skip, url)? as isize;
        }
        p = q as usize;
        host = Some(uri_units_string(&units[hstart..p]));
        bracketed = false;
    }
    let mut port: i32 = -1;
    if p < end && units[p] == b':' as u16 {
        let ps = p + 1;
        if end > ps {
            uri_check_chars(units, ps, end, UriMask::Digit, false, "port number", url)?;
            let mut value: u64 = 0;
            for &u in &units[ps..end] {
                value = value
                    .saturating_mul(10)
                    .saturating_add(u64::from(u - b'0' as u16));
            }
            if value > 2_147_483_647 {
                return Err(JavaError::iae(format!(
                    "Malformed port number at index {ps}: {url}"
                )));
            }
            port = value as i32;
        }
        p = end;
    } else if p < end && skip {
        return Ok((
            AuthInfo {
                host,
                bracketed,
                port,
            },
            p,
        ));
    }
    if p < end {
        return Err(JavaError::iae(format!(
            "Expected port number at index {p}: {url}"
        )));
    }
    Ok((
        AuthInfo {
            host,
            bracketed,
            port,
        },
        p,
    ))
}

/// JDK `parseAuthority` with `requireServerAuthority = false`: a server parse
/// failure falls back to a registry-based authority when the range scans clean
/// as one (host then stays undefined).
fn uri_parse_authority(
    units: &[u16],
    start: usize,
    end: usize,
    url: &str,
) -> Result<AuthInfo, JavaError> {
    let registry = AuthInfo {
        host: None,
        bracketed: false,
        port: -1,
    };
    let has_bracket = units[start..end].contains(&(b']' as u16));
    let server_mask = if has_bracket {
        UriMask::ServerPercent
    } else {
        UriMask::Server
    };
    let server_chars = uri_scan_mask(units, start, end, server_mask, true, url)? == end;
    let reg_chars = uri_scan_mask(units, start, end, UriMask::RegName, true, url)? == end;
    if reg_chars && !server_chars {
        return Ok(registry);
    }
    if server_chars {
        return match uri_parse_server(units, start, end, reg_chars, url) {
            Ok((info, q)) => {
                if q < end {
                    if reg_chars {
                        Ok(registry)
                    } else {
                        Err(JavaError::iae(format!(
                            "Expected end of authority at index {q}: {url}"
                        )))
                    }
                } else {
                    Ok(info)
                }
            }
            Err(e) => {
                if reg_chars {
                    Ok(registry)
                } else {
                    Err(e)
                }
            }
        };
    }
    if reg_chars {
        Ok(registry)
    } else {
        Err(JavaError::iae(format!(
            "Illegal character in authority at index {start}: {url}"
        )))
    }
}

fn is_scheme_char(c: u16) -> bool {
    (c >= b'a' as u16 && c <= b'z' as u16)
        || (c >= b'A' as u16 && c <= b'Z' as u16)
        || (c >= b'0' as u16 && c <= b'9' as u16)
        || matches!(c, 0x2B | 0x2D | 0x2E)
}

fn is_letter(c: u16) -> bool {
    (c >= b'a' as u16 && c <= b'z' as u16) || (c >= b'A' as u16 && c <= b'Z' as u16)
}

/// Parses a URI the way the JDK's `URI.create` plus `HttpRequest` builder see it:
/// illegal-character and malformed-escape errors with unit indices, then the
/// scheme/authority/host shape checks the builder performs.
fn parse_url(url: &str) -> Result<UrlParts, JavaError> {
    let units = ju(url);
    let mut i = 0;
    while i < units.len() && is_scheme_char(units[i]) {
        i += 1;
    }
    let first_is_letter = units.first().is_some_and(|&c| is_letter(c));
    let (scheme, rest_start) =
        if i > 0 && first_is_letter && i < units.len() && units[i] == b':' as u16 {
            let raw: String = units[..i].iter().map(|&u| u as u8 as char).collect();
            (raw.to_ascii_lowercase(), i + 1)
        } else {
            // No scheme: a colon in the first segment is a scheme-name error.
            let first_delim = units
                .iter()
                .position(|&c| matches!(c, 0x2F | 0x3F | 0x23))
                .unwrap_or(units.len());
            if let Some(colon) = units.iter().position(|&c| c == b':' as u16)
                && colon < first_delim
                && let Some(bad) = (0..colon)
                    .find(|&k| (k == 0 && !is_letter(units[k])) || !is_scheme_char(units[k]))
            {
                return Err(JavaError::iae(format!(
                    "Illegal character in scheme name at index {bad}: {url}"
                )));
            }
            (String::new(), 0)
        };
    // Component regions for illegal-character messages.
    let mut authority_end = usize::MAX;
    let mut query_start = usize::MAX;
    let mut frag_start = usize::MAX;
    let mut pos: usize;
    if units.len() >= rest_start + 2
        && units[rest_start] == b'/' as u16
        && units[rest_start + 1] == b'/' as u16
    {
        pos = rest_start + 2;
        while pos < units.len() && !matches!(units[pos], 0x2F | 0x3F | 0x23) {
            pos += 1;
        }
        authority_end = pos;
    }
    let mut j = if authority_end == usize::MAX {
        rest_start
    } else {
        authority_end
    };
    while j < units.len() {
        if units[j] == b'?' as u16 {
            query_start = j;
            break;
        }
        if units[j] == b'#' as u16 {
            frag_start = j;
            break;
        }
        j += 1;
    }
    if query_start != usize::MAX {
        let mut k = query_start + 1;
        while k < units.len() {
            if units[k] == b'#' as u16 {
                frag_start = k;
                break;
            }
            k += 1;
        }
    }
    let auth_start = if authority_end == usize::MAX {
        usize::MAX
    } else {
        rest_start + 2
    };
    // JDK parseAuthority runs before the path/query component checks.
    if authority_end != usize::MAX && auth_start == authority_end && authority_end == units.len() {
        return Err(JavaError::iae(format!(
            "Expected authority at index {auth_start}: {url}"
        )));
    }
    let auth_info = if auth_start != usize::MAX && auth_start < authority_end {
        uri_parse_authority(&units, auth_start, authority_end, url)?
    } else {
        AuthInfo {
            host: None,
            bracketed: false,
            port: -1,
        }
    };
    let opaque = !scheme.is_empty()
        && authority_end == usize::MAX
        && (rest_start >= units.len() || units[rest_start] != b'/' as u16);
    if opaque && (rest_start >= units.len() || units[rest_start] == b'#' as u16) {
        return Err(JavaError::iae(format!(
            "Expected scheme-specific part at index {rest_start}: {url}"
        )));
    }
    let hexval = |u: u16| -> bool {
        (b'0' as u16..=b'9' as u16).contains(&u)
            || (b'a' as u16..=b'f' as u16).contains(&u)
            || (b'A' as u16..=b'F' as u16).contains(&u)
    };
    for (idx, &u) in units.iter().enumerate() {
        if idx < rest_start {
            continue;
        }
        if idx == frag_start || idx == query_start {
            continue;
        }
        if auth_start != usize::MAX && idx >= auth_start && idx < authority_end {
            continue;
        }
        if u == b'%' as u16 {
            let ok = idx + 2 < units.len() && hexval(units[idx + 1]) && hexval(units[idx + 2]);
            if !ok {
                return Err(JavaError::iae(format!(
                    "Malformed escape pair at index {idx}: {url}"
                )));
            }
            continue;
        }
        let (mask, what) = if idx >= frag_start {
            (UriMask::Uric, "fragment")
        } else if idx >= query_start {
            (UriMask::Uric, "query")
        } else if opaque {
            (UriMask::Uric, "opaque part")
        } else {
            (UriMask::Path, "path")
        };
        let illegal = if u < 128 {
            !uri_mask_ascii(mask, u)
        } else {
            uri_nonascii_rejected(u)
        };
        if illegal {
            return Err(JavaError::iae(format!(
                "Illegal character in {what} at index {idx}: {url}"
            )));
        }
    }
    let rest: String = units[rest_start..]
        .iter()
        .map(|&u| char::from_u32(u32::from(u)).unwrap_or('\u{FFFD}'))
        .collect();
    let has_authority = rest.starts_with("//");
    let (authority, after_auth) = if let Some(stripped) = rest.strip_prefix("//") {
        let end = stripped.find(['/', '?', '#']).unwrap_or(stripped.len());
        (stripped[..end].to_string(), &stripped[end..])
    } else {
        (String::new(), rest.as_str())
    };
    let path_end = after_auth.find(['?', '#']).unwrap_or(after_auth.len());
    let path = after_auth[..path_end].to_string();
    let mut query: Option<String> = None;
    let mut fragment: Option<String> = None;
    let tail = &after_auth[path_end..];
    if let Some(qmark) = tail.find('?') {
        let q = &tail[qmark + 1..];
        match q.find('#') {
            Some(hash) => {
                query = Some(q[..hash].to_string());
                fragment = Some(q[hash + 1..].to_string());
            }
            None => query = Some(q.to_string()),
        }
    } else if let Some(hash) = tail.find('#') {
        fragment = Some(tail[hash + 1..].to_string());
    }
    let default_port: u16 = if scheme == "https" { 443 } else { 80 };
    let (port, port_overflow) = match auth_info.port {
        -1 => (default_port, None),
        v if v > 65535 => (default_port, Some(v.to_string())),
        v => (v as u16, None),
    };
    let registry = auth_info.host.is_none();
    let host = auth_info.host.clone().unwrap_or_default();
    Ok(UrlParts {
        scheme,
        authority,
        has_authority,
        bracketed: auth_info.bracketed,
        host,
        port,
        port_overflow,
        registry,
        path,
        query,
        fragment,
    })
}

/// The `HttpRequest` builder checks: defined scheme, http/https only, server authority with a host.
fn check_scheme_and_host(parts: &UrlParts, url: &str) -> Result<(), JavaError> {
    match parts.scheme.as_str() {
        "" => Err(JavaError::iae("URI with undefined scheme".to_string())),
        "http" | "https" => {
            if !parts.has_authority || parts.registry || parts.host.is_empty() {
                Err(JavaError::iae(format!("unsupported URI {url}")))
            } else {
                Ok(())
            }
        }
        other => Err(JavaError::iae(format!("invalid URI scheme {other}"))),
    }
}

fn scheme_of(url: &str) -> String {
    match parse_url(url) {
        Ok(parts) => parts.scheme,
        Err(_) => String::new(),
    }
}

/// `java.net.URI.normalize` dot-segment removal: interior empty segments and `.` are
/// dropped; `..` removes itself and the nearest kept normal segment, or is kept when
/// there is none; the result ends with `/` when the input ended with `/` or its last
/// segment was a dropped `.`/`..`; an empty result becomes `/`.
fn normalize_java(path: &str) -> String {
    let absolute = path.starts_with('/');
    let mut kept: Vec<&str> = Vec::new();
    let mut last_dropped = false;
    for seg in path.split('/') {
        match seg {
            "." => {
                last_dropped = true;
            }
            "" => {
                last_dropped = false;
            }
            ".." => match kept.last() {
                Some(&last) if last != ".." => {
                    kept.pop();
                    last_dropped = true;
                }
                _ => {
                    kept.push("..");
                    last_dropped = false;
                }
            },
            _ => {
                kept.push(seg);
                last_dropped = false;
            }
        }
    }
    let mut result = String::new();
    if absolute {
        result.push('/');
    }
    result.push_str(&kept.join("/"));
    if (path.ends_with('/') || last_dropped) && !result.ends_with('/') {
        result.push('/');
    }
    if result.is_empty() {
        result.push('/');
    }
    result
}

fn has_scheme(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() => {
            for c in chars {
                if c == ':' {
                    return true;
                }
                if !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
                    return false;
                }
            }
            false
        }
        _ => false,
    }
}

/// JDK `HttpClient` redirect resolution.
fn resolve_redirect(base_url: &str, location: &str) -> Result<String, JavaError> {
    let base = parse_url(base_url)?;
    let origin = format!("{}://{}", base.scheme, base.authority);
    if let Some(fragment_only) = location.strip_prefix('#') {
        let _ = fragment_only;
        return Ok(match &base.query {
            Some(q) => format!("{origin}{}?{q}", base.path),
            None => format!("{origin}{}", base.path),
        });
    }
    if has_scheme(location) {
        return Ok(location.to_string());
    }
    if let Some(rest) = location.strip_prefix("//") {
        let _ = rest;
        return Ok(format!("{}:{location}", base.scheme));
    }
    if location.starts_with('/') {
        return Ok(format!("{origin}{location}"));
    }
    let parent = match base.path.rfind('/') {
        Some(at) => &base.path[..=at],
        None => "",
    };
    if location.is_empty() || location.starts_with('?') {
        let loc = location.split('#').next().unwrap_or("");
        return Ok(format!("{origin}{parent}{loc}"));
    }
    let (path_part, query_part) = split_query(location);
    let merged = format!("{parent}{path_part}");
    let normalized = normalize_java(&merged);
    Ok(match query_part {
        Some(q) => format!("{origin}{normalized}?{q}"),
        None => format!("{origin}{normalized}"),
    })
}

fn split_query(s: &str) -> (&str, Option<&str>) {
    let no_frag = s.split('#').next().unwrap_or("");
    match no_frag.find('?') {
        Some(at) => (&no_frag[..at], Some(&no_frag[at + 1..])),
        None => (no_frag, None),
    }
}

// ---------------------------------------------------------------- HTTP client

fn connect_error(e: &io::Error) -> JavaError {
    match e.kind() {
        io::ErrorKind::ConnectionRefused => JavaError::new(
            "java.net.ConnectException",
            Some("Connection refused: no further information".to_string()),
        ),
        io::ErrorKind::AddrNotAvailable => JavaError::new(
            "java.net.ConnectException",
            Some("Cannot assign requested address: connect".to_string()),
        ),
        io::ErrorKind::TimedOut => JavaError::new(
            "java.net.http.HttpConnectTimeoutException",
            Some("HTTP connect timed out".to_string()),
        ),
        _ => JavaError::new("java.net.ConnectException", Some(io_reason(e))),
    }
}

fn resolve_host(host: &str, port: u16) -> Result<Vec<SocketAddr>, JavaError> {
    let loopbacked = |addr: SocketAddr| -> SocketAddr {
        match addr.ip() {
            IpAddr::V4(v4) if v4.is_unspecified() => {
                SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), addr.port())
            }
            IpAddr::V6(v6) if v6.is_unspecified() => {
                SocketAddr::new(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST), addr.port())
            }
            other => SocketAddr::new(other, addr.port()),
        }
    };
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![loopbacked(SocketAddr::new(ip, port))]);
    }
    match (host, port).to_socket_addrs() {
        Ok(iter) => {
            let addrs: Vec<SocketAddr> = iter.map(loopbacked).collect();
            if addrs.is_empty() {
                Err(JavaError::new("java.net.ConnectException", None))
            } else {
                Ok(addrs)
            }
        }
        Err(_) => Err(JavaError::new("java.net.ConnectException", None)),
    }
}

fn tls_error(e: &rustls::Error) -> JavaError {
    JavaError::new("javax.net.ssl.SSLException", Some(e.to_string()))
}

fn tls_io_error(e: &io::Error) -> JavaError {
    JavaError::new("javax.net.ssl.SSLException", Some(io_reason(e)))
}

#[cfg(test)]
static TEST_ROOTS: LazyLock<Mutex<Vec<rustls::pki_types::CertificateDer<'static>>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

#[cfg(test)]
pub(crate) fn set_test_roots(der: Vec<u8>) {
    if let Ok(mut guard) = TEST_ROOTS.lock() {
        guard.push(rustls::pki_types::CertificateDer::from(der));
    }
}

fn tls_config() -> Result<Arc<rustls::ClientConfig>, JavaError> {
    let mut roots = rustls::RootCertStore::empty();
    roots
        .roots
        .extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    #[cfg(test)]
    if let Ok(extra) = TEST_ROOTS.lock()
        && !extra.is_empty()
    {
        let _ = roots.add_parsable_certificates(extra.iter().cloned());
    }
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| tls_error(&e))?;
    Ok(Arc::new(
        builder.with_root_certificates(roots).with_no_client_auth(),
    ))
}

type TlsConn = rustls::StreamOwned<rustls::ClientConnection, TcpStream>;

enum Conn {
    Plain(TcpStream),
    Tls(Box<TlsConn>),
}

impl Conn {
    fn set_read_timeout(&self, timeout: Option<Duration>) {
        match self {
            Conn::Plain(s) => {
                let _ = s.set_read_timeout(timeout);
            }
            Conn::Tls(t) => {
                let _ = t.sock.set_read_timeout(timeout);
            }
        }
    }
    fn is_tls(&self) -> bool {
        matches!(self, Conn::Tls(_))
    }
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Conn::Plain(s) => s.read(buf),
            Conn::Tls(t) => t.read(buf),
        }
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Conn::Plain(s) => s.write(buf),
            Conn::Tls(t) => t.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Conn::Plain(s) => s.flush(),
            Conn::Tls(t) => t.flush(),
        }
    }
}

fn read_io_error(is_tls: bool, e: &io::Error) -> JavaError {
    if is_tls {
        tls_io_error(e)
    } else {
        JavaError::io(io_reason(e))
    }
}

fn timeout_error() -> JavaError {
    JavaError::new(
        "java.net.http.HttpTimeoutException",
        Some("request timed out".to_string()),
    )
}

/// Finds the head terminator: `\n\n` (2 bytes) or `\n\r\n` (3 bytes), whichever ends first.
fn head_end(buffer: &[u8]) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    if let Some(at) = find_bytes(buffer, b"\n\n") {
        best = Some((at, 2));
    }
    if let Some(at) = find_bytes(buffer, b"\n\r\n")
        && best.is_none_or(|(b, _)| at < b)
    {
        best = Some((at, 3));
    }
    best
}

/// `Http1HeaderParser.currentStateMessage()` for a head cut off by EOF: the JDK
/// parser state and the partially accumulated line (`sb`) at end of input.
/// Header bytes become chars by sign-extending the byte, as `(char) byte` does.
fn jdk_head_eof_message(bytes: &[u8]) -> String {
    #[derive(Clone, Copy, PartialEq)]
    enum St {
        Initial,
        StatusLine,
        StatusFoundCr,
        StatusEnd,
        StatusEndCr,
        Header,
        HeaderFoundCr,
        HeaderFoundCrLf,
        HeaderFoundCrLfCr,
        Finished,
    }
    fn state_name(s: St) -> &'static str {
        match s {
            St::Initial => "INITIAL",
            St::StatusLine => "STATUS_LINE",
            St::StatusFoundCr => "STATUS_LINE_FOUND_CR",
            St::StatusEnd => "STATUS_LINE_END",
            St::StatusEndCr => "STATUS_LINE_END_CR",
            St::Header => "HEADER",
            St::HeaderFoundCr => "HEADER_FOUND_CR",
            St::HeaderFoundCrLf => "HEADER_FOUND_CR_LF",
            St::HeaderFoundCrLfCr => "HEADER_FOUND_CR_LF_CR",
            St::Finished => "FINISHED",
        }
    }
    let unit = |i: usize| -> u16 { bytes[i] as i8 as u16 };
    let mut state = St::Initial;
    let mut sb: Vec<u16> = Vec::new();
    let mut i = 0usize;
    'outer: while i < bytes.len() {
        match state {
            St::Initial => {
                state = St::StatusLine;
            }
            St::StatusLine => {
                let c = unit(i);
                i += 1;
                if c == b'\r' as u16 {
                    state = St::StatusFoundCr;
                } else if c == b'\n' as u16 {
                    sb.clear();
                    state = St::StatusEnd;
                } else {
                    sb.push(c);
                }
            }
            St::StatusFoundCr => {
                let c = unit(i);
                i += 1;
                if c == b'\n' as u16 {
                    sb.clear();
                    state = St::StatusEnd;
                } else {
                    break 'outer;
                }
            }
            St::StatusEnd => {
                let c = unit(i);
                i += 1;
                if c == b'\r' as u16 {
                    state = St::StatusEndCr;
                } else if c == b'\n' as u16 {
                    state = St::Finished;
                    break 'outer;
                } else {
                    sb.push(c);
                    state = St::Header;
                }
            }
            St::StatusEndCr => {
                let c = unit(i);

                if c == b'\n' as u16 {
                    state = St::Finished;
                }
                break 'outer;
            }
            St::Header => {
                let c = unit(i);
                i += 1;
                if c == b'\r' as u16 {
                    state = St::HeaderFoundCr;
                } else if c == b'\n' as u16 {
                    state = St::HeaderFoundCrLf;
                } else {
                    sb.push(if c == b'\t' as u16 { b' ' as u16 } else { c });
                }
            }
            St::HeaderFoundCr => {
                let c = unit(i);
                i += 1;
                if c == b'\n' as u16 {
                    state = St::HeaderFoundCrLf;
                } else if c == b' ' as u16 || c == b'\t' as u16 {
                    sb.push(b' ' as u16);
                    state = St::Header;
                } else {
                    sb.clear();
                    sb.push(c);
                    state = St::Header;
                }
            }
            St::HeaderFoundCrLf => {
                let c = unit(i);
                i += 1;
                if c == b'\r' as u16 {
                    sb.clear();
                    state = St::HeaderFoundCrLfCr;
                } else if c == b'\n' as u16 {
                    sb.clear();
                    state = St::Finished;
                    break 'outer;
                } else if c == b' ' as u16 || c == b'\t' as u16 {
                    sb.push(b' ' as u16);
                    state = St::Header;
                } else {
                    sb.clear();
                    sb.push(c);
                    state = St::Header;
                }
            }
            St::HeaderFoundCrLfCr => {
                let c = unit(i);

                if c == b'\n' as u16 {
                    state = St::Finished;
                }
                break 'outer;
            }
            St::Finished => break 'outer,
        }
    }
    if state == St::Initial {
        return "HTTP/1.1 header parser received no bytes".to_string();
    }
    let sb_string: String = sb
        .iter()
        .map(|&u| char::from_u32(u32::from(u)).unwrap_or('\u{FFFD}'))
        .collect();
    match state {
        St::StatusLine | St::StatusFoundCr | St::StatusEnd | St::StatusEndCr => format!(
            "parsing HTTP/1.1 status line, receiving [{sb_string}], parser state [{}]",
            state_name(state)
        ),
        St::Header | St::HeaderFoundCr | St::HeaderFoundCrLf | St::HeaderFoundCrLfCr => {
            let disp = match sb_string.find(':') {
                Some(at) => format!("{}...", &sb_string[..at + 1]),
                None => sb_string.clone(),
            };
            format!(
                "parsing HTTP/1.1 header, receiving [{disp}], parser state [{}]",
                state_name(state)
            )
        }
        St::Finished => format!(
            "HTTP/1.1 parser receiving [{sb_string}], parser state [{}]",
            state_name(state)
        ),
        St::Initial => "HTTP/1.1 header parser received no bytes".to_string(),
    }
}

/// Reads a response head; returns (head_bytes, leftover_body_bytes). The deadline, when set,
/// bounds the wait for the complete head (the JDK request timeout); expiry is HttpTimeoutException.
fn read_head_from(
    stream: &mut Conn,
    initial: &[u8],
    deadline: Option<std::time::Instant>,
    first_head: bool,
) -> Result<(Vec<u8>, Vec<u8>), JavaError> {
    let mut buffer: Vec<u8> = initial.to_vec();
    let mut chunk = [0u8; 8192];
    loop {
        if let Some((end, term_len)) = head_end(&buffer) {
            let rest = buffer.split_off(end + term_len);
            let head = buffer;
            return Ok((head, rest));
        }
        if buffer.len() > 1 << 20 {
            return Err(JavaError::io("too many headers".to_string()));
        }
        let timeout = match deadline {
            Some(dl) => {
                let now = std::time::Instant::now();
                if now >= dl {
                    return Err(timeout_error());
                }
                Some(dl - now)
            }
            None => None,
        };
        stream.set_read_timeout(timeout);
        match stream.read(&mut chunk) {
            Ok(0) => {
                let mut err = JavaError::io(jdk_head_eof_message(&buffer));
                err.zero_eof = first_head && buffer.is_empty();
                return Err(err);
            }
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
            Err(e) => {
                if deadline.is_some()
                    && matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    )
                {
                    return Err(timeout_error());
                }
                if deadline.is_some_and(|dl| std::time::Instant::now() >= dl) {
                    return Err(timeout_error());
                }
                let mut err = JavaError::io(jdk_head_eof_message(&buffer));
                err.zero_eof = first_head && buffer.is_empty();
                return Err(err);
            }
        }
    }
}

struct HeadParts {
    status: u16,
    headers: Vec<(String, String)>,
    leftover: Vec<u8>,
    content_length: Option<i64>,
}

fn parse_content_length(raw: &str) -> Result<i64, JavaError> {
    let trimmed = raw.trim_matches(|c| c == ' ' || c == '\t');
    match parse_long_java(&ju(trimmed)) {
        Some(v) => Ok(v),
        None => Err(JavaError::new(
            "java.lang.IllegalArgumentException",
            Some(format!("For input string: \"{trimmed}\"")),
        )),
    }
}

/// Parses one response head (skipping 1xx responses except 101), including the
/// Content-Length parse the JDK performs while building the response.
fn read_response_head(
    stream: &mut Conn,
    initial: &[u8],
    deadline: Option<std::time::Instant>,
) -> Result<HeadParts, JavaError> {
    let mut leftover = initial.to_vec();
    let mut first_head = true;
    loop {
        let (head, rest) = read_head_from(stream, &leftover, deadline, first_head)?;
        // Header bytes become chars by sign-extending the byte, as `(char) byte` does.
        let head_text: String = head
            .iter()
            .map(|&b| char::from_u32(u32::from(b as i8 as u16)).unwrap_or('\u{FFFD}'))
            .collect();
        let mut lines = head_text.split('\n');
        let status_line = lines.next().unwrap_or("").trim_end_matches('\r');
        if !status_line.starts_with("HTTP/") || status_line.chars().count() < 12 {
            return Err(JavaError::new(
                "java.net.ProtocolException",
                Some(format!("Invalid status line: \"{status_line}\"")),
            ));
        }
        let code_text: String = status_line.chars().skip(9).take(3).collect();
        let status_i: i32 = match parse_java_int(&code_text) {
            Some(v) => v,
            None => {
                return Err(JavaError::new(
                    "java.lang.IllegalArgumentException",
                    Some(format!("For input string: \"{code_text}\"")),
                ));
            }
        };
        let status = status_i as u16;
        let mut headers: Vec<(String, String)> = Vec::new();
        for raw_line in lines {
            let line_owned;
            let line: &str = if raw_line.contains('\t') {
                line_owned = raw_line.replace('\t', " ");
                &line_owned
            } else {
                raw_line
            };
            let line = line.trim_end_matches('\r');
            if line.is_empty() {
                break;
            }
            if let Some(at) = line.find(':') {
                headers.push((
                    line[..at]
                        .trim_matches(|c: char| c <= ' ')
                        .to_ascii_lowercase(),
                    line[at + 1..].trim_matches(|c: char| c <= ' ').to_string(),
                ));
            }
        }
        if (100..200).contains(&status) && status != 101 {
            leftover = rest;
            first_head = false;
            continue;
        }
        if status == 101 {
            return Err(JavaError::io("EOF reached while reading".to_string()));
        }
        let content_length = match headers.iter().find(|(k, _)| k == "content-length") {
            Some((_, v)) => Some(parse_content_length(v)?),
            None => None,
        };
        if status == 204
            && (content_length.is_some_and(|cl| cl != 0)
                || header_value(&headers, "transfer-encoding").is_some())
        {
            return Err(JavaError::io(
                "unexpected content length header with 204 response".to_string(),
            ));
        }
        return Ok(HeadParts {
            status,
            headers,
            leftover: rest,
            content_length,
        });
    }
}

fn parse_java_int(text: &str) -> Option<i32> {
    let units = ju(text);
    parse_long_java(&units).and_then(|v| i32::try_from(v).ok())
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

fn is_chunked(headers: &[(String, String)]) -> bool {
    header_value(headers, "transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
}

struct ByteSource<'a> {
    pending: Vec<u8>,
    pos: usize,
    stream: &'a mut Conn,
}

impl ByteSource<'_> {
    fn fill(&mut self) -> Result<bool, JavaError> {
        let mut chunk = [0u8; 8192];
        match self.stream.read(&mut chunk) {
            Ok(0) => Ok(false),
            Ok(n) => {
                self.pending.extend_from_slice(&chunk[..n]);
                Ok(true)
            }
            Err(e) => Err(read_io_error(self.stream.is_tls(), &e)),
        }
    }
    fn next_byte(&mut self) -> Result<Option<u8>, JavaError> {
        loop {
            if self.pos < self.pending.len() {
                let b = self.pending[self.pos];
                self.pos += 1;
                return Ok(Some(b));
            }
            self.pending.clear();
            self.pos = 0;
            if !self.fill()? {
                return Ok(None);
            }
        }
    }
    fn take(&mut self, want: usize, out: &mut dyn FnMut(&[u8])) -> Result<usize, JavaError> {
        let mut got = 0usize;
        while got < want {
            if self.pos < self.pending.len() {
                let take = (self.pending.len() - self.pos).min(want - got);
                out(&self.pending[self.pos..self.pos + take]);
                self.pos += take;
                got += take;
            } else {
                self.pending.clear();
                self.pos = 0;
                if !self.fill()? {
                    break;
                }
            }
        }
        Ok(got)
    }
}

fn chunked_state_error(state: &str) -> JavaError {
    JavaError::io(format!("chunked transfer encoding, state: {state}"))
}

/// Reads a chunked body strictly, invoking `sink` with each decoded chunk piece.
fn read_chunked_body(
    stream: &mut Conn,
    leftover: &[u8],
    sink: &mut dyn FnMut(&[u8]),
) -> Result<(), JavaError> {
    let mut src = ByteSource {
        pending: leftover.to_vec(),
        pos: 0,
        stream,
    };
    loop {
        // Chunk size line: hex digits then CRLF (extensions are rejected byte by byte).
        let mut size: u64 = 0;
        loop {
            let Some(b) = src.next_byte()? else {
                return Err(chunked_state_error("READING_LENGTH"));
            };
            match b {
                b'\r' => {
                    match src.next_byte()? {
                        Some(b'\n') => {}
                        Some(other) => {
                            return Err(JavaError::io(format!(
                                "Invalid chunk header byte {other}"
                            )));
                        }
                        None => return Err(chunked_state_error("READING_LENGTH")),
                    }
                    break;
                }
                b'0'..=b'9' => size = size.saturating_mul(16).saturating_add(u64::from(b - b'0')),
                b'a'..=b'f' => {
                    size = size
                        .saturating_mul(16)
                        .saturating_add(u64::from(b - b'a' + 10))
                }
                b'A'..=b'F' => {
                    size = size
                        .saturating_mul(16)
                        .saturating_add(u64::from(b - b'A' + 10))
                }
                _ => return Err(JavaError::io(format!("Invalid chunk header byte {b}"))),
            }
        }
        if size == 0 {
            // Trailer lines until an empty line.
            loop {
                let mut line: Vec<u8> = Vec::new();
                loop {
                    match src.next_byte()? {
                        Some(b'\n') => break,
                        Some(b) => line.push(b),
                        None => return Err(chunked_state_error("READING_LENGTH")),
                    }
                }
                if line.is_empty() || line.as_slice() == b"\r" {
                    return Ok(());
                }
            }
        }
        let want = size as usize;
        let got = src.take(want, sink)?;
        if got < want {
            return Err(chunked_state_error("READING_DATA"));
        }
        // Chunk terminator CRLF.
        let b1 = src.next_byte()?;
        match b1 {
            None => return Err(chunked_state_error("READING_DATA")),
            Some(b'\r') => {}
            Some(other) => return Err(JavaError::io(format!("Invalid chunk header byte {other}"))),
        }
        match src.next_byte()? {
            Some(b'\n') => {}
            Some(other) => return Err(JavaError::io(format!("Invalid chunk header byte {other}"))),
            None => return Err(chunked_state_error("READING_DATA")),
        }
    }
}

/// Reads a full body per the head's framing; `streaming` selects the JDK ofInputStream
/// truncation text ("closed") over the ofByteArray one ("fixed content-length: …").
fn read_body_bytes(
    stream: &mut Conn,
    head: &HeadParts,
    streaming: bool,
    sink: &mut dyn FnMut(&[u8]),
) -> Result<(), JavaError> {
    if head.status == 204 || head.status == 304 {
        return Ok(());
    }
    if head.status == 101 {
        return Err(JavaError::io("EOF reached while reading".to_string()));
    }
    if let Some(cl) = head.content_length {
        if cl < 0 {
            return read_to_eof(stream, &head.leftover, sink);
        }
        let want = cl as usize;
        let mut src = ByteSource {
            pending: head.leftover.clone(),
            pos: 0,
            stream,
        };
        let got = src.take(want, sink)?;
        if got < want {
            return Err(if streaming {
                JavaError::io("closed".to_string())
            } else {
                JavaError::io(format!(
                    "fixed content-length: {want}, bytes received: {got}"
                ))
            });
        }
        return Ok(());
    }
    if is_chunked(&head.headers) {
        return match read_chunked_body(stream, &head.leftover, sink) {
            Err(_) if streaming => Err(JavaError::io("closed".to_string())),
            other => other,
        };
    }
    read_to_eof(stream, &head.leftover, sink)
}

fn read_to_eof(
    stream: &mut Conn,
    leftover: &[u8],
    sink: &mut dyn FnMut(&[u8]),
) -> Result<(), JavaError> {
    if !leftover.is_empty() {
        sink(leftover);
    }
    let mut chunk = [0u8; 8192];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return Ok(()),
            Ok(n) => sink(&chunk[..n]),
            Err(e) => return Err(read_io_error(stream.is_tls(), &e)),
        }
    }
}

struct RawResponse {
    status: u16,
    conn: Conn,
    head: HeadParts,
}

fn encode_target_component(s: &str, _redirected: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if (ch as u32) < 0x80 {
            out.push(ch);
        } else {
            let mut buf = [0u8; 4];
            for b in ch.encode_utf8(&mut buf).as_bytes() {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

fn request_target(parts: &UrlParts, redirected: bool) -> String {
    let path = if parts.path.is_empty() {
        "/"
    } else {
        &parts.path
    };
    let path = encode_target_component(path, redirected);
    match &parts.query {
        Some(q) => format!("{path}?{}", encode_target_component(q, redirected)),
        None => path,
    }
}

fn connect_and_wrap(parts: &UrlParts, timeout: Duration) -> Result<Conn, JavaError> {
    if let Some(overflow) = &parts.port_overflow {
        return Err(JavaError::iae(format!("port out of range:{overflow}")));
    }
    let addrs = resolve_host(&parts.host, parts.port_effective())?;
    let mut last_err: Option<JavaError> = None;
    for addr in &addrs {
        match TcpStream::connect_timeout(addr, Duration::from_secs(15)) {
            Ok(sock) => {
                let _ = sock.set_nodelay(true);
                if parts.scheme == "https" {
                    let _ = sock.set_read_timeout(Some(timeout));
                    let _ = sock.set_write_timeout(Some(Duration::from_secs(15)));
                    let server_name =
                        match rustls::pki_types::ServerName::try_from(parts.host.clone()) {
                            Ok(n) => n,
                            Err(e) => {
                                return Err(tls_error(&rustls::Error::General(e.to_string())));
                            }
                        };
                    let conn = rustls::ClientConnection::new(tls_config()?, server_name)
                        .map_err(|e| tls_error(&e))?;
                    let mut tls = rustls::StreamOwned::new(conn, sock);
                    tls.conn
                        .complete_io(&mut tls.sock)
                        .map_err(|e| tls_io_error(&e))?;
                    return Ok(Conn::Tls(Box::new(tls)));
                }
                return Ok(Conn::Plain(sock));
            }
            Err(e) => last_err = Some(connect_error(&e)),
        }
    }
    Err(last_err.unwrap_or_else(|| JavaError::new("java.net.ConnectException", None)))
}

fn send_request(url: &str, timeout_secs: i64, redirected: bool) -> Result<RawResponse, JavaError> {
    let parts = parse_url(url)?;
    let timeout = check_timeout(timeout_secs)?;
    check_scheme_and_host(&parts, url)?;
    let deadline = std::time::Instant::now() + timeout;
    // The JDK retries once when the connection dies before any response byte:
    // resend the whole request on a fresh connection.
    let mut attempt = 0u32;
    loop {
        match send_head_attempt(&parts, timeout, deadline, redirected) {
            Ok(resp) => return Ok(resp),
            Err(e) => {
                if attempt == 0 && e.zero_eof {
                    attempt += 1;
                    continue;
                }
                return Err(e);
            }
        }
    }
}

fn send_head_attempt(
    parts: &UrlParts,
    timeout: Duration,
    deadline: std::time::Instant,
    redirected: bool,
) -> Result<RawResponse, JavaError> {
    let mut conn = connect_and_wrap(parts, timeout)?;
    let target = request_target(parts, redirected);
    let host_header = parts.host_header();
    let request = format!(
        "GET {target} HTTP/1.1\r\nHost: {host_header}\r\nUser-Agent: VitaLite-Hub\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n"
    );
    conn.set_read_timeout(Some(timeout));
    conn.write_all(request.as_bytes())
        .map_err(|e| read_io_error(conn.is_tls(), &e))?;
    if let Err(e) = conn.flush() {
        return Err(read_io_error(conn.is_tls(), &e));
    }
    let head = read_response_head(&mut conn, &[], Some(deadline))?;
    conn.set_read_timeout(None);
    let status = head.status;
    Ok(RawResponse { status, conn, head })
}

fn check_timeout(secs: i64) -> Result<Duration, JavaError> {
    if secs <= 0 {
        return Err(JavaError::iae(format!(
            "Invalid duration: {}",
            java_duration_string(secs)
        )));
    }
    Ok(Duration::from_secs(secs.min(60 * 60 * 24 * 365 * 10) as u64))
}

fn java_duration_string(secs: i64) -> String {
    if secs == 0 {
        return "PT0S".to_string();
    }
    let sign = if secs < 0 { "-" } else { "" };
    let total = secs.unsigned_abs();
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    let mut out = String::from("PT");
    if h > 0 {
        out.push_str(&format!("{sign}{h}H"));
    }
    if m > 0 {
        out.push_str(&format!("{sign}{m}M"));
    }
    if s > 0 || (h == 0 && m == 0) {
        out.push_str(&format!("{sign}{s}S"));
    }
    out
}

/// One GET with JDK `Redirect.NORMAL` semantics; returns the final status and body.
fn http_get(url: &str, timeout_secs: i64) -> Result<(u16, Vec<u8>), JavaError> {
    let mut current = url.to_string();
    let mut follows = 0usize;
    let mut redirected = false;
    loop {
        let mut resp = send_request(&current, timeout_secs, redirected)?;
        if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
            let location = header_value(&resp.head.headers, "location").map(|v| v.to_string());
            let Some(location) = location else {
                return Err(JavaError::io(
                    "java.io.IOException: Invalid redirection".to_string(),
                ));
            };
            let _ = parse_url(&location)?;
            let next = resolve_redirect(&current, &location)?;
            let cur_scheme = scheme_of(&current);
            let next_scheme = scheme_of(&next);
            let followable = (cur_scheme == "http"
                && (next_scheme == "http" || next_scheme == "https"))
                || (cur_scheme == "https" && next_scheme == "https");
            if !followable || follows >= 4 {
                return Ok((resp.status, Vec::new()));
            }
            current = next;
            follows += 1;
            redirected = true;
            continue;
        }
        let status = resp.status;
        let head = std::mem::replace(
            &mut resp.head,
            HeadParts {
                status: 0,
                headers: Vec::new(),
                leftover: Vec::new(),
                content_length: None,
            },
        );
        let mut body = Vec::new();
        read_body_bytes(&mut resp.conn, &head, false, &mut |chunk| {
            body.extend_from_slice(chunk)
        })?;
        return Ok((status, body));
    }
}

// ---------------------------------------------------------------- file: URLs and downloads

fn percent_decode(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| -> Option<u8> {
                match b {
                    b'0'..=b'9' => Some(b - b'0'),
                    b'a'..=b'f' => Some(b - b'a' + 10),
                    b'A'..=b'F' => Some(b - b'A' + 10),
                    _ => None,
                }
            };
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `Paths.get(URI.create(url))` for `file:` URLs, Windows rules.
fn file_url_path(url: &str) -> Result<PathBuf, JavaError> {
    let parts = parse_url(url)?;
    let rest_start = url.find(':').map(|at| at + 1).unwrap_or(0);
    let rest = &url[rest_start..];
    if !rest.starts_with('/') {
        return Err(JavaError::iae("URI is not hierarchical".to_string()));
    }
    if parts.fragment.is_some() {
        return Err(JavaError::iae("URI has a fragment component".to_string()));
    }
    if parts.query.is_some() {
        return Err(JavaError::iae("URI has a query component".to_string()));
    }
    if parts.has_authority {
        if parts.authority.contains('@') {
            return Err(JavaError::iae(
                "URI authority component has user-info".to_string(),
            ));
        }
        if let Some(cpos) = parts.authority.rfind(':') {
            let suffix = &parts.authority[cpos + 1..];
            if !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()) {
                return Err(JavaError::iae(
                    "URI authority component has port number".to_string(),
                ));
            }
        }
    }
    let decoded = percent_decode(&parts.path);
    if parts.has_authority && !parts.authority.is_empty() {
        let auth = &parts.authority;
        let drive_like = auth.len() == 2
            && auth.as_bytes()[0].is_ascii_alphabetic()
            && auth.as_bytes()[1] == b':';
        if drive_like {
            let full = format!("\\\\{}{}", &auth[..1], decoded.replace('/', "\\"));
            return Ok(PathBuf::from(full));
        }
        let full = format!("\\\\{}{}", auth, decoded);
        validate_colon_format_b(&full)?;
        return Ok(PathBuf::from(full.replace('/', "\\")));
    }
    if decoded.starts_with("//") {
        validate_colon_format_b(&decoded)?;
        return Ok(PathBuf::from(decoded.replace('/', "\\")));
    }
    let bytes = decoded.as_bytes();
    let is_drive =
        bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':';
    let check: &str = if is_drive {
        &decoded[1..]
    } else {
        &decoded[..]
    };
    validate_windows_chars(check)?;
    let converted = check.replace('/', "\\");
    let stripped = strip_trailing_backslashes(&converted, is_drive);
    Ok(PathBuf::from(stripped))
}

fn validate_colon_format_b(full: &str) -> Result<(), JavaError> {
    let units = ju(full);
    for (i, &u) in units.iter().enumerate() {
        if u == b':' as u16
            && !(i == 1
                && units
                    .first()
                    .is_some_and(|&f| f < 128 && (f as u8).is_ascii_alphabetic()))
        {
            return Err(JavaError::new(
                "java.nio.file.InvalidPathException",
                Some(format!(
                    "Illegal character [:] in path at index {i}: {full}"
                )),
            ));
        }
    }
    Ok(())
}

fn validate_windows_chars(check: &str) -> Result<(), JavaError> {
    let units = ju(check);
    for (i, &u) in units.iter().enumerate() {
        let illegal = u < 0x20
            || matches!(u, 0x22 | 0x3C | 0x3E | 0x7C | 0x3F | 0x2A)
            || (u == b':' as u16
                && !(i == 1
                    && units
                        .first()
                        .is_some_and(|&f| f < 128 && (f as u8).is_ascii_alphabetic())));
        if illegal {
            let ch = char::from_u32(u32::from(u)).unwrap_or('\u{FFFD}');
            return Err(JavaError::new(
                "java.nio.file.InvalidPathException",
                Some(format!("Illegal char <{ch}> at index {i}: {check}")),
            ));
        }
    }
    Ok(())
}

fn strip_trailing_backslashes(converted: &str, is_drive: bool) -> String {
    let mut out = converted.to_string();
    while out.len() > 1 && out.ends_with('\\') && !(is_drive && out.len() == 3) {
        out.pop();
    }
    out
}

fn read_downloaded_file(path: &Path) -> Result<Vec<u8>, JavaError> {
    std::fs::read(path).map_err(|e| fs_error(path, &e))
}

/// `HubFetcher`'s byte download: `file:` reads, otherwise HTTP with a 200 check.
fn download_bytes(url: &str, timeout_secs: i64) -> Result<Vec<u8>, JavaError> {
    if let Some(stripped) = url.strip_prefix("file:") {
        let _ = stripped;
        let path = file_url_path(url)?;
        return read_downloaded_file(&path);
    }
    let (status, body) = http_get(url, timeout_secs)?;
    if status != 200 {
        return Err(JavaError::io(format!("HTTP {status}")));
    }
    Ok(body)
}

/// `HubFetcher.download(url, file)`: creates parent directories, then copies.
pub fn download_to_file(url: &str, file: &Path) -> Result<(), JavaError> {
    download_to_file_secs(url, file, 60)
}

pub fn download_to_file_secs(url: &str, file: &Path, timeout_secs: i64) -> Result<(), JavaError> {
    let absolute = if file.is_absolute() {
        file.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from(""))
            .join(file)
    };
    if let Some(parent) = absolute.parent() {
        std::fs::create_dir_all(parent).map_err(|e| fs_error(parent, &e))?;
    }
    if url.starts_with("file:") {
        let src = file_url_path(url)?;
        if src.is_dir() {
            std::fs::create_dir_all(file).map_err(|e| fs_error(file, &e))?;
            if url.ends_with('/') || url.ends_with('\\') {
                return Ok(());
            }
            return Err(JavaError::new(
                "java.nio.file.AccessDeniedException",
                Some(file.to_string_lossy().into_owned()),
            ));
        }
        let bytes = read_downloaded_file(&src)?;
        return std::fs::write(file, &bytes).map_err(|e| fs_error(file, &e));
    }
    http_download(url, timeout_secs, file).map(|_| ())
}

/// Streaming `HubFetcher.download` for http(s): creates the target file only after a 200
/// response head, then copies the body (a mid-body failure leaves the partial file).
fn http_download(url: &str, timeout_secs: i64, file: &Path) -> Result<u16, JavaError> {
    let mut current = url.to_string();
    let mut follows = 0usize;
    let mut redirected = false;
    loop {
        let mut resp = send_request(&current, timeout_secs, redirected)?;
        if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
            let location = header_value(&resp.head.headers, "location").map(|v| v.to_string());
            let Some(location) = location else {
                return Err(JavaError::io(
                    "java.io.IOException: Invalid redirection".to_string(),
                ));
            };
            let _ = parse_url(&location)?;
            let next = resolve_redirect(&current, &location)?;
            let cur_scheme = scheme_of(&current);
            let next_scheme = scheme_of(&next);
            let followable = (cur_scheme == "http"
                && (next_scheme == "http" || next_scheme == "https"))
                || (cur_scheme == "https" && next_scheme == "https");
            if !followable || follows >= 4 {
                return Err(JavaError::io(format!("HTTP {}", resp.status)));
            }
            current = next;
            follows += 1;
            redirected = true;
            continue;
        }
        let status = resp.status;
        if status != 200 {
            return Err(JavaError::io(format!("HTTP {status}")));
        }
        let head = std::mem::replace(
            &mut resp.head,
            HeadParts {
                status: 0,
                headers: Vec::new(),
                leftover: Vec::new(),
                content_length: None,
            },
        );
        let mut out_file = std::fs::File::create(file).map_err(|e| fs_error(file, &e))?;
        let write_err: std::cell::RefCell<Option<JavaError>> = std::cell::RefCell::new(None);
        let read_result = {
            let mut sink = |chunk: &[u8]| {
                if write_err.borrow().is_none()
                    && let Err(e) = out_file.write_all(chunk).and_then(|_| out_file.flush())
                {
                    *write_err.borrow_mut() = Some(fs_error(file, &e));
                }
            };
            read_body_bytes(&mut resp.conn, &head, true, &mut sink)
        };
        match (read_result, write_err.into_inner()) {
            (Err(e), _) => return Err(e),
            (Ok(()), Some(e)) => return Err(e),
            (Ok(()), None) => return Ok(status),
        }
    }
}

/// `HubFetcher.sha256(Path)`: lowercase hex SHA-256 of a file's bytes.
pub fn sha256_file(file: &Path) -> Result<String, JavaError> {
    let mut hasher = Sha256::new();
    let mut stream = std::fs::File::open(file).map_err(|e| fs_error(file, &e))?;
    let mut buffer = [0u8; 65536];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buffer[..n]),
            Err(e) => return Err(fs_error(file, &e)),
        }
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest.iter() {
        let _ = write!(out, "{b:02x}");
    }
    Ok(out)
}
// ---------------------------------------------------------------- Gson-compatible reader/binder

#[derive(Debug)]
enum GErr {
    Syntax(JStr),
    Bare(JStr),
}

impl GErr {
    fn surface(&self) -> JStr {
        match self {
            GErr::Syntax(s) | GErr::Bare(s) => s.clone(),
        }
    }
}

type GResult<T> = Result<T, GErr>;

#[derive(Clone, Debug)]
enum Token {
    BeginObject,
    BeginArray,
    Str(u16),
    Number(JStr),
    Bool(bool),
    NullLit,
    Unquoted(JStr),
    EndDoc,
}

impl Token {
    fn name(&self) -> &'static str {
        match self {
            Token::BeginObject => "BEGIN_OBJECT",
            Token::BeginArray => "BEGIN_ARRAY",
            Token::Str(_) | Token::Unquoted(_) => "STRING",
            Token::Number(_) => "NUMBER",
            Token::Bool(_) => "BOOLEAN",
            Token::NullLit => "NULL",
            Token::EndDoc => "END_DOCUMENT",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Ctx {
    Doc,
    Name,
    AfterColon,
    ArrayElem,
}

#[derive(Clone, Copy, PartialEq)]
enum FrameKind {
    Obj,
    Map,
    Arr,
}

struct Frame {
    kind: FrameKind,
    after_value: bool,
    after_element: bool,
}

struct Reader {
    chars: Vec<u16>,
    pos: usize,
    line: usize,
    line_start: i64,
    frames: Vec<Frame>,
    peeked: Option<Token>,
    path_names: Vec<Option<JStr>>,
    path_indices: Vec<usize>,
    in_skip: bool,
}

impl Reader {
    fn new(chars: Vec<u16>) -> Self {
        let (pos, line_start) = if chars.first() == Some(&0xFEFF) {
            (1, 0)
        } else {
            (0, -1)
        };
        Reader {
            chars,
            pos,
            line: 1,
            line_start,
            frames: Vec::new(),
            peeked: None,
            path_names: Vec::new(),
            path_indices: Vec::new(),
            in_skip: false,
        }
    }

    fn column(&self) -> i64 {
        self.pos as i64 - self.line_start
    }

    fn path_string(&self) -> JStr {
        let mut path = ju("$");
        for (slot, frame) in self.frames.iter().enumerate() {
            match frame.kind {
                FrameKind::Obj => {
                    path.push(b'.' as u16);
                    if let Some(Some(name)) = self.path_names.get(slot) {
                        path.extend_from_slice(name);
                    }
                }
                FrameKind::Map => path.push(b'.' as u16),
                FrameKind::Arr => {
                    let index = self.path_indices.get(slot).copied().unwrap_or(0);
                    path.extend_from_slice(&ju(&format!("[{index}]")));
                }
            }
        }
        path
    }

    fn inc_top_index(&mut self) {
        if !self.frames.is_empty() {
            let top = self.frames.len() - 1;
            if top < self.path_indices.len() {
                self.path_indices[top] += 1;
            }
        }
    }

    /// Bookkeeping after a container frame pops (slot `popped`): Java's `endArray`/`endObject`
    /// increment the parent slot's path index (and clear the popped name slot for objects).
    fn container_popped(&mut self, popped: usize, is_object: bool) {
        if self.in_skip {
            return;
        }
        if is_object && popped < self.path_names.len() {
            self.path_names[popped] = None;
        }
        if popped > 0 && popped - 1 < self.path_indices.len() {
            self.path_indices[popped - 1] += 1;
        }
    }

    fn skip_tail(&mut self) {
        if !self.frames.is_empty() {
            let top = self.frames.len() - 1;
            if top < self.path_indices.len() {
                self.path_indices[top] += 1;
            }
            if top < self.path_names.len() {
                self.path_names[top] = Some(ju("null"));
            }
        }
    }

    fn loc_suffix(&self) -> JStr {
        let mut out = ju(&format!(
            " at line {} column {} path ",
            self.line,
            self.column()
        ));
        out.extend_from_slice(&self.path_string());
        out
    }

    fn err_malformed(&self, msg: &str) -> GErr {
        let mut text = ju("com.google.gson.stream.MalformedJsonException: ");
        text.extend_from_slice(&ju(msg));
        text.extend_from_slice(&self.loc_suffix());
        GErr::Syntax(text)
    }

    fn err_ise(&self, msg: &str) -> GErr {
        let mut text = ju("java.lang.IllegalStateException: ");
        text.extend_from_slice(&ju(msg));
        text.extend_from_slice(&self.loc_suffix());
        GErr::Syntax(text)
    }

    fn err_eof(&self) -> GErr {
        let mut text = ju("java.io.EOFException: End of input");
        text.extend_from_slice(&self.loc_suffix());
        GErr::Syntax(text)
    }

    fn err_nfe_long(&self, literal: &[u16]) -> GErr {
        let mut text = ju("java.lang.NumberFormatException: Expected a long but was ");
        text.extend_from_slice(literal);
        text.extend_from_slice(&self.loc_suffix());
        GErr::Syntax(text)
    }

    fn err_nfe_bare(&self, text: &[u16]) -> GErr {
        if text.is_empty() {
            return GErr::Syntax(ju("java.lang.NumberFormatException: empty String"));
        }
        let mut msg = ju("java.lang.NumberFormatException: For input string: \"");
        msg.extend_from_slice(text);
        msg.extend_from_slice(&ju("\""));
        GErr::Syntax(msg)
    }

    fn consume(&mut self) -> Option<u16> {
        if self.pos >= self.chars.len() {
            return None;
        }
        let c = self.chars[self.pos];
        self.pos += 1;
        if c == b'\n' as u16 {
            self.line += 1;
            self.line_start = (self.pos - 1) as i64;
        }
        Some(c)
    }

    fn peek_unit(&self) -> Option<u16> {
        self.chars.get(self.pos).copied()
    }

    fn skip_ws_comments(&mut self) -> GResult<()> {
        while let Some(c) = self.peek_unit() {
            match c {
                0x20 | 0x09 | 0x0D | 0x0A => {
                    self.consume();
                }
                x if x == b'/' as u16 => {
                    let next = self.chars.get(self.pos + 1).copied();
                    if next == Some(b'/' as u16) {
                        self.consume();
                        self.consume();
                        while let Some(ch) = self.peek_unit() {
                            if ch == b'\n' as u16 {
                                break;
                            }
                            self.consume();
                        }
                    } else if next == Some(b'*' as u16) {
                        self.consume();
                        self.consume();
                        let mut closed = false;
                        while self.pos < self.chars.len() {
                            if self.chars[self.pos] == b'*' as u16
                                && self.chars.get(self.pos + 1) == Some(&(b'/' as u16))
                            {
                                self.consume();
                                self.consume();
                                closed = true;
                                break;
                            }
                            self.consume();
                        }
                        if !closed {
                            self.pos = self.pos.saturating_sub(1);
                            return Err(self.err_malformed("Unterminated comment"));
                        }
                    } else {
                        break;
                    }
                }
                x if x == b'#' as u16 => {
                    self.consume();
                    while let Some(ch) = self.peek_unit() {
                        if ch == b'\n' as u16 {
                            break;
                        }
                        self.consume();
                    }
                }
                _ => break,
            }
        }
        Ok(())
    }

    fn literal_end(&self, start: usize) -> usize {
        let mut end = start;
        while end < self.chars.len() {
            let c = self.chars[end];
            if c <= 0x20
                || matches!(
                    c,
                    0x2C | 0x3A | 0x7B | 0x7D | 0x5B | 0x5D | 0x2F | 0x23 | 0x3B | 0x3D
                )
            {
                break;
            }
            end += 1;
        }
        end
    }

    fn peek_value(&mut self, ctx: Ctx) -> GResult<Token> {
        if let Some(token) = &self.peeked {
            return Ok(token.clone());
        }
        if ctx == Ctx::AfterColon {
            self.skip_ws_comments()?;
            if self.pos >= self.chars.len() {
                return Err(self.err_eof());
            }
            let separator = self.chars[self.pos];
            if separator == b':' as u16 || separator == b'=' as u16 {
                self.consume();
            } else {
                self.consume();
                return Err(self.err_malformed("Expected ':'"));
            }
        }
        self.skip_ws_comments()?;
        if self.pos >= self.chars.len() {
            return match ctx {
                Ctx::Doc => {
                    self.peeked = Some(Token::EndDoc);
                    Ok(Token::EndDoc)
                }
                _ => Err(self.err_eof()),
            };
        }
        let c = self.chars[self.pos];
        let token = match c {
            x if x == b'{' as u16 => {
                self.consume();
                Token::BeginObject
            }
            x if x == b'[' as u16 => {
                self.consume();
                Token::BeginArray
            }
            x if x == b'"' as u16 => {
                self.consume();
                Token::Str(b'"' as u16)
            }
            x if x == b'\'' as u16 => {
                self.consume();
                Token::Str(b'\'' as u16)
            }
            x if x == b']' as u16 => {
                self.consume();
                return Err(self.err_malformed("Unexpected value"));
            }
            _ if matches!(c, 0x7D | 0x5D | 0x3A | 0x2C | 0x2F | 0x3B | 0x3D) => {
                return Err(self.err_malformed("Expected value"));
            }
            _ => {
                let end = self.literal_end(self.pos);
                let text: JStr = self.chars[self.pos..end].to_vec();
                if units_eq_ignore_ascii(&text, "true") {
                    self.pos = end;
                    Token::Bool(true)
                } else if units_eq_ignore_ascii(&text, "false") {
                    self.pos = end;
                    Token::Bool(false)
                } else if units_eq_ignore_ascii(&text, "null") {
                    self.pos = end;
                    Token::NullLit
                } else if text
                    .first()
                    .is_some_and(|&f| is_ascii_digit_u16(f) || matches!(f, 0x2D | 0x2B | 0x2E))
                {
                    self.pos = end;
                    Token::Number(text)
                } else {
                    Token::Unquoted(text)
                }
            }
        };
        self.peeked = Some(token.clone());
        Ok(token)
    }

    fn clear_peek(&mut self) {
        self.peeked = None;
    }

    fn do_string(&mut self, quote: u16) -> GResult<JStr> {
        let mut out: JStr = Vec::new();
        loop {
            if self.pos >= self.chars.len() {
                return Err(self.err_malformed("Unterminated string"));
            }
            let c = self.consume().unwrap_or(0);
            if c == quote {
                break;
            }
            if c == b'\\' as u16 {
                if self.pos >= self.chars.len() {
                    return Err(self.err_malformed("Unterminated escape sequence"));
                }
                let escaped = self.consume().unwrap_or(0);
                match escaped {
                    x if x == b'"' as u16 => out.push(b'"' as u16),
                    x if x == b'\'' as u16 => out.push(b'\'' as u16),
                    x if x == b'\\' as u16 => out.push(b'\\' as u16),
                    x if x == b'/' as u16 => out.push(b'/' as u16),
                    x if x == b'b' as u16 => out.push(8),
                    x if x == b'f' as u16 => out.push(12),
                    x if x == b'n' as u16 => out.push(b'\n' as u16),
                    x if x == b'r' as u16 => out.push(b'\r' as u16),
                    x if x == b't' as u16 => out.push(b'\t' as u16),
                    x if x == b'u' as u16 => {
                        if self.pos + 4 > self.chars.len() {
                            while self.pos < self.chars.len() {
                                self.consume();
                            }
                            return Err(self.err_malformed("Unterminated escape sequence"));
                        }
                        let mut hex_units: JStr = Vec::with_capacity(4);
                        for _ in 0..4 {
                            hex_units.push(self.consume().unwrap_or(0));
                        }
                        let mut value: u32 = 0;
                        let mut valid = true;
                        for &h in &hex_units {
                            let digit = match h {
                                0x30..=0x39 => h - b'0' as u16,
                                0x61..=0x66 => h - b'a' as u16 + 10,
                                0x41..=0x46 => h - b'A' as u16 + 10,
                                _ => {
                                    valid = false;
                                    0
                                }
                            };
                            value = value * 16 + u32::from(digit);
                        }
                        if !valid {
                            let mut text = ju("\\u");
                            text.extend_from_slice(&hex_units);
                            return Err(GErr::Bare(text));
                        }
                        out.push(value as u16);
                    }
                    _ => return Err(self.err_malformed("Invalid escape sequence")),
                }
            } else {
                out.push(c);
            }
        }
        Ok(out)
    }

    /// Text of the peeked scalar token, consuming it (quoted strings and unquoted literals included).
    fn token_text(&mut self) -> GResult<JStr> {
        let text = self.token_text_inner()?;
        self.inc_top_index();
        Ok(text)
    }

    fn token_text_inner(&mut self) -> GResult<JStr> {
        let token = self.peeked.clone().unwrap_or(Token::EndDoc);
        self.clear_peek();
        match token {
            Token::Str(q) => self.do_string(q),
            Token::Number(text) => Ok(text),
            Token::Unquoted(text) => {
                self.pos = self.literal_end(self.pos);
                Ok(text)
            }
            Token::Bool(b) => Ok(ju(if b { "true" } else { "false" })),
            Token::NullLit => Ok(ju("null")),
            _ => Ok(Vec::new()),
        }
    }

    fn parse_long_here(&mut self, text: &[u16]) -> GResult<i64> {
        if let Some(value) = parse_long_java(text) {
            return Ok(value);
        }
        match bigdecimal_eval(text) {
            BdEval::NotNumber => {
                if units_is_special(text) {
                    Err(self.err_nfe_long(text))
                } else {
                    Err(self.err_nfe_bare(text))
                }
            }
            BdEval::Value(v) => Ok(v),
            BdEval::NeedsDouble => {
                let s: String = text
                    .iter()
                    .map(|&u| char::from_u32(u32::from(u)).unwrap_or('\u{FFFD}'))
                    .collect();
                let trimmed = s.trim_matches(|c: char| c <= ' ');
                let d: f64 = trimmed.parse().unwrap_or(f64::NAN);
                let l = d as i64;
                if (l as f64) == d {
                    Ok(l)
                } else {
                    Err(self.err_nfe_long(text))
                }
            }
        }
    }

    fn read_string_field(&mut self, ctx: Ctx) -> GResult<Option<JStr>> {
        let token = self.peek_value(ctx)?;
        match token {
            Token::NullLit => {
                self.clear_peek();
                self.inc_top_index();
                Ok(None)
            }
            Token::BeginObject => Err(self.err_ise("Expected a string but was BEGIN_OBJECT")),
            Token::BeginArray => Err(self.err_ise("Expected a string but was BEGIN_ARRAY")),
            Token::EndDoc => Err(self.err_eof()),
            _ => Ok(Some(self.token_text()?)),
        }
    }

    fn read_long_field(&mut self, ctx: Ctx) -> GResult<Option<i64>> {
        let token = self.peek_value(ctx)?;
        match token {
            Token::NullLit => {
                self.clear_peek();
                self.inc_top_index();
                Ok(None)
            }
            Token::Bool(_) => Err(self.err_ise("Expected a long but was BOOLEAN")),
            Token::BeginObject => Err(self.err_ise("Expected a long but was BEGIN_OBJECT")),
            Token::BeginArray => Err(self.err_ise("Expected a long but was BEGIN_ARRAY")),
            Token::EndDoc => Err(self.err_eof()),
            Token::Number(text) => {
                self.clear_peek();
                let value = self.parse_long_here(&text)?;
                self.inc_top_index();
                Ok(Some(value))
            }
            Token::Unquoted(_) => {
                let text = self.token_text()?;
                Ok(Some(self.parse_long_here(&text)?))
            }
            Token::Str(_) => {
                let text = self.token_text()?;
                Ok(Some(self.parse_long_here(&text)?))
            }
        }
    }

    fn read_bool_field(&mut self, ctx: Ctx) -> GResult<Option<bool>> {
        let token = self.peek_value(ctx)?;
        match token {
            Token::NullLit => {
                self.clear_peek();
                self.inc_top_index();
                Ok(None)
            }
            Token::Bool(b) => {
                self.clear_peek();
                self.inc_top_index();
                Ok(Some(b))
            }
            Token::Number(_) => Err(self.err_ise("Expected a boolean but was NUMBER")),
            Token::BeginObject => Err(self.err_ise("Expected a boolean but was BEGIN_OBJECT")),
            Token::BeginArray => Err(self.err_ise("Expected a boolean but was BEGIN_ARRAY")),
            Token::EndDoc => Err(self.err_eof()),
            _ => {
                let text = self.token_text()?;
                Ok(Some(units_eq_ignore_ascii(&text, "true")))
            }
        }
    }

    fn push_frame(&mut self, kind: FrameKind) {
        self.frames.push(Frame {
            kind,
            after_value: false,
            after_element: false,
        });
        let slot = self.frames.len() - 1;
        while self.path_indices.len() <= slot {
            self.path_indices.push(0);
        }
        while self.path_names.len() <= slot {
            self.path_names.push(None);
        }
    }

    fn is_name_start(c: u16) -> bool {
        c == b'"' as u16
            || c == b'\'' as u16
            || !(c <= 0x20
                || matches!(
                    c,
                    0x2C | 0x3A | 0x7B | 0x7D | 0x5B | 0x5D | 0x2F | 0x23 | 0x3B | 0x3D
                ))
    }

    fn read_name(&mut self) -> GResult<JStr> {
        let token = self.peek_value(Ctx::Name)?;
        match token {
            Token::BeginObject | Token::BeginArray | Token::EndDoc => {
                Err(self.err_malformed("Expected name"))
            }
            _ => {
                let text = self.token_text_inner()?;
                if !self.in_skip && !self.frames.is_empty() {
                    let top = self.frames.len() - 1;
                    if top < self.path_names.len() {
                        self.path_names[top] = Some(text.clone());
                    }
                }
                Ok(text)
            }
        }
    }

    /// Next object/map field name, or `None` at the closing brace.
    fn object_next(&mut self) -> GResult<Option<JStr>> {
        // Snapshot the top frame's state to avoid holding the borrow across reads.
        let (after_value, is_map) = match self.frames.last() {
            Some(frame) => (frame.after_value, frame.kind == FrameKind::Map),
            None => (false, false),
        };
        let _ = is_map;
        if after_value {
            self.skip_ws_comments()?;
            if self.pos >= self.chars.len() {
                return Err(self.err_eof());
            }
            let c = self.chars[self.pos];
            if c == b',' as u16 || c == b';' as u16 {
                self.consume();
                self.skip_ws_comments()?;
                if self.pos >= self.chars.len() {
                    return Err(self.err_eof());
                }
                let c2 = self.chars[self.pos];
                if c2 == b'}' as u16 {
                    self.consume();
                    return Err(self.err_malformed("Expected name"));
                }
                if !Self::is_name_start(c2) {
                    return Err(self.err_malformed("Expected name"));
                }
                let name = self.read_name()?;
                if let Some(frame) = self.frames.last_mut() {
                    frame.after_value = false;
                }
                return Ok(Some(name));
            }
            if c == b'}' as u16 {
                self.consume();
                let popped = self.frames.len() - 1;
                self.frames.pop();
                self.container_popped(popped, true);
                return Ok(None);
            }
            self.consume();
            return Err(self.err_malformed("Unterminated object"));
        }
        self.skip_ws_comments()?;
        if self.pos >= self.chars.len() {
            return Err(self.err_eof());
        }
        let c = self.chars[self.pos];
        if c == b'}' as u16 {
            self.consume();
            let popped = self.frames.len() - 1;
            self.frames.pop();
            self.container_popped(popped, true);
            return Ok(None);
        }
        if !Self::is_name_start(c) {
            return Err(self.err_malformed("Expected name"));
        }
        let name = self.read_name()?;
        if let Some(frame) = self.frames.last_mut() {
            frame.after_value = false;
        }
        Ok(Some(name))
    }

    fn mark_after_value(&mut self) {
        if let Some(frame) = self.frames.last_mut() {
            frame.after_value = true;
        }
    }

    fn object_fields(
        &mut self,
        mut on_field: impl FnMut(&mut Reader, &[u16]) -> GResult<()>,
    ) -> GResult<()> {
        loop {
            match self.object_next()? {
                None => break,
                Some(name) => {
                    on_field(self, &name)?;
                    self.mark_after_value();
                }
            }
        }
        Ok(())
    }

    fn array_begin(&mut self) {
        self.push_frame(FrameKind::Arr);
        if !self.in_skip {
            let slot = self.frames.len() - 1;
            if slot < self.path_indices.len() {
                self.path_indices[slot] = 0;
            }
        }
    }

    fn array_next(&mut self) -> GResult<ArrayStep> {
        loop {
            self.skip_ws_comments()?;
            if self.pos >= self.chars.len() {
                return Err(self.err_eof());
            }
            let after_element = self.frames.last().is_some_and(|f| f.after_element);
            let c = self.chars[self.pos];
            if after_element {
                if c == b',' as u16 || c == b';' as u16 {
                    self.consume();
                    if let Some(frame) = self.frames.last_mut() {
                        frame.after_element = false;
                    }
                    continue;
                }
                if c == b']' as u16 {
                    self.consume();
                    let popped = self.frames.len() - 1;
                    self.frames.pop();
                    self.container_popped(popped, false);
                    return Ok(ArrayStep::End);
                }
                self.consume();
                return Err(self.err_malformed("Unterminated array"));
            }
            if c == b']' as u16 {
                self.consume();
                let popped = self.frames.len() - 1;
                self.frames.pop();
                self.container_popped(popped, false);
                return Ok(ArrayStep::End);
            }
            if c == b',' as u16 || c == b';' as u16 {
                self.consume();
                return Ok(ArrayStep::NullElem);
            }
            return Ok(ArrayStep::Elem);
        }
    }

    fn array_elem_done(&mut self) {
        if let Some(frame) = self.frames.last_mut() {
            frame.after_element = true;
        }
    }

    fn read_list<T>(
        &mut self,
        mut read_elem: impl FnMut(&mut Reader) -> GResult<Option<T>>,
    ) -> GResult<Vec<Option<T>>> {
        self.array_begin();
        let mut out = Vec::new();
        loop {
            match self.array_next()? {
                ArrayStep::End => break,
                ArrayStep::NullElem => {
                    out.push(None);
                    self.inc_top_index();
                }
                ArrayStep::Elem => {
                    let value = read_elem(self)?;
                    out.push(value);
                    self.array_elem_done();
                }
            }
        }
        Ok(out)
    }

    fn read_map<V>(
        &mut self,
        mut read_value: impl FnMut(&mut Reader) -> GResult<Option<V>>,
    ) -> GResult<Vec<(JStr, Option<V>)>> {
        self.push_frame(FrameKind::Map);
        let mut out: Vec<(JStr, Option<V>)> = Vec::new();
        loop {
            let key = match self.object_next()? {
                None => break,
                Some(k) => k,
            };
            let value = read_value(self)?;
            if let Some(existing) = out.iter().find(|(k, _)| *k == key)
                && existing.1.is_some()
            {
                let mut text = ju("duplicate key: ");
                text.extend_from_slice(&key);
                return Err(GErr::Bare(text));
            }
            match out.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = value,
                None => out.push((key, value)),
            }
            self.mark_after_value();
        }
        Ok(out)
    }

    fn skip_value(&mut self, ctx: Ctx) -> GResult<()> {
        #[derive(Clone, Copy, PartialEq)]
        enum Sk {
            Arr,
            Obj,
        }
        let mut stack: Vec<Sk> = Vec::new();
        let mut expect_ctx = ctx;
        let prev_in_skip = self.in_skip;
        self.in_skip = true;
        'value: loop {
            let token = self.peek_value(expect_ctx)?;
            match token {
                Token::Str(_) | Token::Unquoted(_) => {
                    self.token_text_inner()?;
                }
                Token::Number(_) | Token::Bool(_) | Token::NullLit => {
                    self.clear_peek();
                }
                Token::BeginArray => {
                    self.clear_peek();
                    self.array_begin();
                    stack.push(Sk::Arr);
                }
                Token::BeginObject => {
                    self.clear_peek();
                    self.push_frame(FrameKind::Obj);
                    stack.push(Sk::Obj);
                }
                _ => {
                    self.in_skip = prev_in_skip;
                    self.skip_tail();
                    return Ok(());
                }
            }
            if stack.last() == Some(&Sk::Arr)
                && matches!(
                    token,
                    Token::Str(_)
                        | Token::Number(_)
                        | Token::Bool(_)
                        | Token::NullLit
                        | Token::Unquoted(_)
                )
            {
                self.array_elem_done();
            }
            'unwind: loop {
                match stack.last() {
                    None => {
                        self.in_skip = prev_in_skip;
                        self.skip_tail();
                        return Ok(());
                    }
                    Some(Sk::Arr) => match self.array_next()? {
                        ArrayStep::End => {
                            stack.pop();
                            if stack.last() == Some(&Sk::Arr) {
                                self.array_elem_done();
                            }
                            continue 'unwind;
                        }
                        ArrayStep::NullElem => continue 'unwind,
                        ArrayStep::Elem => {
                            expect_ctx = Ctx::ArrayElem;
                            continue 'value;
                        }
                    },
                    Some(Sk::Obj) => match self.object_next()? {
                        None => {
                            stack.pop();
                            if stack.last() == Some(&Sk::Arr) {
                                self.array_elem_done();
                            }
                            continue 'unwind;
                        }
                        Some(_) => {
                            expect_ctx = Ctx::AfterColon;
                            continue 'value;
                        }
                    },
                }
            }
        }
    }

    fn trailing_check(&mut self) -> GResult<()> {
        while let Some(c) = self.peek_unit() {
            if matches!(c, 0x20 | 0x09 | 0x0D | 0x0A) {
                self.consume();
            } else {
                break;
            }
        }
        if self.pos < self.chars.len() {
            self.consume();
            return Err(
                self.err_malformed("Use JsonReader.setLenient(true) to accept malformed JSON")
            );
        }
        Ok(())
    }
}

enum ArrayStep {
    Elem,
    NullElem,
    End,
}

fn parse_long_java(text: &[u16]) -> Option<i64> {
    if text.is_empty() {
        return None;
    }
    let (sign, digits): (i128, &[u16]) = match text[0] {
        x if x == b'-' as u16 => (-1, &text[1..]),
        x if x == b'+' as u16 => (1, &text[1..]),
        _ => (1, text),
    };
    if digits.is_empty() {
        return None;
    }
    let mut acc: i128 = 0;
    for &d in digits {
        let digit = unicode_digit_value(d)?;
        acc = acc * 10 + i128::from(digit);
        if acc > 9_400_000_000_000_000_000i128 {
            return None;
        }
    }
    let value = sign * acc;
    if value < i64::MIN as i128 || value > i64::MAX as i128 {
        None
    } else {
        Some(value as i64)
    }
}

fn unicode_digit_value(u: u16) -> Option<u16> {
    if (0x30..=0x39).contains(&u) {
        return Some(u - 0x30);
    }
    const RANGES: &[(u16, u16)] = &[
        (0x0660, 0x0669),
        (0x06F0, 0x06F9),
        (0x07C0, 0x07C9),
        (0x0966, 0x096F),
        (0x09E6, 0x09EF),
        (0x0A66, 0x0A6F),
        (0x0AE6, 0x0AEF),
        (0x0B66, 0x0B6F),
        (0x0BE6, 0x0BEF),
        (0x0C66, 0x0C6F),
        (0x0CE6, 0x0CEF),
        (0x0D66, 0x0D6F),
        (0x0DE6, 0x0DEF),
        (0x0E50, 0x0E59),
        (0x0ED0, 0x0ED9),
        (0x0F20, 0x0F29),
        (0x1040, 0x1049),
        (0x1090, 0x1099),
        (0x17E0, 0x17E9),
        (0x1810, 0x1819),
        (0x1946, 0x194F),
        (0x19D0, 0x19D9),
        (0x1A80, 0x1A89),
        (0x1A90, 0x1A99),
        (0x1B50, 0x1B59),
        (0x1BB0, 0x1BB9),
        (0x1C40, 0x1C49),
        (0x1C50, 0x1C59),
        (0xA620, 0xA629),
        (0xA8D0, 0xA8D9),
        (0xA900, 0xA909),
        (0xA9D0, 0xA9D9),
        (0xA9F0, 0xA9F9),
        (0xAA50, 0xAA59),
        (0xABF0, 0xABF9),
        (0xFF10, 0xFF19),
    ];
    for &(lo, hi) in RANGES {
        if u >= lo && u <= hi {
            return Some(u - lo);
        }
    }
    None
}

enum BdEval {
    NotNumber,
    Value(i64),
    NeedsDouble,
}

fn units_is_special(text: &[u16]) -> bool {
    text == ju("NaN").as_slice()
        || text == ju("Infinity").as_slice()
        || text == ju("-Infinity").as_slice()
        || text == ju("+Infinity").as_slice()
}

fn bigdecimal_eval(text: &[u16]) -> BdEval {
    let trimmed = java_trim(text);
    if trimmed.is_empty() {
        return BdEval::NotNumber;
    }
    let mut i = 0;
    let mut negative = false;
    if trimmed[0] == b'-' as u16 || trimmed[0] == b'+' as u16 {
        negative = trimmed[0] == b'-' as u16;
        i = 1;
    }
    let int_start = i;
    while i < trimmed.len() && (b'0' as u16..=b'9' as u16).contains(&trimmed[i]) {
        i += 1;
    }
    let int_digits = &trimmed[int_start..i];
    let mut frac_digits: &[u16] = &[];
    if i < trimmed.len() && trimmed[i] == b'.' as u16 {
        i += 1;
        let frac_start = i;
        while i < trimmed.len() && (b'0' as u16..=b'9' as u16).contains(&trimmed[i]) {
            i += 1;
        }
        frac_digits = &trimmed[frac_start..i];
    }
    if int_digits.is_empty() && frac_digits.is_empty() {
        return BdEval::NotNumber;
    }
    let mut exponent: i64 = 0;
    if i < trimmed.len() && (trimmed[i] == b'e' as u16 || trimmed[i] == b'E' as u16) {
        i += 1;
        let mut exp_negative = false;
        if i < trimmed.len() && (trimmed[i] == b'-' as u16 || trimmed[i] == b'+' as u16) {
            exp_negative = trimmed[i] == b'-' as u16;
            i += 1;
        }
        let exp_start = i;
        let mut acc: i64 = 0;
        while i < trimmed.len() && (b'0' as u16..=b'9' as u16).contains(&trimmed[i]) {
            acc = acc
                .saturating_mul(10)
                .saturating_add((trimmed[i] - b'0' as u16) as i64);
            if acc > 1_000_000 {
                acc = 1_000_000;
            }
            i += 1;
        }
        if i == exp_start {
            return BdEval::NotNumber;
        }
        exponent = if exp_negative { -acc } else { acc };
    }
    if i != trimmed.len() {
        return BdEval::NotNumber;
    }
    let mut digits: Vec<u16> = Vec::with_capacity(int_digits.len() + frac_digits.len());
    digits.extend_from_slice(int_digits);
    digits.extend_from_slice(frac_digits);
    let mut exp10: i64 = exponent - frac_digits.len() as i64;
    // Strip leading zeros; an all-zero value is exactly 0.
    let first_significant = digits.iter().position(|&d| d != b'0' as u16);
    let Some(start) = first_significant else {
        return BdEval::Value(0);
    };
    digits.drain(..start);
    while digits.last() == Some(&(b'0' as u16)) {
        digits.pop();
        exp10 += 1;
    }
    if exp10 < 0 {
        return BdEval::NeedsDouble;
    }
    let total_len = digits.len() as i64 + exp10;
    let limit: &[u8] = if negative {
        b"9223372036854775808"
    } else {
        b"9223372036854775807"
    };
    if total_len > 19 {
        return BdEval::NeedsDouble;
    }
    if total_len == 19 {
        // Compare digit string (padded with trailing zeros) to the limit lexicographically.
        let mut text19: Vec<u8> = digits
            .iter()
            .map(|&d| (d - b'0' as u16) as u8 + b'0')
            .collect();
        while (text19.len() as i64) < total_len {
            text19.push(b'0');
        }
        if text19.as_slice() > limit {
            return BdEval::NeedsDouble;
        }
    }
    let mut acc: i128 = 0;
    for &d in &digits {
        acc = acc * 10 + (d - b'0' as u16) as i128;
    }
    for _ in 0..exp10 {
        acc *= 10;
    }
    BdEval::Value(if negative { -(acc as i64) } else { acc as i64 })
}

fn name_is(name: &[u16], expected: &str) -> bool {
    name.len() == expected.len()
        && name
            .iter()
            .zip(expected.bytes())
            .all(|(&u, b)| u == u16::from(b))
}

fn top_object<T>(text: &[u16], read: impl FnOnce(&mut Reader) -> GResult<T>) -> GResult<Option<T>> {
    let mut reader = Reader::new(text.to_vec());
    let token = reader.peek_value(Ctx::Doc)?;
    match token {
        Token::EndDoc => Ok(None),
        Token::NullLit => {
            reader.clear_peek();
            Ok(None)
        }
        Token::BeginObject => {
            reader.clear_peek();
            let value = read(&mut reader)?;
            reader.trailing_check()?;
            Ok(Some(value))
        }
        other => Err(reader.err_ise(&format!("Expected BEGIN_OBJECT but was {}", other.name()))),
    }
}
// ---------------------------------------------------------------- hub data classes and binder

fn official_url() -> JStr {
    ju("https://raw.githubusercontent.com/Tonic-Box/VitaLitePlugins/HEAD/plugins.json")
}

const OFFICIAL_PUBLIC_KEY: &str = "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEO+tpWhwrHfctiC3QAiqCIVgL4ANbHG8mP5kdxDRWO2CtkisrOKUy8O0Slud1rgE6idbs0PfK0WLb7MQOKG4ffQ==";

#[derive(Clone, Debug, Default)]
pub struct Manifest {
    pub name: Option<JStr>,
    pub sequence: i64,
    pub plugins: Option<Vec<Option<Plugin>>>,
}

#[derive(Clone, Debug)]
pub struct Plugin {
    pub id: Option<JStr>,
    pub name: Option<JStr>,
    pub author: Option<JStr>,
    pub description: Option<JStr>,
    pub tags: Option<Vec<Option<JStr>>>,
    pub version: Option<JStr>,
    pub min_vita: Option<JStr>,
    pub requires: Option<Vec<Option<JStr>>>,
    pub url: Option<JStr>,
    pub sha256: Option<JStr>,
    pub size: i64,
    pub source: Option<JStr>,
    pub readme: Option<JStr>,
    pub icon: Option<JStr>,
    pub icon_sha256: Option<JStr>,
}

impl Plugin {
    fn new() -> Self {
        Plugin {
            id: None,
            name: None,
            author: None,
            description: None,
            tags: Some(Vec::new()),
            version: None,
            min_vita: None,
            requires: Some(Vec::new()),
            url: None,
            sha256: None,
            size: 0,
            source: None,
            readme: None,
            icon: None,
            icon_sha256: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Repo {
    pub url: Option<JStr>,
    pub official: bool,
    pub enabled: bool,
}

impl Repo {
    /// Gson instantiates `HubRepo` without a constructor: no field initializers run.
    fn unsafe_new() -> Self {
        Repo {
            url: None,
            official: false,
            enabled: false,
        }
    }
    fn new(url: JStr, official: bool) -> Self {
        Repo {
            url: Some(url),
            official,
            enabled: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Installed {
    pub id: Option<JStr>,
    pub repo: Option<JStr>,
    pub version: Option<JStr>,
    pub sha256: Option<JStr>,
    pub file: Option<JStr>,
    pub requires: Option<Vec<Option<JStr>>>,
}

impl Installed {
    fn new() -> Self {
        Installed {
            id: None,
            repo: None,
            version: None,
            sha256: None,
            file: None,
            requires: Some(Vec::new()),
        }
    }
}

#[derive(Default)]
struct RawState {
    repos: Option<Vec<Option<Repo>>>,
    installed: Option<Vec<(JStr, Option<Installed>)>>,
    sequences: Option<Vec<(JStr, Option<i64>)>>,
    pending: Option<Vec<Option<JStr>>>,
    warned: bool,
}

impl Reader {
    fn read_string_list(&mut self) -> GResult<Option<Vec<Option<JStr>>>> {
        let token = self.peek_value(Ctx::AfterColon)?;
        match token {
            Token::NullLit => {
                self.clear_peek();
                Ok(None)
            }
            Token::BeginArray => {
                self.clear_peek();
                Ok(Some(
                    self.read_list(|r| r.read_string_field(Ctx::ArrayElem))?,
                ))
            }
            Token::BeginObject => Err(self.err_ise("Expected BEGIN_ARRAY but was BEGIN_OBJECT")),
            _ => Err(self.err_ise(&format!("Expected BEGIN_ARRAY but was {}", token.name()))),
        }
    }

    fn read_plugin_list(&mut self) -> GResult<Option<Vec<Option<Plugin>>>> {
        let token = self.peek_value(Ctx::AfterColon)?;
        match token {
            Token::NullLit => {
                self.clear_peek();
                Ok(None)
            }
            Token::BeginArray => {
                self.clear_peek();
                Ok(Some(self.read_list(|r| r.read_plugin_elem())?))
            }
            _ => Err(self.err_ise(&format!("Expected BEGIN_ARRAY but was {}", token.name()))),
        }
    }

    fn read_plugin_elem(&mut self) -> GResult<Option<Plugin>> {
        let token = self.peek_value(Ctx::ArrayElem)?;
        match token {
            Token::NullLit => {
                self.clear_peek();
                Ok(None)
            }
            Token::BeginObject => {
                self.clear_peek();
                self.push_frame(FrameKind::Obj);
                let mut plugin = Plugin::new();
                self.object_fields(|r, name| {
                    if name_is(name, "id") {
                        plugin.id = r.read_string_field(Ctx::AfterColon)?;
                    } else if name_is(name, "name") {
                        plugin.name = r.read_string_field(Ctx::AfterColon)?;
                    } else if name_is(name, "author") {
                        plugin.author = r.read_string_field(Ctx::AfterColon)?;
                    } else if name_is(name, "description") {
                        plugin.description = r.read_string_field(Ctx::AfterColon)?;
                    } else if name_is(name, "tags") {
                        plugin.tags = r.read_string_list()?;
                    } else if name_is(name, "version") {
                        plugin.version = r.read_string_field(Ctx::AfterColon)?;
                    } else if name_is(name, "minVita") {
                        plugin.min_vita = r.read_string_field(Ctx::AfterColon)?;
                    } else if name_is(name, "requires") {
                        plugin.requires = r.read_string_list()?;
                    } else if name_is(name, "url") {
                        plugin.url = r.read_string_field(Ctx::AfterColon)?;
                    } else if name_is(name, "sha256") {
                        plugin.sha256 = r.read_string_field(Ctx::AfterColon)?;
                    } else if name_is(name, "size") {
                        if let Some(v) = r.read_long_field(Ctx::AfterColon)? {
                            plugin.size = v;
                        }
                    } else if name_is(name, "source") {
                        plugin.source = r.read_string_field(Ctx::AfterColon)?;
                    } else if name_is(name, "readme") {
                        plugin.readme = r.read_string_field(Ctx::AfterColon)?;
                    } else if name_is(name, "icon") {
                        plugin.icon = r.read_string_field(Ctx::AfterColon)?;
                    } else if name_is(name, "iconSha256") {
                        plugin.icon_sha256 = r.read_string_field(Ctx::AfterColon)?;
                    } else {
                        r.skip_value(Ctx::AfterColon)?;
                    }
                    Ok(())
                })?;
                Ok(Some(plugin))
            }
            _ => Err(self.err_ise(&format!("Expected BEGIN_OBJECT but was {}", token.name()))),
        }
    }

    fn read_repo_list(&mut self) -> GResult<Option<Vec<Option<Repo>>>> {
        let token = self.peek_value(Ctx::AfterColon)?;
        match token {
            Token::NullLit => {
                self.clear_peek();
                Ok(None)
            }
            Token::BeginArray => {
                self.clear_peek();
                Ok(Some(self.read_list(|r| r.read_repo_elem())?))
            }
            _ => Err(self.err_ise(&format!("Expected BEGIN_ARRAY but was {}", token.name()))),
        }
    }

    fn read_repo_elem(&mut self) -> GResult<Option<Repo>> {
        let token = self.peek_value(Ctx::ArrayElem)?;
        match token {
            Token::NullLit => {
                self.clear_peek();
                Ok(None)
            }
            Token::BeginObject => {
                self.clear_peek();
                self.push_frame(FrameKind::Obj);
                let mut repo = Repo::unsafe_new();
                self.object_fields(|r, name| {
                    if name_is(name, "url") {
                        repo.url = r.read_string_field(Ctx::AfterColon)?;
                    } else if name_is(name, "official") {
                        if let Some(v) = r.read_bool_field(Ctx::AfterColon)? {
                            repo.official = v;
                        }
                    } else if name_is(name, "enabled") {
                        if let Some(v) = r.read_bool_field(Ctx::AfterColon)? {
                            repo.enabled = v;
                        }
                    } else {
                        r.skip_value(Ctx::AfterColon)?;
                    }
                    Ok(())
                })?;
                Ok(Some(repo))
            }
            _ => Err(self.err_ise(&format!("Expected BEGIN_OBJECT but was {}", token.name()))),
        }
    }

    fn read_installed_value(&mut self) -> GResult<Option<Installed>> {
        let token = self.peek_value(Ctx::AfterColon)?;
        match token {
            Token::NullLit => {
                self.clear_peek();
                Ok(None)
            }
            Token::BeginObject => {
                self.clear_peek();
                self.push_frame(FrameKind::Obj);
                let mut installed = Installed::new();
                self.object_fields(|r, name| {
                    if name_is(name, "id") {
                        installed.id = r.read_string_field(Ctx::AfterColon)?;
                    } else if name_is(name, "repo") {
                        installed.repo = r.read_string_field(Ctx::AfterColon)?;
                    } else if name_is(name, "version") {
                        installed.version = r.read_string_field(Ctx::AfterColon)?;
                    } else if name_is(name, "sha256") {
                        installed.sha256 = r.read_string_field(Ctx::AfterColon)?;
                    } else if name_is(name, "file") {
                        installed.file = r.read_string_field(Ctx::AfterColon)?;
                    } else if name_is(name, "requires") {
                        installed.requires = r.read_string_list()?;
                    } else {
                        r.skip_value(Ctx::AfterColon)?;
                    }
                    Ok(())
                })?;
                Ok(Some(installed))
            }
            _ => Err(self.err_ise(&format!("Expected BEGIN_OBJECT but was {}", token.name()))),
        }
    }
}

fn gson_manifest(text: &[u16]) -> GResult<Option<Manifest>> {
    top_object(text, |r| {
        r.push_frame(FrameKind::Obj);
        let mut manifest = Manifest {
            name: None,
            sequence: 0,
            plugins: Some(Vec::new()),
        };
        r.object_fields(|rd, name| {
            if name_is(name, "name") {
                manifest.name = rd.read_string_field(Ctx::AfterColon)?;
            } else if name_is(name, "sequence") {
                if let Some(v) = rd.read_long_field(Ctx::AfterColon)? {
                    manifest.sequence = v;
                }
            } else if name_is(name, "plugins") {
                manifest.plugins = rd.read_plugin_list()?;
            } else {
                rd.skip_value(Ctx::AfterColon)?;
            }
            Ok(())
        })?;
        Ok(manifest)
    })
}

fn gson_state(text: &[u16]) -> GResult<Option<RawState>> {
    top_object(text, |r| {
        r.push_frame(FrameKind::Obj);
        let mut state = RawState {
            repos: Some(Vec::new()),
            installed: Some(Vec::new()),
            sequences: Some(Vec::new()),
            pending: Some(Vec::new()),
            warned: false,
        };
        r.object_fields(|rd, name| {
            if name_is(name, "repos") {
                state.repos = rd.read_repo_list()?;
            } else if name_is(name, "installed") {
                let token = rd.peek_value(Ctx::AfterColon)?;
                state.installed = match token {
                    Token::NullLit => {
                        rd.clear_peek();
                        None
                    }
                    Token::BeginObject => {
                        rd.clear_peek();
                        Some(rd.read_map(|r2| r2.read_installed_value())?)
                    }
                    _ => {
                        return Err(
                            rd.err_ise(&format!("Expected BEGIN_OBJECT but was {}", token.name()))
                        );
                    }
                };
            } else if name_is(name, "sequences") {
                let token = rd.peek_value(Ctx::AfterColon)?;
                state.sequences = match token {
                    Token::NullLit => {
                        rd.clear_peek();
                        None
                    }
                    Token::BeginObject => {
                        rd.clear_peek();
                        Some(rd.read_map(|r2| r2.read_long_field(Ctx::AfterColon))?)
                    }
                    _ => {
                        return Err(
                            rd.err_ise(&format!("Expected BEGIN_OBJECT but was {}", token.name()))
                        );
                    }
                };
            } else if name_is(name, "pendingDeletes") {
                state.pending = rd.read_string_list()?;
            } else if name_is(name, "thirdPartyWarned") {
                if let Some(v) = rd.read_bool_field(Ctx::AfterColon)? {
                    state.warned = v;
                }
            } else {
                rd.skip_value(Ctx::AfterColon)?;
            }
            Ok(())
        })?;
        Ok(state)
    })
}

// ---------------------------------------------------------------- HubState

pub struct HubState {
    pub repos: Vec<Repo>,
    #[allow(dead_code)]
    pub installed: Vec<(JStr, Option<Installed>)>,
    pub sequences: Vec<(JStr, Option<i64>)>,
    #[allow(dead_code)]
    pub pending: Vec<Option<JStr>>,
    pub warned: bool,
    pub dir: PathBuf,
}

impl HubState {
    /// Reads and normalizes `state.json` in `dir` (the production `get()` path with a chosen directory).
    pub fn read_hub_state(dir: &Path, log: &mut Vec<JStr>) -> HubState {
        let file = dir.join("state.json");
        let mut raw: Option<RawState> = None;
        if file.is_file() {
            match std::fs::read(&file) {
                Ok(bytes) => match decode_utf8_strict(&bytes) {
                    Ok(text) => {
                        let units = ju(&text);
                        match gson_state(&units) {
                            Ok(Some(parsed)) => raw = Some(parsed),
                            Ok(None) => {}
                            Err(e) => {
                                let mut line =
                                    ju(&format!("Vita Hub: could not read {}: ", file.display()));
                                line.extend_from_slice(&e.surface());
                                log.push(line);
                            }
                        }
                    }
                    Err(malformed_len) => {
                        log.push(ju(&format!(
                            "Vita Hub: could not read {}: Input length = {}",
                            file.display(),
                            malformed_len
                        )));
                    }
                },
                Err(e) => {
                    let message = fs_error(&file, &e).message.unwrap_or_default();
                    log.push(ju(&format!(
                        "Vita Hub: could not read {}: {}",
                        file.display(),
                        message
                    )));
                }
            }
        }
        let raw = raw.unwrap_or(RawState {
            repos: Some(Vec::new()),
            installed: Some(Vec::new()),
            sequences: Some(Vec::new()),
            pending: Some(Vec::new()),
            warned: false,
        });
        let mut state = HubState {
            repos: Vec::new(),
            installed: raw.installed.unwrap_or_default(),
            sequences: raw.sequences.unwrap_or_default(),
            pending: raw.pending.unwrap_or_default(),
            warned: raw.warned,
            dir: dir.to_path_buf(),
        };
        state.normalize(raw.repos.unwrap_or_default());
        state
    }

    fn normalize(&mut self, repos_in: Vec<Option<Repo>>) {
        let official = official_url();
        let mut kept: Vec<Repo> = Vec::new();
        for repo in repos_in.into_iter().flatten() {
            let drop = match &repo.url {
                None => true,
                Some(url) => repo.official && *url != official,
            };
            if !drop {
                kept.push(repo);
            }
        }
        let last_official = kept.iter().rposition(|r| r.url.as_ref() == Some(&official));
        match last_official {
            None => kept.insert(0, Repo::new(official, true)),
            Some(last_idx) => {
                // Java forces the flag on the found instance itself, then removes the first
                // equal-by-url entry and re-inserts that same instance at 0 (duplicating it
                // when an earlier twin was removed).
                kept[last_idx].official = true;
                let found = kept[last_idx].clone();
                if let Some(first_idx) = kept.iter().position(|r| r.url.as_ref() == Some(&official))
                {
                    kept.remove(first_idx);
                }
                kept.insert(0, found);
            }
        }
        self.repos = kept;
    }

    /// Writes `state.json` atomically (the production `save()` into this state's directory).
    pub fn save_hub_state(&self, log: &mut Vec<JStr>) {
        self.save_to(&self.dir.clone(), log);
    }

    fn save_to(&self, dir: &Path, log: &mut Vec<JStr>) {
        let file = dir.join("state.json");
        let attempt = |log: &mut Vec<JStr>| {
            if let Err(e) = std::fs::create_dir_all(dir) {
                log.push(save_line(&file, &fs_error(dir, &e)));
                return;
            }
            let temporary = dir.join("state.json.tmp");
            match encode_units_utf8_strict(&self.pretty()) {
                Err(len) => {
                    let error = JavaError::new(
                        "java.nio.charset.UnmappableCharacterException",
                        Some(format!("Input length = {len}")),
                    );
                    log.push(save_line(&file, &error));
                    return;
                }
                Ok(bytes) => {
                    if let Err(e) = std::fs::write(&temporary, bytes) {
                        log.push(save_line(&file, &fs_error(&temporary, &e)));
                        return;
                    }
                }
            }
            if let Err(e) = std::fs::rename(&temporary, &file) {
                if file.is_dir() {
                    let error = JavaError::new(
                        "java.nio.file.DirectoryNotEmptyException",
                        Some(format!("{} -> {}", temporary.display(), file.display())),
                    );
                    log.push(save_line(&file, &error));
                } else {
                    log.push(save_line(&file, &fs_error(&file, &e)));
                }
            }
        };
        attempt(log);
    }

    fn sequence_of(&self, url: &[u16]) -> Option<Option<i64>> {
        self.sequences
            .iter()
            .find(|(k, _)| k.as_slice() == url)
            .map(|(_, v)| *v)
    }

    fn put_sequence(&mut self, url: JStr, value: i64) {
        match self.sequences.iter_mut().find(|(k, _)| *k == url) {
            Some(slot) => slot.1 = Some(value),
            None => self.sequences.push((url, Some(value))),
        }
    }

    fn pretty(&self) -> JStr {
        let mut w = PrettyWriter::new();
        w.begin_obj();
        w.field("repos");
        w.begin_arr();
        for repo in &self.repos {
            w.begin_obj();
            if let Some(url) = &repo.url {
                w.field("url");
                w.string(url);
            }
            w.field("official");
            w.boolean(repo.official);
            w.field("enabled");
            w.boolean(repo.enabled);
            w.end_obj();
        }
        w.end_arr();
        w.field("installed");
        w.begin_obj();
        for (key, value) in &self.installed {
            let Some(inst) = value else {
                continue;
            };
            w.field_units(key);
            w.begin_obj();
            if let Some(v) = &inst.id {
                w.field("id");
                w.string(v);
            }
            if let Some(v) = &inst.repo {
                w.field("repo");
                w.string(v);
            }
            if let Some(v) = &inst.version {
                w.field("version");
                w.string(v);
            }
            if let Some(v) = &inst.sha256 {
                w.field("sha256");
                w.string(v);
            }
            if let Some(v) = &inst.file {
                w.field("file");
                w.string(v);
            }
            if let Some(list) = &inst.requires {
                w.field("requires");
                w.string_list(list);
            }
            w.end_obj();
        }
        w.end_obj();
        w.field("sequences");
        w.begin_obj();
        for (key, value) in &self.sequences {
            let Some(v) = value else {
                continue;
            };
            w.field_units(key);
            w.long(*v);
        }
        w.end_obj();
        w.field("pendingDeletes");
        w.string_list(&self.pending);
        w.field("thirdPartyWarned");
        w.boolean(self.warned);
        w.end_obj();
        w.out
    }
}

fn save_line(file: &Path, error: &JavaError) -> JStr {
    let mut line = ju(&format!("Vita Hub: could not save {}: ", file.display()));
    if let Some(message) = &error.message {
        line.extend_from_slice(&ju(message));
    }
    line
}

/// Gson pretty printer (2-space, HTML escaping disabled): writes `HubState` field order.
struct PrettyWriter {
    out: JStr,
    depth: usize,
    stack: Vec<bool>,
    pending_field: bool,
}

impl PrettyWriter {
    fn new() -> Self {
        PrettyWriter {
            out: Vec::new(),
            depth: 0,
            stack: Vec::new(),
            pending_field: false,
        }
    }

    fn raw(&mut self, s: &str) {
        self.out.extend_from_slice(&ju(s));
    }

    fn indent(&mut self, depth: usize) {
        for _ in 0..depth {
            self.raw("  ");
        }
    }

    fn before_value(&mut self) {
        if self.pending_field {
            self.pending_field = false;
            return;
        }
        if let Some(first) = self.stack.last_mut() {
            if *first {
                *first = false;
                self.raw("\n");
            } else {
                self.raw(",\n");
            }
            let depth = self.depth;
            self.indent(depth);
        }
    }

    fn begin_obj(&mut self) {
        self.before_value();
        self.raw("{");
        self.stack.push(true);
        self.depth += 1;
    }

    fn begin_arr(&mut self) {
        self.before_value();
        self.raw("[");
        self.stack.push(true);
        self.depth += 1;
    }

    fn end(&mut self, closer: &str) {
        self.depth -= 1;
        let was_empty = self.stack.pop().unwrap_or(true);
        if was_empty {
            self.raw(closer);
        } else {
            self.raw("\n");
            let depth = self.depth;
            self.indent(depth);
            self.raw(closer);
        }
    }

    fn end_obj(&mut self) {
        self.end("}");
    }

    fn end_arr(&mut self) {
        self.end("]");
    }

    fn field(&mut self, name: &str) {
        self.field_units(&ju(name));
    }

    fn field_units(&mut self, name: &[u16]) {
        self.before_value();
        self.string_raw(name);
        self.raw(": ");
        self.pending_field = true;
    }

    fn string_raw(&mut self, units: &[u16]) {
        self.out.push(b'"' as u16);
        for &c in units {
            match c {
                x if x == b'"' as u16 => self.out.extend_from_slice(&ju("\\\"")),
                x if x == b'\\' as u16 => self.out.extend_from_slice(&ju("\\\\")),
                x if x == b'\n' as u16 => self.out.extend_from_slice(&ju("\\n")),
                x if x == b'\r' as u16 => self.out.extend_from_slice(&ju("\\r")),
                x if x == b'\t' as u16 => self.out.extend_from_slice(&ju("\\t")),
                8 => self.out.extend_from_slice(&ju("\\b")),
                12 => self.out.extend_from_slice(&ju("\\f")),
                x if x < 0x20 => self.out.extend_from_slice(&ju(&format!("\\u{x:04x}"))),
                0x2028 => self.out.extend_from_slice(&ju("\\u2028")),
                0x2029 => self.out.extend_from_slice(&ju("\\u2029")),
                _ => self.out.push(c),
            }
        }
        self.out.push(b'"' as u16);
    }

    fn string(&mut self, units: &[u16]) {
        self.before_value();
        self.string_raw(units);
    }

    fn string_list(&mut self, list: &[Option<JStr>]) {
        self.begin_arr();
        for item in list {
            match item {
                None => self.null(),
                Some(s) => self.string(s),
            }
        }
        self.end_arr();
    }

    fn null(&mut self) {
        self.before_value();
        self.raw("null");
    }

    fn boolean(&mut self, value: bool) {
        self.before_value();
        self.raw(if value { "true" } else { "false" });
    }

    fn long(&mut self, value: i64) {
        self.before_value();
        self.raw(&value.to_string());
    }
}
// ---------------------------------------------------------------- HubFetcher

pub struct FetchOutcome {
    pub manifest: Option<Manifest>,
    pub error: Option<JStr>,
    pub cached: bool,
    pub threw: Option<JavaError>,
}

enum CheckErr {
    IllegalState(JStr),
    Thrown(JavaError),
}

fn describe_error(message: Option<&str>) -> JStr {
    match message {
        Some(m) if m.starts_with("HTTP 404") => ju("no plugins.json there (HTTP 404)"),
        Some(m) if m.starts_with("HTTP ") => ju(&format!("the server answered {m}")),
        Some(m) if !m.is_empty() => {
            let mut out = ju("couldn't connect (");
            out.extend_from_slice(&ju(m));
            out.extend_from_slice(&ju(")"));
            out
        }
        _ => ju("couldn't connect"),
    }
}

fn is_io_class(class: &str) -> bool {
    class.starts_with("java.io.")
        || class == "java.net.ConnectException"
        || class == "java.net.ProtocolException"
        || class == "java.net.http.HttpConnectTimeoutException"
        || class == "java.net.http.HttpTimeoutException"
        || class == "javax.net.ssl.SSLException"
        || (class.starts_with("java.nio.file.") && class != "java.nio.file.InvalidPathException")
}

fn cache_file_for(cache_dir: &Path, url: &str, extension: &str) -> PathBuf {
    let name = format!("{}{extension}", &sha256_hex(url.as_bytes())[..16]);
    cache_dir.join(name)
}

fn cache_write(cache_dir: &Path, url: &str, bytes: &[u8], signature: Option<&[u16]>) {
    let _ = std::fs::create_dir_all(cache_dir);
    let _ = std::fs::write(cache_file_for(cache_dir, url, ".json"), bytes);
    if let Some(sig) = signature {
        let _ = std::fs::write(cache_file_for(cache_dir, url, ".sig"), us_ascii_encode(sig));
    }
}

fn safe_file_name(units: &[u16]) -> bool {
    !units.is_empty()
        && units
            .iter()
            .all(|&c| is_ascii_alnum_u16(c) || matches!(c, 0x2E | 0x5F | 0x2D))
}

fn check_manifest(
    url: &str,
    official: bool,
    bytes: &[u8],
    signature: Option<&[u16]>,
    fresh: bool,
    state: &mut HubState,
    log: &mut Vec<JStr>,
) -> Result<Manifest, CheckErr> {
    if official
        && !verify_signature_pub(
            Some(bytes),
            signature,
            Some(ju(OFFICIAL_PUBLIC_KEY).as_slice()),
        )
    {
        return Err(CheckErr::IllegalState(ju(
            "the official manifest's signature is not valid; it was not used",
        )));
    }
    let text = decode_java_utf8_lossy(bytes);
    let parsed = match gson_manifest(&text) {
        Ok(p) => p,
        Err(e) => {
            let mut msg = ju("plugins.json is not valid: ");
            msg.extend_from_slice(&e.surface());
            return Err(CheckErr::IllegalState(msg));
        }
    };
    let Some(mut manifest) = parsed else {
        return Err(CheckErr::IllegalState(ju("plugins.json lists no plugins")));
    };
    let Some(plugins) = manifest.plugins.take() else {
        return Err(CheckErr::IllegalState(ju("plugins.json lists no plugins")));
    };
    let kept: Vec<Option<Plugin>> = plugins
        .into_iter()
        .filter(|entry| match entry {
            None => false,
            Some(p) => {
                p.id.is_some()
                    && p.url.is_some()
                    && p.sha256.is_some()
                    && p.version.is_some()
                    && p.id.as_ref().is_some_and(|id| safe_file_name(id))
                    && p.version.as_ref().is_some_and(|v| safe_file_name(v))
            }
        })
        .collect();
    manifest.plugins = Some(kept);
    if official {
        let present = state.sequence_of(&ju(url));
        if matches!(present, Some(None)) {
            return Err(CheckErr::Thrown(JavaError::new(
                "java.lang.NullPointerException",
                None,
            )));
        }
        let newest = present.flatten().unwrap_or_default();
        if manifest.sequence < newest {
            return Err(CheckErr::IllegalState(ju(
                "the official manifest is older than one already seen; it was not used",
            )));
        }
        if fresh && manifest.sequence > newest {
            state.put_sequence(ju(url), manifest.sequence);
            state.save_hub_state(log);
        }
    }
    Ok(manifest)
}

/// `HubFetcher.fetch` into a chosen cache directory and state.
pub fn fetch_manifest(
    url: &str,
    official: bool,
    cache_dir: &Path,
    state: &mut HubState,
    log: &mut Vec<JStr>,
    timeout_seconds: i64,
) -> FetchOutcome {
    let mut failure: Option<JStr> = None;
    // Fresh attempt.
    match download_bytes(url, timeout_seconds) {
        Ok(bytes) => {
            let signature = if official {
                match download_bytes(&format!("{url}.sig"), timeout_seconds) {
                    Ok(sig_bytes) => Some(us_ascii_decode(&sig_bytes)),
                    Err(e) if is_io_class(&e.class) => {
                        failure = Some(describe_error(e.message.as_deref()));
                        None
                    }
                    Err(e) => {
                        return FetchOutcome {
                            manifest: None,
                            error: None,
                            cached: false,
                            threw: Some(e),
                        };
                    }
                }
            } else {
                None
            };
            if failure.is_none() {
                match check_manifest(
                    url,
                    official,
                    &bytes,
                    signature.as_deref(),
                    true,
                    state,
                    log,
                ) {
                    Ok(manifest) => {
                        cache_write(cache_dir, url, &bytes, signature.as_deref());
                        return FetchOutcome {
                            manifest: Some(manifest),
                            error: None,
                            cached: false,
                            threw: None,
                        };
                    }
                    Err(CheckErr::IllegalState(msg)) => failure = Some(msg),
                    Err(CheckErr::Thrown(e)) => {
                        return FetchOutcome {
                            manifest: None,
                            error: None,
                            cached: false,
                            threw: Some(e),
                        };
                    }
                }
            }
        }
        Err(e) if is_io_class(&e.class) => {
            failure = Some(describe_error(e.message.as_deref()));
        }
        Err(e) => {
            return FetchOutcome {
                manifest: None,
                error: None,
                cached: false,
                threw: Some(e),
            };
        }
    }
    let failure = failure.unwrap_or_default();
    // Last-good-copy fallback.
    let file = cache_file_for(cache_dir, url, ".json");
    if file.is_file() {
        let sig_file = cache_file_for(cache_dir, url, ".sig");
        let signature: Option<JStr> = if sig_file.is_file() {
            match std::fs::read(&sig_file) {
                Ok(bytes) => Some(us_ascii_decode(&bytes)),
                Err(_) => {
                    return FetchOutcome {
                        manifest: None,
                        error: Some(failure),
                        cached: false,
                        threw: None,
                    };
                }
            }
        } else {
            None
        };
        if let Ok(bytes) = std::fs::read(&file) {
            match check_manifest(
                url,
                official,
                &bytes,
                signature.as_deref(),
                false,
                state,
                log,
            ) {
                Ok(manifest) => {
                    let mut error = failure;
                    error.extend_from_slice(&ju(" (showing the last good copy)"));
                    return FetchOutcome {
                        manifest: Some(manifest),
                        error: Some(error),
                        cached: true,
                        threw: None,
                    };
                }
                Err(CheckErr::IllegalState(_)) => {}
                Err(CheckErr::Thrown(e)) => {
                    return FetchOutcome {
                        manifest: None,
                        error: None,
                        cached: false,
                        threw: Some(e),
                    };
                }
            }
        }
    }
    FetchOutcome {
        manifest: None,
        error: Some(failure),
        cached: false,
        threw: None,
    }
}

// ---------------------------------------------------------------- HubSignature

/// `HubSignature.verify` as a fallible core: the scenario wrapper maps the outcome.
fn verify_signature_core(
    data: Option<&[u8]>,
    signature: Option<&[u16]>,
    public_key: Option<&[u16]>,
) -> Result<bool, JavaError> {
    let (Some(data), Some(signature)) = (data, signature) else {
        return Ok(false);
    };
    let Some(public_key) = public_key else {
        return Err(JavaError::new("java.lang.NullPointerException", None));
    };
    let Ok(pub_bytes) = b64_decode_units(java_trim(public_key)) else {
        return Ok(false);
    };
    let Some((curve, point)) = parse_spki(&pub_bytes) else {
        return Ok(false);
    };
    let sig_ascii = us_ascii_encode(java_trim(signature));
    let sig_vals: Vec<u32> = sig_ascii.iter().map(|&b| u32::from(b)).collect();
    let Ok(sig_bytes) = b64_decode_vals(&sig_vals) else {
        return Ok(false);
    };
    Ok(ecdsa_verify(&curve, &point, data, &sig_bytes))
}

fn verify_signature_pub(
    data: Option<&[u8]>,
    signature: Option<&[u16]>,
    public_key: Option<&[u16]>,
) -> bool {
    verify_signature_core(data, signature, public_key).unwrap_or_default()
}

/// `HubSignature.verify` / `official` production entry.
pub fn verify_signature(
    data: Option<&[u8]>,
    signature: Option<&[u16]>,
    public_key: Option<&[u16]>,
) -> Result<bool, JavaError> {
    verify_signature_core(data, signature, public_key)
}

#[derive(Clone, Copy, PartialEq)]
enum Curve {
    P256,
    P384,
    P521,
    K256,
    P192,
    P224,
    Brainpool(usize),
}

fn read_tlv(data: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    if data.len() < 2 || data[0] != tag {
        return None;
    }
    let (len, header_len) = {
        let first = data[1];
        if first < 0x80 {
            (usize::from(first), 2usize)
        } else {
            let count = usize::from(first & 0x7F);
            if count == 0 || count > 4 || data.len() < 2 + count {
                return None;
            }
            let mut value = 0usize;
            for &b in &data[2..2 + count] {
                value = (value << 8) | usize::from(b);
            }
            (value, 2 + count)
        }
    };
    if data.len() < header_len + len {
        return None;
    }
    Some((
        &data[header_len..header_len + len],
        &data[header_len + len..],
    ))
}

/// Signature DER reader: canonical lengths only (SunEC rejects long-form
/// lengths that a short form could express, and indefinite form).
fn read_tlv_strict(data: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    if data.len() < 2 || data[0] != tag {
        return None;
    }
    let first = data[1];
    let (len, header_len) = if first < 0x80 {
        (usize::from(first), 2usize)
    } else {
        let count = usize::from(first & 0x7F);
        if count == 0 || count > 4 || data.len() < 2 + count || data[2] == 0 {
            return None;
        }
        let mut value = 0usize;
        for &b in &data[2..2 + count] {
            value = (value << 8) | usize::from(b);
        }
        if value < 0x80 {
            return None;
        }
        (value, 2 + count)
    };
    if data.len() < header_len + len {
        return None;
    }
    Some((
        &data[header_len..header_len + len],
        &data[header_len + len..],
    ))
}

fn parse_spki(der: &[u8]) -> Option<(Curve, Vec<u8>)> {
    let (outer, rest) = read_tlv(der, 0x30)?;
    if !rest.is_empty() {
        return None;
    }
    let (alg, bitstr_rest) = read_tlv(outer, 0x30)?;
    let (bitstr, bitstr_tail) = read_tlv(bitstr_rest, 0x03)?;
    if !bitstr_tail.is_empty() {
        return None;
    }
    let (oid_ec, alg_rest1) = read_tlv(alg, 0x06)?;
    if oid_ec != [0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01] {
        return None;
    }
    let (oid_curve, alg_rest2) = read_tlv(alg_rest1, 0x06)?;
    if !alg_rest2.is_empty() {
        return None;
    }
    let curve = match oid_curve {
        [0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07] => Curve::P256,
        [0x2B, 0x81, 0x04, 0x00, 0x22] => Curve::P384,
        [0x2B, 0x81, 0x04, 0x00, 0x23] => Curve::P521,
        [0x2B, 0x81, 0x04, 0x00, 0x0A] => Curve::K256,
        [0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x01] => Curve::P192,
        [0x2B, 0x81, 0x04, 0x00, 0x21] => Curve::P224,
        [0x2B, 0x24, 0x03, 0x03, 0x02, 0x08, 0x01, 0x01, 0x07] => Curve::Brainpool(0),
        [0x2B, 0x24, 0x03, 0x03, 0x02, 0x08, 0x01, 0x01, 0x0B] => Curve::Brainpool(1),
        [0x2B, 0x24, 0x03, 0x03, 0x02, 0x08, 0x01, 0x01, 0x0D] => Curve::Brainpool(2),
        _ => return None,
    };
    if bitstr.is_empty() || bitstr[0] != 0 {
        return None;
    }
    let point = &bitstr[1..];
    if point.first() != Some(&0x04) {
        return None;
    }
    Some((curve, point.to_vec()))
}

/// DER `SEQUENCE { INTEGER r, INTEGER s }` to fixed-width big-endian scalars.
/// Canonical DER only, as SunEC's decoder requires: minimal (shortest-form)
/// lengths, and a leading zero byte on an INTEGER only when the next byte is
/// at least 0x80. INTEGER contents are unsigned magnitudes (a bare high-bit
/// first byte is accepted), on every curve including brainpool.
fn parse_der_rs(der: &[u8], field_len: usize) -> Option<(Vec<u8>, Vec<u8>)> {
    fn conv(b: &[u8], field_len: usize) -> Option<Vec<u8>> {
        if b.is_empty() {
            return None;
        }
        let mut v = b;
        if v.len() > 1 && v[0] == 0 {
            if v[1] < 0x80 {
                return None;
            }
            v = &v[1..];
        }
        if v.iter().all(|&x| x == 0) || v.len() > field_len {
            return None;
        }
        let mut out = vec![0u8; field_len - v.len()];
        out.extend_from_slice(v);
        Some(out)
    }
    let (outer, rest) = read_tlv_strict(der, 0x30)?;
    if !rest.is_empty() {
        return None;
    }
    let (r_bytes, rest1) = read_tlv_strict(outer, 0x02)?;
    let (s_bytes, rest2) = read_tlv_strict(rest1, 0x02)?;
    if !rest2.is_empty() {
        return None;
    }
    Some((conv(r_bytes, field_len)?, conv(s_bytes, field_len)?))
}

#[allow(deprecated)]
fn verify_affine<C>(
    affine: elliptic_curve::point::AffinePoint<C>,
    data: &[u8],
    sig_fixed: &[u8],
    field_len: usize,
) -> bool
where
    C: elliptic_curve::PrimeCurve + elliptic_curve::CurveArithmetic,
    elliptic_curve::point::AffinePoint<C>: ecdsa::hazmat::VerifyPrimitive<C>,
    ecdsa::SignatureSize<C>: elliptic_curve::generic_array::ArrayLength<u8>,
    elliptic_curve::FieldBytesSize<C>: elliptic_curve::generic_array::ArrayLength<u8>,
{
    use ecdsa::hazmat::VerifyPrimitive as _;
    let Ok(sg) = ecdsa::Signature::<C>::from_slice(sig_fixed) else {
        return false;
    };
    let digest = Sha256::digest(data);
    let mut z = elliptic_curve::FieldBytes::<C>::default();
    if field_len >= 32 {
        z[field_len - 32..].copy_from_slice(&digest);
    } else {
        z.copy_from_slice(&digest[..field_len]);
    }
    affine.verify_prehashed(&z, &sg).is_ok()
}

fn be_half_order(order: &[u8]) -> Vec<u8> {
    let mut tmp = order.to_vec();
    let mut i = tmp.len();
    while i > 0 {
        i -= 1;
        if tmp[i] > 0 {
            tmp[i] -= 1;
            break;
        }
        tmp[i] = 0xff;
    }
    let mut half = vec![0u8; tmp.len()];
    for j in 0..tmp.len() {
        half[j] = tmp[j] >> 1;
        if j > 0 && tmp[j - 1] & 1 == 1 {
            half[j] |= 0x80;
        }
    }
    half
}

fn be_sub(a: &[u8], b: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; a.len()];
    let mut borrow: i16 = 0;
    for i in (0..a.len()).rev() {
        let bi = if i < b.len() { b[i] } else { 0 } as i16;
        let mut v = a[i] as i16 - bi - borrow;
        if v < 0 {
            v += 256;
            borrow = 1;
        } else {
            borrow = 0;
        }
        out[i] = v as u8;
    }
    out
}

fn normalize_rs(r: &[u8], s: &[u8], order: &[u8]) -> Option<Vec<u8>> {
    if r.len() != order.len() || s.len() != order.len() {
        return None;
    }
    if r.iter().all(|&b| b == 0) || s.iter().all(|&b| b == 0) {
        return None;
    }
    if r >= order || s >= order {
        return None;
    }
    let s_norm = if s > be_half_order(order).as_slice() {
        be_sub(order, s)
    } else {
        s.to_vec()
    };
    let mut fixed = Vec::with_capacity(r.len() + s_norm.len());
    fixed.extend_from_slice(r);
    fixed.extend_from_slice(&s_norm);
    Some(fixed)
}

fn hex_bytes(s: &str) -> Vec<u8> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2 + 1);
    let mut i = 0usize;
    if bytes.len() % 2 == 1 {
        if let Some(v) = hex_nibble(bytes[0]) {
            out.push(v);
        }
        i = 1;
    }
    while i + 1 < bytes.len() + 1 && i + 1 < bytes.len() {
        let hi = hex_nibble(bytes[i]).unwrap_or(0);
        let lo = hex_nibble(bytes[i + 1]).unwrap_or(0);
        out.push((hi << 4) | lo);
        i += 2;
    }
    out
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn ecdsa_verify(curve: &Curve, point: &[u8], data: &[u8], sig_der: &[u8]) -> bool {
    use elliptic_curve::sec1::FromEncodedPoint as _;
    let (field_len, order): (usize, Vec<u8>) = match curve {
        Curve::P256 => (
            32,
            hex_bytes(<p256::Scalar as elliptic_curve::ff::PrimeField>::MODULUS),
        ),
        Curve::P384 => (
            48,
            hex_bytes(<p384::Scalar as elliptic_curve::ff::PrimeField>::MODULUS),
        ),
        Curve::P521 => (
            66,
            hex_bytes(<p521::Scalar as elliptic_curve::ff::PrimeField>::MODULUS),
        ),
        Curve::K256 => (
            32,
            hex_bytes(<k256::Scalar as elliptic_curve::ff::PrimeField>::MODULUS),
        ),
        Curve::P192 => (
            24,
            hex_bytes(<p192::Scalar as elliptic_curve::ff::PrimeField>::MODULUS),
        ),
        Curve::P224 => (
            28,
            hex_bytes(<p224::Scalar as elliptic_curve::ff::PrimeField>::MODULUS),
        ),
        Curve::Brainpool(_) => (0, Vec::new()),
    };
    let order: Vec<u8> = if order.len() < field_len {
        let mut padded = vec![0u8; field_len - order.len()];
        padded.extend_from_slice(&order);
        padded
    } else {
        order
    };
    let fixed: Vec<u8> = if matches!(curve, Curve::Brainpool(_)) {
        Vec::new()
    } else {
        let Some((r, s)) = parse_der_rs(sig_der, field_len) else {
            return false;
        };
        let Some(f) = normalize_rs(&r, &s, &order) else {
            return false;
        };
        f
    };
    match curve {
        Curve::P256 => {
            let Ok(enc) = p256::EncodedPoint::from_bytes(point) else {
                return false;
            };
            let Some(affine) = p256::AffinePoint::from_encoded_point(&enc).into_option() else {
                return false;
            };
            verify_affine::<p256::NistP256>(affine, data, &fixed, 32)
        }
        Curve::P384 => {
            let Ok(enc) = p384::EncodedPoint::from_bytes(point) else {
                return false;
            };
            let Some(affine) = p384::AffinePoint::from_encoded_point(&enc).into_option() else {
                return false;
            };
            verify_affine::<p384::NistP384>(affine, data, &fixed, 48)
        }
        Curve::P521 => {
            let Ok(enc) = p521::EncodedPoint::from_bytes(point) else {
                return false;
            };
            let Some(affine) = p521::AffinePoint::from_encoded_point(&enc).into_option() else {
                return false;
            };
            verify_affine::<p521::NistP521>(affine, data, &fixed, 66)
        }
        Curve::K256 => {
            let Ok(enc) = k256::EncodedPoint::from_bytes(point) else {
                return false;
            };
            let Some(affine) = k256::AffinePoint::from_encoded_point(&enc).into_option() else {
                return false;
            };
            verify_affine::<k256::Secp256k1>(affine, data, &fixed, 32)
        }
        Curve::P192 => {
            let Ok(enc) = p192::EncodedPoint::from_bytes(point) else {
                return false;
            };
            let Some(affine) = p192::AffinePoint::from_encoded_point(&enc).into_option() else {
                return false;
            };
            verify_affine::<p192::NistP192>(affine, data, &fixed, 24)
        }
        Curve::P224 => {
            let Ok(enc) = p224::EncodedPoint::from_bytes(point) else {
                return false;
            };
            let Some(affine) = p224::AffinePoint::from_encoded_point(&enc).into_option() else {
                return false;
            };
            verify_affine::<p224::NistP224>(affine, data, &fixed, 28)
        }
        Curve::Brainpool(index) => brainpool_verify(*index, point, data, sig_der),
    }
}

type EcPoint = Option<(num_bigint::BigUint, num_bigint::BigUint)>;

fn brainpool_params(
    index: usize,
) -> Option<(
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    usize,
)> {
    const PARAMS: &[(&str, &str, &str, &str, &str, &str, usize)] = &[
        (
            "a9fb57dba1eea9bc3e660a909d838d726e3bf623d52620282013481d1f6e5377",
            "7d5a0975fc2c3057eef67530417affe7fb8055c126dc5c6ce94a4b44f330b5d9",
            "26dc5c6ce94a4b44f330b5d9bbd77cbf958416295cf7e1ce6bccdc18ff8c07b6",
            "8bd2aeb9cb7e57cb2c4b482ffc81b7afb9de27e1e3bd23c23a4453bd9ace3262",
            "547ef835c3dac4fd97f8461a14611dc9c27745132ded8e545c1d54c72f046997",
            "a9fb57dba1eea9bc3e660a909d838d718c397aa3b561a6f7901e0e82974856a7",
            32,
        ),
        (
            "8cb91e82a3386d280f5d6f7e50e641df152f7109ed5456b412b1da197fb71123acd3a729901d1a71874700133107ec53",
            "7bc382c63d8c150c3c72080ace05afa0c2bea28e4fb22787139165efba91f90f8aa5814a503ad4eb04a8c7dd22ce2826",
            "04a8c7dd22ce28268b39b55416f0447c2fb77de107dcd2a62e880ea53eeb62d57cb4390295dbc9943ab78696fa504c11",
            "1d1c64f068cf45ffa2a63a81b7c13f6b8847a3e77ef14fe3db7fcafe0cbd10e8e826e03436d646aaef87b2e247d4af1e",
            "8abe1d7520f9c2a45cb1eb8e95cfd55262b70b29feec5864e19c054ff99129280e4646217791811142820341263c5315",
            "8cb91e82a3386d280f5d6f7e50e641df152f7109ed5456b31f166e6cac0425a7cf3ab6af6b7fc3103b883202e9046565",
            48,
        ),
        (
            "aadd9db8dbe9c48b3fd4e6ae33c9fc07cb308db3b3c9d20ed6639cca703308717d4d9b009bc66842aecda12ae6a380e62881ff2f2d82c68528aa6056583a48f3",
            "7830a3318b603b89e2327145ac234cc594cbdd8d3df91610a83441caea9863bc2ded5d5aa8253aa10a2ef1c98b9ac8b57f1117a72bf2c7b9e7c1ac4d77fc94ca",
            "3df91610a83441caea9863bc2ded5d5aa8253aa10a2ef1c98b9ac8b57f1117a72bf2c7b9e7c1ac4d77fc94cadc083e67984050b75ebae5dd2809bd638016f723",
            "81aee4bdd82ed9645a21322e9c4c6a9385ed9f70b5d916c1b43b62eef4d0098eff3b1f78e2d0d48d50d1687b93b97d5f7c6d5047406a5e688b352209bcb9f822",
            "7dde385d566332ecc0eabfa9cf7822fdf209f70024a57b1aa000c55b881f8111b2dcde494a5f485e5bca4bd88a2763aed1ca2b2fa8f0540678cd1e0f3ad80892",
            "aadd9db8dbe9c48b3fd4e6ae33c9fc07cb308db3b3c9d20ed6639cca70330870553e5c414ca92619418661197fac10471db1d381085ddaddb58796829ca90069",
            64,
        ),
    ];
    PARAMS.get(index).copied()
}

fn ec_add(
    lhs: &EcPoint,
    rhs: &EcPoint,
    p: &num_bigint::BigUint,
    a: &num_bigint::BigUint,
) -> EcPoint {
    use num_bigint::BigUint;
    let (Some((x1, y1)), Some((x2, y2))) = (lhs, rhs) else {
        return lhs.clone().or_else(|| rhs.clone());
    };
    let lambda: BigUint = if x1 == x2 && y1 == y2 {
        if y1.bits() == 0 {
            return None;
        }
        let numerator = (x1 * x1 * 3u32 + a) % p;
        let denominator = (y1 * 2u32) % p;
        let inv = denominator.modinv(p)?;
        (numerator * inv) % p
    } else {
        if x1 == x2 {
            return None;
        }
        let numerator = if y2 >= y1 {
            (y2 - y1) % p
        } else {
            (y2 + p - y1) % p
        };
        let denominator = if x2 >= x1 {
            (x2 - x1) % p
        } else {
            (x2 + p - x1) % p
        };
        let inv = denominator.modinv(p)?;
        (numerator * inv) % p
    };
    let x3 = (&lambda * &lambda + p + p - x1 - x2) % p;
    let y3 = ((&lambda * ((x1 + p - &x3) % p)) % p + p - y1) % p;
    Some((x3, y3))
}

fn ec_mul(
    scalar: &num_bigint::BigUint,
    point: &(num_bigint::BigUint, num_bigint::BigUint),
    p: &num_bigint::BigUint,
    a: &num_bigint::BigUint,
) -> EcPoint {
    let mut result: EcPoint = None;
    let mut addend: EcPoint = Some(point.clone());
    let mut k = scalar.clone();
    while k.bits() != 0 {
        if (&k & num_bigint::BigUint::from(1u32)) == num_bigint::BigUint::from(1u32) {
            result = ec_add(&result, &addend, p, a);
        }
        addend = ec_add(&addend, &addend.clone(), p, a);
        k >>= 1usize;
    }
    result
}

fn brainpool_verify(index: usize, point: &[u8], data: &[u8], sig_der: &[u8]) -> bool {
    use num_bigint::BigUint;
    let Some((p_hex, a_hex, b_hex, gx_hex, gy_hex, n_hex, field_len)) = brainpool_params(index)
    else {
        return false;
    };
    let parse = |s: &str| BigUint::parse_bytes(s.as_bytes(), 16);
    let (Some(p), Some(a), Some(b), Some(gx), Some(gy), Some(order)) = (
        parse(p_hex),
        parse(a_hex),
        parse(b_hex),
        parse(gx_hex),
        parse(gy_hex),
        parse(n_hex),
    ) else {
        return false;
    };
    if point.len() != 1 + 2 * field_len || point[0] != 4 {
        return false;
    }
    let qx = BigUint::from_bytes_be(&point[1..1 + field_len]);
    let qy = BigUint::from_bytes_be(&point[1 + field_len..]);
    if qx >= p || qy >= p {
        return false;
    }
    let lhs = (&qy * &qy) % &p;
    let rhs = (&qx * &qx * &qx + &a * &qx + &b) % &p;
    if lhs != rhs {
        return false;
    }
    let Some((r_bytes, s_bytes)) = parse_der_rs(sig_der, field_len) else {
        return false;
    };
    let r = BigUint::from_bytes_be(&r_bytes);
    let s = BigUint::from_bytes_be(&s_bytes);
    if r.bits() == 0 || s.bits() == 0 || r >= order || s >= order {
        return false;
    }
    let digest = Sha256::digest(data);
    let z = if field_len >= 32 {
        BigUint::from_bytes_be(&digest)
    } else {
        BigUint::from_bytes_be(&digest[..field_len])
    };
    let Some(w) = s.modinv(&order) else {
        return false;
    };
    let u1 = (&z * &w) % &order;
    let u2 = (&r * &w) % &order;
    let generator = (gx, gy);
    let lhs_point = ec_mul(&u1, &generator, &p, &a);
    let rhs_point = ec_mul(&u2, &(qx, qy), &p, &a);
    let Some((x, _)) = ec_add(&lhs_point, &rhs_point, &p, &a) else {
        return false;
    };
    (x % &order) == r
}

// ---------------------------------------------------------------- HubVersions

fn version_parts(version: Option<&[u16]>) -> Vec<JStr> {
    let Some(version) = version else {
        return Vec::new();
    };
    let trimmed = java_trim(version);
    if !trimmed.iter().any(|&c| matches!(c, 0x2E | 0x5F | 0x2D)) {
        return vec![trimmed.to_vec()];
    }
    let mut parts: Vec<JStr> = Vec::new();
    let mut current: JStr = Vec::new();
    for &c in trimmed {
        if matches!(c, 0x2E | 0x5F | 0x2D) {
            parts.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    parts.push(current);
    while parts.last().is_some_and(|p| p.is_empty()) {
        parts.pop();
    }
    parts
}

fn version_number(part: &[u16]) -> Result<i64, JavaError> {
    // `replaceAll("\\D.*$", "")`: the match must reach the end (or a final line
    // terminator) without crossing one, else the whole part is parsed.
    let is_term = |u: u16| matches!(u, 0x0A | 0x0D | 0x2028 | 0x2029 | 0x0085);
    let mut digits: &[u16] = part;
    for p in 0..part.len() {
        if (b'0' as u16..=b'9' as u16).contains(&part[p]) {
            continue;
        }
        let suffix = &part[p + 1..];
        let mut core_end = suffix.len();
        if core_end >= 2 && suffix[core_end - 2] == 0x0D && suffix[core_end - 1] == 0x0A {
            core_end -= 2;
        } else if core_end >= 1 && is_term(suffix[core_end - 1]) {
            core_end -= 1;
        }
        if suffix[..core_end].iter().any(|&u| is_term(u)) {
            continue;
        }
        digits = &part[..p];
        break;
    }
    if digits.is_empty() {
        return Ok(0);
    }
    match parse_long_java(digits) {
        Some(v) => Ok(v),
        None => {
            let text: String = digits
                .iter()
                .map(|&u| char::from_u32(u32::from(u)).unwrap_or('\u{FFFD}'))
                .collect();
            Err(JavaError::new(
                "java.lang.NumberFormatException",
                Some(format!("For input string: \"{text}\"")),
            ))
        }
    }
}

/// `HubVersions.compare`.
pub fn compare_versions(first: Option<&[u16]>, second: Option<&[u16]>) -> Result<i64, JavaError> {
    let a = version_parts(first);
    let b = version_parts(second);
    let max = a.len().max(b.len());
    for index in 0..max {
        let x = if index < a.len() {
            version_number(&a[index])?
        } else {
            0
        };
        let y = if index < b.len() {
            version_number(&b[index])?
        } else {
            0
        };
        if x != y {
            return Ok(x.cmp(&y) as i64);
        }
    }
    Ok(0)
}

/// `HubVersions.runsOn`.
pub fn runs_on_version(
    minimum: Option<&[u16]>,
    version: Option<&[u16]>,
) -> Result<bool, JavaError> {
    if minimum.is_none_or(|m| m.is_empty()) || version.is_none() {
        return Ok(true);
    }
    Ok(compare_versions(version, minimum)? >= 0)
}

// ---------------------------------------------------------------- HubRepo

fn is_owner_repo(text: &[u16]) -> bool {
    let mut slash: Option<usize> = None;
    for (i, &c) in text.iter().enumerate() {
        if c == b'/' as u16 {
            if slash.is_some() {
                return false;
            }
            slash = Some(i);
        } else if !(is_ascii_alnum_u16(c) || matches!(c, 0x2E | 0x5F | 0x2D)) {
            return false;
        }
    }
    match slash {
        Some(at) => at > 0 && at + 1 < text.len(),
        None => false,
    }
}

fn strip_trailing_slashes(text: &[u16]) -> JStr {
    // `replaceAll("/+$", "")`: `$` also matches before a final line terminator.
    let mut end = text.len();
    if end >= 2 && text[end - 2] == 0x0D && text[end - 1] == 0x0A {
        end -= 2;
    } else if end >= 1 && matches!(text[end - 1], 0x0A | 0x0D | 0x2028 | 0x2029 | 0x0085) {
        end -= 1;
    }
    let mut cut = end;
    while cut > 0 && text[cut - 1] == b'/' as u16 {
        cut -= 1;
    }
    if cut == end {
        return text.to_vec();
    }
    let mut out = text[..cut].to_vec();
    out.extend_from_slice(&text[end..]);
    out
}

fn starts_with_units(text: &[u16], prefix: &str) -> bool {
    let p = ju(prefix);
    text.len() >= p.len() && text[..p.len()] == p[..]
}

/// `HubRepo.resolve`.
pub fn resolve_repo(input: Option<&[u16]>) -> Result<JStr, JavaError> {
    let text_owned: JStr = match input {
        None => Vec::new(),
        Some(u) => java_trim(u).to_vec(),
    };
    resolve_repo_inner(&text_owned)
}

fn resolve_repo_inner(text: &[u16]) -> Result<JStr, JavaError> {
    if is_owner_repo(text) {
        let mut out = ju("https://raw.githubusercontent.com/");
        out.extend_from_slice(text);
        out.extend_from_slice(&ju("/HEAD/plugins.json"));
        return Ok(out);
    }
    let github = "https://github.com/";
    if starts_with_units(text, github) {
        let rest = &text[ju(github).len()..];
        let stripped = strip_trailing_slashes(rest);
        if is_owner_repo(&stripped) {
            return resolve_repo_inner(&stripped);
        }
    }
    if starts_with_units(text, "https://") || starts_with_units(text, "file:") {
        let json_suffix = ju(".json");
        if text.len() >= json_suffix.len()
            && text[text.len() - json_suffix.len()..] == json_suffix[..]
        {
            return Ok(text.to_vec());
        }
        let mut out = strip_trailing_slashes(text);
        out.extend_from_slice(&ju("/plugins.json"));
        return Ok(out);
    }
    Err(JavaError::iae(
        "Enter owner/repo or an https address of a plugins.json".to_string(),
    ))
}

/// `HubRepo.label`.
pub fn repo_label(url: Option<&[u16]>) -> Option<JStr> {
    let url = url?;
    let prefix = ju("https://raw.githubusercontent.com/");
    if url.len() >= prefix.len() && url[..prefix.len()] == prefix[..] {
        let rest = &url[prefix.len()..];
        let mut parts: Vec<JStr> = Vec::new();
        let mut current: JStr = Vec::new();
        for &c in rest {
            if c == b'/' as u16 {
                parts.push(std::mem::take(&mut current));
            } else {
                current.push(c);
            }
        }
        parts.push(current);
        while parts.last().is_some_and(|p| p.is_empty()) {
            parts.pop();
        }
        if parts.len() >= 2 {
            let mut out = parts[0].clone();
            out.push(b'/' as u16);
            out.extend_from_slice(&parts[1]);
            return Some(out);
        }
    }
    Some(url.to_vec())
}
// ---------------------------------------------------------------- scenario harness helpers

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn make_temp_dir(prefix: &str) -> io::Result<PathBuf> {
    let base = std::env::temp_dir();
    for _ in 0..1000 {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
        let candidate = base.join(format!("{prefix}{}-{}", std::process::id(), n));
        match std::fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::from(io::ErrorKind::AlreadyExists))
}

fn tmp_uri_of(path: &Path) -> String {
    let slashed = path.to_string_lossy().replace('\\', "/");
    let is_drive = slashed.len() >= 2
        && slashed.as_bytes()[0].is_ascii_alphabetic()
        && slashed.as_bytes()[1] == b':';
    if is_drive {
        format!("file:///{slashed}")
    } else if slashed.starts_with('/') {
        format!("file://{slashed}")
    } else {
        format!("file:///{slashed}")
    }
}

fn replace_bytes(data: &[u8], needle: &[u8], replacement: &[u8]) -> Vec<u8> {
    if needle.is_empty() {
        return data.to_vec();
    }
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        if i + needle.len() <= data.len() && &data[i..i + needle.len()] == needle {
            out.extend_from_slice(replacement);
            i += needle.len();
        } else {
            out.push(data[i]);
            i += 1;
        }
    }
    out
}

fn substitute_state_bytes(data: &[u8], base: Option<&str>, tmp_uri: &str) -> Vec<u8> {
    let mut out = replace_bytes(data, b"{TMPURI}", tmp_uri.as_bytes());
    out = replace_bytes(
        &out,
        b"{OFFICIAL}",
        String::from_utf16_lossy(&official_url()).as_bytes(),
    );
    if let Some(base) = base {
        out = replace_bytes(&out, b"{BASE}", base.as_bytes());
    }
    out
}

fn substitute_url(template: &str, base: Option<&str>, tmp_uri: &str) -> Result<String, Invalid> {
    if template.contains("{BASE}") && base.is_none() {
        return Err(Invalid("url"));
    }
    let mut url = template.replace("{BASE}", base.unwrap_or(""));
    url = url.replace("{TMP}", tmp_uri);
    let official = String::from_utf16_lossy(&official_url());
    Ok(url.replace("{OFFICIAL}", &official))
}

fn norm_units(text: &[u16], tmp_path: &str, tmp_uri: &str, base: Option<&str>) -> JStr {
    let replaced = match base {
        Some(b) if !b.is_empty() => replace_units(text, &ju(b), &ju("{BASE}")),
        _ => text.to_vec(),
    };
    let replaced = replace_units(&replaced, &ju(tmp_uri), &ju("{TMP}"));
    let replaced = replace_units(&replaced, &ju(tmp_path), &ju("{TMP}"));
    replace_units(&replaced, &ju(&tmp_path.replace('\\', "/")), &ju("{TMP}"))
}

fn norm_bytes(data: &[u8], tmp_path: &str, tmp_uri: &str, base: Option<&str>) -> Vec<u8> {
    let mut out = data.to_vec();
    if let Some(b) = base
        && !b.is_empty()
    {
        out = replace_bytes(&out, b.as_bytes(), b"{BASE}");
    }
    out = replace_bytes(&out, tmp_uri.as_bytes(), b"{TMP}");
    out = replace_bytes(&out, tmp_path.as_bytes(), b"{TMP}");
    out = replace_bytes(&out, tmp_path.replace('\\', "/").as_bytes(), b"{TMP}");
    out
}

fn err_json_norm(error: &JavaError, tmp_path: &str, tmp_uri: &str, base: Option<&str>) -> String {
    let message = error
        .message_units()
        .map(|u| norm_units(&u, tmp_path, tmp_uri, base));
    format!(
        "{{\"class\":{},\"message\":{}}}",
        escape_seam(&ju(&error.class)),
        escape_opt(message.as_deref())
    )
}

fn stderr_text(log: &[JStr], tmp_path: &str, tmp_uri: &str, base: Option<&str>) -> String {
    let mut text = String::new();
    for line in log {
        text.push_str(&String::from_utf8_lossy(&encode_units_utf8(line)));
        text.push('\n');
    }
    let text = match base {
        Some(b) if !b.is_empty() => text.replace(b, "{BASE}"),
        _ => text,
    };
    text.replace(tmp_uri, "{TMP}")
        .replace(tmp_path, "{TMP}")
        .replace(&tmp_path.replace('\\', "/"), "{TMP}")
}

fn manifest_json(manifest: &Manifest) -> String {
    let mut out = String::from("{\"name\":");
    out.push_str(&escape_opt(manifest.name.as_deref()));
    let _ = write!(out, ",\"sequence\":{}", manifest.sequence);
    out.push_str(",\"plugins\":");
    match &manifest.plugins {
        None => out.push_str("null"),
        Some(plugins) => {
            out.push('[');
            for (i, entry) in plugins.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                match entry {
                    None => out.push_str("null"),
                    Some(p) => out.push_str(&plugin_json(p)),
                }
            }
            out.push(']');
        }
    }
    out.push('}');
    out
}

fn opt_string_list_json(list: &Option<Vec<Option<JStr>>>) -> String {
    match list {
        None => "null".to_string(),
        Some(items) => {
            let mut out = String::from("[");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&escape_opt(item.as_deref()));
            }
            out.push(']');
            out
        }
    }
}

fn plugin_json(p: &Plugin) -> String {
    let mut out = String::from("{");
    let fields: [(&str, String); 15] = [
        ("id", escape_opt(p.id.as_deref())),
        ("name", escape_opt(p.name.as_deref())),
        ("author", escape_opt(p.author.as_deref())),
        ("description", escape_opt(p.description.as_deref())),
        ("tags", opt_string_list_json(&p.tags)),
        ("version", escape_opt(p.version.as_deref())),
        ("minVita", escape_opt(p.min_vita.as_deref())),
        ("requires", opt_string_list_json(&p.requires)),
        ("url", escape_opt(p.url.as_deref())),
        ("sha256", escape_opt(p.sha256.as_deref())),
        ("size", p.size.to_string()),
        ("source", escape_opt(p.source.as_deref())),
        ("readme", escape_opt(p.readme.as_deref())),
        ("icon", escape_opt(p.icon.as_deref())),
        ("iconSha256", escape_opt(p.icon_sha256.as_deref())),
    ];
    for (i, (name, value)) in fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&escape_seam(&ju(name)));
        out.push(':');
        out.push_str(value);
    }
    out.push('}');
    out
}

fn requests_json(requests: &[String]) -> String {
    let mut out = String::from("[");
    for (i, r) in requests.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&escape_seam(&ju(r)));
    }
    out.push(']');
    out
}

// ---------------------------------------------------------------- manifestScenario

pub fn manifest_scenario(scenario_json: String) -> Result<String, String> {
    let obj = match parse_scenario(&scenario_json) {
        Ok(o) => o,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let official = match opt_bool(&obj, "official") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let url_template = match opt_string(&obj, "url") {
        Ok(Some(s)) => s,
        Ok(None) => return Ok(invalid_json("url")),
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let server = match parse_server(&obj) {
        Ok(s) => s,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let body_bytes = match opt_bytes(&obj, "bodyBase64") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let body_is_dir = match opt_bool(&obj, "bodyIsDir") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let sig_bytes = match opt_bytes(&obj, "sigBase64") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let state_bytes = match opt_bytes(&obj, "stateBase64") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let cache_json_bytes = match opt_bytes(&obj, "cacheJsonBase64") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let cache_sig_bytes = match opt_bytes(&obj, "cacheSigBase64") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let timeout_seconds = match opt_timeout(&obj) {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };

    let Ok(tmp) = make_temp_dir("vitalite-hub-") else {
        return Ok(invalid_json("scenario"));
    };
    let tmp_path = tmp.to_string_lossy().into_owned();
    let tmp_uri = tmp_uri_of(&tmp);
    let mut server_handle: Option<ScriptedServer> = None;
    let result = (|| -> Result<String, Invalid> {
        let hub = tmp.join("hub");
        let cache = hub.join("cache");
        std::fs::create_dir_all(&cache).map_err(|_| Invalid("scenario"))?;
        if let Some((refuse, routes)) = &server {
            server_handle =
                Some(start_server(*refuse, routes.clone()).map_err(|_| Invalid("scenario"))?);
        }
        let base: Option<String> = server_handle.as_ref().map(|s| s.base());
        if let Some(bytes) = &state_bytes {
            let substituted = substitute_state_bytes(bytes, base.as_deref(), &tmp_uri);
            std::fs::write(hub.join("state.json"), substituted).map_err(|_| Invalid("scenario"))?;
        }
        let mut log: Vec<JStr> = Vec::new();
        let mut state = HubState::read_hub_state(&hub, &mut log);
        if body_is_dir {
            let remote = tmp.join("remote");
            std::fs::create_dir_all(remote.join("plugins.json"))
                .map_err(|_| Invalid("scenario"))?;
            if let Some(bytes) = &body_bytes {
                std::fs::write(remote.join("plugins.json").join("inner.txt"), bytes)
                    .map_err(|_| Invalid("scenario"))?;
            }
            if let Some(bytes) = &sig_bytes {
                std::fs::write(remote.join("plugins.json.sig"), bytes)
                    .map_err(|_| Invalid("scenario"))?;
            }
        } else if body_bytes.is_some() || sig_bytes.is_some() {
            let remote = tmp.join("remote");
            std::fs::create_dir_all(&remote).map_err(|_| Invalid("scenario"))?;
            if let Some(bytes) = &body_bytes {
                std::fs::write(remote.join("plugins.json"), bytes)
                    .map_err(|_| Invalid("scenario"))?;
            }
            if let Some(bytes) = &sig_bytes {
                std::fs::write(remote.join("plugins.json.sig"), bytes)
                    .map_err(|_| Invalid("scenario"))?;
            }
        }
        let url = substitute_url(&url_template, base.as_deref(), &tmp_uri)?;
        reject_double_slash_path(&url)?;
        let cache_name = sha256_hex(url.as_bytes())[..16].to_string();
        if let Some(bytes) = &cache_json_bytes {
            std::fs::write(cache.join(format!("{cache_name}.json")), bytes)
                .map_err(|_| Invalid("scenario"))?;
        }
        if let Some(bytes) = &cache_sig_bytes {
            std::fs::write(cache.join(format!("{cache_name}.sig")), bytes)
                .map_err(|_| Invalid("scenario"))?;
        }
        let url_units = ju(&url);
        let before_seq = state.sequence_of(&url_units);
        let outcome = fetch_manifest(
            &url,
            official,
            &cache,
            &mut state,
            &mut log,
            timeout_seconds,
        );
        let after_seq = state.sequence_of(&url_units);
        let new_seq: i64 = if before_seq == after_seq {
            -1
        } else {
            after_seq.flatten().unwrap_or(-1)
        };
        let requests: Vec<String> = match &server_handle {
            Some(s) => s.log.lock().map(|g| g.clone()).unwrap_or_default(),
            None => Vec::new(),
        };
        let mut out = String::from("{\"manifest\":");
        match &outcome.manifest {
            None => out.push_str("null"),
            Some(m) => out.push_str(&manifest_json(m)),
        }
        out.push_str(",\"error\":");
        match &outcome.error {
            None => out.push_str("null"),
            Some(e) => out.push_str(&escape_seam(&norm_units(
                e,
                &tmp_path,
                &tmp_uri,
                base.as_deref(),
            ))),
        }
        let _ = write!(out, ",\"cached\":{}", outcome.cached);
        let _ = write!(out, ",\"newHighestSequence\":{new_seq}");
        out.push_str(",\"stateAfter\":");
        out.push_str(&escape_seam(&norm_units(
            &state.pretty(),
            &tmp_path,
            &tmp_uri,
            base.as_deref(),
        )));
        out.push_str(",\"stateFileBase64\":");
        let state_file = hub.join("state.json");
        if state_file.is_file() {
            match std::fs::read(&state_file) {
                Ok(bytes) => out.push_str(&escape_seam(&ju(&b64_encode(&norm_bytes(
                    &bytes,
                    &tmp_path,
                    &tmp_uri,
                    base.as_deref(),
                ))))),
                Err(_) => out.push_str("null"),
            }
        } else {
            out.push_str("null");
        }
        out.push_str(",\"cacheFiles\":{");
        let mut entries: Vec<(String, String)> = Vec::new();
        if let Ok(read_dir) = std::fs::read_dir(&cache) {
            let mut names: Vec<PathBuf> = read_dir.flatten().map(|e| e.path()).collect();
            names.sort();
            for path in names {
                if path.is_file()
                    && let Ok(bytes) = std::fs::read(&path)
                {
                    let file_name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let shown = match file_name.strip_prefix(&cache_name) {
                        Some(rest) => format!("{{URLHASH}}{rest}"),
                        None => file_name,
                    };
                    entries.push((shown, sha256_hex(&bytes)));
                }
            }
        }
        for (i, (name, digest)) in entries.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&escape_seam(&ju(name)));
            out.push(':');
            out.push_str(&escape_seam(&ju(digest)));
        }
        out.push('}');
        out.push_str(",\"requests\":");
        out.push_str(&requests_json(&requests));
        out.push_str(",\"threw\":");
        match &outcome.threw {
            None => out.push_str("null"),
            Some(e) => out.push_str(&err_json_norm(e, &tmp_path, &tmp_uri, base.as_deref())),
        }
        out.push_str(",\"stdout\":\"\"");
        out.push_str(",\"stderr\":");
        out.push_str(&escape_seam(&ju(&stderr_text(
            &log,
            &tmp_path,
            &tmp_uri,
            base.as_deref(),
        ))));
        out.push('}');
        Ok(out)
    })();
    if let Some(handle) = server_handle.take() {
        let _ = handle.stop();
    }
    let _ = std::fs::remove_dir_all(&tmp);
    match result {
        Ok(s) => Ok(s),
        Err(Invalid(f)) => Ok(invalid_json(f)),
    }
}

// ---------------------------------------------------------------- stateScenario

pub fn state_scenario(scenario_json: String) -> Result<String, String> {
    let obj = match parse_scenario(&scenario_json) {
        Ok(o) => o,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let state_bytes = match opt_bytes(&obj, "stateBase64") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let state_is_dir = match opt_bool(&obj, "stateIsDir") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let Ok(tmp) = make_temp_dir("vitalite-hub-state-") else {
        return Ok(invalid_json("scenario"));
    };
    let tmp_path = tmp.to_string_lossy().into_owned();
    let tmp_uri = tmp_uri_of(&tmp);
    let result = (|| -> Result<String, Invalid> {
        let hub = tmp.join("hub");
        if state_is_dir {
            std::fs::create_dir_all(hub.join("state.json")).map_err(|_| Invalid("scenario"))?;
        } else if let Some(bytes) = &state_bytes {
            std::fs::create_dir_all(&hub).map_err(|_| Invalid("scenario"))?;
            std::fs::write(hub.join("state.json"), bytes).map_err(|_| Invalid("scenario"))?;
        }
        let mut log: Vec<JStr> = Vec::new();
        let state = HubState::read_hub_state(&hub, &mut log);
        state.save_hub_state(&mut log);
        let mut out = String::from("{\"state\":");
        out.push_str(&escape_seam(&state.pretty()));
        out.push_str(",\"fileBase64\":");
        let state_file = hub.join("state.json");
        if state_file.is_file() {
            match std::fs::read(&state_file) {
                Ok(bytes) => out.push_str(&escape_seam(&ju(&b64_encode(&bytes)))),
                Err(_) => out.push_str("null"),
            }
        } else {
            out.push_str("null");
        }
        let _ = write!(
            out,
            ",\"tmpExists\":{}",
            hub.join("state.json.tmp").exists()
        );
        out.push_str(",\"threw\":null");
        out.push_str(",\"stdout\":\"\"");
        out.push_str(",\"stderr\":");
        out.push_str(&escape_seam(&ju(&stderr_text(
            &log, &tmp_path, &tmp_uri, None,
        ))));
        out.push('}');
        Ok(out)
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    match result {
        Ok(s) => Ok(s),
        Err(Invalid(f)) => Ok(invalid_json(f)),
    }
}

// ---------------------------------------------------------------- downloadScenario

pub fn download_scenario(scenario_json: String) -> Result<String, String> {
    let obj = match parse_scenario(&scenario_json) {
        Ok(o) => o,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let url_template = match opt_string(&obj, "url") {
        Ok(Some(s)) => s,
        Ok(None) => return Ok(invalid_json("url")),
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let server = match parse_server(&obj) {
        Ok(s) => s,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let body_bytes = match opt_bytes(&obj, "bodyBase64") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let body_is_dir = match opt_bool(&obj, "bodyIsDir") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let id = match opt_string(&obj, "id") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let Some(id) = id.filter(|s| {
        !s.is_empty()
            && !s.contains('/')
            && !s.contains('\\')
            && !s.contains("..")
            && !s.contains(':')
            && !s.contains('*')
    }) else {
        return Ok(invalid_json("id"));
    };
    let display = match opt_string(&obj, "display") {
        Ok(Some(s)) => s,
        Ok(None) => return Ok(invalid_json("display")),
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let expected_sha = match opt_string(&obj, "expectedSha256") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let size = match opt_long(&obj, "size") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let min_vita = match opt_string(&obj, "minVita") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let running = match opt_string(&obj, "running") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let timeout_seconds = match opt_timeout(&obj) {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };

    let Ok(tmp) = make_temp_dir("vitalite-hub-dl-") else {
        return Ok(invalid_json("scenario"));
    };
    let tmp_path = tmp.to_string_lossy().into_owned();
    let tmp_uri = tmp_uri_of(&tmp);
    let mut server_handle: Option<ScriptedServer> = None;
    let result = (|| -> Result<String, Invalid> {
        if let Some((refuse, routes)) = &server {
            server_handle =
                Some(start_server(*refuse, routes.clone()).map_err(|_| Invalid("scenario"))?);
        }
        let base: Option<String> = server_handle.as_ref().map(|s| s.base());
        if body_is_dir {
            let remote_bin = tmp.join("remote.bin");
            std::fs::create_dir_all(&remote_bin).map_err(|_| Invalid("scenario"))?;
            if let Some(bytes) = &body_bytes {
                std::fs::write(remote_bin.join("inner.txt"), bytes)
                    .map_err(|_| Invalid("scenario"))?;
            }
        } else if let Some(bytes) = &body_bytes {
            std::fs::write(tmp.join("remote.bin"), bytes).map_err(|_| Invalid("scenario"))?;
        }
        let url = substitute_url(&url_template, base.as_deref(), &tmp_uri)?;
        reject_double_slash_path(&url)?;
        let part = tmp.join("download").join(format!("{id}.part"));
        let mut ok = false;
        let mut error: Option<JavaError> = None;
        let min_units = min_vita.as_ref().map(|s| ju(s));
        let run_units = running.as_ref().map(|s| ju(s));
        match runs_on_version(min_units.as_deref(), run_units.as_deref()) {
            Err(e) => error = Some(e),
            Ok(false) => {
                let mut msg = ju(&display);
                msg.extend_from_slice(&ju(" needs VitaLite "));
                if let Some(m) = &min_vita {
                    msg.extend_from_slice(&ju(m));
                }
                msg.extend_from_slice(&ju(" or newer"));
                error = Some(JavaError::ise(msg));
            }
            Ok(true) => match download_to_file_secs(&url, &part, timeout_seconds) {
                Err(e) => error = Some(e),
                Ok(()) => {
                    let actual = std::fs::metadata(&part)
                        .map(|m| m.len() as i64)
                        .unwrap_or(-1);
                    match sha256_file(&part) {
                        Err(e) => error = Some(e),
                        Ok(sha) => {
                            let sha_ok = match &expected_sha {
                                Some(expected) => sha.eq_ignore_ascii_case(expected),
                                None => false,
                            };
                            if (size > 0 && size != actual) || !sha_ok {
                                let _ = std::fs::remove_file(&part);
                                let mut msg = ju(&display);
                                msg.extend_from_slice(&ju(
                                    " did not match its published hash; nothing was installed",
                                ));
                                error = Some(JavaError::ise(msg));
                            } else {
                                ok = true;
                            }
                        }
                    }
                }
            },
        }
        let requests: Vec<String> = match &server_handle {
            Some(s) => s.log.lock().map(|g| g.clone()).unwrap_or_default(),
            None => Vec::new(),
        };
        let exists = part.is_file();
        let mut out = String::from("{\"ok\":");
        out.push_str(if ok { "true" } else { "false" });
        out.push_str(",\"error\":");
        match &error {
            None => out.push_str("null"),
            Some(e) => out.push_str(&err_json_norm(e, &tmp_path, &tmp_uri, base.as_deref())),
        }
        let _ = write!(out, ",\"partExists\":{exists}");
        if exists {
            match sha256_file(&part) {
                Ok(sha) => {
                    out.push_str(",\"partSha256\":");
                    out.push_str(&escape_seam(&ju(&sha)));
                }
                Err(e) => {
                    out.push_str(",\"threw\":");
                    out.push_str(&err_json_norm(&e, &tmp_path, &tmp_uri, base.as_deref()));
                    out.push_str(",\"stdout\":\"\",\"stderr\":\"\"}");
                    return Ok(out);
                }
            }
        } else {
            out.push_str(",\"partSha256\":null");
        }
        let part_size = if exists {
            std::fs::metadata(&part)
                .map(|m| m.len() as i64)
                .unwrap_or(-1)
        } else {
            -1
        };
        let _ = write!(out, ",\"partSize\":{part_size}");
        out.push_str(",\"requests\":");
        out.push_str(&requests_json(&requests));
        out.push_str(",\"stdout\":\"\",\"stderr\":\"\"}");
        Ok(out)
    })();
    if let Some(handle) = server_handle.take() {
        let _ = handle.stop();
    }
    let _ = std::fs::remove_dir_all(&tmp);
    match result {
        Ok(s) => Ok(s),
        Err(Invalid(f)) => Ok(invalid_json(f)),
    }
}

// ---------------------------------------------------------------- verifyScenario

pub fn verify_scenario(scenario_json: String) -> Result<String, String> {
    let obj = match parse_scenario(&scenario_json) {
        Ok(o) => o,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let data = match opt_bytes(&obj, "dataBase64") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let sig = match opt_string(&obj, "sig") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let pub_key = match opt_string(&obj, "pub") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let official = match opt_bool(&obj, "official") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let sig_units = sig.as_ref().map(|s| ju(s));
    let pub_units: Option<JStr> = if official {
        Some(ju(OFFICIAL_PUBLIC_KEY))
    } else {
        pub_key.as_ref().map(|s| ju(s))
    };
    match verify_signature(data.as_deref(), sig_units.as_deref(), pub_units.as_deref()) {
        Ok(result) => Ok(format!("{{\"result\":{result},\"error\":null}}")),
        Err(e) => Ok(format!("{{\"result\":null,\"error\":{}}}", err_json(&e))),
    }
}

// ---------------------------------------------------------------- versionsScenario

pub fn versions_scenario(scenario_json: String) -> Result<String, String> {
    let obj = match parse_scenario(&scenario_json) {
        Ok(o) => o,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let a = match opt_string(&obj, "a") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let b = match opt_string(&obj, "b") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let min = match opt_string(&obj, "min") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let running = match opt_string(&obj, "running") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let a_u = a.as_ref().map(|s| ju(s));
    let b_u = b.as_ref().map(|s| ju(s));
    let min_u = min.as_ref().map(|s| ju(s));
    let run_u = running.as_ref().map(|s| ju(s));
    let mut out = String::from("{\"compare\":");
    match compare_versions(a_u.as_deref(), b_u.as_deref()) {
        Ok(v) => {
            let _ = write!(out, "{v}");
            out.push_str(",\"compareError\":null");
        }
        Err(e) => {
            out.push_str("null,\"compareError\":");
            out.push_str(&err_json(&e));
        }
    }
    out.push_str(",\"runs\":");
    match runs_on_version(min_u.as_deref(), run_u.as_deref()) {
        Ok(v) => {
            out.push_str(if v { "true" } else { "false" });
            out.push_str(",\"runsError\":null");
        }
        Err(e) => {
            out.push_str("null,\"runsError\":");
            out.push_str(&err_json(&e));
        }
    }
    out.push('}');
    Ok(out)
}

// ---------------------------------------------------------------- repoScenario

pub fn repo_scenario(scenario_json: String) -> Result<String, String> {
    let obj = match parse_scenario(&scenario_json) {
        Ok(o) => o,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let input = match opt_string(&obj, "input") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let url = match opt_string(&obj, "url") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let input_u = input.as_ref().map(|s| ju(s));
    let url_u = url.as_ref().map(|s| ju(s));
    let mut out = String::from("{\"resolve\":");
    match resolve_repo(input_u.as_deref()) {
        Ok(v) => {
            out.push_str(&escape_seam(&v));
            out.push_str(",\"resolveError\":null");
        }
        Err(e) => {
            out.push_str("null,\"resolveError\":");
            out.push_str(&err_json(&e));
        }
    }
    out.push_str(",\"label\":");
    out.push_str(&escape_opt(repo_label(url_u.as_deref()).as_deref()));
    out.push('}');
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_resolution_table() {
        let cases: &[(&str, &str, &str)] = &[
            // Verbatim branches: scheme, scheme-relative, absolute path.
            ("http://h/a/b/c", "/a/./b", "http://h/a/./b"),
            ("http://h/a/b/c", "/../a", "http://h/../a"),
            ("http://h/a/b/c", "http://h/./a", "http://h/./a"),
            ("http://h/a/b/c", "//h/a/./b", "http://h/a/./b"),
            // Fragment-only keeps base path and query.
            ("http://h/a/b/c", "#f", "http://h/a/b/c"),
            ("http://h/a/b/c?q=1", "#f", "http://h/a/b/c?q=1"),
            // Empty / query-only merge into the base path's directory.
            ("http://h/a/b/c", "", "http://h/a/b/"),
            ("http://h/a/b/c", "?x=1", "http://h/a/b/?x=1"),
            ("http://h/a", "", "http://h/"),
            ("http://h/a", "?x=1", "http://h/?x=1"),
            // Relative resolution with java.net.URI.normalize semantics.
            ("http://h/a/b/c", "..", "http://h/a/"),
            ("http://h/a/b/c", ".", "http://h/a/b/"),
            ("http://h/a/b/c", "a/..", "http://h/a/b/"),
            ("http://h/a/b/c", "../../..", "http://h/.."),
            ("http://h/a/b/c", "..//x", "http://h/a/x"),
            ("http://h/a/b/c", "a//b", "http://h/a/b/a/b"),
            ("http://h/a/b/c", "a/../..", "http://h/a/"),
            ("http://h/a/b/c", "a/../../b", "http://h/a/b"),
            ("http://h/a/b/c", "x/../y", "http://h/a/b/y"),
            ("http://h/a", "..", "http://h/.."),
            ("http://h/a", ".", "http://h/"),
            ("http://h/a", "a/..", "http://h/"),
            ("http://h/a", "../x?q", "http://h/../x?q"),
            ("http://h/a", "a//b", "http://h/a/b"),
            ("http://h/a", "a/../..", "http://h/.."),
        ];
        for (base, location, expected) in cases {
            let got = resolve_redirect(base, location).unwrap();
            assert_eq!(got, *expected, "base={base} location={location}");
        }
    }

    #[test]
    fn tls_handshake_with_injected_root() {
        let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
        let der = cert.cert.der().clone();
        let key =
            rustls::pki_types::PrivateKeyDer::try_from(cert.key_pair.serialize_der()).unwrap();
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![der.clone()], key)
            .unwrap();
        let config = Arc::new(config);
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept()
                && let Ok(connection) = rustls::ServerConnection::new(Arc::clone(&config))
            {
                let mut tls = rustls::StreamOwned::new(connection, stream);
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while find_bytes(&buf, b"\r\n\r\n").is_none() {
                    match tls.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let _ = tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
                let _ = tls.flush();
            }
        });
        set_test_roots(der.to_vec());
        let url = format!("https://127.0.0.1:{port}/secure");
        let (status, body) = http_get(&url, 60).unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, b"ok");
    }
}

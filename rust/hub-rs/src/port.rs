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
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::time::Duration;

// ---------------------------------------------------------------- Java-string helpers

/// A Java `String` as UTF-16 code units (lone surrogates preserved).
type JStr = Vec<u16>;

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

fn decode_java_utf8_lossy(bytes: &[u8]) -> JStr {
    String::from_utf8_lossy(bytes).encode_utf16().collect()
}

/// Strict UTF-8 decode; on failure the JDK `MalformedInputException` length.
fn decode_utf8_strict(bytes: &[u8]) -> Result<String, usize> {
    match std::str::from_utf8(bytes) {
        Ok(s) => Ok(s.to_string()),
        Err(e) => Err(e.error_len().unwrap_or(bytes.len() - e.valid_up_to())),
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
}

impl JavaError {
    fn new(class: &str, message: Option<String>) -> Self {
        JavaError {
            class: class.to_string(),
            message,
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
    if e.kind() == io::ErrorKind::NotFound {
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

/// `JsonPrimitive.getAsLong` on a JSON number: integral within range, else truncation/wrap
/// of the parsed decimal the way `LazilyParsedNumber.longValue` resolves it for plain inputs.
fn json_long(value: &Value) -> Option<i64> {
    let number = value.as_number()?;
    if let Some(i) = number.as_i64() {
        return Some(i);
    }
    if let Some(u) = number.as_u64() {
        return Some(u as i64);
    }
    let f = number.as_f64()?;
    if f.is_finite() && f == f.trunc() && (-9.0e18..=9.0e18).contains(&f) {
        Some(f as i64)
    } else {
        None
    }
}

fn opt_long(obj: &Map<String, Value>, name: &'static str) -> SResult<i64> {
    match obj.get(name) {
        None | Some(Value::Null) => Ok(0),
        Some(v) if v.is_number() => json_long(v).ok_or(Invalid(name)),
        Some(_) => Err(Invalid(name)),
    }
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
                Some(v) => json_long(v).ok_or(Invalid("server"))?,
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
            let (body, body_is_text) = match route.get("bodyBase64") {
                Some(Value::String(text)) => {
                    (b64_decode_str(text).map_err(|_| Invalid("server"))?, false)
                }
                _ => match route.get("body") {
                    Some(Value::String(text)) => (text.clone().into_bytes(), true),
                    _ => (Vec::new(), false),
                },
            };
            routes.push(SRoute {
                path,
                status,
                headers,
                body,
                body_is_text,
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
        respond(stream, 404, &[], b"not found");
        return;
    };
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
    if body.is_empty() && (route.status == 204 || route.status == 304) {
        let reason = reason_phrase(route.status);
        let mut head = format!("HTTP/1.1 {} {reason}\r\n", route.status);
        for (k, v) in &headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.flush();
        return;
    }
    respond(stream, route.status, &headers, &body);
}

fn respond(stream: &mut TcpStream, status: i64, headers: &[(String, String)], body: &[u8]) {
    let reason = reason_phrase(status);
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str(&format!("Content-length: {}\r\n\r\n", body.len()));
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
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
    host: String,
    port: u16,
    path: String,
    query: Option<String>,
}

fn is_uri_illegal(u: u16) -> bool {
    u <= 0x20
        || u == 0x7F
        || matches!(
            u,
            0x22 | 0x3C | 0x3E | 0x5C | 0x5E | 0x60 | 0x7B | 0x7C | 0x7D
        )
}

/// Parses an absolute URI the way the recorded cases need: scheme/authority/path/query split
/// plus the JDK's illegal-character error texts (unit indices).
fn parse_url(url: &str) -> Result<UrlParts, JavaError> {
    let units = ju(url);
    // Scheme scan: a scheme is present only when valid scheme characters are followed by ':'.
    let mut i = 0;
    while i < units.len() {
        let c = units[i];
        let is_scheme_char = (c >= b'a' as u16 && c <= b'z' as u16)
            || (c >= b'A' as u16 && c <= b'Z' as u16)
            || (c >= b'0' as u16 && c <= b'9' as u16)
            || matches!(c, 0x2B | 0x2D | 0x2E);
        if !is_scheme_char {
            break;
        }
        i += 1;
    }
    let first_is_letter = units.first().is_some_and(|&c| {
        (c >= b'a' as u16 && c <= b'z' as u16) || (c >= b'A' as u16 && c <= b'Z' as u16)
    });
    let (scheme, rest_start) =
        if i > 0 && first_is_letter && i < units.len() && units[i] == b':' as u16 {
            let raw: String = units[..i].iter().map(|&u| u as u8 as char).collect();
            (raw.to_ascii_lowercase(), i + 1)
        } else {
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
    let mut j = authority_end.min(units.len());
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
    for (idx, &u) in units.iter().enumerate() {
        if is_uri_illegal(u) {
            let component = if idx < rest_start {
                "scheme name"
            } else if auth_start != usize::MAX && idx >= auth_start && idx < authority_end {
                "authority"
            } else if idx >= frag_start {
                "fragment"
            } else if idx >= query_start {
                "query"
            } else {
                "path"
            };
            return Err(JavaError::iae(format!(
                "Illegal character in {component} at index {idx}: {url}"
            )));
        }
    }
    let rest: String = units[rest_start..]
        .iter()
        .map(|&u| char::from_u32(u32::from(u)).unwrap_or('\u{FFFD}'))
        .collect();
    let (authority, after_auth) = if let Some(stripped) = rest.strip_prefix("//") {
        let end = stripped.find(['/', '?', '#']).unwrap_or(stripped.len());
        (stripped[..end].to_string(), &stripped[end..])
    } else {
        (String::new(), rest.as_str())
    };
    let path_end = after_auth.find(['?', '#']).unwrap_or(after_auth.len());
    let path = after_auth[..path_end].to_string();
    let query = if after_auth[path_end..].starts_with('?') {
        let q = &after_auth[path_end + 1..];
        Some(q.split('#').next().unwrap_or("").to_string())
    } else {
        None
    };
    // Host/port from the authority (userinfo dropped).
    let hostport = authority.rsplit('@').next().unwrap_or("");
    let (host, port) = parse_host_port(hostport, &scheme);
    Ok(UrlParts {
        scheme,
        authority,
        host,
        port,
        path,
        query,
    })
}

fn parse_host_port(hostport: &str, scheme: &str) -> (String, u16) {
    let default_port = if scheme == "https" { 443 } else { 80 };
    if let Some(rest) = hostport.strip_prefix('[')
        && let Some(end) = rest.find(']')
    {
        let host = rest[..end].to_string();
        let port = rest[end + 1..]
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(default_port);
        return (host, port);
    }
    match hostport.rfind(':') {
        Some(at) => {
            let port_text = &hostport[at + 1..];
            if !port_text.is_empty() && port_text.bytes().all(|b| b.is_ascii_digit()) {
                let port = port_text.parse::<u32>().unwrap_or(0);
                if port <= 65535 {
                    return (hostport[..at].to_string(), port as u16);
                }
            }
            (hostport.to_string(), default_port)
        }
        None => (hostport.to_string(), default_port),
    }
}

fn scheme_of(url: &str) -> String {
    match parse_url(url) {
        Ok(parts) => parts.scheme,
        Err(_) => String::new(),
    }
}

/// RFC 3986 dot-segment removal.
fn remove_dot_segments(path: &str) -> String {
    let mut input = path.to_string();
    let mut output = String::new();
    while !input.is_empty() {
        if let Some(rest) = input.strip_prefix("../") {
            input = rest.to_string();
        } else if let Some(rest) = input.strip_prefix("./") {
            input = rest.to_string();
        } else if let Some(rest) = input.strip_prefix("/./") {
            input = format!("/{rest}");
        } else if input == "/." {
            input = "/".to_string();
        } else if let Some(rest) = input.strip_prefix("/../") {
            input = format!("/{rest}");
            pop_last_segment(&mut output);
        } else if input == "/.." {
            input = "/".to_string();
            pop_last_segment(&mut output);
        } else if input == "." || input == ".." {
            input.clear();
        } else {
            let start = if input.starts_with('/') { 1 } else { 0 };
            let end = match input[start..].find('/') {
                Some(at) => start + at,
                None => input.len(),
            };
            output.push_str(&input[..end]);
            input = input[end..].to_string();
        }
    }
    output
}

fn pop_last_segment(output: &mut String) {
    match output.rfind('/') {
        Some(at) => output.truncate(at),
        None => output.clear(),
    }
}

/// JDK `HttpClient` redirect resolution, including its query-only/empty merge quirk.
fn resolve_redirect(base_url: &str, location: &str) -> Result<String, JavaError> {
    let base = parse_url(base_url)?;
    if location.starts_with("//") {
        return Ok(format!("{}:{location}", base.scheme));
    }
    if location.len() >= 2 {
        let idx = location.find(':').unwrap_or(usize::MAX);
        if idx != usize::MAX && idx > 0 {
            let candidate = &location[..idx];
            let first_ok = candidate
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic());
            let rest_ok = candidate
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
            if first_ok && rest_ok {
                parse_url(location)?; // validate illegal characters like URI.create
                return Ok(location.to_string());
            }
        }
    }
    let parent = match base.path.rfind('/') {
        Some(at) => &base.path[..=at],
        None => "",
    };
    let authority = &base.authority;
    let origin = format!("{}://{authority}", base.scheme);
    if let Some(rest) = location.strip_prefix('/') {
        let _ = rest;
        let (path_part, query_part) = split_query(location);
        let normalized = remove_dot_segments(path_part);
        return Ok(match query_part {
            Some(q) => format!("{origin}{normalized}?{q}"),
            None => format!("{origin}{normalized}"),
        });
    }
    if location.starts_with('?') || location.is_empty() || location.starts_with('#') {
        let loc = location.split('#').next().unwrap_or("");
        return Ok(format!("{origin}{parent}{loc}"));
    }
    let (path_part, query_part) = split_query(location);
    let merged = format!("{parent}{path_part}");
    let normalized = remove_dot_segments(&merged);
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
        io::ErrorKind::TimedOut => JavaError::new(
            "java.net.http.HttpConnectTimeoutException",
            Some("HTTP connect timed out".to_string()),
        ),
        _ => JavaError::new("java.net.ConnectException", Some(io_reason(e))),
    }
}

fn resolve_host(host: &str, port: u16) -> Result<Vec<SocketAddr>, JavaError> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    match (host, port).to_socket_addrs() {
        Ok(iter) => {
            let addrs: Vec<SocketAddr> = iter.collect();
            if addrs.is_empty() {
                Err(JavaError::new("java.net.ConnectException", None))
            } else {
                Ok(addrs)
            }
        }
        Err(_) => Err(JavaError::new("java.net.ConnectException", None)),
    }
}

fn read_head(stream: &mut TcpStream) -> Result<Vec<u8>, JavaError> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if let Some(at) = find_bytes(&buffer, b"\r\n\r\n") {
            buffer.truncate(at + 4);
            return Ok(buffer);
        }
        if buffer.len() > 1 << 20 {
            return Err(JavaError::io("HTTP response too large".to_string()));
        }
        match stream.read(&mut chunk) {
            Ok(0) => {
                return Err(JavaError::io(
                    "HTTP response stream ended abruptly".to_string(),
                ));
            }
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
            Err(e) => return Err(JavaError::io(io_reason(&e))),
        }
    }
}

fn read_exact_into(stream: &mut TcpStream, want: usize, already: &[u8]) -> Vec<u8> {
    let mut body = already.to_vec();
    let mut chunk = [0u8; 8192];
    while body.len() < want {
        let take = (want - body.len()).min(chunk.len());
        match stream.read(&mut chunk[..take]) {
            Ok(0) => break,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }
    body
}

fn read_chunked(stream: &mut TcpStream, already: &[u8]) -> Vec<u8> {
    let mut pending: Vec<u8> = already.to_vec();
    let mut body = Vec::new();
    loop {
        // Read one line for the chunk size.
        let size_end = loop {
            if let Some(at) = find_bytes(&pending, b"\r\n") {
                break Some(at);
            }
            let mut chunk = [0u8; 4096];
            match stream.read(&mut chunk) {
                Ok(0) => break None,
                Ok(n) => pending.extend_from_slice(&chunk[..n]),
                Err(_) => break None,
            }
        };
        let Some(at) = size_end else { break };
        let size_text = String::from_utf8_lossy(&pending[..at]).trim().to_string();
        let size =
            usize::from_str_radix(size_text.split(';').next().unwrap_or("0"), 16).unwrap_or(0);
        pending.drain(..at + 2);
        if size == 0 {
            break;
        }
        while pending.len() < size + 2 {
            let mut chunk = [0u8; 4096];
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => pending.extend_from_slice(&chunk[..n]),
                Err(_) => break,
            }
        }
        let take = size.min(pending.len());
        body.extend_from_slice(&pending[..take]);
        pending.drain(..take.min(pending.len()));
        if pending.len() >= 2 {
            pending.drain(..2);
        }
    }
    body
}

type ResponseParts = (u16, Vec<(String, String)>, Vec<u8>);
fn read_response(stream: &mut TcpStream, leftover: &[u8]) -> Result<ResponseParts, JavaError> {
    let head = read_head(stream)?;
    let head_text = String::from_utf8_lossy(&head).into_owned();
    let mut lines = head_text.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|t| t.parse().ok())
        .ok_or_else(|| JavaError::io("Invalid HTTP response".to_string()))?;
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some(at) = line.find(':') {
            headers.push((
                line[..at].trim().to_ascii_lowercase(),
                line[at + 1..]
                    .trim_matches(|c| c == ' ' || c == '\t')
                    .to_string(),
            ));
        }
    }
    if status == 204 || status == 304 {
        return Ok((status, headers, Vec::new()));
    }
    let is_chunked = headers
        .iter()
        .any(|(k, v)| k == "transfer-encoding" && v.to_ascii_lowercase().contains("chunked"));
    let body = if is_chunked {
        read_chunked(stream, leftover)
    } else if let Some((_, value)) = headers.iter().find(|(k, _)| k == "content-length") {
        let want: usize = value.trim().parse().unwrap_or(0);
        read_exact_into(stream, want, leftover)
    } else {
        let mut body = leftover.to_vec();
        let mut chunk = [0u8; 8192];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => body.extend_from_slice(&chunk[..n]),
                Err(_) => break,
            }
        }
        body
    };
    Ok((status, headers, body))
}

fn http_plain_once(parts: &UrlParts) -> Result<ResponseParts, JavaError> {
    let addrs = resolve_host(&parts.host, parts.port)?;
    let target_path = if parts.path.is_empty() {
        "/".to_string()
    } else {
        parts.path.clone()
    };
    let target = match &parts.query {
        Some(q) => format!("{target_path}?{q}"),
        None => target_path,
    };
    let host_header = if parts.host.contains(':') {
        format!("[{}]:{}", parts.host, parts.port)
    } else if parts.port == 80 {
        parts.host.clone()
    } else {
        format!("{}:{}", parts.host, parts.port)
    };
    let mut last_err: Option<JavaError> = None;
    for addr in &addrs {
        match TcpStream::connect_timeout(addr, Duration::from_secs(15)) {
            Ok(mut stream) => {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
                let _ = stream.set_nodelay(true);
                let request = format!(
                    "GET {target} HTTP/1.1\r\nHost: {host_header}\r\nUser-Agent: VitaLite-Hub\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n"
                );
                if let Err(e) = stream.write_all(request.as_bytes()) {
                    return Err(JavaError::io(io_reason(&e)));
                }
                return read_response(&mut stream, &[]);
            }
            Err(e) => last_err = Some(connect_error(&e)),
        }
    }
    Err(last_err.unwrap_or_else(|| JavaError::new("java.net.ConnectException", None)))
}

#[allow(deprecated)]
static TLS_PROVIDER: LazyLock<()> = LazyLock::new(|| {
    let _ = rustls::crypto::ring::default_provider().install_default();
});

fn ensure_tls_provider() {
    LazyLock::force(&TLS_PROVIDER);
}

fn https_once(url: &str, parts: &UrlParts) -> Result<ResponseParts, JavaError> {
    ensure_tls_provider();
    if parts.host.parse::<IpAddr>().is_err() {
        resolve_host(&parts.host, parts.port)?;
    }
    let agent = ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_global(Some(Duration::from_secs(60)))
            .build(),
    );
    match agent
        .get(url)
        .header("User-Agent", "VitaLite-Hub")
        .header("Cache-Control", "no-cache")
        .call()
    {
        Ok(mut response) => {
            let status = response.status().as_u16();
            let headers: Vec<(String, String)> = response
                .headers()
                .iter()
                .map(|(k, v)| {
                    (
                        k.as_str().to_ascii_lowercase(),
                        v.to_str().unwrap_or("").to_string(),
                    )
                })
                .collect();
            match response.body_mut().read_to_vec() {
                Ok(body) => Ok((status, headers, body)),
                Err(e) => Err(JavaError::io(format!("{e}"))),
            }
        }
        Err(ureq::Error::Io(e)) => Err(connect_error(&e)),
        Err(e) => Err(JavaError::io(format!("{e}"))),
    }
}

fn send_once(url: &str) -> Result<ResponseParts, JavaError> {
    let parts = parse_url(url)?;
    match parts.scheme.as_str() {
        "http" => http_plain_once(&parts),
        "https" => https_once(url, &parts),
        "" => Err(JavaError::iae("URI with undefined scheme".to_string())),
        other => Err(JavaError::iae(format!("invalid URI scheme {other}"))),
    }
}

/// One GET with JDK `Redirect.NORMAL` semantics; returns the final status and body.
fn http_get(url: &str) -> Result<(u16, Vec<u8>), JavaError> {
    let mut current = url.to_string();
    let mut follows = 0usize;
    loop {
        let (status, headers, body) = send_once(&current)?;
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let location = headers
                .iter()
                .find(|(k, _)| k == "location")
                .map(|(_, v)| v.clone());
            let Some(location) = location else {
                return Err(JavaError::io(
                    "java.io.IOException: Invalid redirection".to_string(),
                ));
            };
            if follows >= 4 {
                return Ok((status, body));
            }
            let next = resolve_redirect(&current, &location)?;
            if scheme_of(&current) == "https" && scheme_of(&next) == "http" {
                return Ok((status, body));
            }
            current = next;
            follows += 1;
            continue;
        }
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
    let decoded = percent_decode(&parts.path);
    if !parts.authority.is_empty() {
        let full = format!("\\\\{}{}", parts.authority, decoded);
        for (idx, ch) in full.chars().enumerate() {
            let bad = matches!(ch, '*' | '?' | '"' | '<' | '>' | '|')
                || (ch == ':'
                    && !(idx == 1 && full.chars().next().is_some_and(|f| f.is_ascii_alphabetic())));
            if bad {
                let unit_idx: usize = full[..full
                    .char_indices()
                    .nth(idx)
                    .map(|(b, _)| b)
                    .unwrap_or(full.len())]
                    .encode_utf16()
                    .count();
                return Err(JavaError::new(
                    "java.nio.file.InvalidPathException",
                    Some(format!(
                        "Illegal character [{ch}] in path at index {unit_idx}: {full}"
                    )),
                ));
            }
        }
        return Ok(PathBuf::from(full));
    }
    let bytes = decoded.as_bytes();
    let is_drive =
        bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':';
    let without_lead = if is_drive {
        &decoded[1..]
    } else {
        &decoded[..]
    };
    Ok(PathBuf::from(without_lead.replace('/', "\\")))
}

fn read_downloaded_file(path: &Path) -> Result<Vec<u8>, JavaError> {
    std::fs::read(path).map_err(|e| fs_error(path, &e))
}

/// `HubFetcher`'s byte download: `file:` reads, otherwise HTTP with a 200 check.
fn download_bytes(url: &str) -> Result<Vec<u8>, JavaError> {
    if let Some(stripped) = url.strip_prefix("file:") {
        let _ = stripped;
        let path = file_url_path(url)?;
        return read_downloaded_file(&path);
    }
    let (status, body) = http_get(url)?;
    if status != 200 {
        return Err(JavaError::io(format!("HTTP {status}")));
    }
    Ok(body)
}

/// `HubFetcher.download(url, file)`: creates parent directories, then copies.
pub fn download_to_file(url: &str, file: &Path) -> Result<(), JavaError> {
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
    let bytes = download_bytes(url)?;
    std::fs::write(file, &bytes).map_err(|e| fs_error(file, &e))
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
    name: JStr,
    after_value: bool,
    index: usize,
    after_element: bool,
}

struct Reader {
    chars: Vec<u16>,
    pos: usize,
    line: usize,
    line_start: i64,
    frames: Vec<Frame>,
    peeked: Option<Token>,
}

impl Reader {
    fn new(chars: Vec<u16>) -> Self {
        Reader {
            chars,
            pos: 0,
            line: 1,
            line_start: -1,
            frames: Vec::new(),
            peeked: None,
        }
    }

    fn column(&self) -> i64 {
        self.pos as i64 - self.line_start
    }

    fn path_string(&self) -> JStr {
        let mut path = ju("$");
        for frame in &self.frames {
            match frame.kind {
                FrameKind::Obj => {
                    path.push(b'.' as u16);
                    path.extend_from_slice(&frame.name);
                }
                FrameKind::Map => path.push(b'.' as u16),
                FrameKind::Arr => path.extend_from_slice(&ju(&format!("[{}]", frame.index))),
            }
        }
        path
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

    fn skip_ws_comments(&mut self) {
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
                        while self.pos < self.chars.len() {
                            if self.chars[self.pos] == b'*' as u16
                                && self.chars.get(self.pos + 1) == Some(&(b'/' as u16))
                            {
                                self.consume();
                                self.consume();
                                break;
                            }
                            self.consume();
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
    }

    fn literal_end(&self, start: usize) -> usize {
        let mut end = start;
        while end < self.chars.len() {
            let c = self.chars[end];
            if c <= 0x20 || matches!(c, 0x2C | 0x3A | 0x7B | 0x7D | 0x5B | 0x5D | 0x2F | 0x23) {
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
            self.skip_ws_comments();
            if self.pos >= self.chars.len() {
                return Err(self.err_eof());
            }
            if self.chars[self.pos] == b':' as u16 {
                self.consume();
            } else {
                self.consume();
                return Err(self.err_malformed("Expected ':'"));
            }
        }
        self.skip_ws_comments();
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
            _ if matches!(c, 0x7D | 0x5D | 0x3A | 0x2C | 0x2F) => {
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
                            return Err(self.err_eof());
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
                Ok(None)
            }
            Token::Bool(_) => Err(self.err_ise("Expected a long but was BOOLEAN")),
            Token::BeginObject => Err(self.err_ise("Expected a long but was BEGIN_OBJECT")),
            Token::BeginArray => Err(self.err_ise("Expected a long but was BEGIN_ARRAY")),
            Token::EndDoc => Err(self.err_eof()),
            Token::Number(text) => {
                self.clear_peek();
                Ok(Some(self.parse_long_here(&text)?))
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
                Ok(None)
            }
            Token::Bool(b) => {
                self.clear_peek();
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
            name: Vec::new(),
            after_value: false,
            index: 0,
            after_element: false,
        });
    }

    fn is_name_start(c: u16) -> bool {
        c == b'"' as u16
            || c == b'\'' as u16
            || !(c <= 0x20 || matches!(c, 0x2C | 0x3A | 0x7B | 0x7D | 0x5B | 0x5D | 0x2F | 0x23))
    }

    fn read_name(&mut self) -> GResult<JStr> {
        let token = self.peek_value(Ctx::Name)?;
        match token {
            Token::BeginObject | Token::BeginArray | Token::EndDoc => {
                Err(self.err_malformed("Expected name"))
            }
            _ => self.token_text(),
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
            self.skip_ws_comments();
            if self.pos >= self.chars.len() {
                return Err(self.err_eof());
            }
            let c = self.chars[self.pos];
            if c == b',' as u16 {
                self.consume();
                self.skip_ws_comments();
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
                    frame.name = name.clone();
                    frame.after_value = false;
                }
                return Ok(Some(name));
            }
            if c == b'}' as u16 {
                self.consume();
                self.frames.pop();
                return Ok(None);
            }
            self.consume();
            return Err(self.err_malformed("Unterminated object"));
        }
        self.skip_ws_comments();
        if self.pos >= self.chars.len() {
            return Err(self.err_eof());
        }
        let c = self.chars[self.pos];
        if c == b'}' as u16 {
            self.consume();
            self.frames.pop();
            return Ok(None);
        }
        if !Self::is_name_start(c) {
            return Err(self.err_malformed("Expected name"));
        }
        let name = self.read_name()?;
        if let Some(frame) = self.frames.last_mut() {
            frame.name = name.clone();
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
    }

    fn array_next(&mut self) -> GResult<ArrayStep> {
        loop {
            self.skip_ws_comments();
            if self.pos >= self.chars.len() {
                return Err(self.err_eof());
            }
            let after_element = self.frames.last().is_some_and(|f| f.after_element);
            let c = self.chars[self.pos];
            if after_element {
                if c == b',' as u16 {
                    self.consume();
                    if let Some(frame) = self.frames.last_mut() {
                        frame.after_element = false;
                    }
                    continue;
                }
                if c == b']' as u16 {
                    self.consume();
                    self.frames.pop();
                    return Ok(ArrayStep::End);
                }
                self.consume();
                return Err(self.err_malformed("Unterminated array"));
            }
            if c == b']' as u16 {
                self.consume();
                self.frames.pop();
                return Ok(ArrayStep::End);
            }
            if c == b',' as u16 {
                self.consume();
                if let Some(frame) = self.frames.last_mut() {
                    frame.index += 1;
                }
                return Ok(ArrayStep::NullElem);
            }
            return Ok(ArrayStep::Elem);
        }
    }

    fn array_elem_done(&mut self) {
        if let Some(frame) = self.frames.last_mut() {
            frame.index += 1;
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
                ArrayStep::NullElem => out.push(None),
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
        let token = self.peek_value(ctx)?;
        match token {
            Token::Str(_) => {
                self.token_text()?;
            }
            Token::Number(_) | Token::Bool(_) | Token::NullLit => {
                self.clear_peek();
            }
            Token::Unquoted(_) => {
                self.token_text()?;
            }
            Token::BeginArray => {
                self.clear_peek();
                self.array_begin();
                loop {
                    match self.array_next()? {
                        ArrayStep::End => break,
                        ArrayStep::NullElem => continue,
                        ArrayStep::Elem => {
                            self.skip_value(Ctx::ArrayElem)?;
                            self.array_elem_done();
                        }
                    }
                }
            }
            Token::BeginObject => {
                self.clear_peek();
                self.push_frame(FrameKind::Obj);
                self.object_fields(|r, _name| r.skip_value(Ctx::AfterColon))?;
            }
            _ => {}
        }
        Ok(())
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
        if !(b'0' as u16..=b'9' as u16).contains(&d) {
            return None;
        }
        acc = acc * 10 + (d - b'0' as u16) as i128;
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
    name: Option<JStr>,
    sequence: i64,
    plugins: Option<Vec<Option<Plugin>>>,
}

#[derive(Clone, Debug)]
pub struct Plugin {
    id: Option<JStr>,
    name: Option<JStr>,
    author: Option<JStr>,
    description: Option<JStr>,
    tags: Option<Vec<Option<JStr>>>,
    version: Option<JStr>,
    min_vita: Option<JStr>,
    requires: Option<Vec<Option<JStr>>>,
    url: Option<JStr>,
    sha256: Option<JStr>,
    size: i64,
    source: Option<JStr>,
    readme: Option<JStr>,
    icon: Option<JStr>,
    icon_sha256: Option<JStr>,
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
struct Repo {
    url: Option<JStr>,
    official: bool,
    enabled: bool,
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
struct Installed {
    id: Option<JStr>,
    repo: Option<JStr>,
    version: Option<JStr>,
    sha256: Option<JStr>,
    file: Option<JStr>,
    requires: Option<Vec<Option<JStr>>>,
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
    repos: Vec<Repo>,
    #[allow(dead_code)]
    installed: Vec<(JStr, Option<Installed>)>,
    sequences: Vec<(JStr, Option<i64>)>,
    #[allow(dead_code)]
    pending: Vec<Option<JStr>>,
    warned: bool,
    dir: PathBuf,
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
            if let Err(e) = std::fs::write(&temporary, encode_units_utf8(&self.pretty())) {
                log.push(save_line(&file, &fs_error(&temporary, &e)));
                return;
            }
            if let Err(e) = std::fs::rename(&temporary, &file) {
                log.push(save_line(&file, &fs_error(&file, &e)));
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
        || class == "java.net.http.HttpConnectTimeoutException"
        || class == "java.net.http.HttpTimeoutException"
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
) -> FetchOutcome {
    let mut failure: Option<JStr> = None;
    // Fresh attempt.
    match download_bytes(url) {
        Ok(bytes) => {
            let signature = if official {
                match download_bytes(&format!("{url}.sig")) {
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

/// Strict DER `SEQUENCE { INTEGER r, INTEGER s }` to fixed-width big-endian scalars.
fn parse_der_rs(der: &[u8], field_len: usize) -> Option<(Vec<u8>, Vec<u8>)> {
    fn conv(b: &[u8], field_len: usize) -> Option<Vec<u8>> {
        if b.is_empty() || b[0] & 0x80 != 0 {
            return None;
        }
        let mut v = b;
        if v.len() > 1 && v[0] == 0 {
            v = &v[1..];
        }
        if v[0] == 0 || v.len() > field_len {
            return None;
        }
        let mut out = vec![0u8; field_len - v.len()];
        out.extend_from_slice(v);
        Some(out)
    }
    let (outer, rest) = read_tlv(der, 0x30)?;
    if !rest.is_empty() {
        return None;
    }
    let (r_bytes, rest1) = read_tlv(outer, 0x02)?;
    let (s_bytes, rest2) = read_tlv(rest1, 0x02)?;
    if !rest2.is_empty() {
        return None;
    }
    Some((conv(r_bytes, field_len)?, conv(s_bytes, field_len)?))
}

fn ecdsa_verify(curve: &Curve, point: &[u8], data: &[u8], sig_der: &[u8]) -> bool {
    use p192::ecdsa::signature::Verifier as _;
    match curve {
        Curve::P256 => {
            let Ok(enc) = p256::EncodedPoint::from_bytes(point) else {
                return false;
            };
            let Ok(vk) = p256::ecdsa::VerifyingKey::from_encoded_point(&enc) else {
                return false;
            };
            let Ok(sg) = p256::ecdsa::Signature::from_der(sig_der) else {
                return false;
            };
            vk.verify(data, &sg).is_ok()
        }
        Curve::P384 => {
            use ecdsa::hazmat::VerifyPrimitive as _;
            use elliptic_curve::sec1::FromEncodedPoint as _;
            let Ok(enc) = p384::EncodedPoint::from_bytes(point) else {
                return false;
            };
            let Some(affine) = p384::AffinePoint::from_encoded_point(&enc).into_option() else {
                return false;
            };
            let Some((r, s)) = parse_der_rs(sig_der, 48) else {
                return false;
            };
            let mut fixed = Vec::with_capacity(96);
            fixed.extend_from_slice(&r);
            fixed.extend_from_slice(&s);
            let Ok(sg) = p384::ecdsa::Signature::from_slice(&fixed) else {
                return false;
            };
            let digest = Sha256::digest(data);
            let mut z = p384::FieldBytes::default();
            z[16..].copy_from_slice(&digest);
            affine.verify_prehashed(&z, &sg).is_ok()
        }
        Curve::P521 => {
            use ecdsa::hazmat::VerifyPrimitive as _;
            use elliptic_curve::sec1::FromEncodedPoint as _;
            let Ok(enc) = p521::EncodedPoint::from_bytes(point) else {
                return false;
            };
            let Some(affine) = p521::AffinePoint::from_encoded_point(&enc).into_option() else {
                return false;
            };
            let Some((r, s)) = parse_der_rs(sig_der, 66) else {
                return false;
            };
            let mut fixed = Vec::with_capacity(132);
            fixed.extend_from_slice(&r);
            fixed.extend_from_slice(&s);
            let Ok(sg) = p521::ecdsa::Signature::from_slice(&fixed) else {
                return false;
            };
            let digest = Sha256::digest(data);
            let mut z = p521::FieldBytes::default();
            z[34..].copy_from_slice(&digest);
            affine.verify_prehashed(&z, &sg).is_ok()
        }
        Curve::K256 => {
            let Ok(enc) = k256::EncodedPoint::from_bytes(point) else {
                return false;
            };
            let Ok(vk) = k256::ecdsa::VerifyingKey::from_encoded_point(&enc) else {
                return false;
            };
            let Ok(sg) = k256::ecdsa::Signature::from_der(sig_der) else {
                return false;
            };
            vk.verify(data, &sg).is_ok()
        }
        Curve::P192 => {
            use ecdsa::hazmat::VerifyPrimitive as _;
            use elliptic_curve::sec1::FromEncodedPoint as _;
            let Ok(enc) = p192::EncodedPoint::from_bytes(point) else {
                return false;
            };
            let Some(affine) = p192::AffinePoint::from_encoded_point(&enc).into_option() else {
                return false;
            };
            let Some((r, s)) = parse_der_rs(sig_der, 24) else {
                return false;
            };
            let mut fixed = Vec::with_capacity(48);
            fixed.extend_from_slice(&r);
            fixed.extend_from_slice(&s);
            let Ok(sg) = p192::ecdsa::Signature::from_slice(&fixed) else {
                return false;
            };
            let digest = Sha256::digest(data);
            let mut z = p192::FieldBytes::default();
            z.copy_from_slice(&digest[..24]);
            affine.verify_prehashed(&z, &sg).is_ok()
        }
        Curve::P224 => {
            use ecdsa::hazmat::VerifyPrimitive as _;
            use elliptic_curve::sec1::FromEncodedPoint as _;
            let Ok(enc) = p224::EncodedPoint::from_bytes(point) else {
                return false;
            };
            let Some(affine) = p224::AffinePoint::from_encoded_point(&enc).into_option() else {
                return false;
            };
            let Some((r, s)) = parse_der_rs(sig_der, 28) else {
                return false;
            };
            let mut fixed = Vec::with_capacity(56);
            fixed.extend_from_slice(&r);
            fixed.extend_from_slice(&s);
            let Ok(sg) = p224::ecdsa::Signature::from_slice(&fixed) else {
                return false;
            };
            let digest = Sha256::digest(data);
            let mut z = p224::FieldBytes::default();
            z.copy_from_slice(&digest[..28]);
            affine.verify_prehashed(&z, &sg).is_ok()
        }
    }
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
    let digit_end = part
        .iter()
        .position(|&c| !(b'0' as u16..=b'9' as u16).contains(&c))
        .unwrap_or(part.len());
    let digits = &part[..digit_end];
    if digits.is_empty() {
        return Ok(0);
    }
    let mut acc: i128 = 0;
    for &d in digits {
        acc = acc * 10 + (d - b'0' as u16) as i128;
        if acc > i64::MAX as i128 {
            let text: String = digits
                .iter()
                .map(|&u| char::from_u32(u32::from(u)).unwrap_or('\u{FFFD}'))
                .collect();
            return Err(JavaError::new(
                "java.lang.NumberFormatException",
                Some(format!("For input string: \"{text}\"")),
            ));
        }
    }
    Ok(acc as i64)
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

fn strip_trailing_slashes(text: &[u16]) -> &[u16] {
    let mut end = text.len();
    while end > 0 && text[end - 1] == b'/' as u16 {
        end -= 1;
    }
    &text[..end]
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
        if is_owner_repo(stripped) {
            return resolve_repo_inner(stripped);
        }
    }
    if starts_with_units(text, "https://") || starts_with_units(text, "file:") {
        let json_suffix = ju(".json");
        if text.len() >= json_suffix.len()
            && text[text.len() - json_suffix.len()..] == json_suffix[..]
        {
            return Ok(text.to_vec());
        }
        let mut out = strip_trailing_slashes(text).to_vec();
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

fn stderr_text(_log: &[JStr], _tmp_path: &str, _tmp_uri: &str, _base: Option<&str>) -> String {
    String::new()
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
        if body_bytes.is_some() || sig_bytes.is_some() {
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
        let outcome = fetch_manifest(&url, official, &cache, &mut state, &mut log);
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
    let id = match opt_string(&obj, "id") {
        Ok(v) => v,
        Err(Invalid(f)) => return Ok(invalid_json(f)),
    };
    let Some(id) =
        id.filter(|s| !s.is_empty() && !s.contains('/') && !s.contains('\\') && !s.contains(".."))
    else {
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
        if let Some(bytes) = &body_bytes {
            std::fs::write(tmp.join("remote.bin"), bytes).map_err(|_| Invalid("scenario"))?;
        }
        let url = substitute_url(&url_template, base.as_deref(), &tmp_uri)?;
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
            Ok(true) => match download_to_file(&url, &part) {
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

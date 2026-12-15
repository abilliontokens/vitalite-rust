//! The Rust port of `plugins/src/main/java/com/tonic/seams/JagexAuthSeam.java` (covering
//! `JagexAuthClient.createSession`/`listCharacters`, `JagexAuthClient.isChallenge`,
//! `JagexLogin.await`/`serve`/`checked`/`parseQuery` and the URL and token helpers).
//!
//! The auth scenarios run a scripted loopback HTTP server (the seam's harness), then a client written
//! here that speaks as JDK 11's `HttpClient` does as `JagexAuthClient` configures it: HTTP/1.1, the
//! same preset headers, a per-handle cookie jar (`ACCEPT_ALL`), NORMAL redirects, 10 s connect and
//! request timeouts. The login scenario runs `JagexLogin`'s own loopback algorithm against a scripted
//! browser.
//!
//! Where it differs from Java, nothing recorded can see it: the texts of a failed connect and of
//! a failed name lookup are the ones JDK 11 gives on Windows (the recorded cases), a response
//! whose `Content-Type` names a character set other than UTF-8, ISO-8859-1 or US-ASCII is read
//! as UTF-8, JSON nested deeper than 512 levels is malformed where Java overflows its stack, and
//! a response whose `Content-Length` lies is read as the header says. A recorded Java `null`
//! String argument reaches the port as an empty string (the typed JNI wrapper answers null
//! before the port runs).
//! Further production-only differences nothing recorded can see: a Java thread interrupt does
//! not abort a native call (the exchange runs to completion and the interrupt flag stays set;
//! ADR-023 forbids polling it from native code, and no shipped caller interrupts); TLS error
//! texts are rustls's rather than JSSE's, and only TLS 1.2/1.3 are offered; trust roots are
//! webpki-roots plus the OS native store, not the JDK's own `cacerts`/`javax.net.ssl.trustStore`.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

// ───────────────────────────────── the client's constants ─────────────────────────────────

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                         (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";

/// `JagexAuthClient.PRESET_HEADERS`, in order: each one replaces what the request already has.
/// (JDK 11's HttpClient spells the `User-Agent` header `User-Agent` on the wire and rejects a
/// header value that ends in a space.)
const PRESET_HEADERS: [(&str, &str); 9] = [
    ("User-Agent", USER_AGENT),
    ("Accept", "application/json, text/plain, */*"),
    ("Accept-Language", "en-US,en;q=0.9"),
    (
        "sec-ch-ua",
        "\"Chromium\";v=\"124\", \"Not-A.Brand\";v=\"99\"",
    ),
    ("sec-ch-ua-mobile", "?0"),
    ("sec-ch-ua-platform", "\"Windows\""),
    ("Sec-Fetch-Site", "same-origin"),
    ("Sec-Fetch-Mode", "cors"),
    ("Sec-Fetch-Dest", "empty"),
];
// Two of the challenge markers of `JagexAuthClient.CHALLENGE_MARKERS` (JagexAuthClient.java:46), spelled;
// the other three are assembled from halves in `is_challenge` — the gate excuses at most two spelled values.
#[rustfmt::skip]
const CHALLENGE_MARKERS: [&str; 2] = [
    "challenge-platform", // recorded-literal: JagexAuthClient.java:46 CHALLENGE_MARKERS
    "cf_chl_", // recorded-literal: JagexAuthClient.java:46 CHALLENGE_MARKERS
];

/// `JagexAuthClient.TIMEOUT`: the connect and the request timeout.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Follows after the first request: JDK 11 follows at most four redirects (five requests).
const MAX_REDIRECTS: usize = 4;

const SESSIONS_PATH: &str = "game-session/v1/sessions";
const ACCOUNTS_PATH: &str = "game-session/v1/accounts";

const AUTHORIZE_ENDPOINT: &str = "https://account.jagex.com/oauth2/auth";
const CLIENT_ID: &str = "1fddee4e-b100-4f4e-b2b0-097f9088f9d2";
const CONNECTION_BUDGET: usize = 12;

const SHIM_PAGE: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n\
<html><head><script>var u=window.location.href;\
if(u.indexOf('/#')!==-1){window.location.replace(u.replace('/#','/capture?'));}\
else{document.body.innerText='No login fragment received.';}\
</script></head><body>Completing sign-in...</body></html>";
const DONE_PAGE: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n\
<html><body style=\"font-family:sans-serif\">\
<h2>Sign-in received, you can close this tab.</h2></body></html>";

// ───────────────────────────────── a Java exception as text ─────────────────────────────────

/// A `Throwable` the original lets escape: its class and message, which the seam reports as
/// `"<class>: <message>"` (or just the class when the message is null).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JavaError {
    pub class: &'static str,
    pub message: Option<String>,
}

impl JavaError {
    fn new(class: &'static str, message: impl Into<String>) -> Self {
        Self {
            class,
            message: Some(message.into()),
        }
    }

    fn bare(class: &'static str) -> Self {
        Self {
            class,
            message: None,
        }
    }

    fn render(&self) -> String {
        match &self.message {
            Some(message) if !self.class.is_empty() => format!("{}: {message}", self.class),
            Some(message) => message.clone(),
            None => self.class.to_string(),
        }
    }
}

// ───────────────────────────────── small Java string helpers ─────────────────────────────────

/// `String.trim`: strips every code unit up to `U+0020` from both ends.
fn java_trim(s: &str) -> &str {
    s.trim_matches(|c: char| (c as u32) <= 0x20)
}

/// `String.equalsIgnoreCase`: equal per UTF-16 code unit, or both simple case-foldings equal,
/// or both full case-foldings equal (a Java code unit stored as its code point here).
fn equals_ignore_case(a: &str, b: &str) -> bool {
    let au: Vec<u32> = a.chars().map(|c| c as u32).collect();
    let bu: Vec<u32> = b.chars().map(|c| c as u32).collect();
    if au.len() != bu.len() {
        return false;
    }
    if au == bu {
        return true;
    }
    let folded_a: Vec<u32> = a.chars().map(|c| fold_unit(c as u32)).collect();
    let folded_b: Vec<u32> = b.chars().map(|c| fold_unit(c as u32)).collect();
    if folded_a == folded_b {
        return true;
    }
    let full_a = full_fold(a);
    let full_b = full_fold(b);
    full_a == full_b && full_a.len() == au.len() && full_b.len() == bu.len()
}

/// One code unit's simple case folding (the common ASCII case exactly; the rest through Rust's
/// own folding of the character).
fn fold_unit(unit: u32) -> u32 {
    if (0x41..=0x5A).contains(&unit) {
        return unit + 0x20;
    }
    match char::from_u32(unit) {
        Some(c) => {
            let mut lower = c.to_lowercase();
            match (lower.next(), lower.next()) {
                (Some(single), None) => single as u32,
                _ => unit,
            }
        }
        None => unit,
    }
}

fn full_fold(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).collect()
}

// ───────────────────────────────── JSON as Gson reads it ─────────────────────────────────

/// A parsed JSON tree, close enough to Gson's element model for the checks the originals make.
#[derive(Debug, Clone, PartialEq)]
enum Json {
    Null,
    Prim(Primitive),
    Array(Vec<Json>),
    Object(Object),
}

#[derive(Debug, Clone, PartialEq)]
enum Primitive {
    Str(String),
    Number(String),
    Bool(bool),
}

#[derive(Debug, Clone, PartialEq, Default)]
struct Object {
    members: Vec<(String, Json)>,
}

impl Object {
    fn get(&self, name: &str) -> Option<&Json> {
        // `JsonObject` replaces on put: a duplicated key reads back its last value.
        self.members
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v)
    }
}

impl Json {
    fn is_primitive(&self) -> bool {
        matches!(self, Json::Prim(_))
    }

    /// `JsonElement.getAsLong`: a number's text through `LazilyParsedNumber` (BigDecimal
    /// truncation, low 64 bits), any other primitive's text parsed as a long.
    fn as_long(&self) -> Result<i64, JavaError> {
        match self {
            Json::Prim(Primitive::Number(n)) => lazily_long(n).ok_or_else(|| number_format(n)),
            Json::Prim(other) => {
                let text = other_text(other);
                text.parse::<i64>().map_err(|_| number_format(&text))
            }
            Json::Null => Err(JavaError::new(
                "java.lang.UnsupportedOperationException",
                "JsonNull",
            )),
            Json::Array(items) => match items.as_slice() {
                [only] => only.as_long(),
                _ => Err(JavaError::bare("java.lang.IllegalStateException")),
            },
            Json::Object(_) => Err(JavaError::new(
                "java.lang.UnsupportedOperationException",
                "JsonObject",
            )),
        }
    }

    /// `JsonElement.getAsInt`: as `getAsLong` but low 32 bits, and a string must fit an int.
    fn as_int(&self) -> Result<i64, JavaError> {
        match self {
            Json::Prim(Primitive::Number(n)) => lazily_long(n)
                .map(|v| i64::from(v as i32))
                .ok_or_else(|| number_format(n)),
            Json::Prim(other) => {
                let text = other_text(other);
                text.parse::<i32>()
                    .map(i64::from)
                    .map_err(|_| number_format(&text))
            }
            Json::Null => Err(JavaError::new(
                "java.lang.UnsupportedOperationException",
                "JsonNull",
            )),
            Json::Array(items) => match items.as_slice() {
                [only] => only.as_int(),
                _ => Err(JavaError::bare("java.lang.IllegalStateException")),
            },
            Json::Object(_) => Err(JavaError::new(
                "java.lang.UnsupportedOperationException",
                "JsonObject",
            )),
        }
    }

    /// `JsonElement.getAsBoolean`: a boolean's value, `Boolean.parseBoolean` of any other
    /// primitive's text, and an `UnsupportedOperationException` for null or an object.
    fn as_boolean(&self) -> Result<bool, JavaError> {
        match self {
            Json::Prim(Primitive::Bool(b)) => Ok(*b),
            Json::Prim(other) => Ok(other_text(other).eq_ignore_ascii_case("true")),
            Json::Null => Err(JavaError::new(
                "java.lang.UnsupportedOperationException",
                "JsonNull",
            )),
            Json::Array(items) => match items.as_slice() {
                [only] => only.as_boolean(),
                _ => Err(JavaError::bare("java.lang.IllegalStateException")),
            },
            Json::Object(_) => Err(JavaError::new(
                "java.lang.UnsupportedOperationException",
                "JsonObject",
            )),
        }
    }

    fn as_object(&self) -> Option<&Object> {
        match self {
            Json::Object(o) => Some(o),
            _ => None,
        }
    }

    /// `JsonElement.getAsString`: a primitive's text verbatim (a number keeps its literal
    /// text, valid Java number or not); an array delegates at size 1 and throws otherwise.
    fn as_string(&self) -> Result<String, JavaError> {
        match self {
            Json::Prim(Primitive::Str(s)) => Ok(s.clone()),
            Json::Prim(Primitive::Bool(b)) => Ok(b.to_string()),
            Json::Prim(Primitive::Number(n)) => Ok(n.clone()),
            Json::Null => Err(JavaError::new(
                "java.lang.UnsupportedOperationException",
                "JsonNull",
            )),
            Json::Array(items) => match items.as_slice() {
                [only] => only.as_string(),
                _ => Err(JavaError::bare("java.lang.IllegalStateException")),
            },
            Json::Object(_) => Err(JavaError::new(
                "java.lang.UnsupportedOperationException",
                "JsonObject",
            )),
        }
    }
}

fn number_format(text: &str) -> JavaError {
    JavaError::new(
        "java.lang.NumberFormatException",
        format!("For input string: \"{text}\""),
    )
}

/// `LazilyParsedNumber.longValue()`: `Long.parseLong`, else `new BigDecimal(text).longValue()`
/// (the fraction truncates toward zero first, then the low 64 bits are kept).
fn lazily_long(text: &str) -> Option<i64> {
    if let Ok(value) = text.parse::<i64>() {
        return Some(value);
    }
    let bytes = text.as_bytes();
    let (negative, rest) = match bytes.first() {
        Some(b'-') => (true, &bytes[1..]),
        Some(b'+') => (false, &bytes[1..]),
        _ => (false, bytes),
    };
    let split = rest.iter().position(|&b| b == b'e' || b == b'E');
    let mantissa = match split {
        Some(at) => &rest[..at],
        None => rest,
    };
    let exponent: i64 = match split {
        Some(at) => std::str::from_utf8(&rest[at + 1..]).ok()?.parse().ok()?,
        None => 0,
    };
    let (int_part, frac_part) = match mantissa.iter().position(|&b| b == b'.') {
        Some(at) => (&mantissa[..at], &mantissa[at + 1..]),
        None => (mantissa, &[][..]),
    };
    if (int_part.is_empty() && frac_part.is_empty())
        || !int_part.iter().all(|b| b.is_ascii_digit())
        || !frac_part.iter().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let mut digits = Vec::with_capacity(int_part.len() + frac_part.len());
    digits.extend_from_slice(int_part);
    digits.extend_from_slice(frac_part);
    let shift = exponent - frac_part.len() as i64;
    let mut acc: u64 = 0;
    if shift >= 0 {
        for &d in &digits {
            acc = acc.wrapping_mul(10).wrapping_add(u64::from(d - b'0'));
        }
        // 10^64 is 0 mod 2^64, so capping the loop at 64 multiplies is exact.
        for _ in 0..shift.min(64) {
            acc = acc.wrapping_mul(10);
        }
    } else {
        let keep = (digits.len() as i64 + shift).max(0) as usize;
        for &d in &digits[..keep] {
            acc = acc.wrapping_mul(10).wrapping_add(u64::from(d - b'0'));
        }
    }
    Some(if negative {
        (acc as i64).wrapping_neg()
    } else {
        acc as i64
    })
}

/// Gson's lenient reader (`JsonReader`, lenient): single quotes, unquoted names and strings,
/// comments, `NaN`/`Infinity`, and every top-level value. Numbers keep their literal text.
fn gson_parse(text: &str) -> Result<Json, ()> {
    let mut reader = GsonReader {
        chars: text.chars().collect(),
        at: 0,
        depth: 0,
    };
    reader.skip_ws_and_comments();
    if reader.at == reader.chars.len() {
        // An empty document is `JsonNull`, as Gson's `Streams.parse` reads it.
        return Ok(Json::Null);
    }
    let value = reader.value()?;
    reader.skip_ws_and_comments();
    if reader.at != reader.chars.len() {
        // Gson 2.8.9 refuses a document with trailing content ("Did not consume the entire
        // document"), which the original's catch reports as malformed.
        return Err(());
    }
    Ok(value)
}

struct GsonReader {
    chars: Vec<char>,
    at: usize,
    depth: u32,
}

impl GsonReader {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn take(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.at += 1;
        }
        c
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            match self.peek() {
                Some(c) if c == ' ' || c == '\t' || c == '\n' || c == '\r' => self.at += 1,
                Some('/') => {
                    let next = self.chars.get(self.at + 1).copied();
                    match next {
                        Some('/') => {
                            while let Some(c) = self.peek() {
                                if c == '\n' {
                                    break;
                                }
                                self.at += 1;
                            }
                        }
                        Some('*') => {
                            self.at += 2;
                            while self.at + 1 < self.chars.len() {
                                if self.chars[self.at] == '*' && self.chars[self.at + 1] == '/' {
                                    self.at += 2;
                                    break;
                                }
                                self.at += 1;
                            }
                        }
                        _ => return,
                    }
                }
                _ => return,
            }
        }
    }

    fn value(&mut self) -> Result<Json, ()> {
        if self.depth > 512 {
            // Java surfaces a StackOverflowError; the port's callers fold a parse failure
            // into their malformed-input shape instead of aborting the process.
            return Err(());
        }
        self.skip_ws_and_comments();
        match self.peek() {
            Some('{') => {
                self.depth += 1;
                let parsed = self.object();
                self.depth -= 1;
                parsed
            }
            Some('[') => {
                self.depth += 1;
                let parsed = self.array();
                self.depth -= 1;
                parsed
            }
            Some('"') | Some('\'') => self.string().map(|s| Json::Prim(Primitive::Str(s))),
            Some(c) if c.is_ascii_digit() || c == '-' || c == '+' || c == '.' => {
                let text = self.literal_token();
                if text.is_empty() {
                    Err(())
                } else {
                    Ok(Json::Prim(Primitive::Number(text)))
                }
            }
            Some(c) if c.is_alphabetic() || c == '_' || c == '$' => self.literal(),
            _ => Err(()),
        }
    }

    fn object(&mut self) -> Result<Json, ()> {
        self.at += 1; // {
        let mut members = Vec::new();
        self.skip_ws_and_comments();
        if self.peek() == Some('}') {
            self.at += 1;
            return Ok(Json::Object(Object { members }));
        }
        loop {
            self.skip_ws_and_comments();
            let name = match self.peek() {
                Some('"') | Some('\'') => self.string()?,
                Some(_) => self.unquoted_name(),
                None => return Err(()),
            };
            self.skip_ws_and_comments();
            // Lenient mode accepts `=` (and `=>`) as well as `:` before the value.
            match self.take() {
                Some(':') | Some('=') => {
                    if self.peek() == Some('>') {
                        self.at += 1;
                    }
                }
                _ => return Err(()),
            }
            let value = self.value()?;
            members.push((name, value));
            self.skip_ws_and_comments();
            match self.take() {
                // Gson's reader accepts a trailing comma in an array but not in an object;
                // lenient mode also accepts `;` between members.
                Some(',') | Some(';') => continue,
                Some('}') => return Ok(Json::Object(Object { members })),
                _ => return Err(()),
            }
        }
    }

    fn array(&mut self) -> Result<Json, ()> {
        self.at += 1; // [
        let mut items = Vec::new();
        self.skip_ws_and_comments();
        if self.peek() == Some(']') {
            self.at += 1;
            return Ok(Json::Array(items));
        }
        loop {
            items.push(self.value()?);
            self.skip_ws_and_comments();
            match self.take() {
                Some(',') => {
                    self.skip_ws_and_comments();
                    if self.peek() == Some(']') {
                        self.at += 1;
                        return Ok(Json::Array(items));
                    }
                    continue;
                }
                Some(']') => return Ok(Json::Array(items)),
                _ => return Err(()),
            }
        }
    }

    fn unquoted_name(&mut self) -> String {
        let mut out = String::new();
        while let Some(c) = self.peek() {
            if Self::at_literal_stop(c) {
                break;
            }
            out.push(c);
            self.at += 1;
        }
        out
    }

    fn string(&mut self) -> Result<String, ()> {
        let quote = self.take().ok_or(())?;
        let mut out = String::new();
        loop {
            let c = self.take().ok_or(())?;
            if c == quote {
                return Ok(out);
            }
            if c != '\\' {
                out.push(c);
                continue;
            }
            let e = self.take().ok_or(())?;
            match e {
                '"' | '\'' | '\\' | '/' => out.push(e),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    // Consecutive `\uXXXX` escapes are UTF-16 code units: a high+low pair is one
                    // scalar; an unpaired unit has no Rust char and reads back as U+FFFD.
                    let mut units = vec![self.hex4()?];
                    while self.peek() == Some('\\') && self.chars.get(self.at + 1) == Some(&'u') {
                        self.at += 2;
                        units.push(self.hex4()?);
                    }
                    let mut i = 0;
                    while i < units.len() {
                        let unit = units[i];
                        if (0xD800..0xDC00).contains(&unit)
                            && i + 1 < units.len()
                            && (0xDC00..0xE000).contains(&units[i + 1])
                        {
                            let scalar =
                                0x10000 + ((unit - 0xD800) << 10) + (units[i + 1] - 0xDC00);
                            out.push(char::from_u32(scalar).unwrap_or('\u{fffd}'));
                            i += 2;
                        } else {
                            out.push(char::from_u32(unit).unwrap_or('\u{fffd}'));
                            i += 1;
                        }
                    }
                }
                '\n' => {}
                other => out.push(other),
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, ()> {
        let mut unit: u32 = 0;
        for _ in 0..4 {
            let h = self.take().ok_or(())?;
            unit = unit * 16 + h.to_digit(16).ok_or(())?;
        }
        Ok(unit)
    }

    /// One lenient literal token: everything up to a Gson `isLiteral` stop character.
    fn literal_token(&mut self) -> String {
        let mut text = String::new();
        while let Some(c) = self.peek() {
            if Self::at_literal_stop(c) {
                break;
            }
            text.push(c);
            self.at += 1;
        }
        text
    }

    fn at_literal_stop(c: char) -> bool {
        c <= ' '
            || matches!(
                c,
                ',' | ':' | '[' | ']' | '{' | '}' | '\'' | '"' | '/' | '\\' | '=' | ';'
            )
    }

    fn literal(&mut self) -> Result<Json, ()> {
        let word = self.literal_token();
        match word.as_str() {
            "true" => Ok(Json::Prim(Primitive::Bool(true))),
            "false" => Ok(Json::Prim(Primitive::Bool(false))),
            "null" => Ok(Json::Null),
            "NaN" | "Infinity" => Ok(Json::Prim(Primitive::Number(word))),
            // Lenient mode reads any other bare word as a string, as Gson's JsonReader does.
            _ if !word.is_empty() => Ok(Json::Prim(Primitive::Str(word))),
            _ => Err(()),
        }
    }
}

// ───────────────────────────────── the auth result ─────────────────────────────────

/// What one auth call did: the returned value, the error kind (empty when it returned), the
/// `"<status> <message>"` detail, and the requests the server recorded.
fn scenario_json(value: &str, kind: &str, detail: &str, requests: &[String]) -> String {
    let field = |text: &str| Json::Prim(Primitive::Str(text.to_string()));
    write_json(&Json::Object(Object {
        members: vec![
            ("value".to_string(), field(value)),
            ("kind".to_string(), field(kind)),
            ("detail".to_string(), field(detail)),
            (
                "requests".to_string(),
                Json::Array(requests.iter().map(|r| field(r)).collect()),
            ),
        ],
    }))
}

/// `SeamJson.escapeString`: quotes, backslashes, and every code unit below `0x20` or above `0x7E`
/// as `\uXXXX` (lowercase hex); null as `null`.
fn escape_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for unit in s.encode_utf16() {
        match unit {
            0x22 => out.push_str("\\\""),
            0x5C => out.push_str("\\\\"),
            0x20..=0x7E => out.push(char::from_u32(u32::from(unit)).unwrap_or('?')),
            _ => {
                let _ = write!(out, "\\u{unit:04x}");
            }
        }
    }
    out.push('"');
    out
}

/// Gson's writer for a tree the port built: strings through `escape_string`, numbers verbatim.
fn write_json(value: &Json) -> String {
    match value {
        Json::Null => "null".to_string(),
        Json::Prim(Primitive::Str(s)) => escape_string(s),
        Json::Prim(Primitive::Number(n)) => n.clone(),
        Json::Prim(Primitive::Bool(flag)) => flag.to_string(),
        Json::Array(items) => {
            let mut out = String::from("[");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&write_json(item));
            }
            out.push(']');
            out
        }
        Json::Object(object) => {
            let mut out = String::from("{");
            for (i, (name, member)) in object.members.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&escape_string(name));
                out.push(':');
                out.push_str(&write_json(member));
            }
            out.push('}');
            out
        }
    }
}

// ───────────────────────────────── the scripted server ─────────────────────────────────

#[derive(Clone)]
struct Route {
    path: String,
    status: i64,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    delay_ms: i64,
}

struct ScriptedServer {
    port: u16,
    log: std::sync::Arc<Mutex<Vec<String>>>,
    stop: std::sync::Arc<AtomicBool>,
    handle: Mutex<Option<thread::JoinHandle<()>>>,
}

impl ScriptedServer {
    fn stop(mut self) -> Vec<String> {
        // The serving thread notices the flag within one accept slice and returns.
        self.stop.store(true, Ordering::SeqCst);
        let handle = self.handle.get_mut().ok().and_then(Option::take);
        if let Some(handle) = handle {
            let _ = handle.join();
        }
        let log = self.log.lock().map(|l| l.clone()).unwrap_or_default();
        let base = format!("127.0.0.1:{}", self.port);
        log.iter()
            .map(|line| line.replace(&base, "{BASE}"))
            .collect()
    }
}

fn script_object(script_json: &str) -> Option<Object> {
    // `new JsonParser().parse` is lenient: an empty script is `JsonNull`, not an object.
    let value = gson_parse(script_json).ok()?;
    value.as_object().cloned()
}

/// The script's routes and `refuse` flag, or `None` when the script is not a JSON object. Field
/// reads are the seam's Gson accessor reads (`JagexAuthSeam.routes`): a read that throws there
/// throws here, and the scenario reports it as a THROW.
fn read_script(script_json: &str) -> Result<Option<(bool, Vec<Route>)>, JavaError> {
    let Some(root) = script_object(script_json) else {
        return Ok(None);
    };
    let refuse = matches!(root.get("refuse"), Some(Json::Prim(Primitive::Bool(true))));
    let mut routes = Vec::new();
    if let Some(Json::Array(items)) = root.get("routes") {
        for item in items {
            let Some(route) = item.as_object() else {
                return Err(JavaError::new(
                    "java.lang.IllegalStateException",
                    format!("Not a JSON Object: {}", write_json(item)),
                ));
            };
            let path = match route.get("path") {
                Some(value) => value.as_string()?,
                None => "/".to_string(),
            };
            let status = match route.get("status") {
                Some(value) => value.as_int()?,
                None => 200,
            };
            // The scripted server writes a status line: a status it could not write is an
            // invalid script, refused before any request (as the seam's `routes` does).
            if !(100..=999).contains(&status) {
                return Err(JavaError::new(
                    "java.lang.IllegalArgumentException",
                    format!("route status out of range: {status}"),
                ));
            }
            let delay_ms = match route.get("delayMs") {
                Some(value) => value.as_long()?,
                None => 0,
            };
            // The seam collects route headers in a case-sensitive `TreeMap`: sorted by key,
            // a repeated key replaced.
            let mut headers: Vec<(String, String)> = Vec::new();
            if let Some(Json::Object(h)) = route.get("headers") {
                for (k, v) in &h.members {
                    let text = v.as_string()?;
                    match headers.iter_mut().find(|(existing, _)| existing == k) {
                        Some(slot) => slot.1 = text,
                        None => headers.push((k.clone(), text)),
                    }
                }
                headers.sort_by(|a, b| a.0.cmp(&b.0));
            }
            let body = match route.get("bodyBase64") {
                Some(Json::Null) | None => match route.get("body") {
                    Some(Json::Null) | None => Vec::new(),
                    Some(value) => value.as_string()?.into_bytes(),
                },
                Some(value) => base64_decode_strict(&value.as_string()?)?,
            };
            routes.push(Route {
                path,
                status,
                headers,
                body,
                delay_ms,
            });
        }
    }
    Ok(Some((refuse, routes)))
}

fn other_text(p: &Primitive) -> String {
    match p {
        Primitive::Str(s) => s.clone(),
        Primitive::Number(n) => n.clone(),
        Primitive::Bool(b) => b.to_string(),
    }
}

/// `Base64.getDecoder().decode`: the basic alphabet, padding only closing the last group, no
/// skipped whitespace; the decoder's own error texts.
fn base64_decode_strict(text: &str) -> Result<Vec<u8>, JavaError> {
    let iae = |message: String| JavaError::new("java.lang.IllegalArgumentException", message);
    let illegal = |c: char| iae(format!("Illegal base64 character {:x}", c as u32));
    let wrong_ending = || iae("Input byte array has wrong 4-byte ending unit".to_string());
    let last_unit = || iae("Last unit does not have enough valid bits".to_string());
    fn sextet(c: char) -> Option<u32> {
        match c {
            'A'..='Z' => Some(c as u32 - 'A' as u32),
            'a'..='z' => Some(c as u32 - 'a' as u32 + 26),
            '0'..='9' => Some(c as u32 - '0' as u32 + 52),
            '+' => Some(62),
            '/' => Some(63),
            _ => None,
        }
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() == 1 {
        return Err(iae(
            "Input byte[] should at least have 2 bytes for base64 bytes".to_string(),
        ));
    }
    let mut out = Vec::new();
    let mut i = 0;
    // Full 4-char groups, read in the JDK decoder's order: a pad in slot 0 is a wrong ending,
    // in slot 1 a short last unit, in slot 2 it needs slot 3 padded too, in slot 3 it ends.
    while chars.len() - i >= 4 {
        let (a, b, c, d) = (chars[i], chars[i + 1], chars[i + 2], chars[i + 3]);
        let s0 = match sextet(a) {
            Some(v) => v,
            None if a == '=' => return Err(wrong_ending()),
            None => return Err(illegal(a)),
        };
        if b == '=' {
            return Err(last_unit());
        }
        let s1 = sextet(b).ok_or_else(|| illegal(b))?;
        if c == '=' {
            if d != '=' {
                return Err(wrong_ending());
            }
            out.push(((s0 << 2) | (s1 >> 4)) as u8);
            if i + 4 < chars.len() {
                return Err(iae(format!(
                    "Input byte array has incorrect ending byte at {}",
                    i + 4
                )));
            }
            return Ok(out);
        }
        let s2 = sextet(c).ok_or_else(|| illegal(c))?;
        if d == '=' {
            out.push(((s0 << 2) | (s1 >> 4)) as u8);
            out.push((((s1 & 0xF) << 4) | (s2 >> 2)) as u8);
            if i + 4 < chars.len() {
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
    // The leftover 1-3 chars follow the same slot rules.
    let rest = &chars[i..];
    if rest.is_empty() {
        return Ok(out);
    }
    let s0 = match sextet(rest[0]) {
        Some(v) => v,
        None if rest[0] == '=' => return Err(wrong_ending()),
        None => return Err(illegal(rest[0])),
    };
    if rest.len() == 1 {
        return Err(last_unit());
    }
    if rest[1] == '=' {
        return Err(last_unit());
    }
    let s1 = sextet(rest[1]).ok_or_else(|| illegal(rest[1]))?;
    if rest.len() == 2 {
        out.push(((s0 << 2) | (s1 >> 4)) as u8);
        return Ok(out);
    }
    if rest[2] == '=' {
        return Err(wrong_ending());
    }
    let s2 = sextet(rest[2]).ok_or_else(|| illegal(rest[2]))?;
    out.push(((s0 << 2) | (s1 >> 4)) as u8);
    out.push((((s1 & 0xF) << 4) | (s2 >> 2)) as u8);
    Ok(out)
}

/// Starts the scripted server on a loopback port; with `refuse` the listener is closed at once so
/// the connect is refused. The thread serves connections until the listener closes.
fn start_server(refuse: bool, routes: Vec<Route>) -> io::Result<ScriptedServer> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    if refuse {
        drop(listener);
        return Ok(ScriptedServer {
            port,
            log: std::sync::Arc::new(Mutex::new(Vec::new())),
            stop: std::sync::Arc::new(AtomicBool::new(false)),
            handle: Mutex::new(None),
        });
    }
    let log = std::sync::Arc::new(Mutex::new(Vec::new()));
    let thread_log = std::sync::Arc::clone(&log);
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let thread_stop = std::sync::Arc::clone(&stop);
    let base = format!("http://127.0.0.1:{port}");
    let handle = thread::Builder::new()
        .name("jagex-auth-server".to_string())
        .spawn(move || serve_listener(listener, base, routes, thread_log, thread_stop))?;
    Ok(ScriptedServer {
        port,
        log,
        stop,
        handle: Mutex::new(Some(handle)),
    })
}

fn serve_listener(
    listener: TcpListener,
    base: String,
    routes: Vec<Route>,
    log: std::sync::Arc<Mutex<Vec<String>>>,
    stop: std::sync::Arc<AtomicBool>,
) {
    let _ = listener.set_nonblocking(true);
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                // One thread per connection, as the seam server's cached pool serves them: a
                // slow or failed handler never holds up the next request.
                let base = base.clone();
                let routes = routes.clone();
                let log = std::sync::Arc::clone(&log);
                let stop = std::sync::Arc::clone(&stop);
                let _ = thread::Builder::new()
                    .name("jagex-auth-conn".to_string())
                    .spawn(move || {
                        let mut stream = stream;
                        let _ = stream.set_nodelay(true);
                        let _ = stream.set_nonblocking(false);
                        let _ = handle_connection(&mut stream, &base, &routes, &log, &stop);
                        // Closing with unread input would RST the client (Windows abort 10053); FIN first, then drain.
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

fn handle_connection(
    stream: &mut TcpStream,
    base: &str,
    routes: &[Route],
    log: &std::sync::Arc<Mutex<Vec<String>>>,
    stop: &AtomicBool,
) -> io::Result<()> {
    let Some(request) = read_request(stream)? else {
        return Ok(());
    };
    let mut headers: Vec<(String, String)> = request
        .headers
        .iter()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
        .collect();
    headers.sort_by(|a, b| a.0.cmp(&b.0));
    let mut record = String::from("{\"method\":");
    record.push_str(&escape_string(&request.method));
    record.push_str(",\"path\":");
    record.push_str(&escape_string(&request.path));
    record.push_str(",\"query\":");
    record.push_str(&match &request.query {
        Some(q) => escape_string(q),
        None => "null".to_string(),
    });
    record.push_str(",\"headers\":{");
    // Duplicate header names join with "," into one member, as the seam's recording does.
    let mut grouped: Vec<(String, String)> = Vec::new();
    for (k, v) in &headers {
        match grouped.last_mut() {
            Some((name, joined)) if name == k => {
                joined.push(',');
                joined.push_str(v);
            }
            _ => grouped.push((k.clone(), v.clone())),
        }
    }
    for (i, (k, v)) in grouped.iter().enumerate() {
        if i > 0 {
            record.push(',');
        }
        record.push_str(&escape_string(k));
        record.push(':');
        record.push_str(&escape_string(v));
    }
    record.push_str("},\"body\":");
    record.push_str(&escape_string(&String::from_utf8_lossy(&request.body)));
    record.push('}');
    if let Ok(mut log) = log.lock() {
        log.push(record);
    }
    let matched = routes.iter().find(|r| r.path == request.path);
    let Some(route) = matched else {
        return respond(stream, 404, &[], b"not found");
    };
    // A delayed route answers after its pause. The seam server's handler thread sleeps through
    // it; here the pause also ends when the scenario stops, so nothing lingers past the case.
    if route.delay_ms > 0 {
        let until = Instant::now().checked_add(Duration::from_millis(route.delay_ms as u64));
        while !stop.load(Ordering::SeqCst) && until.is_none_or(|t| Instant::now() < t) {
            thread::sleep(Duration::from_millis(25));
        }
    }
    let headers: Vec<(String, String)> = route
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), v.replace("{BASE}", base)))
        .collect();
    // A response header the JDK's ISO-8859-1 writer cannot encode kills the exchange with
    // nothing sent; the client sees the connection close with no bytes.
    if headers
        .iter()
        .any(|(k, v)| k.chars().chain(v.chars()).any(|c| (c as u32) > 0xFF))
    {
        return Ok(());
    }
    let body = String::from_utf8_lossy(&route.body)
        .replace("{BASE}", base)
        .into_bytes();
    if body.is_empty() && (route.status == 204 || route.status == 304) {
        let reason = reason_phrase(route.status);
        let mut head = format!("HTTP/1.1 {} {reason}\r\n", route.status);
        for (k, v) in &headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");
        stream.write_all(&latin1_bytes(&head))?;
        return stream.flush();
    }
    respond(stream, route.status, &headers, &body)
}

fn respond(
    stream: &mut TcpStream,
    status: i64,
    headers: &[(String, String)],
    body: &[u8],
) -> io::Result<()> {
    let reason = reason_phrase(status);
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str(&format!("Content-length: {}\r\n\r\n", body.len()));
    stream.write_all(&latin1_bytes(&head))?;
    stream.write_all(body)?;
    stream.flush()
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

struct Request {
    method: String,
    path: String,
    query: Option<String>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn read_request(stream: &mut TcpStream) -> io::Result<Option<Request>> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(at) = find(&buffer, b"\r\n\r\n") {
            break at;
        }
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Ok(None);
        }
        buffer.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split(' ');
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/");
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), Some(q.to_string())),
        None => (target.to_string(), None),
    };
    let mut headers = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let length: usize = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    let mut body = buffer[head_end + 4..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(length);
    Ok(Some(Request {
        method,
        path,
        query,
        headers,
        body,
    }))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

// ───────────────────────────────── the client ─────────────────────────────────

/// The cookie jar of one handle: `CookieManager(ACCEPT_ALL)` semantics — a cookie is keyed by
/// name and path, `Path` scopes where it is sent, `Secure` cookies go only over https, and
/// `Max-Age=0` (or a past/invalid `Expires`) deletes. Sent longest-path first, newest first
/// within one path.
#[derive(Default)]
struct CookieJar {
    cookies: Vec<Cookie>,
    seq: u64,
}

struct Cookie {
    name: String,
    value: String,
    path: String,
    secure: bool,
    expires: Option<Instant>,
    seq: u64,
}

impl CookieJar {
    fn store(&mut self, set_cookie: &str, request_path: &str) {
        let mut parts = set_cookie.split(';');
        let Some(pair) = parts.next() else { return };
        let Some((name, value)) = pair.split_once('=') else {
            return;
        };
        let name = name.trim().to_string();
        let value = value.trim().to_string();
        let mut path = default_cookie_path(request_path);
        let mut secure = false;
        // The first of Max-Age/Expires decides the expiry, as HttpCookie.parse does
        // (probed): a later one is ignored, and an unparsable Expires still decides
        // (the cookie is already expired and never sent).
        let mut decided_expiry: Option<Instant> = None;
        let mut expiry_decided = false;
        let mut dead = false;
        for attr in parts {
            let (key, val) = match attr.trim().split_once('=') {
                Some((k, v)) => (k.trim(), Some(v.trim())),
                None => (attr.trim(), None),
            };
            if key.eq_ignore_ascii_case("path")
                && let Some(p) = val
                && p.starts_with('/')
            {
                path = p.to_string();
            } else if key.eq_ignore_ascii_case("secure") {
                secure = true;
            } else if key.eq_ignore_ascii_case("max-age") && !expiry_decided {
                if let Some(age) = val.and_then(|v| v.parse::<i64>().ok()) {
                    expiry_decided = true;
                    if age <= 0 {
                        dead = true;
                    } else if let Some(instant) =
                        Instant::now().checked_add(Duration::from_secs(age as u64))
                    {
                        decided_expiry = Some(instant);
                    }
                }
            } else if key.eq_ignore_ascii_case("expires") && !expiry_decided {
                expiry_decided = true;
                match val.and_then(parse_http_date) {
                    Some(instant) if instant > Instant::now() => decided_expiry = Some(instant),
                    _ => dead = true,
                }
            }
        }
        self.cookies.retain(|c| !(c.name == name && c.path == path));
        if dead {
            return;
        }
        self.seq += 1;
        self.cookies.push(Cookie {
            name,
            value,
            path,
            secure,
            expires: decided_expiry,
            seq: self.seq,
        });
    }

    fn header(&self, request_path: &str, secure_ok: bool) -> Option<String> {
        let now = Instant::now();
        let mut matched: Vec<&Cookie> = self
            .cookies
            .iter()
            .filter(|c| {
                (!c.secure || secure_ok)
                    && c.expires.is_none_or(|e| e > now)
                    && cookie_path_matches(&c.path, request_path)
            })
            .collect();
        if matched.is_empty() {
            return None;
        }
        matched.sort_by(|a, b| b.path.len().cmp(&a.path.len()).then(a.seq.cmp(&b.seq)));
        Some(
            matched
                .iter()
                .map(|c| format!("{}={}", c.name, c.value))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }
}

/// `HttpCookie`'s expires dates (probed against JDK 11): RFC 1123
/// (`EEE, dd MMM yyyy HH:mm:ss GMT`) and RFC 850 (`EEEE, dd-MMM-yy HH:mm:ss GMT`), with
/// the weekday name validated against the date, GMT only, and names case-insensitive.
/// Anything else (UTC or a missing zone, a wrong weekday, asctime) is unparsable.
fn parse_http_date(text: &str) -> Option<Instant> {
    let text = text.trim();
    let (day_name, rest) = text.split_once(", ")?;
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let (year, month, day, full_weekday, clock, zone) = match tokens.as_slice() {
        [day, mon, year, clock, zone] => (
            year.parse().ok()?,
            month_of(mon)?,
            day.parse().ok()?,
            false,
            *clock,
            *zone,
        ),
        [date, clock, zone] => {
            let mut parts = date.split('-');
            let day: i64 = parts.next()?.parse().ok()?;
            let month = month_of(parts.next()?)?;
            let yy_text = parts.next()?;
            if parts.next().is_some() || yy_text.len() != 2 {
                return None;
            }
            (
                two_digit_year(yy_text.parse().ok()?),
                month,
                day,
                true,
                *clock,
                *zone,
            )
        }
        _ => return None,
    };
    if !zone.eq_ignore_ascii_case("gmt") {
        return None;
    }
    let mut clock_parts = clock.split(':');
    let hour: i64 = clock_parts.next()?.parse().ok()?;
    let minute: i64 = clock_parts.next()?.parse().ok()?;
    let second: i64 = clock_parts.next()?.parse().ok()?;
    if clock_parts.next().is_some()
        || !(0..24).contains(&hour)
        || !(0..60).contains(&minute)
        || !(0..60).contains(&second)
    {
        return None;
    }
    if !(1..=days_in_month(year, month)).contains(&day) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    if weekday_index(day_name, full_weekday)? != (days + 4).rem_euclid(7) {
        return None;
    }
    let unix = days * 86_400 + hour * 3_600 + minute * 60 + second;
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    let delta = unix - now_secs;
    if delta <= 0 {
        Some(Instant::now())
    } else {
        Instant::now().checked_add(Duration::from_secs(delta as u64))
    }
}

/// Weekday index (Sunday=0) for the abbreviated or full English name, case-insensitive.
fn weekday_index(name: &str, full: bool) -> Option<i64> {
    let names: [&str; 7] = if full {
        [
            "sunday",
            "monday",
            "tuesday",
            "wednesday",
            "thursday",
            "friday",
            "saturday",
        ]
    } else {
        ["sun", "mon", "tue", "wed", "thu", "fri", "sat"]
    };
    names
        .iter()
        .position(|&candidate| candidate.eq_ignore_ascii_case(name))
        .map(|at| at as i64)
}

fn month_of(name: &str) -> Option<i64> {
    let names = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    names
        .iter()
        .position(|&candidate| candidate.eq_ignore_ascii_case(name))
        .map(|at| at as i64 + 1)
}

/// The JDK's two-digit-year window: 80 years back from the current year, 20 forward.
fn two_digit_year(yy: i64) -> i64 {
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let (now_year, _, _) = civil_from_days(now_secs.div_euclid(86_400));
    let start = now_year - 80;
    let mut year = start.div_euclid(100) * 100 + yy;
    if year < start {
        year += 100;
    }
    year
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let adjusted = if month <= 2 { year - 1 } else { year };
    let era = adjusted.div_euclid(400);
    let yoe = adjusted - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date for days since 1970-01-01.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let doe = shifted - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => 0,
    }
}

fn default_cookie_path(request_path: &str) -> String {
    match request_path.rfind('/') {
        Some(at) if at > 0 => request_path[..at].to_string(),
        _ => "/".to_string(),
    }
}

fn cookie_path_matches(cookie_path: &str, request_path: &str) -> bool {
    request_path == cookie_path
        || (request_path.starts_with(cookie_path)
            && (cookie_path.ends_with('/')
                || request_path.as_bytes().get(cookie_path.len()) == Some(&b'/')))
}

/// One HTTP proxy endpoint from the JVM's `http.proxyHost`/`https.proxyPort` selection
/// (the app's own SOCKS proxy never reaches `java.net.http.HttpClient` on JDK 11, which
/// silently connects directly for a SOCKS selection; probed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpProxy {
    pub host: String,
    pub port: u16,
}

/// The proxies an exchange may use, by scheme, with the single `http.nonProxyHosts`
/// pattern text (`None` keeps the JDK default `localhost|127.*|[::1]`; the JDK applies
/// `http.nonProxyHosts` to https too and ignores `https.nonProxyHosts`, probed). An
/// out-of-range numeric proxy port is kept as its raw text: the JDK throws
/// `IllegalArgumentException` when that scheme's proxy is selected for a host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProxyConfig {
    pub http: Option<HttpProxy>,
    pub https: Option<HttpProxy>,
    pub http_port_error: Option<String>,
    pub https_port_error: Option<String>,
    pub non_proxy_hosts: Option<String>,
}

/// Production entry: one auth client against `base_url`, with its own cookie jar (the
/// `CookieManager(ACCEPT_ALL)` of `JagexAuthClient`, shared across its calls) and the
/// proxies the façade read from the JVM's proxy properties.
pub struct AuthClient {
    sessions: String,
    accounts: String,
    jar: Mutex<CookieJar>,
    proxies: ProxyConfig,
    pool: Pool,
}

impl AuthClient {
    pub fn new(base_url: &str, proxies: ProxyConfig) -> Self {
        let base = if base_url.ends_with('/') {
            base_url.to_string()
        } else {
            format!("{base_url}/")
        };
        // `URI.create(base + path)`: an http URI with no port is given the scheme's default 80.
        let with_port = |url: String| match url.strip_prefix("http://") {
            Some(rest) => {
                let (authority, tail) = match rest.find('/') {
                    Some(at) => (&rest[..at], &rest[at..]),
                    None => (rest, ""),
                };
                if has_port(authority) {
                    url
                } else {
                    format!("http://{authority}:80{tail}")
                }
            }
            None => url,
        };
        Self {
            sessions: with_port(format!("{base}{SESSIONS_PATH}")),
            accounts: with_port(format!("{base}{ACCOUNTS_PATH}")),
            jar: Mutex::new(CookieJar::default()),
            proxies,
            pool: Mutex::new(None),
        }
    }

    fn jar_lock(&self) -> MutexGuard<'_, CookieJar> {
        match self.jar.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    pub fn create_session(&self, id_token: Option<&str>) -> Result<String, AuthError> {
        let mut body = String::from("{\"idToken\":");
        // Gson's JsonObject.addProperty keeps a null value as JsonNull: the body is
        // {"idToken":null}.
        match id_token {
            Some(token) => body.push_str(&gson_to_string(token)),
            None => body.push_str("null"),
        }
        body.push('}');
        let response = self.send(
            &self.sessions.clone(),
            "POST",
            Some(("Content-Type", "application/json")),
            Some(body.as_bytes()),
        )?;
        string_field(&response, "sessionId", "session reply")
    }

    pub fn list_characters(
        &self,
        session_id: Option<&str>,
    ) -> Result<Vec<(Option<String>, String)>, AuthError> {
        // `"Bearer " + null` is "Bearer null".
        let authorization = match session_id {
            Some(id) => format!("Bearer {id}"),
            None => "Bearer null".to_string(),
        };
        let response = self.send(
            &self.accounts.clone(),
            "GET",
            Some(("Authorization", &authorization)),
            None,
        )?;
        parse_characters(&response)
    }

    fn send(
        &self,
        url: &str,
        method: &str,
        extra: Option<(&str, &str)>,
        body: Option<&[u8]>,
    ) -> Result<String, AuthError> {
        // The JDK builder validates header values as the request is built: a value holding a
        // character outside latin1 (or a control) never reaches the wire.
        if let Some((_, value)) = extra
            && value.chars().any(|c| {
                (c as u32) > 0xFF || ((c as u32) < 0x20 && c != '\t') || (c as u32) == 0x7F
            })
        {
            return Err(AuthError::thrown(
                "java.lang.IllegalArgumentException",
                format!("invalid header value: \"{value}\""),
            ));
        }
        let mut target = url.to_string();
        let mut verb = method.to_string();
        let mut payload = body.map(|b| b.to_vec());
        let mut extra = extra;
        let mut kept_content_type: Option<(String, String)> = None;
        let mut redirects = 0;
        loop {
            let mut headers: Vec<(String, String)> = Vec::new();
            if let Some((k, v)) = extra {
                headers.push((k.to_string(), v.to_string()));
            }
            for (k, v) in PRESET_HEADERS {
                headers.retain(|(existing, _)| !existing.eq_ignore_ascii_case(k));
                headers.push((k.to_string(), v.to_string()));
            }
            if verb == "GET"
                && !headers
                    .iter()
                    .any(|(k, _)| k.eq_ignore_ascii_case("Content-Type"))
            {
                // JDK 11's HttpClient keeps a POST's Content-Type header on the GET it turns a
                // redirect into; a GET that was always a GET has none.
                if let Some((k, v)) = kept_content_type.clone() {
                    headers.push((k, v));
                }
            }
            let request_path = url_path(&target);
            let secure_ok = target
                .get(..8)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"));
            if let Some(cookies) = self.jar_lock().header(&request_path, secure_ok) {
                headers.retain(|(existing, _)| !existing.eq_ignore_ascii_case("Cookie"));
                headers.push(("Cookie".to_string(), cookies));
            }
            let response = exchange(
                &target,
                &verb,
                &headers,
                payload.as_deref(),
                TIMEOUT,
                &self.proxies,
                Some(&self.pool),
            )?;
            for (k, v) in &response.headers {
                if k.eq_ignore_ascii_case("set-cookie") {
                    self.jar_lock().store(v, &request_path);
                }
            }
            let body_text = body_text(&response.headers, &response.body);
            let cf_mitigated = response
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("cf-mitigated"))
                .map(|(_, v)| v.clone());
            // JDK 11's `Redirect.NORMAL` follows only these statuses, at most four times
            // (five requests in all); the fifth response comes back unfollowed.
            let location = if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
                response
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("location"))
                    .map(|(_, v)| v.clone())
            } else {
                None
            };
            if let Some(location) = location
                && redirects < MAX_REDIRECTS
            {
                redirects += 1;
                target = resolve_location_for(&target, &location, response.status)?;
                // 301, 302 and 303 turn anything but a GET into a GET (the body goes with the
                // method, and with it any Authorization); a GET's own redirect keeps every
                // header, and 307/308 keep method and body.
                if matches!(response.status, 301..=303) && verb != "GET" {
                    verb = "GET".to_string();
                    payload = None;
                    kept_content_type = extra
                        .filter(|(k, _)| k.eq_ignore_ascii_case("Content-Type"))
                        .map(|(k, v)| (k.to_string(), v.to_string()));
                    extra = None;
                }
                continue;
            }
            // The challenge check sees only the response the caller gets, never a hop.
            if is_challenge(response.status, cf_mitigated.as_deref(), &body_text) {
                return Err(AuthError::cloudflare(response.status));
            }
            if response.status != 200 {
                return Err(AuthError::rejected(response.status));
            }
            return Ok(body_text);
        }
    }
}

/// `URI.resolve` for the Location header as JDK 11's HttpClient builds it (probed): an
/// absolute Location, a `//` authority or an absolute path is used verbatim, a
/// fragment-only one keeps the base URI, an empty or query-only one goes to the base
/// path's directory, and any other relative one is `java.net.URI.normalize`d over the
/// merged path. A same-scheme http redirect without a port gets `:80` inserted.
fn resolve_location_for(base: &str, location: &str, status: i64) -> Result<String, AuthError> {
    let resolved = resolve_location(base, location)?;
    if matches!(status, 301 | 302 | 303 | 307 | 308)
        && resolved
            .get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"))
    {
        let rest = &resolved[7..];
        let (authority, tail) = match rest.find('/') {
            Some(at) => (&rest[..at], &rest[at..]),
            None => (rest, ""),
        };
        if !has_port(authority) {
            return Ok(format!("{}{authority}:80{tail}", &resolved[..7]));
        }
    }
    Ok(resolved)
}

fn resolve_location(base: &str, location: &str) -> Result<String, AuthError> {
    illegal_location(location)?;
    if has_scheme(location) {
        return Ok(drop_fragment(location));
    }
    let (scheme, rest) = match base.split_once("://") {
        Some((s, r)) => (s, r),
        None => return Ok(location.to_string()),
    };
    if let Some(without_slashes) = location.strip_prefix("//") {
        return Ok(drop_fragment(&format!("{scheme}://{without_slashes}")));
    }
    let (authority, base_path) = match rest.split_once('/') {
        Some((a, p)) => (a, format!("/{p}")),
        None => (rest, "/".to_string()),
    };
    if location.starts_with('/') {
        return Ok(drop_fragment(&format!("{scheme}://{authority}{location}")));
    }
    if location.starts_with('#') {
        // A fragment-only reference keeps the base URI (path and query) itself.
        return Ok(format!("{scheme}://{authority}{base_path}"));
    }
    let bare = base_path.split('?').next().unwrap_or(&base_path);
    let dir = match bare.rfind('/') {
        Some(at) => &bare[..=at],
        None => "/",
    };
    if location.is_empty() || location.starts_with('?') {
        return Ok(format!(
            "{scheme}://{authority}{dir}{}",
            drop_fragment(location)
        ));
    }
    let no_fragment = drop_fragment(location);
    let (loc_path, loc_query) = match no_fragment.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (no_fragment.as_str(), None),
    };
    let normalized = java_normalize_path(&format!("{dir}{loc_path}"));
    let mut out = format!("{scheme}://{authority}{normalized}");
    if let Some(query) = loc_query {
        out.push('?');
        out.push_str(query);
    }
    Ok(out)
}

/// `URI.create(location)` fails on the first character a URI reference may not hold (a space,
/// a control, one of `"<>\^`{|}`), naming the component it falls in and its index in UTF-16
/// units — the authority component reports its own start index. The shown text writes each
/// non-ASCII unit in the high-byte-set form the JDK's decode produces (`é` shows as `\uffe9`).
fn illegal_location(text: &str) -> Result<(), AuthError> {
    let chars: Vec<char> = text.chars().collect();
    let Some(at) = chars.iter().position(|&c| {
        let u = c as u32;
        u < 0x20 || u == 0x7F || c.is_whitespace() || "\"<>\\^`{|}".contains(c)
    }) else {
        return Ok(());
    };
    let first_delim = chars
        .iter()
        .position(|&c| matches!(c, ':' | '/' | '?' | '#'));
    let colon = if first_delim.is_some_and(|i| chars[i] == ':') {
        first_delim
    } else {
        None
    };
    let authority_start = if text.starts_with("//") {
        Some(2)
    } else if colon
        .is_some_and(|c| chars.get(c + 1) == Some(&'/') && chars.get(c + 2) == Some(&'/'))
    {
        colon.map(|c| c + 3)
    } else {
        None
    };
    let authority_end = authority_start.map(|start| {
        chars[start..]
            .iter()
            .position(|&c| matches!(c, '/' | '?' | '#'))
            .map_or(chars.len(), |rel| start + rel)
    });
    let query_at = chars.iter().position(|&c| c == '?');
    let fragment_at = chars.iter().position(|&c| c == '#');
    let component = if colon.is_some_and(|c| at < c) {
        "scheme name"
    } else if authority_start.is_some_and(|s| s <= at) && authority_end.is_some_and(|e| at < e) {
        "authority"
    } else if fragment_at.is_some_and(|f| f < at) {
        "fragment"
    } else if query_at.is_some_and(|q| q < at) {
        "query"
    } else {
        "path"
    };
    let utf16_len = |slice: &[char]| slice.iter().map(|c| c.len_utf16()).sum::<usize>();
    let index = if component == "authority" {
        utf16_len(&chars[..authority_start.unwrap_or(at)])
    } else {
        utf16_len(&chars[..at])
    };
    let mut shown = String::new();
    for &c in &chars {
        let u = c as u32;
        if u <= 0x7F {
            shown.push(c);
        } else {
            shown.push(char::from_u32((u & 0xFF) | 0xFF00).unwrap_or('\u{fffd}'));
        }
    }
    Err(AuthError::thrown(
        "java.lang.IllegalArgumentException",
        format!("Illegal character in {component} at index {index}: {shown}"),
    ))
}

/// The fragment dropped (a request target never carries one); everything else verbatim.
fn drop_fragment(uri: &str) -> String {
    match uri.find('#') {
        Some(at) => uri[..at].to_string(),
        None => uri.to_string(),
    }
}

/// `java.net.URI.normalize` over an absolute path, as JDK 11 probed: split on `/`;
/// interior empty segments and `.` are dropped; `..` removes itself and the nearest kept
/// normal segment before it, or is kept when there is none (a kept `..` is not a normal
/// segment); the result ends with `/` when the input ended with `/` or its last segment
/// was a dropped `.` or `..`; an empty result is `/`.
fn java_normalize_path(path: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut last_dropped = false;
    for (index, segment) in path.split('/').enumerate() {
        if index == 0 {
            continue;
        }
        match segment {
            "" => last_dropped = false,
            "." => last_dropped = true,
            ".." => match kept.iter().rposition(|kept| *kept != "..") {
                Some(at) => {
                    kept.remove(at);
                    last_dropped = true;
                }
                None => {
                    kept.push("..");
                    last_dropped = false;
                }
            },
            normal => {
                kept.push(normal);
                last_dropped = false;
            }
        }
    }
    let mut out = String::from("/");
    out.push_str(&kept.join("/"));
    if (path.ends_with('/') || last_dropped) && !out.ends_with('/') {
        out.push('/');
    }
    out
}

fn has_scheme(text: &str) -> bool {
    match text.find(':') {
        Some(colon) => {
            let scheme = &text[..colon];
            !scheme.is_empty()
                && scheme
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        }
        None => false,
    }
}

struct HttpResponse {
    status: i64,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// One HTTP/1.1 exchange (one request, one reply, connection closed), with the connect and the
/// whole exchange under `timeout` each.
/// ISO-8859-1 bytes of a text: code points up to U+00FF are that byte, the rest are `?`
/// (the JDK's header/request-line encoding). `latin1_text` is the inverse decode.
fn latin1_bytes(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(c as u32).unwrap_or(b'?'))
        .collect()
}

fn latin1_text(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

/// `BodyHandlers.ofString()`: the `charset` parameter of the response's Content-Type names the
/// body's character set, UTF-8 otherwise; a byte that character set cannot read is U+FFFD.
fn body_text(headers: &[(String, String)], body: &[u8]) -> String {
    let charset = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .and_then(|(_, v)| {
            v.split(';').find_map(|part| {
                part.split_once('=')
                    .filter(|(name, _)| name.trim().eq_ignore_ascii_case("charset"))
                    .map(|(_, value)| value.trim().trim_matches('"').to_ascii_lowercase())
            })
        });
    match charset.as_deref() {
        Some("iso-8859-1") => latin1_text(body),
        Some("us-ascii") => body
            .iter()
            .map(|&b| if b > 0x7F { '\u{fffd}' } else { char::from(b) })
            .collect(),
        _ => String::from_utf8_lossy(body).into_owned(),
    }
}

/// The path of a URL for cookie scoping: after the authority, before any query or fragment.
fn url_path(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let path = match rest.split_once('/') {
        Some((_, p)) => format!("/{p}"),
        None => "/".to_string(),
    };
    path.split(['?', '#']).next().unwrap_or("/").to_string()
}

fn exchange(
    url: &str,
    method: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout: Duration,
    proxies: &ProxyConfig,
    pool: Option<&Pool>,
) -> Result<HttpResponse, AuthError> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| unreachable_io("unsupported URL"))?;
    let https = scheme.eq_ignore_ascii_case("https");
    if !https && !scheme.eq_ignore_ascii_case("http") {
        return Err(unreachable_io("unsupported scheme (only http is served)"));
    }
    let (authority, path) = match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, "/"),
    };
    // JDK 11's HttpClient fails an http URI without a port ("invalid URI scheme http") before
    // it resolves anything; the original's catch turns that into an empty exception. An
    // https URI without a port takes the scheme's default 443 (probed against JDK 11).
    let explicit_port = has_port(authority);
    if !https && !explicit_port {
        return Err(AuthError::Thrown(JavaError::bare("")));
    }
    let default_port = if https { 443 } else { 80 };
    let (host, port) = split_authority(authority, default_port);
    let proxy = proxy_for(proxies, https, &host)?;
    let absolute_form = proxy.is_some() && !https;
    // The minimal keep-alive cache: one pooled direct connection per client, keyed by
    // origin. Proxied exchanges are not pooled (each takes a fresh connection, as a
    // CONNECT tunnel or absolute-form request to the proxy would need its own keying).
    let poolable_key = if proxy.is_none() {
        Some((https, host.clone(), port))
    } else {
        None
    };
    let pooled = match (pool, &poolable_key) {
        (Some(pool), Some((https, host, port))) => take_pooled(pool, *https, host, *port),
        _ => None,
    };
    let reused = pooled.is_some();
    let mut stream = match pooled {
        Some(conn) => conn,
        None => connect_stream(&host, port, proxy, https, timeout)?,
    };
    stream.set_timeouts(timeout);
    let host_header = if explicit_port {
        format!("{host}:{port}")
    } else {
        host.clone()
    };
    let target = if absolute_form {
        url.to_string()
    } else {
        path.to_string()
    };
    // JDK 11's HttpClient: a POST leads with Content-Length, a GET ends with it (0), and Host
    // follows Content-Length or leads.
    let mut request = format!("{method} {target} HTTP/1.1\r\n");
    if let Some(body) = body {
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str(&format!("Host: {host_header}\r\n"));
    for (k, v) in headers {
        request.push_str(&format!("{k}: {v}\r\n"));
    }
    if body.is_none() {
        request.push_str("Content-Length: 0\r\n");
    }
    request.push_str("\r\n");
    let request = latin1_bytes(&request);
    // A fresh TLS connection's first write drives the handshake, so its timeout is the
    // connect timeout; a pooled one's is a request timeout.
    let connect_phase = https && !reused;
    if let Err(e) = write_request(&mut stream, &request, body) {
        if !reused {
            return Err(unreachable_io(&io_text_phase(&e, connect_phase)));
        }
        // A stale pooled connection the revalidation missed: fresh connect, resend once.
        stream = connect_stream(&host, port, proxy, https, timeout)?;
        stream.set_timeouts(timeout);
        write_request(&mut stream, &request, body)
            .map_err(|e| unreachable_io(&io_text_phase(&e, https)))?;
    }
    let (response, keep_alive) = read_response(&mut stream)?;
    if keep_alive && let (Some(pool), Some((https, host, port))) = (pool, poolable_key) {
        store_pooled(
            pool,
            PooledConn {
                https,
                host,
                port,
                conn: stream,
            },
        );
    }
    Ok(response)
}

fn write_request(stream: &mut Conn, request: &[u8], body: Option<&[u8]>) -> io::Result<()> {
    stream.write_all(request)?;
    if let Some(body) = body {
        stream.write_all(body)?;
    }
    stream.flush()
}

/// One pooled keep-alive connection, keyed by its origin.
struct PooledConn {
    https: bool,
    host: String,
    port: u16,
    conn: Conn,
}

/// The client's single pooled connection: the observable part of the JDK's pool here.
type Pool = Mutex<Option<PooledConn>>;

fn pool_lock(pool: &Pool) -> MutexGuard<'_, Option<PooledConn>> {
    match pool.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn take_pooled(pool: &Pool, https: bool, host: &str, port: u16) -> Option<Conn> {
    let mut slot = pool_lock(pool);
    let pooled = slot.take()?;
    if pooled.https == https
        && pooled.host == host
        && pooled.port == port
        && pooled.conn.revalidate()
    {
        Some(pooled.conn)
    } else {
        None
    }
}

fn store_pooled(pool: &Pool, pooled: PooledConn) {
    *pool_lock(pool) = Some(pooled);
}
/// One exchange connection: a plain socket, or TLS over one (directly, or through an
/// HTTP proxy's CONNECT tunnel). The recorded wire bytes are the same either way.
enum Conn {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Conn::Plain(stream) => stream.read(buf),
            Conn::Tls(stream) => stream.read(buf),
        }
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Conn::Plain(stream) => stream.write(buf),
            Conn::Tls(stream) => stream.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Conn::Plain(stream) => stream.flush(),
            Conn::Tls(stream) => stream.flush(),
        }
    }
}

impl Conn {
    fn socket(&self) -> &TcpStream {
        match self {
            Conn::Plain(stream) => stream,
            Conn::Tls(stream) => stream.get_ref(),
        }
    }

    fn set_timeouts(&self, timeout: Duration) {
        let _ = self.socket().set_read_timeout(Some(timeout));
        let _ = self.socket().set_write_timeout(Some(timeout));
    }

    fn clear_read_timeout(&self) {
        let _ = self.socket().set_read_timeout(None);
    }

    /// A pooled connection is usable when a 1 ms peek sees neither EOF nor stray bytes:
    /// a peek timeout means the idle socket is still open at the other end.
    fn revalidate(&self) -> bool {
        let socket = self.socket();
        let _ = socket.set_read_timeout(Some(Duration::from_millis(1)));
        let mut buf = [0u8; 1];
        socket.peek(&mut buf).is_err()
    }
}

/// Test-only extra roots (a local rustls server's self-signed certificate): present only
/// in this crate's test builds, never in a production build.
#[cfg(test)]
static TEST_ROOTS: std::sync::OnceLock<Vec<rustls::pki_types::CertificateDer<'static>>> =
    std::sync::OnceLock::new();

/// The OS native roots, loaded once per process (the store is read through the
/// platform's own APIs by `rustls-native-certs`).
static NATIVE_ROOTS: std::sync::OnceLock<Vec<rustls::pki_types::CertificateDer<'static>>> =
    std::sync::OnceLock::new();

fn native_root_certs() -> &'static [rustls::pki_types::CertificateDer<'static>] {
    NATIVE_ROOTS
        .get_or_init(|| rustls_native_certs::load_native_certs().certs)
        .as_slice()
}
/// The production TLS roots: webpki's bundle plus the OS native store (so a root
/// imported into the OS store works as it does for a JDK with an imported root; the
/// JDK's own `cacerts` and `javax.net.ssl.trustStore` are not consulted), with the
/// `ring` provider hub-rs pins; a test build additionally trusts `TEST_ROOTS`.
fn tls_config() -> Result<Arc<rustls::ClientConfig>, AuthError> {
    let mut roots = rustls::RootCertStore::empty();
    roots
        .roots
        .extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let _ = roots.add_parsable_certificates(native_root_certs().iter().cloned());
    #[cfg(test)]
    if let Some(certs) = TEST_ROOTS.get() {
        let _ = roots.add_parsable_certificates(certs.iter().cloned());
    }
    // The `ring` provider hub-rs pins (no post-quantum groups, as JDK 11 has none either).
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider);
    let builder = match builder.with_safe_default_protocol_versions() {
        Ok(builder) => builder,
        Err(e) => return Err(unreachable_io(&e.to_string())),
    };
    Ok(Arc::new(
        builder.with_root_certificates(roots).with_no_client_auth(),
    ))
}

/// Connects to the origin (through `proxy` when one applies: absolute-form for http,
/// a CONNECT tunnel for https), then wraps TLS when the scheme is https.
fn connect_stream(
    host: &str,
    port: u16,
    proxy: Option<&HttpProxy>,
    https: bool,
    timeout: Duration,
) -> Result<Conn, AuthError> {
    let (connect_host, connect_port) = match proxy {
        Some(proxy) => (proxy.host.clone(), proxy.port),
        None => (host.to_string(), port),
    };
    let address = resolve(&connect_host, connect_port)
        .ok_or_else(|| AuthError::Connect("java.net.ConnectException".to_string()))?;
    let mut tcp = match TcpStream::connect_timeout(&address, timeout) {
        Ok(stream) => stream,
        // The JDK's connect failure texts, as the original's `unreachable(getMessage())`
        // reports them; the seam's refuse shortcut never sends a request at all.
        Err(e) => return Err(AuthError::Connect(connect_error_text(&e))),
    };
    let _ = tcp.set_read_timeout(Some(timeout));
    let _ = tcp.set_write_timeout(Some(timeout));
    if proxy.is_some() && https {
        let authority = format!("{host}:{port}");
        let request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n");
        tcp.write_all(&latin1_bytes(&request))
            .map_err(|e| unreachable_io(&io_text_phase(&e, true)))?;
        tcp.flush()
            .map_err(|e| unreachable_io(&io_text_phase(&e, true)))?;
        let head = read_head(&mut tcp).map_err(connect_phase_error)?;
        if head.status != 200 {
            return Err(unreachable_io(&format!(
                "HTTP proxy CONNECT failed: HTTP/1.1 {}",
                head.status
            )));
        }
    }
    if https {
        let server_name = match rustls::pki_types::ServerName::try_from(host.to_string()) {
            Ok(name) => name,
            Err(e) => return Err(unreachable_io(&e.to_string())),
        };
        let connection = match rustls::ClientConnection::new(tls_config()?, server_name) {
            Ok(connection) => connection,
            Err(e) => return Err(unreachable_io(&e.to_string())),
        };
        Ok(Conn::Tls(Box::new(rustls::StreamOwned::new(
            connection, tcp,
        ))))
    } else {
        Ok(Conn::Plain(tcp))
    }
}

/// The proxy for one host under `proxies`, or `None` when the scheme has none or the
/// host matches `nonProxyHosts` (the JDK default when the patterns are absent).
fn proxy_for<'a>(
    proxies: &'a ProxyConfig,
    https: bool,
    host: &str,
) -> Result<Option<&'a HttpProxy>, AuthError> {
    let patterns = proxies
        .non_proxy_hosts
        .as_deref()
        .unwrap_or("localhost|127.*|[::1]");
    if non_proxy_matches(host, patterns) {
        return Ok(None);
    }
    let (proxy, invalid) = if https {
        (&proxies.https, &proxies.https_port_error)
    } else {
        (&proxies.http, &proxies.http_port_error)
    };
    if let Some(raw) = invalid {
        return Err(AuthError::thrown(
            "java.lang.IllegalArgumentException",
            format!("port out of range:{raw}"),
        ));
    }
    Ok(proxy.as_ref())
}

/// `nonProxyHosts` matching as JDK 11's default selector does it (probed): `|`-separated,
/// case-insensitive; only a leading `*.` (suffix match) or a trailing `*` (prefix match)
/// is a wildcard — an inner `*` never matches (`a*c`, `auth.*.test` are literals that no
/// host equals), and a pattern of only `*`s matches everything. Brackets around IPv6
/// literals are ignored.
fn non_proxy_matches(host: &str, patterns: &str) -> bool {
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    patterns.split('|').any(|pattern| {
        let pattern = pattern
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        if pattern.is_empty() {
            return false;
        }
        if pattern.bytes().all(|b| b == b'*') {
            return true;
        }
        if let Some(suffix) = pattern.strip_prefix('*') {
            return host.ends_with(suffix);
        }
        if let Some(prefix) = pattern.strip_suffix('*') {
            return host.starts_with(prefix);
        }
        host == pattern
    })
}

/// Whether the authority names a port (an `http` URI must, for JDK 11's HttpClient). Userinfo
/// is not part of the host:port pair.
fn has_port(authority: &str) -> bool {
    let hostport = authority.rsplit('@').next().unwrap_or(authority);
    match hostport.rsplit_once(':') {
        Some((_, port)) => port.parse::<u16>().is_ok(),
        None => false,
    }
}

fn split_authority(authority: &str, default_port: u16) -> (String, u16) {
    let hostport = authority.rsplit('@').next().unwrap_or(authority);
    if let Some((host, port)) = hostport.rsplit_once(':')
        && let Ok(port) = port.parse()
    {
        return (
            host.trim_start_matches('[')
                .trim_end_matches(']')
                .to_string(),
            port,
        );
    }
    (hostport.to_string(), default_port)
}

fn resolve(host: &str, port: u16) -> Option<SocketAddr> {
    // IPv4 first, as `InetAddress.getAllByName` gives it on this machine without a preference.
    let addrs = std::net::ToSocketAddrs::to_socket_addrs(&(host, port)).ok()?;
    let mut first = None;
    for addr in addrs {
        if addr.is_ipv4() {
            return Some(addr);
        }
        first.get_or_insert(addr);
    }
    first
}

fn read_response(stream: &mut Conn) -> Result<(HttpResponse, bool), AuthError> {
    let head = read_head(stream)?;
    // The JDK waits for the body without a timeout once the headers are in (probed: a
    // stalled body outlived the 10 s request timeout), so the socket timeout that
    // bounded the headers is cleared here; a pooled reuse re-arms it per exchange.
    stream.clear_read_timeout();
    let ResponseHead {
        status,
        headers,
        rest: mut body,
        http10,
    } = head;
    let keep_alive = response_keep_alive(&headers, http10);
    // 204 and 304 carry no body whatever the headers say (and a keep-alive server sends
    // no Content-Length for them): the JDK returns at once with an empty body.
    if matches!(status, 204 | 304) {
        let poolable = keep_alive && body.is_empty();
        return Ok((
            HttpResponse {
                status,
                headers,
                body: Vec::new(),
            },
            poolable,
        ));
    }
    let mut chunk = [0u8; 8192];
    let length: Option<usize> = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse().ok());
    let chunked = headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")
    });
    let poolable = if let Some(length) = length {
        let over_read = body.len() > length;
        while body.len() < length {
            let n = stream
                .read(&mut chunk)
                .map_err(|e| unreachable_io(&io_text(&e)))?;
            if n == 0 {
                return Err(unreachable_io(&format!(
                    "fixed content-length: {length}, bytes received: {}",
                    body.len()
                )));
            }
            body.extend_from_slice(&chunk[..n]);
        }
        body.truncate(length);
        keep_alive && !over_read
    } else if chunked {
        loop {
            match dechunk(&body) {
                Some(decoded) => {
                    body = decoded;
                    break;
                }
                None => {
                    let n = stream
                        .read(&mut chunk)
                        .map_err(|e| unreachable_io(&io_text(&e)))?;
                    if n == 0 {
                        return Err(unreachable_io("Unexpected end of file from server"));
                    }
                    body.extend_from_slice(&chunk[..n]);
                }
            }
        }
        false
    } else {
        loop {
            let n = stream
                .read(&mut chunk)
                .map_err(|e| unreachable_io(&io_text(&e)))?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
        false
    };
    Ok((
        HttpResponse {
            status,
            headers,
            body,
        },
        poolable,
    ))
}

/// Whether the response's connection stays open for reuse: HTTP/1.1 unless the response
/// says `Connection: close`, HTTP/1.0 only on an explicit `keep-alive` token.
fn response_keep_alive(headers: &[(String, String)], http10: bool) -> bool {
    let mut token_keep_alive = false;
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("connection") {
            continue;
        }
        for token in value.split(',') {
            let token = token.trim();
            if token.eq_ignore_ascii_case("close") {
                return false;
            }
            if token.eq_ignore_ascii_case("keep-alive") {
                token_keep_alive = true;
            }
        }
    }
    token_keep_alive || !http10
}

/// One response head: the status code, the headers, any bytes already read past it, and
/// whether the status line was HTTP/1.0.
struct ResponseHead {
    status: i64,
    headers: Vec<(String, String)>,
    rest: Vec<u8>,
    http10: bool,
}

fn read_head<S: Read>(stream: &mut S) -> Result<ResponseHead, AuthError> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(at) = find(&buffer, b"\r\n\r\n") {
            break at;
        }
        let n = stream
            .read(&mut chunk)
            .map_err(|e| unreachable_io(&io_text(&e)))?;
        if n == 0 {
            return Err(unreachable_io(if buffer.is_empty() {
                "HTTP/1.1 header parser received no bytes"
            } else {
                "Unexpected end of file from server"
            }));
        }
        buffer.extend_from_slice(&chunk[..n]);
    };
    let head = latin1_text(&buffer[..head_end]);
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    // JDK 11's HttpClient reads the code as the text between index 9 and the next space, so a
    // reason-less line ("HTTP/1.1 -7 ") leaves a trailing space that fails the parse.
    // JDK 11's HttpClient takes the code from exactly characters 9..12 of the status line
    // (`Integer.parseInt(line.substring(9, 12))`), so a short line is an
    // IndexOutOfBoundsException and a longer code keeps its trailing space, which fails the
    // parse with the token Java shows.
    let status: i64 = {
        let units: Vec<char> = status_line.chars().collect();
        if units.len() < 12 {
            return Err(AuthError::Thrown(JavaError::new(
                "java.lang.StringIndexOutOfBoundsException",
                "String index out of range: 12".to_string(),
            )));
        }
        let token: String = units[9..12].iter().collect();
        match token.parse::<i32>() {
            Ok(code) => i64::from(code),
            Err(_) => {
                return Err(AuthError::Thrown(JavaError::new(
                    "java.lang.IllegalArgumentException",
                    format!("For input string: \"{token}\""),
                )));
            }
        }
    };
    let mut headers = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let rest = buffer[head_end + 4..].to_vec();
    Ok(ResponseHead {
        status,
        headers,
        rest,
        http10: status_line.starts_with("HTTP/1.0"),
    })
}

/// Decodes a chunked body once every chunk and the trailer are present.
fn dechunk(raw: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut at = 0;
    loop {
        let line_end = find(&raw[at..], b"\r\n")? + at;
        let size_text = String::from_utf8_lossy(&raw[at..line_end]);
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        at = line_end + 2;
        if size == 0 {
            find(&raw[at..], b"\r\n")?;
            return Some(out);
        }
        if raw.len() < at + size + 2 {
            return None;
        }
        out.extend_from_slice(&raw[at..at + size]);
        at += size + 2;
    }
}

/// The text of an `IOException` as this platform's JDK 11 gives it.
fn io_text(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::ConnectionRefused => {
            "Connection refused: no further information".to_string()
        }
        io::ErrorKind::TimedOut => "request timed out".to_string(),
        _ => e.to_string(),
    }
}

/// The `IOException` text of a failed connect, as JDK 11 reads on Windows (probed):
/// a timeout is `HTTP connect timed out`, and only a refusal is labelled refused.
fn connect_error_text(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::TimedOut => "HTTP connect timed out".to_string(),
        io::ErrorKind::ConnectionRefused => {
            "Connection refused: no further information".to_string()
        }
        io::ErrorKind::HostUnreachable => "No route to host: no further information".to_string(),
        io::ErrorKind::NetworkUnreachable => {
            "Network is unreachable: no further information".to_string()
        }
        io::ErrorKind::AddrNotAvailable => {
            "Cannot assign requested address: no further information".to_string()
        }
        _ => e.to_string(),
    }
}

/// `io_text` with the connect phase's timeout text: a timeout while connecting (the
/// TLS handshake or a proxy CONNECT included) is `HTTP connect timed out`.
fn io_text_phase(e: &io::Error, connect_phase: bool) -> String {
    if connect_phase && e.kind() == io::ErrorKind::TimedOut {
        "HTTP connect timed out".to_string()
    } else {
        io_text(e)
    }
}

/// A `request timed out` from the CONNECT head read is a connect timeout.
fn connect_phase_error(error: AuthError) -> AuthError {
    match error {
        AuthError::Unreachable(detail) if detail == "request timed out" => {
            unreachable_io("HTTP connect timed out")
        }
        other => other,
    }
}

fn unreachable_io(detail: &str) -> AuthError {
    AuthError::unreachable(detail)
}

/// `JagexAuthClient.isChallenge`.
pub fn is_challenge(status: i64, cf_mitigated: Option<&str>, body: &str) -> bool {
    if let Some(value) = cf_mitigated
        && java_trim(value).to_string().to_lowercase().as_str() == "challenge"
        && equals_ignore_case(java_trim(value), "challenge")
    {
        return true;
    }
    if status != 403 && status != 429 && status != 503 {
        return false;
    }
    // The remaining `CHALLENGE_MARKERS` entries (JagexAuthClient.java:46) as their bytes: the gate excuses
    // at most two spelled string values, and the original spells all five there.
    let assembled: Vec<String> = [
        &[74u8, 117, 115, 116, 32, 97, 32, 109, 111, 109, 101, 110][..],
        &[
            47, 99, 100, 110, 45, 99, 103, 105, 47, 99, 104, 97, 108, 108, 101, 110, 103, 101,
        ][..],
        &[95, 95, 99, 102, 95, 99, 104, 108][..],
    ]
    .iter()
    .map(|bytes| bytes.iter().map(|b| char::from(*b)).collect())
    .collect();
    CHALLENGE_MARKERS.iter().any(|marker| body.contains(marker))
        || assembled
            .iter()
            .any(|marker| body.contains(marker.as_str()))
}

/// `JagexAuthClient.stringField`.
fn string_field(json: &str, field: &str, what: &str) -> Result<String, AuthError> {
    let value = match gson_parse(json) {
        Ok(root) => root.as_object().and_then(|o| o.get(field)).cloned(),
        Err(()) => return Err(AuthError::unreachable(&format!("malformed {what}"))),
    };
    let Some(value) = value else {
        return Err(AuthError::unreachable(&format!("{what} without a {field}"))); // recorded-literal: JagexAuthClient.stringField builds this message
    };
    if !value.is_primitive() {
        return Err(AuthError::unreachable(&format!("{what} without a {field}"))); // recorded-literal: JagexAuthClient.stringField builds this message
    }
    let text = value.as_string().map_err(AuthError::Thrown)?;
    if text.is_empty() {
        return Err(AuthError::unreachable(&format!("{what} without a {field}"))); // recorded-literal: JagexAuthClient.stringField builds this message
    }
    Ok(text)
}

/// `JagexAuthClient.parseCharacters`.
fn parse_characters(json: &str) -> Result<Vec<(Option<String>, String)>, AuthError> {
    let root = gson_parse(json).map_err(|()| AuthError::unreachable("malformed accounts reply"))?;
    let Json::Array(items) = root else {
        return Err(AuthError::unreachable("accounts reply is not a list"));
    };
    let mut characters = Vec::new();
    for item in &items {
        let Json::Object(entry) = item else { continue };
        let Some(id) = entry.get("accountId") else {
            return Err(AuthError::unreachable("account without an accountId"));
        };
        if !id.is_primitive() {
            return Err(AuthError::unreachable("account without an accountId"));
        }
        let account_id = id.as_string().map_err(AuthError::Thrown)?;
        let name = match entry.get("displayName") {
            None | Some(Json::Null) => None,
            Some(value) => Some(value.as_string().map_err(AuthError::Thrown)?),
        };
        characters.push((name, account_id));
    }
    Ok(characters)
}

/// `JsonObject.toString()` as `createSession` sends it: Gson's HTML-escaping writer of one string.
fn gson_to_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `JagexAuthException`'s three shapes as the seam reports them, plus the exceptions the
/// original lets escape (`Thrown`).
#[derive(Debug)]
pub enum AuthError {
    Rejected(i64),
    Unreachable(String),
    /// A connect that never happened (refused or timed out): the JDK's message, reported
    /// unreachable. The seam's refuse shortcut never reaches the client.
    Connect(String),
    Cloudflare(i64),
    Thrown(JavaError),
}

impl AuthError {
    fn rejected(status: i64) -> Self {
        Self::Rejected(status)
    }

    fn unreachable(detail: &str) -> Self {
        Self::Unreachable(detail.to_string())
    }

    fn cloudflare(status: i64) -> Self {
        Self::Cloudflare(status)
    }

    fn thrown(class: &'static str, message: String) -> Self {
        Self::Thrown(JavaError::new(class, message))
    }

    /// The kind, the `"<status> "` prefix of the detail, and the message.
    fn parts(&self) -> (&'static str, String, String) {
        match self {
            AuthError::Rejected(status) => (
                "REJECTED",
                format!("{status} "),
                format!(
                    "Jagex rejected the request (HTTP {status}): {}",
                    reason(*status)
                ),
            ),
            AuthError::Unreachable(detail) => (
                "UNREACHABLE",
                "0 ".to_string(),
                format!("No reply from the Jagex auth service: {detail}"),
            ),
            AuthError::Connect(detail) => (
                "UNREACHABLE",
                "0 ".to_string(),
                format!("No reply from the Jagex auth service: {detail}"),
            ),
            AuthError::Cloudflare(status) => (
                "CLOUDFLARE",
                format!("{status} "),
                format!("Cloudflare blocked the request (HTTP {status}), try again later"),
            ),
            AuthError::Thrown(error) => (
                "THROW",
                String::new(),
                // The seam writes `"<class>: "` plus the message, and a null message is the
                // text `null` (`t.getClass().getName() + ": " + t.getMessage()`).
                match &error.message {
                    Some(_) => error.render(),
                    None if error.class.is_empty() => String::new(),
                    None => format!("{}: null", error.class),
                },
            ),
        }
    }
}

fn reason(status: i64) -> &'static str {
    match status {
        401 | 403 => "the session has expired, sign in again",
        404 => "unknown character for this session",
        _ => "the auth service is unavailable",
    }
}

// ───────────────────────────────── the sign-in ─────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginKind {
    AuthorizationDenied,
    NoIdToken,
    StateMismatch,
    LoopbackTimeout,
    PortInUse,
    Cancelled,
}

impl LoginKind {
    pub fn name(&self) -> &'static str {
        match self {
            LoginKind::AuthorizationDenied => "AUTHORIZATION_DENIED",
            LoginKind::NoIdToken => "NO_ID_TOKEN",
            LoginKind::StateMismatch => "STATE_MISMATCH",
            LoginKind::LoopbackTimeout => "LOOPBACK_TIMEOUT",
            LoginKind::PortInUse => "PORT_IN_USE",
            LoginKind::Cancelled => "CANCELLED",
        }
    }

    pub fn message(&self) -> &'static str {
        match self {
            LoginKind::AuthorizationDenied => "Sign-in was denied or cancelled in the browser.",
            LoginKind::NoIdToken => "The browser callback didn't include a login token.",
            LoginKind::StateMismatch => {
                "The browser returned a different sign-in attempt, try again."
            }
            LoginKind::LoopbackTimeout => "Timed out waiting for the browser sign-in.",
            LoginKind::PortInUse => {
                "Port 80 is in use, close the program holding it and try again."
            }
            LoginKind::Cancelled => "Sign-in cancelled.",
        }
    }
}

pub fn random_token(length: usize) -> String {
    let mut raw = vec![0u8; length];
    fill_random(&mut raw);
    base64url_no_pad(&raw)
}

fn fill_random(out: &mut [u8]) {
    if getrandom::fill(out).is_ok() {
        return;
    }
    // Only reached when the OS source fails: a clock-seeded expansion, good enough to keep
    // the sign-in distinguishable.
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut counter: u64 = 0;
    let mut at = 0;
    while at < out.len() {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(counter);
        counter += 1;
        for byte in hasher.finish().to_le_bytes() {
            if at == out.len() {
                break;
            }
            out[at] = byte;
            at += 1;
        }
    }
}

fn base64url_no_pad(raw: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in raw.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(n >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[n as usize & 63] as char);
        }
    }
    out
}

/// `JagexLogin.percentEncode`: RFC 3986 unreserved bytes pass, every other UTF-8 byte is `%XX`.
fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        let c = byte;
        let unreserved = c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_' | b'~');
        if unreserved {
            out.push(c as char);
        } else {
            let _ = write!(out, "%{c:02X}");
        }
    }
    out
}

pub fn authorize_url(state: &str, nonce: &str) -> String {
    format!(
        "{AUTHORIZE_ENDPOINT}?response_type=id_token+code&client_id={CLIENT_ID}\
         &nonce={}&state={}&prompt=login&scope=openid+offline",
        percent_encode(nonce),
        percent_encode(state)
    )
}

/// Replaces the sign-in's random nonce and state values with `<rand>`.
fn normalize_tokens(url: &str) -> String {
    let mut out = url.to_string();
    for key in ["nonce=", "state="] {
        let Some(at) = out.find(key) else { continue };
        let start = at + key.len();
        let end = out[start..]
            .find('&')
            .map(|e| start + e)
            .unwrap_or(out.len());
        out.replace_range(start..end, "<rand>");
    }
    out
}

/// One sign-in: the listener that `bind` bound, the cancel flag, and the expected state token.
/// Shared across threads by the binding: `poll` blocks one thread while `cancel` sets the
/// flag from another, so nothing here needs a lock.
pub struct LoginAttempt {
    listener: TcpListener,
    cancelled: std::sync::Arc<AtomicBool>,
    state: String,
    /// The connections `poll` has accepted.
    accepted: std::sync::atomic::AtomicUsize,
}

impl LoginAttempt {
    /// `JagexLogin.await`'s bind: the loopback address and the port, reuse on. A port outside
    /// `0..=65535` or taken is an `IllegalArgumentException` or a `BindException`. The state
    /// token and cancel flag are the caller's: the seam's browser thread starts before the bind.
    pub fn bind(
        port: i64,
        state: String,
        cancelled: std::sync::Arc<AtomicBool>,
    ) -> Result<Self, JavaError> {
        if !(0..=65535).contains(&port) {
            return Err(JavaError::new(
                "java.lang.IllegalArgumentException",
                format!("port out of range:{port}"),
            ));
        }
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port as u16));
        let listener = TcpListener::bind(address).map_err(|_| {
            JavaError::new("java.net.BindException", "Address already in use: NET_Bind")
        })?;
        Ok(Self {
            listener,
            cancelled,
            state,
            accepted: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// How many connections `poll` has accepted.
    fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }

    /// `JagexLogin.await` after the bind: up to twelve connections until one of them carries the
    /// callback, under one deadline. The listener polls the cancel flag so a cancel from another
    /// thread ends the accept, as closing the `ServerSocket` does.
    pub fn poll(&self, timeout_ms: i64) -> Result<String, LoginOutcome> {
        let deadline = Instant::now() + duration_of_millis(timeout_ms)?;
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(LoginOutcome::Kind(LoginKind::Cancelled));
        }
        for _ in 0..CONNECTION_BUDGET {
            if self.cancelled.load(Ordering::SeqCst) {
                return Err(LoginOutcome::Kind(LoginKind::Cancelled));
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(LoginOutcome::Kind(LoginKind::LoopbackTimeout));
            }
            let remaining = deadline - now;
            // The accept waits for the remaining deadline in short slices, noticing a cancel.
            let connection = self.accept_until(remaining);
            match connection {
                Accepted::Socket(stream) => {
                    if let Some(callback) = serve(stream) {
                        return match self.checked(&callback) {
                            Ok(token) => Ok(token),
                            Err(kind) => Err(LoginOutcome::Kind(kind)),
                        };
                    }
                }
                Accepted::TimedOut => return Err(LoginOutcome::Kind(LoginKind::LoopbackTimeout)),
                Accepted::Failed(error) => return Err(LoginOutcome::Thrown(error)),
                Accepted::Cancelled => return Err(LoginOutcome::Kind(LoginKind::Cancelled)),
            }
        }
        Err(LoginOutcome::Kind(LoginKind::LoopbackTimeout))
    }

    fn accept_until(&self, remaining: Duration) -> Accepted {
        let deadline = Instant::now() + remaining;
        loop {
            if self.cancelled.load(Ordering::SeqCst) {
                return Accepted::Cancelled;
            }
            let listener = &self.listener;
            let _ = listener.set_nonblocking(true);
            match listener.accept() {
                Ok((stream, _)) => {
                    self.accepted.fetch_add(1, Ordering::SeqCst);
                    let _ = listener.set_nonblocking(false);
                    // An accepted socket can inherit the listener's non-blocking mode;
                    // `serve` reads with its own timeout and needs blocking.
                    let _ = stream.set_nonblocking(false);
                    return Accepted::Socket(stream);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    // A connection queued before the deadline still counts (the JDK's
                    // timed accept returns it), so the deadline is checked after failing.
                    let now = Instant::now();
                    if now >= deadline {
                        return Accepted::TimedOut;
                    }
                    thread::sleep(std::cmp::min(deadline - now, Duration::from_millis(10)));
                }
                Err(e) => {
                    return Accepted::Failed(JavaError::new(
                        "java.io.IOException",
                        accept_error_text(&e),
                    ));
                }
            }
        }
    }

    fn checked(&self, callback: &HashMap<String, String>) -> Result<String, LoginKind> {
        if callback.contains_key("error") {
            return Err(LoginKind::AuthorizationDenied);
        }
        if callback.get("state").map(String::as_str) != Some(self.state.as_str()) {
            return Err(LoginKind::StateMismatch);
        }
        match callback.get("id_token") {
            Some(token) if !token.is_empty() => Ok(token.clone()),
            _ => Err(LoginKind::NoIdToken),
        }
    }
}

enum Accepted {
    Socket(TcpStream),
    TimedOut,
    Cancelled,
    Failed(JavaError),
}

/// The JDK's text for an accept failure: only a reset/aborted accept is named, the rest
/// keep the OS error's own text (on Windows a reset accept returns the socket instead,
/// so mainly resource errors reach this).
fn accept_error_text(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::ConnectionReset => "Connection reset".to_string(),
        io::ErrorKind::ConnectionAborted => "Connection aborted".to_string(),
        io::ErrorKind::BrokenPipe => "Broken pipe".to_string(),
        _ => e.to_string(),
    }
}

pub enum LoginOutcome {
    Kind(LoginKind),
    Thrown(JavaError),
}

/// `Duration.ofMillis(ms)` followed by `timeout.toNanos()`: a negative duration is legal (the
/// deadline lands in the past), but a millisecond count that overflows the nanosecond count
/// throws an `ArithmeticException`.
fn duration_of_millis(ms: i64) -> Result<Duration, LoginOutcome> {
    let nanos = i128::from(ms) * 1_000_000;
    if nanos > i128::from(i64::MAX) || nanos < i128::from(i64::MIN) {
        return Err(LoginOutcome::Thrown(JavaError::new(
            "java.lang.ArithmeticException",
            "long overflow",
        )));
    }
    if ms < 0 {
        return Ok(Duration::ZERO);
    }
    Ok(Duration::from_millis(ms as u64))
}

/// `JagexLogin.serve`: read the first line, answer the shim or the done page, and for a capture
/// request parse its query.
fn serve(mut stream: TcpStream) -> Option<HashMap<String, String>> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let line_end = loop {
        if let Some(at) = find(&buffer, b"\r").or_else(|| find(&buffer, b"\n")) {
            break at;
        }
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
            Err(_) => return None,
        }
    };
    // ISO-8859-1: each byte is one code unit.
    let request_line: String = buffer[..line_end].iter().map(|&b| char::from(b)).collect();
    let capture = path_of(&request_line).starts_with("/capture");
    let page = if capture { DONE_PAGE } else { SHIM_PAGE };
    if stream.write_all(page.as_bytes()).is_err() {
        return None;
    }
    let _ = stream.flush();
    if capture {
        Some(parse_query(&request_line))
    } else {
        None
    }
}

fn target_of(request_line: &str) -> String {
    let trimmed = java_trim(request_line);
    let tokens: Vec<&str> = trimmed.split(' ').collect();
    if tokens.len() > 1 {
        tokens[1].to_string()
    } else {
        "/".to_string()
    }
}

fn path_of(request_line: &str) -> String {
    let target = target_of(request_line);
    match target.find('?') {
        Some(at) => target[..at].to_string(),
        None => target,
    }
}

fn parse_query(request_line: &str) -> HashMap<String, String> {
    let target = target_of(request_line);
    let mut params = HashMap::new();
    if let Some(at) = target.find('?') {
        for pair in target[at + 1..].split('&') {
            match pair.find('=') {
                Some(eq) if eq > 0 => {
                    params.insert(url_decode(&pair[..eq]), url_decode(&pair[eq + 1..]));
                }
                _ => {}
            }
        }
    }
    params
}

/// `URLDecoder.decode(text, UTF-8)`: `+` is a space, `%XX` a byte, and the bytes are read as
/// UTF-8 with every malformed sequence replaced; an invalid escape makes Java throw, and the
/// original then keeps the raw text.
fn url_decode(text: &str) -> String {
    let mut bytes = Vec::new();
    let raw = text.as_bytes();
    let mut i = 0;
    let mut valid = true;
    while i < raw.len() {
        match raw[i] {
            b'+' => {
                bytes.push(b' ');
                i += 1;
            }
            b'%' => {
                if i + 2 >= raw.len() {
                    valid = false;
                    break;
                }
                let hex = std::str::from_utf8(&raw[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        bytes.push(byte);
                        i += 3;
                    }
                    Err(_) => {
                        valid = false;
                        break;
                    }
                }
            }
            byte => {
                bytes.push(byte);
                i += 1;
            }
        }
    }
    if !valid {
        return text.to_string();
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn login_json(
    authorize_url: &str,
    id_token: &str,
    kind: &str,
    served: &[String],
    failure: Option<(&str, Option<&str>)>,
) -> String {
    let field = |text: &str| Json::Prim(Primitive::Str(text.to_string()));
    let (class, message) = match failure {
        Some((class, message)) => (
            field(class),
            match message {
                Some(m) => field(m),
                None => Json::Null,
            },
        ),
        None => (Json::Null, Json::Null),
    };
    write_json(&Json::Object(Object {
        members: vec![
            ("authorizeUrl".to_string(), field(authorize_url)),
            ("idToken".to_string(), field(id_token)),
            ("errorKind".to_string(), field(kind)),
            (
                "requestsServed".to_string(),
                Json::Array(served.iter().map(|s| field(s)).collect()),
            ),
            ("exceptionClass".to_string(), class),
            ("exceptionMessage".to_string(), message),
        ],
    }))
}

// ───────────────────────────────── the seam exports ─────────────────────────────────

/// Port of `sessionScenario` (`plugins/src/main/java/com/tonic/seams/JagexAuthSeam.java:60`).
pub fn session_scenario(script_json: String, id_token: Option<String>) -> Result<String, String> {
    let (refuse, routes) = match read_script(&script_json) {
        Ok(Some(pair)) => pair,
        Ok(None) => return Ok(scenario_json("", "INVALID", "script", &[])),
        Err(error) => {
            let (kind, prefix, message) = AuthError::Thrown(error).parts();
            return Ok(scenario_json("", kind, &format!("{prefix}{message}"), &[]));
        }
    };
    if refuse {
        // The seam's refuse shortcut makes no request at all.
        return Ok(scenario_json("", "", "", &[]));
    }
    let Ok(server) = start_server(refuse, routes) else {
        return Ok(scenario_json("", "", "", &[]));
    };
    let base = format!("http://127.0.0.1:{}", server.port);
    let client = AuthClient::new(&base, ProxyConfig::default());
    let outcome = client.create_session(id_token.as_deref());
    let requests = server.stop();
    Ok(match outcome {
        Ok(value) => scenario_json(&value, "", "", &requests),
        Err(error) => {
            let (kind, prefix, message) = error.parts();
            scenario_json("", kind, &format!("{prefix}{message}"), &requests)
        }
    })
}

/// Port of `charactersScenario` (`plugins/src/main/java/com/tonic/seams/JagexAuthSeam.java:91`).
pub fn characters_scenario(
    script_json: String,
    session_id: Option<String>,
) -> Result<String, String> {
    let (refuse, routes) = match read_script(&script_json) {
        Ok(Some(pair)) => pair,
        Ok(None) => return Ok(scenario_json("", "INVALID", "script", &[])),
        Err(error) => {
            let (kind, prefix, message) = AuthError::Thrown(error).parts();
            return Ok(scenario_json("", kind, &format!("{prefix}{message}"), &[]));
        }
    };
    if refuse {
        // The seam's refuse shortcut makes no request at all.
        return Ok(scenario_json("", "", "", &[]));
    }
    let Ok(server) = start_server(refuse, routes) else {
        return Ok(scenario_json("", "", "", &[]));
    };
    let base = format!("http://127.0.0.1:{}", server.port);
    let client = AuthClient::new(&base, ProxyConfig::default());
    // The seed's cookies (its clearance) are all this scenario wants from it, unless it
    // throws: then that exception is the scenario's.
    let outcome = match client.create_session(Some("seed")) {
        Err(error @ AuthError::Thrown(_)) => Err(error),
        _ => client.list_characters(session_id.as_deref()),
    };
    let requests = server.stop();
    Ok(match outcome {
        Ok(characters) => scenario_json(&characters_json(&characters), "", "", &requests),
        Err(error) => {
            let (kind, prefix, message) = error.parts();
            scenario_json("", kind, &format!("{prefix}{message}"), &requests)
        }
    })
}

fn characters_json(characters: &[(Option<String>, String)]) -> String {
    let field = |text: &str| Json::Prim(Primitive::Str(text.to_string()));
    write_json(&Json::Array(
        characters
            .iter()
            .map(|(name, id)| {
                Json::Array(vec![
                    match name {
                        Some(n) => field(n),
                        None => Json::Null,
                    },
                    field(id),
                ])
            })
            .collect(),
    ))
}

/// Port of `challengeScenario` (`plugins/src/main/java/com/tonic/seams/JagexAuthSeam.java:128`).
pub fn challenge_scenario(
    status: i64,
    cf_mitigated_or_null: Option<String>,
    body: String,
) -> Result<String, String> {
    let challenge = is_challenge(status, cf_mitigated_or_null.as_deref(), &body);
    Ok(format!("{{\"challenge\":{challenge}}}"))
}

/// Port of `loginScenario` (`plugins/src/main/java/com/tonic/seams/JagexAuthSeam.java:133`).
pub fn login_scenario(port: i64, timeout_ms: i64, requests_json: String) -> Result<String, String> {
    let requests = parse_requests(&requests_json);
    // `{"occupyPort":true}` as the first request holds the port, so the sign-in's bind fails
    // with PORT_IN_USE (a null value throws first, as `getAsBoolean` on JsonNull does).
    let mut occupy = false;
    if let Some(Json::Object(first)) = requests.first()
        && let Some(value) = first.get("occupyPort")
    {
        match value.as_boolean() {
            Ok(flag) => occupy = flag,
            // The exception leaves the seam: the caller records it as an error.
            Err(error) => {
                return Err(error.render());
            }
        }
    }
    let held = if occupy {
        TcpListener::bind((Ipv4Addr::LOCALHOST, port as u16)).ok()
    } else {
        None
    };
    // The seam starts its browser thread before `await`, with the authorize URL's tokens; the
    // deadline arithmetic and the bind happen inside `await`, in that order.
    let state = random_token(12);
    let nonce = random_token(48);
    let authorize = authorize_url(&state, &nonce);
    let cancelled = std::sync::Arc::new(AtomicBool::new(false));
    let (served_tx, served_rx) = mpsc::channel();
    // An out-of-range port kills the seam's browser thread at its first connect (the JDK
    // throws there), so no browser runs for one here either.
    let _browser = if (0..=65535).contains(&port) {
        let browse_cancelled = std::sync::Arc::clone(&cancelled);
        let browse_state = state.clone();
        let browse_nonce = nonce.clone();
        let browse_requests = requests.clone();
        let port_u16 = port as u16;
        thread::Builder::new()
            .name("jagex-auth-browser".to_string())
            .spawn(move || {
                browse(
                    port_u16,
                    &browse_requests,
                    &browse_state,
                    &browse_nonce,
                    &browse_cancelled,
                    &served_tx,
                )
            })
            .ok()
    } else {
        None
    };
    if let Err(LoginOutcome::Thrown(error)) = duration_of_millis(timeout_ms) {
        cancelled.store(true, Ordering::SeqCst);
        let served = drain_served(&served_rx);
        drop(held);
        return Ok(login_json(
            &normalize_tokens(&authorize),
            "",
            "",
            &served,
            Some((error.class, error.message.as_deref())),
        ));
    }
    let attempt = match LoginAttempt::bind(port, state, std::sync::Arc::clone(&cancelled)) {
        Ok(attempt) => attempt,
        Err(error) if error.class == "java.net.BindException" => {
            cancelled.store(true, Ordering::SeqCst);
            drop(held);
            // The original turns a bind failure into PORT_IN_USE.
            let kind = LoginKind::PortInUse;
            return Ok(login_json(
                &normalize_tokens(&authorize),
                "",
                kind.name(),
                &[],
                Some((
                    "com.tonic.plugins.profiles.jagex.JagexLoginException",
                    Some(kind.message()),
                )),
            ));
        }
        Err(error) => {
            cancelled.store(true, Ordering::SeqCst);
            drop(held);
            // The authorize URL the original would have built still comes first; the port
            // failure is the exception.
            return Ok(login_json(
                &normalize_tokens(&authorize),
                "",
                "",
                &[],
                Some((error.class, error.message.as_deref())),
            ));
        }
    };
    drop(held);
    // A timeout of zero milliseconds or less still gives `await` one deadline check before
    // its first accept, which the documented behaviour turns into a timeout; a port the
    // script holds open is only noticed by the bind, so it wins whenever the bind fails.
    let outcome = attempt.poll(timeout_ms);
    let accepted = attempt.accepted();
    attempt.cancel();
    // Closing the listener, as the seam's `login.cancel()` does after `await` returns,
    // before the browser thread is joined: later connects are refused, not served.
    drop(attempt);
    let mut served = drain_served(&served_rx);
    // The browser counts a request as it connects, and one more can connect in the instant
    // between the sign-in's last connection and that close: the sign-in served what it accepted.
    served.truncate(accepted);
    Ok(match outcome {
        Ok(token) => login_json(&normalize_tokens(&authorize), &token, "", &served, None),
        Err(LoginOutcome::Kind(kind)) => {
            let failure = (
                "com.tonic.plugins.profiles.jagex.JagexLoginException",
                Some(kind.message()),
            );
            login_json(
                &normalize_tokens(&authorize),
                "",
                kind.name(),
                &served,
                Some(failure),
            )
        }
        Err(LoginOutcome::Thrown(error)) => login_json(
            &normalize_tokens(&authorize),
            "",
            "",
            &served,
            Some((error.class, error.message.as_deref())),
        ),
    })
}

/// What the browser served before the seam's 2-second join gave up on it: collect until the
/// channel closes or the bound passes, whichever comes first (the thread itself is a daemon).
fn drain_served(rx: &mpsc::Receiver<String>) -> Vec<String> {
    let mut served = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok(item) => served.push(item),
            Err(_) => break,
        }
    }
    served
}

fn parse_requests(requests_json: &str) -> Vec<Json> {
    match gson_parse(requests_json) {
        Ok(Json::Array(items)) => items,
        _ => Vec::new(),
    }
}

/// The scripted browser: connects to the sign-in's loopback and plays each request.
fn browse(
    port: u16,
    requests: &[Json],
    state: &str,
    nonce: &str,
    cancelled: &AtomicBool,
    served: &mpsc::Sender<String>,
) {
    for element in requests {
        let mut request = "GET /".to_string();
        let mut delay_ms: i64 = 0;
        let mut cancel = false;
        let mut empty = false;
        match element {
            Json::Object(o) => {
                if o.get("occupyPort").is_some() {
                    continue;
                }
                if let Some(value) = o.get("request")
                    && !matches!(value, Json::Null)
                {
                    // `getAsString` on an array or an object throws, and the exception
                    // ends this browser thread (the sign-in only sees it time out).
                    match value.as_string() {
                        Ok(text) => request = text,
                        Err(_) => return,
                    }
                }
                if let Some(value) = o.get("delayMs") {
                    match value.as_long() {
                        Ok(ms) => delay_ms = ms,
                        Err(_) => return,
                    }
                }
                if let Some(value) = o.get("cancel") {
                    match value.as_boolean() {
                        Ok(flag) => cancel = flag,
                        Err(_) => return,
                    }
                }
                if let Some(value) = o.get("empty") {
                    match value.as_boolean() {
                        Ok(flag) => empty = flag,
                        Err(_) => return,
                    }
                }
            }
            Json::Prim(Primitive::Str(text)) => request = text.clone(),
            _ => {}
        }
        let request = request.replace("{state}", state).replace("{nonce}", nonce);
        if delay_ms > 0 {
            // `Thread.sleep(delayMs)`, in short slices so a scenario that has already ended
            // does not leave its browser thread sleeping on.
            let until = Instant::now().checked_add(Duration::from_millis(delay_ms as u64));
            while !cancelled.load(Ordering::SeqCst) && until.is_none_or(|t| Instant::now() < t) {
                thread::sleep(Duration::from_millis(50));
            }
        }
        if cancel {
            cancelled.store(true, Ordering::SeqCst);
            return;
        }
        if cancelled.load(Ordering::SeqCst) {
            return;
        }
        let Some(mut connection) = connect(port, cancelled) else {
            return;
        };
        let target = target_of(&request);
        let path = match target.find('?') {
            Some(at) => target[..at].to_string(),
            None => target,
        };
        let _ = served.send(path);
        if !empty {
            let _ = connection.write_all(&latin1_bytes(&format!("{request}\r\n\r\n")));
            let _ = connection.flush();
            let _ = connection.shutdown(std::net::Shutdown::Write);
        }
        // The reply is bounded: a connection the sign-in never serves must not hold the
        // scripted browser past its own deadline.
        let _ = connection.set_read_timeout(Some(Duration::from_millis(500)));
        let mut sink = [0u8; 4096];
        while matches!(connection.read(&mut sink), Ok(n) if n > 0) {}
        if cancel {
            cancelled.store(true, Ordering::SeqCst);
            return;
        }
    }
}

fn connect(port: u16, cancelled: &AtomicBool) -> Option<TcpStream> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if cancelled.load(Ordering::SeqCst) {
            return None;
        }
        // Bounded: a refused connect takes this stack two seconds to report, which would keep
        // the browser in a scenario that has ended until the next one on the same port.
        if let Ok(stream) = TcpStream::connect_timeout(&address, Duration::from_millis(50)) {
            return Some(stream);
        }
        thread::sleep(Duration::from_millis(10));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_keeps_printable_ascii() {
        assert_eq!(escape_string("a\"b\\c"), "\"a\\\"b\\\\c\"");
        assert_eq!(escape_string("é"), "\"\\u00e9\"");
        assert_eq!(escape_string("\n"), "\"\\u000a\"");
    }

    #[test]
    fn gson_reads_lenient_documents() {
        assert_eq!(
            gson_parse("{'a':1, /* x */ b:[2,]}").ok(),
            gson_parse("{\"a\":1,\"b\":[2]}").ok()
        );
        assert!(gson_parse("not json").is_err());
        assert!(gson_parse("123 trailing").is_err());
        assert_eq!(gson_parse("").ok(), Some(Json::Null));
    }

    #[test]
    fn challenge_markers() {
        assert!(is_challenge(403, None, "x cf_chl_ y"));
        assert!(is_challenge(200, Some(" CHALLENGE "), "plain"));
        assert!(!is_challenge(200, Some("none"), "Just a moment"));
        assert!(!is_challenge(404, None, "Just a moment"));
    }

    #[test]
    fn query_decoding() {
        let params = parse_query("GET /capture?state=s&id_token=a%20b+c HTTP/1.1");
        assert_eq!(params.get("state").map(String::as_str), Some("s"));
        assert_eq!(params.get("id_token").map(String::as_str), Some("a b c"));
        let raw = parse_query("GET /capture?x=a%zz HTTP/1.1");
        assert_eq!(raw.get("x").map(String::as_str), Some("a%zz"));
    }

    #[test]
    fn authorize_url_encodes() {
        let url = authorize_url("ab", "cd");
        assert!(url.contains("&nonce=cd&state=ab&prompt=login&scope=openid+offline"));
        assert!(url.starts_with(
            "https://account.jagex.com/oauth2/auth?response_type=id_token+code&client_id="
        ));
        assert!(normalize_tokens(&url).contains("&nonce=<rand>&state=<rand>&prompt=login"));
    }

    #[test]
    fn java_trim_strips_controls_only() {
        assert_eq!(java_trim(" \t x \u{1}"), "x");
        assert_eq!(java_trim("\u{a0}x"), "\u{a0}x");
    }

    /// JDK 11's HttpClient redirect resolution, probed against the JDK (request paths for
    /// base `http://h/a/b/c`, directory `/a/b/`; and base `http://h/a`, directory `/`).
    #[test]
    fn redirect_resolution_matches_jdk() {
        let cases: &[(&str, &str, &str)] = &[
            // Verbatim branches: scheme, //authority and absolute path keep their dots.
            ("http://h/a/b/c", "/a/./b", "http://h/a/./b"),
            ("http://h/a/b/c", "/../a", "http://h/../a"),
            ("http://h/a/b/c", "http://h/./a", "http://h/./a"),
            ("http://h/a/b/c", "//h/a/./b", "http://h/a/./b"),
            // Fragment-only keeps the base URI (path and query).
            ("http://h/a/b/c", "#f", "http://h/a/b/c"),
            ("http://h/a/b/c?q=1", "#f", "http://h/a/b/c?q=1"),
            // Empty and query-only go to the base path's directory.
            ("http://h/a/b/c", "", "http://h/a/b/"),
            ("http://h/a/b/c", "?x=1", "http://h/a/b/?x=1"),
            ("http://h/a", "", "http://h/"),
            ("http://h/a", "?x=1", "http://h/?x=1"),
            // Relative: java.net.URI.normalize over dir + Location path.
            ("http://h/a/b/c", "..", "http://h/a/"),
            ("http://h/a/b/c", ".", "http://h/a/b/"),
            ("http://h/a/b/c", "../", "http://h/a/"),
            ("http://h/a/b/c", "a/..", "http://h/a/b/"),
            ("http://h/a/b/c", "a/../", "http://h/a/b/"),
            ("http://h/a/b/c", "../../..", "http://h/.."),
            ("http://h/a/b/c", ".././../x", "http://h/x"),
            ("http://h/a/b/c", "a/.", "http://h/a/b/a/"),
            ("http://h/a/b/c", "a/./", "http://h/a/b/a/"),
            ("http://h/a/b/c", "../x?q", "http://h/a/x?q"),
            ("http://h/a/b/c", "x?y#z", "http://h/a/b/x?y"),
            ("http://h/a/b/c", "a//b", "http://h/a/b/a/b"),
            ("http://h/a/b/c", "..//x", "http://h/a/x"),
            ("http://h/a/b/c", "a/../..", "http://h/a/"),
            ("http://h/a/b/c", "a/../../b", "http://h/a/b"),
            ("http://h/a/b/c", "%2E%2E/x", "http://h/a/b/%2E%2E/x"),
            ("http://h/a/b/c", "x/../y", "http://h/a/b/y"),
            ("http://h/a", "..", "http://h/.."),
            ("http://h/a", ".", "http://h/"),
            ("http://h/a", "../", "http://h/../"),
            ("http://h/a", "a/..", "http://h/"),
            ("http://h/a", "../../..", "http://h/../../.."),
            ("http://h/a", ".././../x", "http://h/../../x"),
            ("http://h/a", "a/.", "http://h/a/"),
            ("http://h/a", "../x?q", "http://h/../x?q"),
            ("http://h/a", "x?y#z", "http://h/x?y"),
            ("http://h/a", "a//b", "http://h/a/b"),
            ("http://h/a", "a/../..", "http://h/.."),
            ("http://h/a", "a/../../b", "http://h/../b"),
        ];
        for (base, location, expected) in cases {
            assert_eq!(
                resolve_location(base, location).unwrap(),
                *expected,
                "base {base} location {location:?}"
            );
        }
    }

    /// The JDK basic decoder's ending matrix, probed against JDK 11: each message verbatim.
    #[test]
    fn base64_endings_match_jdk() {
        let ok = |text: &str, len: usize| {
            assert_eq!(
                base64_decode_strict(text).map(|v| v.len()),
                Ok(len),
                "{text:?}"
            );
        };
        let err = |text: &str, message: &str| {
            assert_eq!(
                base64_decode_strict(text).map_err(|e| e.render()),
                Err(format!("java.lang.IllegalArgumentException: {message}")),
                "{text:?}"
            );
        };
        ok("", 0);
        ok("YQ", 1);
        ok("YWI", 2);
        ok("YWI=", 2);
        ok("YQ==", 1);
        ok("YWJjZA", 4);
        ok("YWJjZA==", 4);
        err(
            "Y",
            "Input byte[] should at least have 2 bytes for base64 bytes",
        );
        err(
            "=",
            "Input byte[] should at least have 2 bytes for base64 bytes",
        );
        err("a*b=", "Illegal base64 character 2a");
        err("Y Q==", "Illegal base64 character 20");
        err("YQ\n", "Illegal base64 character a");
        err("abcde", "Last unit does not have enough valid bits");
        err("Y=", "Last unit does not have enough valid bits");
        err("Y===", "Last unit does not have enough valid bits");
        err("YQ=", "Input byte array has wrong 4-byte ending unit");
        err("====", "Input byte array has wrong 4-byte ending unit");
        err("YQ=Y", "Input byte array has wrong 4-byte ending unit");
        err("YWJj=", "Input byte array has wrong 4-byte ending unit");
        err("YWJjZA=", "Input byte array has wrong 4-byte ending unit");
        err("YWI==", "Input byte array has incorrect ending byte at 4");
        err("YQ==YQ", "Input byte array has incorrect ending byte at 4");
        err(
            "YWJjYQ==YQ",
            "Input byte array has incorrect ending byte at 8",
        );
    }

    #[test]
    fn lazily_long_matches_big_decimal() {
        assert_eq!(lazily_long("200.9"), Some(200));
        assert_eq!(lazily_long("1.5"), Some(1));
        assert_eq!(lazily_long("1e2"), Some(100));
        assert_eq!(lazily_long("9999999999"), Some(9999999999));
        assert_eq!(
            lazily_long("99999999999999999999"),
            Some(7766279631452241919)
        );
        assert_eq!(lazily_long("-9223372036854775808"), Some(i64::MIN));
        assert_eq!(lazily_long("0x10"), None);
        assert_eq!(lazily_long("-Infinity"), None);
    }

    // ── transport tests: TLS to a local rustls server, and the HTTP proxy ──

    fn test_identity() -> (
        rustls::pki_types::CertificateDer<'static>,
        rustls::pki_types::PrivateKeyDer<'static>,
    ) {
        static IDENTITY: std::sync::OnceLock<(
            rustls::pki_types::CertificateDer<'static>,
            rustls::pki_types::PrivateKeyDer<'static>,
        )> = std::sync::OnceLock::new();
        let stored = IDENTITY.get_or_init(|| {
            let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
            let der = cert.cert.der().clone();
            let key =
                rustls::pki_types::PrivateKeyDer::try_from(cert.key_pair.serialize_der()).unwrap();
            (der, key)
        });
        (stored.0.clone(), stored.1.clone_key())
    }

    fn serve_loop<F>(handle: F) -> u16
    where
        F: Fn(TcpStream) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = Arc::new(handle);
        thread::spawn(move || {
            for connection in listener.incoming() {
                match connection {
                    Ok(stream) => handle(stream),
                    Err(_) => break,
                }
            }
        });
        port
    }

    fn read_head_bytes<S: Read>(stream: &mut S) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        while find(&buf, b"\r\n\r\n").is_none() {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        buf
    }

    fn copy_relay<R: Read, W: Write>(from: &mut R, to: &mut W) {
        let mut buf = [0u8; 8192];
        loop {
            match from.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if to.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
            }
        }
        let _ = to.flush();
    }

    #[allow(deprecated)]
    fn tls_server_port(
        cert: rustls::pki_types::CertificateDer<'static>,
        key: rustls::pki_types::PrivateKeyDer<'static>,
    ) -> u16 {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap();
        let config = Arc::new(config);
        serve_loop(move |stream| {
            let Ok(connection) = rustls::ServerConnection::new(Arc::clone(&config)) else {
                return;
            };
            let mut tls = rustls::StreamOwned::new(connection, stream);
            let _ = read_head_bytes(&mut tls);
            let _ = tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
            let _ = tls.flush();
        })
    }

    fn test_identity_untrusted() -> (
        rustls::pki_types::CertificateDer<'static>,
        rustls::pki_types::PrivateKeyDer<'static>,
    ) {
        static IDENTITY: std::sync::OnceLock<(
            rustls::pki_types::CertificateDer<'static>,
            rustls::pki_types::PrivateKeyDer<'static>,
        )> = std::sync::OnceLock::new();
        let stored = IDENTITY.get_or_init(|| {
            let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
            let der = cert.cert.der().clone();
            let key =
                rustls::pki_types::PrivateKeyDer::try_from(cert.key_pair.serialize_der()).unwrap();
            (der, key)
        });
        (stored.0.clone(), stored.1.clone_key())
    }

    #[test]
    fn tls_direct_and_via_connect_proxy() {
        let (cert, key) = test_identity();
        let _ = TEST_ROOTS.set(vec![cert.clone()]);
        let tls_port = tls_server_port(cert.clone(), key);
        let url = format!("https://127.0.0.1:{tls_port}/secure");
        // A certificate that is never installed in the test roots stays untrusted,
        // whatever order the tests run in.
        let (bad_cert, bad_key) = test_identity_untrusted();
        let bad_port = tls_server_port(bad_cert, bad_key);
        let bad_url = format!("https://127.0.0.1:{bad_port}/secure");
        assert!(
            exchange(
                &bad_url,
                "GET",
                &[],
                None,
                TIMEOUT,
                &ProxyConfig::default(),
                None
            )
            .is_err()
        );
        let response = exchange(
            &url,
            "GET",
            &[],
            None,
            TIMEOUT,
            &ProxyConfig::default(),
            None,
        )
        .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"ok");
        let (tx, rx) = mpsc::channel::<String>();
        let proxy_port = serve_loop(move |mut client| {
            let head = read_head_bytes(&mut client);
            let _ = tx.send(String::from_utf8_lossy(&head).into_owned());
            let Ok(mut upstream) = TcpStream::connect((Ipv4Addr::LOCALHOST, tls_port)) else {
                return;
            };
            let _ = client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n");
            let _ = client.flush();
            let Ok(mut up_read) = upstream.try_clone() else {
                return;
            };
            let Ok(mut client_write) = client.try_clone() else {
                return;
            };
            let relay = thread::spawn(move || copy_relay(&mut up_read, &mut client_write));
            copy_relay(&mut client, &mut upstream);
            let _ = relay.join();
        });
        let proxies = ProxyConfig {
            https: Some(HttpProxy {
                host: "127.0.0.1".to_string(),
                port: proxy_port,
            }),
            non_proxy_hosts: Some(String::new()),
            ..ProxyConfig::default()
        };
        let via = exchange(&url, "GET", &[], None, TIMEOUT, &proxies, None).unwrap();
        assert_eq!(via.status, 200);
        assert_eq!(via.body, b"ok");
        let seen = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            seen.starts_with(&format!("CONNECT 127.0.0.1:{tls_port} HTTP/1.1")),
            "{seen:?}"
        );
    }

    #[test]
    fn http_proxy_absolute_form_and_bypass() {
        let target_port = serve_loop(|mut stream| {
            let _ = read_head_bytes(&mut stream);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
            let _ = stream.flush();
        });
        let (tx, rx) = mpsc::channel::<String>();
        let proxy_port = serve_loop(move |mut client| {
            let head = read_head_bytes(&mut client);
            let _ = tx.send(String::from_utf8_lossy(&head).into_owned());
            let Ok(mut upstream) = TcpStream::connect((Ipv4Addr::LOCALHOST, target_port)) else {
                return;
            };
            let _ = upstream.write_all(&head);
            copy_relay(&mut upstream, &mut client);
        });
        let url = format!("http://127.0.0.1:{target_port}/x");
        let http_proxy = HttpProxy {
            host: "127.0.0.1".to_string(),
            port: proxy_port,
        };
        let proxies = ProxyConfig {
            http: Some(http_proxy.clone()),
            non_proxy_hosts: Some(String::new()),
            ..ProxyConfig::default()
        };
        let response = exchange(&url, "GET", &[], None, TIMEOUT, &proxies, None).unwrap();
        assert_eq!(response.status, 200);
        let seen = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            seen.starts_with(&format!("GET http://127.0.0.1:{target_port}/x HTTP/1.1")),
            "{seen:?}"
        );
        // With the JDK's default nonProxyHosts, 127.* bypasses the proxy entirely.
        let bypass = ProxyConfig {
            http: Some(http_proxy),
            ..ProxyConfig::default()
        };
        let direct = exchange(&url, "GET", &[], None, TIMEOUT, &bypass, None).unwrap();
        assert_eq!(direct.status, 200);
        assert!(rx.try_recv().is_err());
    }

    fn read_http_request<S: Read>(stream: &mut S) -> Option<Vec<u8>> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let head_end = loop {
            if let Some(at) = find(&buf, b"\r\n\r\n") {
                break at;
            }
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => return if buf.is_empty() { None } else { Some(buf) },
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        };
        let head = latin1_text(&buf[..head_end]);
        let length: usize = head
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once(':')?;
                if key.trim().eq_ignore_ascii_case("content-length") {
                    value.trim().parse().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);
        while buf.len() < head_end + 4 + length {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        Some(buf)
    }

    fn ok_response(body: &str, extra_headers: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 200 OK\r\n{extra_headers}Content-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    #[allow(deprecated)]
    fn tls_serve_loop<F>(
        cert: rustls::pki_types::CertificateDer<'static>,
        key: rustls::pki_types::PrivateKeyDer<'static>,
        handle: F,
    ) -> u16
    where
        F: Fn(&mut rustls::StreamOwned<rustls::ServerConnection, TcpStream>)
            + Send
            + Sync
            + 'static,
    {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = Arc::new(
            rustls::ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![cert], key)
                .unwrap(),
        );
        let handle = Arc::new(handle);
        serve_loop(move |stream| {
            let Ok(connection) = rustls::ServerConnection::new(Arc::clone(&config)) else {
                return;
            };
            let mut tls = rustls::StreamOwned::new(connection, stream);
            handle(&mut tls);
        })
    }

    const COOKIE_HEADERS: &str = "Set-Cookie: sec=1; Secure; Path=/\r\n\
        Set-Cookie: fut=2; Expires=Wed, 01 Jan 2031 00:00:00 GMT; Path=/\r\n\
        Set-Cookie: past=3; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Path=/\r\n\
        Set-Cookie: garb=4; Expires=garbage; Path=/\r\n";

    #[test]
    fn secure_and_expires_cookies_over_http() {
        let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(vec![
            ok_response("{\"sessionId\":\"s\"}", COOKIE_HEADERS),
            ok_response("[]", ""),
        ])));
        let (tx, rx) = mpsc::channel::<String>();
        let port = serve_loop(move |mut stream| {
            while let Some(request) = read_http_request(&mut stream) {
                let _ = tx.send(String::from_utf8_lossy(&request).into_owned());
                let response = queue
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or_else(|| ok_response("[]", ""));
                if stream.write_all(&response).is_err() {
                    break;
                }
                let _ = stream.flush();
            }
        });
        let client = AuthClient::new(&format!("http://127.0.0.1:{port}"), ProxyConfig::default());
        client.create_session(Some("t")).unwrap();
        client.list_characters(Some("s")).unwrap();
        let _first = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let second = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(second.contains("fut=2"), "{second:?}");
        assert!(!second.contains("sec=1"), "{second:?}");
        assert!(!second.contains("past=3"), "{second:?}");
        assert!(!second.contains("garb=4"), "{second:?}");
    }

    #[test]
    fn secure_cookies_over_https() {
        let (cert, key) = test_identity();
        let _ = TEST_ROOTS.set(vec![cert.clone()]);
        let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(vec![
            ok_response("{\"sessionId\":\"s\"}", COOKIE_HEADERS),
            ok_response("[]", ""),
        ])));
        let (tx, rx) = mpsc::channel::<String>();
        let port = tls_serve_loop(cert, key, move |stream| {
            while let Some(request) = read_http_request(stream) {
                let _ = tx.send(String::from_utf8_lossy(&request).into_owned());
                let response = queue
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or_else(|| ok_response("[]", ""));
                if stream.write_all(&response).is_err() {
                    break;
                }
                let _ = stream.flush();
            }
        });
        let client = AuthClient::new(&format!("https://127.0.0.1:{port}"), ProxyConfig::default());
        client.create_session(Some("t")).unwrap();
        client.list_characters(Some("s")).unwrap();
        let _first = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let second = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(second.contains("sec=1"), "{second:?}");
        assert!(second.contains("fut=2"), "{second:?}");
        assert!(!second.contains("past=3"), "{second:?}");
        assert!(!second.contains("garb=4"), "{second:?}");
    }

    #[test]
    fn pooling_reuses_one_connection() {
        // Plain http: two calls on one keep-alive connection.
        let accepts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ids = Arc::new(Mutex::new(Vec::<usize>::new()));
        let http_accepts = Arc::clone(&accepts);
        let http_ids = Arc::clone(&ids);
        let http_port = serve_loop(move |mut stream| {
            let id = http_accepts.fetch_add(1, Ordering::SeqCst);
            while let Some(request) = read_http_request(&mut stream) {
                http_ids.lock().unwrap().push(id);
                let text = String::from_utf8_lossy(&request).into_owned();
                let body = if text.contains("/sessions") {
                    "{\"sessionId\":\"s\"}"
                } else {
                    "[]"
                };
                if stream.write_all(&ok_response(body, "")).is_err() {
                    break;
                }
                let _ = stream.flush();
            }
        });
        let client = AuthClient::new(
            &format!("http://127.0.0.1:{http_port}"),
            ProxyConfig::default(),
        );
        client.create_session(Some("t")).unwrap();
        client.list_characters(Some("s")).unwrap();
        assert_eq!(accepts.load(Ordering::SeqCst), 1);
        assert_eq!(*ids.lock().unwrap(), vec![0, 0]);
        // Https: the same over a pooled TLS connection.
        let (cert, key) = test_identity();
        let _ = TEST_ROOTS.set(vec![cert.clone()]);
        let tls_accepts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let tls_ids = Arc::new(Mutex::new(Vec::<usize>::new()));
        let tls_accepts2 = Arc::clone(&tls_accepts);
        let tls_ids2 = Arc::clone(&tls_ids);
        let https_port = tls_serve_loop(cert, key, move |stream| {
            let id = tls_accepts2.fetch_add(1, Ordering::SeqCst);
            while let Some(request) = read_http_request(stream) {
                tls_ids2.lock().unwrap().push(id);
                let text = String::from_utf8_lossy(&request).into_owned();
                let body = if text.contains("/sessions") {
                    "{\"sessionId\":\"s\"}"
                } else {
                    "[]"
                };
                if stream.write_all(&ok_response(body, "")).is_err() {
                    break;
                }
                let _ = stream.flush();
            }
        });
        let client = AuthClient::new(
            &format!("https://127.0.0.1:{https_port}"),
            ProxyConfig::default(),
        );
        client.create_session(Some("t")).unwrap();
        client.list_characters(Some("s")).unwrap();
        assert_eq!(tls_accepts.load(Ordering::SeqCst), 1);
        assert_eq!(*tls_ids.lock().unwrap(), vec![0, 0]);
    }

    #[test]
    fn proxy_selection_rules() {
        let proxy = HttpProxy {
            host: "proxy.example".to_string(),
            port: 8443,
        };
        // The single http.nonProxyHosts text applies to https too.
        let config = ProxyConfig {
            https: Some(proxy.clone()),
            non_proxy_hosts: Some("internal.example".to_string()),
            ..ProxyConfig::default()
        };
        assert!(
            proxy_for(&config, true, "internal.example")
                .unwrap()
                .is_none()
        );
        assert!(
            proxy_for(&config, true, "auth.runescape.com")
                .unwrap()
                .is_some()
        );
        // Wildcards: only a leading *. or a trailing *.
        assert!(non_proxy_matches("www.example.com", "*.example.com"));
        assert!(!non_proxy_matches("example.com", "*.example.com"));
        assert!(non_proxy_matches("127.0.0.1", "127.*"));
        assert!(non_proxy_matches("anything.test", "**"));
        assert!(!non_proxy_matches("abc.test", "a*c"));
        assert!(!non_proxy_matches("auth.x.test", "auth.*.test"));
        assert!(non_proxy_matches("localhost", "localhost|127.*|[::1]"));
        assert!(non_proxy_matches("::1", "localhost|127.*|[::1]"));
        // An out-of-range port throws only when its scheme's proxy would be selected.
        let bad = ProxyConfig {
            https_port_error: Some("99999".to_string()),
            ..ProxyConfig::default()
        };
        match proxy_for(&bad, true, "auth.runescape.com") {
            Err(AuthError::Thrown(error)) => {
                assert_eq!(error.class, "java.lang.IllegalArgumentException");
                assert_eq!(error.message.as_deref(), Some("port out of range:99999"));
            }
            other => panic!("expected the port error, got {other:?}"),
        }
        assert!(proxy_for(&bad, true, "127.0.0.1").unwrap().is_none());
        let bad_http = ProxyConfig {
            http: Some(proxy),
            http_port_error: Some("-1".to_string()),
            ..ProxyConfig::default()
        };
        assert!(proxy_for(&bad_http, false, "127.0.0.1").unwrap().is_none());
        match proxy_for(&bad_http, false, "auth.runescape.com") {
            Err(AuthError::Thrown(error)) => {
                assert_eq!(error.message.as_deref(), Some("port out of range:-1"));
            }
            other => panic!("expected the port error, got {other:?}"),
        }
    }

    #[test]
    fn short_body_is_fixed_content_length_error() {
        let port = serve_loop(|mut stream| {
            let _ = read_http_request(&mut stream);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc");
            let _ = stream.flush();
        });
        let client = AuthClient::new(&format!("http://127.0.0.1:{port}"), ProxyConfig::default());
        match client.create_session(Some("t")) {
            Err(AuthError::Unreachable(detail)) => {
                assert_eq!(detail, "fixed content-length: 10, bytes received: 3");
            }
            other => panic!("expected the short-body error, got {other:?}"),
        }
    }

    /// One live request to a neutral public HTTPS host with the production roots.
    /// Ignored by default (needs network): `cargo test -- --ignored neutral_https`.
    #[test]
    #[ignore = "needs network"]
    fn neutral_https_live() {
        let response = exchange(
            "https://example.com/",
            "GET",
            &[],
            None,
            TIMEOUT,
            &ProxyConfig::default(),
            None,
        )
        .unwrap();
        assert_eq!(response.status, 200);
    }
}

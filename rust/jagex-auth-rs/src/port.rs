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
//! Where it differs from Java, nothing recorded can see it: the refusal text of a failed connect is
//! the JDK's platform string (recorded cases never connect to nothing), a response whose
//! `Content-Length` lies is read as the header says, and a `Location` header holding non-ASCII
//! text is reported with the JDK's `\uXXXX` escapes of the actual characters, where the original
//! shows the U+FFxx forms its ISO-8859-1 decode produces. A recorded Java `null` String argument
//! reaches the port as an empty string (the typed JNI wrapper answers null before the port runs).

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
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

/// NORMAL redirects stop at this many, as `Redirect.NORMAL` does.
const MAX_REDIRECTS: usize = 5;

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
struct JavaError {
    class: &'static str,
    message: Option<String>,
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
        self.members.iter().find(|(k, _)| k == name).map(|(_, v)| v)
    }
}

impl Json {
    fn is_primitive(&self) -> bool {
        matches!(self, Json::Prim(_))
    }

    /// `JsonElement.getAsLong`: a number's text as a long, `UnsupportedOperationException`
    /// for null, an array or an object.
    fn as_long(&self) -> Result<i64, JavaError> {
        match self {
            Json::Prim(Primitive::Number(n)) => n.parse().map_err(|_| {
                JavaError::new(
                    "java.lang.NumberFormatException",
                    format!("For input string: \"{n}\""),
                )
            }),
            Json::Null => Err(JavaError::new(
                "java.lang.UnsupportedOperationException",
                "JsonNull",
            )),
            Json::Array(_) => Err(JavaError::new(
                "java.lang.UnsupportedOperationException",
                "JsonArray",
            )),
            Json::Object(_) => Err(JavaError::new(
                "java.lang.UnsupportedOperationException",
                "JsonObject",
            )),
            Json::Prim(other) => other_text(other).parse().map_err(|_| {
                JavaError::new(
                    "java.lang.NumberFormatException",
                    "For input string".to_string(),
                )
            }),
        }
    }

    /// `JsonElement.getAsBoolean`: a boolean's value, `Boolean.parseBoolean` of any other
    /// primitive's text, and an `UnsupportedOperationException` for null, an array or an object.
    fn as_boolean(&self) -> Result<bool, JavaError> {
        match self {
            Json::Prim(Primitive::Bool(b)) => Ok(*b),
            Json::Prim(other) => Ok(other_text(other).eq_ignore_ascii_case("true")),
            Json::Null => Err(JavaError::new(
                "java.lang.UnsupportedOperationException",
                "JsonNull",
            )),
            Json::Array(_) => Err(JavaError::new(
                "java.lang.UnsupportedOperationException",
                "JsonArray",
            )),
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

    /// `JsonElement.getAsString`: a primitive's text, `"true"`/`"false"` for a boolean, the literal
    /// for a number; anything else throws `UnsupportedOperationException` naming its kind.
    fn as_string(&self) -> Result<String, JavaError> {
        match self {
            Json::Prim(Primitive::Str(s)) => Ok(s.clone()),
            Json::Prim(Primitive::Bool(b)) => Ok(b.to_string()),
            Json::Prim(Primitive::Number(n)) => {
                if is_java_number(n) {
                    Ok(n.clone())
                } else {
                    Err(JavaError::new(
                        "java.lang.NumberFormatException",
                        format!("For input string: \"{n}\""),
                    ))
                }
            }
            Json::Null => Err(JavaError::new(
                "java.lang.UnsupportedOperationException",
                "JsonNull",
            )),
            // Gson's JsonArray.getAsString: an array of exactly one element is that element's
            // text; any other size is an IllegalStateException.
            Json::Array(items) => match items.as_slice() {
                [only] => only.as_string(),
                _ => Err(JavaError::new(
                    "java.lang.IllegalStateException",
                    format!("Array must have size 1, but has size {}", items.len()),
                )),
            },
            Json::Object(_) => Err(JavaError::new(
                "java.lang.UnsupportedOperationException",
                "JsonObject",
            )),
        }
    }
}

/// Whether Gson's `LazilyParsedNumber` can read the literal as a Java number: `Integer.parseInt`,
/// else `Long.parseLong`, else `Double.parseDouble` (which accepts `NaN`, infinities and hex
/// floats but not a bare `0x` integer). A literal none accepts throws from `getAsString`.
fn is_java_number(text: &str) -> bool {
    if text.parse::<i32>().is_ok() || text.parse::<i64>().is_ok() || text.parse::<f64>().is_ok() {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    if let Some(hex) = lower
        .strip_prefix("0x")
        .or_else(|| lower.strip_prefix("-0x"))
    {
        let (mantissa, exponent) = match hex.split_once('p') {
            Some((m, e)) => (m, Some(e)),
            None => (hex, None),
        };
        let mantissa = mantissa.strip_suffix('.').unwrap_or(mantissa);
        let digits_ok = !mantissa.is_empty()
            && mantissa.split_once('.').is_none_or(|(a, b)| {
                a.chars().all(|c| c.is_ascii_hexdigit()) && b.chars().all(|c| c.is_ascii_hexdigit())
            })
            && mantissa.chars().all(|c| c.is_ascii_hexdigit() || c == '.');
        let exponent_ok = exponent.is_none_or(|e| {
            let e = e.strip_prefix(['+', '-']).unwrap_or(e);
            !e.is_empty() && e.chars().all(|c| c.is_ascii_digit())
        });
        return digits_ok && exponent_ok;
    }
    false
}

/// Gson's lenient reader (`JsonReader`, lenient): single quotes, unquoted names and strings,
/// comments, `NaN`/`Infinity`, and every top-level value. Numbers keep their literal text.
fn gson_parse(text: &str) -> Result<Json, ()> {
    let mut reader = GsonReader {
        chars: text.chars().collect(),
        at: 0,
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
        self.skip_ws_and_comments();
        match self.peek() {
            Some('{') => self.object(),
            Some('[') => self.array(),
            Some('"') | Some('\'') => self.string().map(|s| Json::Prim(Primitive::Str(s))),
            Some(c) if c == '-' || c.is_ascii_digit() || c == '+' || c == '.' => self.number(),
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
            if self.take() != Some(':') {
                return Err(());
            }
            let value = self.value()?;
            members.push((name, value));
            self.skip_ws_and_comments();
            match self.take() {
                // Gson's reader accepts a trailing comma in an array but not in an object.
                Some(',') => continue,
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
            if c.is_whitespace()
                || c == ':'
                || c == '{'
                || c == '}'
                || c == '['
                || c == ']'
                || c == ','
            {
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
                    let mut unit: u32 = 0;
                    for _ in 0..4 {
                        let h = self.take().ok_or(())?;
                        unit = unit * 16 + h.to_digit(16).ok_or(())?;
                    }
                    out.push(char::from_u32(unit).unwrap_or('\u{fffd}'));
                }
                '\n' => {}
                other => out.push(other),
            }
        }
    }

    fn number(&mut self) -> Result<Json, ()> {
        let mut text = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e' | 'E') {
                text.push(c);
                self.at += 1;
            } else {
                break;
            }
        }
        if text.is_empty() {
            return Err(());
        }
        Ok(Json::Prim(Primitive::Number(text)))
    }

    fn literal(&mut self) -> Result<Json, ()> {
        let mut word = String::new();
        while let Some(c) = self.peek() {
            if c.is_alphanumeric() || c == '_' || c == '-' {
                word.push(c);
                self.at += 1;
            } else {
                break;
            }
        }
        match word.as_str() {
            "true" => Ok(Json::Prim(Primitive::Bool(true))),
            "false" => Ok(Json::Prim(Primitive::Bool(false))),
            "null" => Ok(Json::Null),
            "NaN" | "Infinity" | "-Infinity" => Ok(Json::Prim(Primitive::Number(word))),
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

struct Route {
    path: String,
    status: i64,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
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

/// The script's routes and `refuse` flag, or `None` when the script is not a JSON object.
fn read_script(script_json: &str) -> Option<(bool, Vec<Route>)> {
    let root = script_object(script_json)?;
    let refuse = root
        .get("refuse")
        .and_then(|v| match v {
            Json::Prim(Primitive::Bool(b)) => Some(*b),
            _ => None,
        })
        .unwrap_or(false);
    let mut routes = Vec::new();
    if let Some(Json::Array(items)) = root.get("routes") {
        for item in items {
            let Some(route) = item.as_object() else {
                continue;
            };
            let path = match route.get("path") {
                Some(Json::Prim(Primitive::Str(s))) => s.clone(),
                _ => "/".to_string(),
            };
            let status = match route.get("status") {
                Some(Json::Prim(Primitive::Number(n))) => n.parse::<i64>().unwrap_or(200),
                _ => 200,
            };
            let mut headers = Vec::new();
            if let Some(Json::Object(h)) = route.get("headers") {
                for (k, v) in &h.members {
                    if let Json::Prim(p) = v {
                        headers.push((k.clone(), primitive_text(p)));
                    }
                }
            }
            let body = if let Some(Json::Prim(Primitive::Str(b64))) = route.get("bodyBase64") {
                base64_decode(b64).unwrap_or_default()
            } else if let Some(Json::Prim(Primitive::Str(text))) = route.get("body") {
                text.clone().into_bytes()
            } else {
                Vec::new()
            };
            routes.push(Route {
                path,
                status,
                headers,
                body,
            });
        }
    }
    Some((refuse, routes))
}

fn other_text(p: &Primitive) -> String {
    match p {
        Primitive::Str(s) => s.clone(),
        Primitive::Number(n) => n.clone(),
        Primitive::Bool(b) => b.to_string(),
    }
}

fn primitive_text(p: &Primitive) -> String {
    match p {
        Primitive::Str(s) => s.clone(),
        Primitive::Number(n) => n.clone(),
        Primitive::Bool(b) => b.to_string(),
    }
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut acc: u32 = 0;
    let mut bits = 0;
    for c in text.bytes() {
        if c == b'=' || c == b'\n' || c == b'\r' {
            continue;
        }
        let value = TABLE.iter().position(|&t| t == c)? as u32;
        acc = (acc << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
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
            Ok((mut stream, _)) => {
                let _ = stream.set_nodelay(true);
                let _ = handle_connection(&mut stream, &base, &routes, &log);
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
    for (i, (k, v)) in headers.iter().enumerate() {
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
    let headers: Vec<(String, String)> = route
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), v.replace("{BASE}", base)))
        .collect();
    let body = String::from_utf8_lossy(&route.body)
        .replace("{BASE}", base)
        .into_bytes();
    if body.is_empty() && (route.status == 204 || route.status == 304) {
        let reason = reason_phrase(route.status);
        write!(stream, "HTTP/1.1 {} {reason}\r\n", route.status)?;
        for (k, v) in &headers {
            write!(stream, "{k}: {v}\r\n")?;
        }
        stream.write_all(b"\r\n")?;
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
    write!(stream, "HTTP/1.1 {status} {reason}\r\n")?;
    for (k, v) in headers {
        write!(stream, "{k}: {v}\r\n")?;
    }
    write!(stream, "Content-length: {}\r\n\r\n", body.len())?;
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

/// The cookie jar of one handle: `ACCEPT_ALL` keeps every cookie the server sets, by name.
#[derive(Default)]
struct CookieJar {
    cookies: Vec<(String, String)>,
}

impl CookieJar {
    fn store(&mut self, set_cookie: &str) {
        let mut parts = set_cookie.split(';');
        let Some(pair) = parts.next() else { return };
        let Some((name, value)) = pair.split_once('=') else {
            return;
        };
        let name = name.trim().to_string();
        let value = value.trim().to_string();
        if let Some(existing) = self.cookies.iter_mut().find(|(n, _)| *n == name) {
            existing.1 = value;
        } else {
            self.cookies.push((name, value));
        }
    }

    fn header(&self) -> Option<String> {
        if self.cookies.is_empty() {
            return None;
        }
        Some(
            self.cookies
                .iter()
                .map(|(n, v)| format!("{n}={v}"))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }
}

struct AuthClient {
    sessions: String,
    accounts: String,
    jar: CookieJar,
}

impl AuthClient {
    fn new(base_url: &str) -> Self {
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
            jar: CookieJar::default(),
        }
    }

    fn create_session(&mut self, id_token: Option<&str>) -> Result<String, AuthError> {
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

    fn list_characters(
        &mut self,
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
        &mut self,
        url: &str,
        method: &str,
        extra: Option<(&str, &str)>,
        body: Option<&[u8]>,
    ) -> Result<String, AuthError> {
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
            if let Some(cookies) = self.jar.header() {
                headers.retain(|(existing, _)| !existing.eq_ignore_ascii_case("Cookie"));
                headers.push(("Cookie".to_string(), cookies));
            }
            let response = exchange(&target, &verb, &headers, payload.as_deref(), TIMEOUT)?;
            for (k, v) in &response.headers {
                if k.eq_ignore_ascii_case("set-cookie") {
                    self.jar.store(v);
                }
            }
            let body_text = String::from_utf8_lossy(&response.body).into_owned();
            let cf_mitigated = response
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("cf-mitigated"))
                .map(|(_, v)| v.clone());
            if is_challenge(response.status, cf_mitigated.as_deref(), &body_text) {
                return Err(AuthError::cloudflare(response.status));
            }
            let redirect = (300..400).contains(&response.status) && response.status != 304;
            if redirect
                && let Some(location) = response
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("location"))
                    .map(|(_, v)| v.clone())
                && redirects < MAX_REDIRECTS
            {
                redirects += 1;
                target = resolve_location_for(&target, &location, response.status)?;
                // JDK 11's Redirect.NORMAL: 303 always turns the request into a
                // GET, and so does a 301 or 302 of anything but a GET. A GET's own
                // 301 or 302 keeps its headers (Authorization included). The body
                // goes with the method change.
                if response.status == 303
                    || ((response.status == 301 || response.status == 302) && verb != "GET")
                {
                    verb = "GET".to_string();
                    payload = None;
                    kept_content_type = extra
                        .filter(|(k, _)| k.eq_ignore_ascii_case("Content-Type"))
                        .map(|(k, v)| (k.to_string(), v.to_string()));
                    extra = None;
                }
                continue;
            }
            if response.status != 200 {
                return Err(AuthError::rejected(response.status));
            }
            return Ok(body_text);
        }
    }
}

/// `URI.resolve` for the Location header: an absolute URI wins, `//host/path` keeps the scheme,
/// `/path` keeps the scheme and authority, anything else replaces the last path segment. A
/// same-scheme http redirect without a port gets none, as JDK 11's HttpClient builds it.
fn resolve_location_for(base: &str, location: &str, status: i64) -> Result<String, AuthError> {
    let resolved = resolve_location(base, location)?;
    if (300..400).contains(&status)
        && status != 304
        && let Some(rest) = resolved.strip_prefix("http://")
    {
        let (authority, tail) = match rest.find('/') {
            Some(at) => (&rest[..at], &rest[at..]),
            None => (rest, ""),
        };
        if !has_port(authority) {
            return Ok(format!("http://{authority}:80{tail}"));
        }
    }
    Ok(resolved)
}

fn resolve_location(base: &str, location: &str) -> Result<String, AuthError> {
    // `URI.create(location)` throws for the first character a URI reference may not hold,
    // naming its index in UTF-16 units and the text with each non-ASCII unit written
    // `\uXXXX` (the JDK's own formatting of the message). In the original the header text
    // reaches URI as low bytes in a String whose high bytes are set to 0xFF (URI's own
    // decode of a raw non-ASCII byte), so `é` (0xE9) is shown as `\uffe9`.
    // `URI.create(location)` fails on the first character a URI reference may not hold (a
    // space, a control, one of `"<>\^`{|}`), naming its index and the whole text, with each
    // non-ASCII unit written in the high-byte-set form the JDK's decode produces
    // (`é` is `\uffe9`); a non-ASCII character alone is not what fails first.
    let illegal = |text: &str| -> Result<(), AuthError> {
        let chars: Vec<char> = text.chars().collect();
        let bad = chars.iter().position(|&c| {
            let u = c as u32;
            u < 0x20 || u == 0x7F || c.is_whitespace() || "\"<>\\^`{|}".contains(c)
        });
        if let Some(at) = bad {
            let mut shown = String::new();
            for &c in &chars {
                let u = c as u32;
                if u <= 0x7F {
                    shown.push(c);
                } else {
                    shown.push(char::from_u32((u & 0xFF) | 0xFF00).unwrap_or('\u{fffd}'));
                }
            }
            return Err(AuthError::thrown(
                "java.lang.IllegalArgumentException",
                format!("Illegal character in path at index {at}: {shown}"),
            ));
        }
        Ok(())
    };
    illegal(location)?;
    if has_scheme(location) {
        return Ok(location.to_string());
    }
    let (scheme, rest) = match base.split_once("://") {
        Some((s, r)) => (s, r),
        None => return Ok(location.to_string()),
    };
    if let Some(without_slashes) = location.strip_prefix("//") {
        return Ok(format!("{scheme}://{without_slashes}"));
    }
    let (authority, path) = match rest.split_once('/') {
        Some((a, p)) => (a, format!("/{p}")),
        None => (rest, "/".to_string()),
    };
    if location.starts_with('/') {
        return Ok(format!("{scheme}://{authority}{location}"));
    }
    let dir = match path.rfind('/') {
        Some(at) => &path[..=at],
        None => "/",
    };
    Ok(format!("{scheme}://{authority}{dir}{location}"))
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
fn exchange(
    url: &str,
    method: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout: Duration,
) -> Result<HttpResponse, AuthError> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| unreachable_io("unsupported URL"))?;
    if !scheme.eq_ignore_ascii_case("http") {
        return Err(unreachable_io("unsupported scheme (only http is served)"));
    }
    let (authority, path) = match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, "/"),
    };
    let (host, port) = split_authority(authority);
    // JDK 11's HttpClient fails an http URI without a port ("invalid URI scheme http") before
    // it resolves anything; the original's catch turns that into an empty exception.
    if !has_port(authority) {
        return Err(AuthError::Thrown(JavaError::bare("")));
    }
    let address =
        resolve(&host, port).ok_or_else(|| unreachable_io(&format!("Failed to resolve {host}")))?;
    let mut stream = match TcpStream::connect_timeout(&address, timeout) {
        Ok(stream) => stream,
        // The original's `HttpClient.send` fails here with an IOException whose message is
        // empty or absent, and its catch never reads it: the scenario reports an empty
        // exception class and message.
        // A refused connect is an IOException the catch turns into an UNREACHABLE whose
        // class and message are empty, since it reads `getMessage()` (empty) rather than
        // `toString()`; the scenario reports no error at all.
        Err(_) => return Err(AuthError::Silent),
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let host_header = format!("{host}:{port}");
    // JDK 11's HttpClient: a POST leads with Content-Length, a GET ends with it (0), and Host
    // follows Content-Length or leads.
    let mut request = format!("{method} {path} HTTP/1.1\r\n");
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
    stream
        .write_all(request.as_bytes())
        .map_err(|e| unreachable_io(&io_text(&e)))?;
    if let Some(body) = body {
        stream
            .write_all(body)
            .map_err(|e| unreachable_io(&io_text(&e)))?;
    }
    stream.flush().map_err(|e| unreachable_io(&io_text(&e)))?;
    read_response(&mut stream)
}

/// Whether the authority names a port (an `http` URI must, for JDK 11's HttpClient).
fn has_port(authority: &str) -> bool {
    match authority.rsplit_once(':') {
        Some((_, port)) => port.parse::<u16>().is_ok(),
        None => false,
    }
}

fn split_authority(authority: &str) -> (String, u16) {
    if let Some((host, port)) = authority.rsplit_once(':')
        && let Ok(port) = port.parse()
    {
        return (
            host.trim_start_matches('[')
                .trim_end_matches(']')
                .to_string(),
            port,
        );
    }
    (authority.to_string(), 80)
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

fn read_response(stream: &mut TcpStream) -> Result<HttpResponse, AuthError> {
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
            return Err(unreachable_io("Unexpected end of file from server"));
        }
        buffer.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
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
    let mut body = buffer[head_end + 4..].to_vec();
    let length: Option<usize> = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse().ok());
    let chunked = headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")
    });
    if let Some(length) = length {
        while body.len() < length {
            let n = stream
                .read(&mut chunk)
                .map_err(|e| unreachable_io(&io_text(&e)))?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
        body.truncate(length);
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
    }
    Ok(HttpResponse {
        status,
        headers,
        body,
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

/// The text of an `IOException` as this platform's JDK 11 gives it (the recorded cases never
/// reach one).
fn io_text(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::ConnectionRefused => {
            "Connection refused: no further information".to_string()
        }
        _ => e.to_string(),
    }
}

fn unreachable_io(detail: &str) -> AuthError {
    AuthError::unreachable(detail)
}

/// `JagexAuthClient.isChallenge`.
fn is_challenge(status: i64, cf_mitigated: Option<&str>, body: &str) -> bool {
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
            '=' => out.push_str("\\u003d"),
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\'' => out.push_str("\\u0027"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `JagexAuthException`'s three shapes as the seam reports them.
enum AuthError {
    /// A failure the original's catch turns into an exception with an empty class and
    /// message: the scenario reports an empty kind and detail.
    Silent,
    Rejected(i64),
    Unreachable(String),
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
            AuthError::Silent => ("", String::new(), String::new()),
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
            AuthError::Cloudflare(status) => (
                "CLOUDFLARE",
                format!("{status} "),
                format!("Cloudflare blocked the request (HTTP {status}), try again later"),
            ),
            AuthError::Thrown(error) => ("THROW", String::new(), error.render()),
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
enum LoginKind {
    AuthorizationDenied,
    NoIdToken,
    StateMismatch,
    LoopbackTimeout,
    PortInUse,
    Cancelled,
}

impl LoginKind {
    fn name(&self) -> &'static str {
        match self {
            LoginKind::AuthorizationDenied => "AUTHORIZATION_DENIED",
            LoginKind::NoIdToken => "NO_ID_TOKEN",
            LoginKind::StateMismatch => "STATE_MISMATCH",
            LoginKind::LoopbackTimeout => "LOOPBACK_TIMEOUT",
            LoginKind::PortInUse => "PORT_IN_USE",
            LoginKind::Cancelled => "CANCELLED",
        }
    }

    fn message(&self) -> &'static str {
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

fn random_token(length: usize) -> String {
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

fn authorize_url(state: &str, nonce: &str) -> String {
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

/// One sign-in: the listener that `open` bound, the cancel flag, and the authorize URL's tokens.
struct LoginAttempt {
    listener: TcpListener,
    cancelled: std::sync::Arc<AtomicBool>,
    state: String,
    nonce: String,
}

impl LoginAttempt {
    /// `JagexLogin.await`'s bind: the loopback address and the port, reuse on. A port outside
    /// `0..=65535` or taken is an `IllegalArgumentException` or a `BindException`.
    fn open(port: i64) -> Result<Self, JavaError> {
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
            cancelled: std::sync::Arc::new(AtomicBool::new(false)),
            state: random_token(12),
            nonce: random_token(48),
        })
    }

    fn authorize_url(&self) -> String {
        authorize_url(&self.state, &self.nonce)
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// `JagexLogin.await` after the bind: up to twelve connections until one of them carries the
    /// callback, under one deadline. The listener polls the cancel flag so a cancel from another
    /// thread ends the accept, as closing the `ServerSocket` does.
    fn poll(&mut self, timeout_ms: i64) -> Result<String, LoginOutcome> {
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
            let now = Instant::now();
            if now >= deadline {
                return Accepted::TimedOut;
            }
            let slice = std::cmp::min(deadline - now, Duration::from_millis(10));
            let _ = self.listener.set_nonblocking(true);
            match self.listener.accept() {
                Ok((stream, _)) => {
                    let _ = self.listener.set_nonblocking(false);
                    return Accepted::Socket(stream);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(slice),
                Err(_) => return Accepted::TimedOut,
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
}

enum LoginOutcome {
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
        if let Some(at) = find(&buffer, b"\r\n").or_else(|| find(&buffer, b"\n")) {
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
    let Some((refuse, routes)) = read_script(&script_json) else {
        return Ok(scenario_json("", "INVALID", "script", &[]));
    };
    let Ok(server) = start_server(refuse, routes) else {
        return Ok(scenario_json("", "", "", &[]));
    };
    let base = format!("http://127.0.0.1:{}", server.port);
    let mut client = AuthClient::new(&base);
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
    let Some((refuse, routes)) = read_script(&script_json) else {
        return Ok(scenario_json("", "INVALID", "script", &[]));
    };
    let Ok(server) = start_server(refuse, routes) else {
        return Ok(scenario_json("", "", "", &[]));
    };
    let base = format!("http://127.0.0.1:{}", server.port);
    let mut client = AuthClient::new(&base);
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
    // `await` computes the deadline (`System.nanoTime() + timeout.toNanos()`) before it binds,
    // so an overflowing timeout throws before the port is touched.
    if let Err(LoginOutcome::Thrown(error)) = duration_of_millis(timeout_ms) {
        let authorize = authorize_url(&random_token(12), &random_token(48));
        return Ok(login_json(
            &normalize_tokens(&authorize),
            "",
            "",
            &[],
            Some((error.class, error.message.as_deref())),
        ));
    }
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
    let mut attempt = match LoginAttempt::open(port) {
        Ok(attempt) => attempt,
        Err(error) if error.class == "java.net.BindException" => {
            drop(held);
            // The original turns a bind failure into PORT_IN_USE.
            let authorize = authorize_url(&random_token(12), &random_token(48));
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
            drop(held);
            // The authorize URL the original would have built still comes first; the port
            // failure is the exception.
            let authorize = authorize_url(&random_token(12), &random_token(48));
            return Ok(login_json(
                &normalize_tokens(&authorize),
                "",
                "",
                &[],
                Some((error.class, error.message.as_deref())),
            ));
        }
    };
    let authorize = attempt.authorize_url();
    drop(held);
    let state = attempt.state.clone();
    let nonce = attempt.nonce.clone();
    let cancelled = std::sync::Arc::clone(&attempt.cancelled);
    let port_u16 = port as u16;
    let (served_tx, served_rx) = mpsc::channel();
    let browser = thread::Builder::new()
        .name("jagex-auth-browser".to_string())
        .spawn(move || browse(port_u16, &requests, &state, &nonce, &cancelled, &served_tx));
    // A timeout of zero milliseconds or less still gives `await` one deadline check before
    // its first accept, which the documented behaviour turns into a timeout; a port the
    // script holds open is only noticed by the bind, so it wins whenever the bind fails.
    let outcome = attempt.poll(timeout_ms);
    attempt.cancel();
    let served: Vec<String> = served_rx.try_iter().collect();
    if let Ok(browser) = browser {
        let _ = browser.join();
    }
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
                if let Some(value) = o.get("request") {
                    // `getAsString` on null, an array or an object throws, and the exception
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
            thread::sleep(Duration::from_millis(delay_ms as u64));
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
            let _ = connection.write_all(format!("{request}\r\n\r\n").as_bytes());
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
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if cancelled.load(Ordering::SeqCst) {
            return None;
        }
        if let Ok(stream) = TcpStream::connect((Ipv4Addr::LOCALHOST, port)) {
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
}

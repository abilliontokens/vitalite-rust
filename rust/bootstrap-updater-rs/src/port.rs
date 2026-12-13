//! The Rust port of `src/main/java/com/tonic/seams/RLUpdaterSeam.java`: RuneLite's repository updater
//! (`RLUpdater` with the `Bootstrap`, `Artifact` and `Platform` beans, and `HashUtil`).
//!
//! Production code (`rust/host/app`) calls [`run_updater`]; [`normalize_os`], [`normalize_arch`],
//! [`platforms_match`] and [`retarget_str`] are its helpers. The seam exports (`platform_matches`,
//! `retarget`, `run_scenario`) are adapters: `run_scenario` seeds a temporary repository, starts a scripted
//! loopback server (`SeamHttpServer`), makes one `run_updater` call and writes the JSON `SeamJson` writes.
//! The port never prints; `run_updater` hands back the lines the original printed.
//!
//! JDK 11 behavior that shows through the original is reproduced: the `HashMap` iteration order of the
//! download sweep, `equalsIgnoreCase`, `String.toLowerCase`, the `Pattern.quote`d `replaceAll`, Gson's null
//! handling and its complaint about a document that is not an object, and `HttpClient`'s redirect rules
//! (only 301, 302, 303, 307 and 308, at most four hops, a missing `Location` is an error).
//!
//! Deviations nothing recorded can see: `reqwest`'s error texts differ from the JDK's (a refused connection
//! reads like the JDK's on Windows on every OS); URLs are parsed and `Location`s resolved by the `url` crate,
//! not `java.net.URI` (which keeps `..` above the root and dot segments of an absolute path, and resolves
//! an empty or query-only reference against the base's folder); Gson's syntax-error text is only reproduced
//! for a document that is not an object, and unused bean fields are not validated; a `HashMap` bin of nine
//! or more names (which the JDK treeifies) is not simulated; file system errors carry the OS's text; a
//! `null` entry of an artifact's `platform` list fails when the document is read, not when the match
//! reaches it; a request that times out leaves its worker thread waiting for the server.

#![forbid(unsafe_code)]

use std::cell::OnceCell;
use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use base64::Engine as _;
use reqwest::Url;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

const IOE: &str = "java.io.IOException";
const IAE: &str = "java.lang.IllegalArgumentException";
const NPE: &str = "java.lang.NullPointerException";
const RUNTIME: &str = "java.lang.RuntimeException";
const GSON: &str = "com.google.gson.JsonSyntaxException";
const CONNECT: &str = "java.net.ConnectException";
const TIMED_OUT: &str = "java.net.http.HttpTimeoutException";
const CONNECT_TIMED_OUT: &str = "java.net.http.HttpConnectTimeoutException";
const REFUSED: &str = "Connection refused: no further information";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// `jdk.httpclient.redirects.retrylimit`: the fifth redirect response is returned, not followed.
const MAX_REDIRECTS: u32 = 5;

// ───────────────────────────────── production API ─────────────────────────────────

/// What `RLUpdater.runFor` returned and printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateOutcome {
    pub updated: bool,
    pub stdout: Vec<String>,
    pub stderr: Vec<String>,
}

/// The exception `runFor` threw: its class name and `getMessage()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdaterError {
    pub class: String,
    pub message: Option<String>,
}

impl UpdaterError {
    fn new(class: &str, message: impl Into<String>) -> Self {
        Self {
            class: class.to_owned(),
            message: Some(message.into()),
        }
    }

    fn bare(class: &str) -> Self {
        Self {
            class: class.to_owned(),
            message: None,
        }
    }

    /// Whether the exception is an `IOException` (the only kind the fetch's fallback catches).
    fn is_io(&self) -> bool {
        self.class.starts_with("java.io.") || self.class.starts_with("java.net.")
    }
}

/// `Throwable.toString()`.
impl fmt::Display for UpdaterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.message {
            Some(m) => write!(f, "{}: {m}", self.class),
            None => f.write_str(&self.class),
        }
    }
}

impl From<io::Error> for UpdaterError {
    fn from(e: io::Error) -> Self {
        Self::new(IOE, e.to_string())
    }
}

impl From<reqwest::Error> for UpdaterError {
    fn from(e: reqwest::Error) -> Self {
        let mut cause = std::error::Error::source(&e);
        let mut refused = false;
        while let Some(c) = cause {
            let kind = c.downcast_ref::<io::Error>().map(io::Error::kind);
            refused |= kind == Some(io::ErrorKind::ConnectionRefused);
            cause = c.source();
        }
        match (e.is_timeout(), e.is_connect()) {
            (true, true) => Self::new(CONNECT_TIMED_OUT, "HTTP connect timed out"),
            (true, false) => Self::new(TIMED_OUT, "request timed out"),
            (false, true) if refused => Self::new(CONNECT, REFUSED),
            (false, true) => Self::bare(CONNECT),
            (false, false) => Self::new(IOE, e.to_string()),
        }
    }
}

fn npe() -> UpdaterError {
    UpdaterError::bare(NPE)
}

/// The name of the first row of `table` with a (space-separated) keyword the lower-cased `raw` contains,
/// else `unknown`.
fn normalize(raw: &str, table: &[(&str, &'static str)]) -> &'static str {
    let raw = raw.to_lowercase();
    let has = |words: &str| words.split(' ').any(|w| raw.contains(w));
    table
        .iter()
        .find(|(words, _)| has(words))
        .map_or("unknown", |&(_, name)| name)
}

/// `RLUpdater.normalizeOS`.
pub fn normalize_os(raw: &str) -> &'static str {
    normalize(raw, &[("win", "win"), ("mac", "macos"), ("linux", "linux")])
}

/// `RLUpdater.normalizeArch`.
pub fn normalize_arch(raw: &str) -> &'static str {
    normalize(
        raw,
        &[
            ("amd64 x86_64", "x64"),
            ("x86", "x86"),
            ("aarch64 arm64", "aarch64"),
        ],
    )
}

/// A `Platform` bean: `name` and `arch`, either of which may be missing.
type Platform = (Option<String>, Option<String>);

/// `RLUpdater.platformMatchesJson` once the JSON is parsed: no (or an empty) platform list matches
/// everything, else some entry must equal the current OS and architecture, a missing part being a wildcard.
pub fn platforms_match(os_name: &str, os_arch: &str, platforms: Option<&[Platform]>) -> bool {
    let Some(platforms) = platforms.filter(|p| !p.is_empty()) else {
        return true;
    };
    let (os, arch) = (normalize_os(os_name), normalize_arch(os_arch));
    platforms.iter().any(|(n, a)| {
        n.as_deref().is_none_or(|n| eq_ignore_case(n, os))
            && a.as_deref().is_none_or(|a| eq_ignore_case(a, arch))
    })
}

/// `RLUpdater.retarget`: `text.replaceAll("(?<=[-/])" + Pattern.quote(version) + "(?=[-./])", target)`
/// with the target taken literally, scanned by hand. A match needs `-` or `/` before it and `-`, `.` or
/// `/` after it; matches resume where the last one ended (the lookbehind may look back into it); an empty
/// `version` matches between such a pair, and the scan then steps over one char.
pub fn retarget_str(text: &str, version: &str, target: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let (mut copied, mut at) = (0, 1);
    while at < bytes.len() {
        let hit = matches!(bytes[at - 1], b'-' | b'/')
            && text[at..].starts_with(version)
            && matches!(bytes.get(at + version.len()), Some(b'-' | b'.' | b'/'));
        if hit {
            out.push_str(&text[copied..at]);
            out.push_str(target);
            copied = at + version.len();
            at = copied.max(at + 1);
        } else {
            at += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// `RLUpdater.runFor` (the production `run`'s body): brings `repo_dir` in line with the bootstrap document
/// at `bootstrap_url`. `forced_version` is `--targetBootstrap`; `proxy` is a `socks5h://[user:pass@]host:port`
/// URL. `Err` carries the exception and the lines printed before it.
pub fn run_updater(
    repo_dir: &Path,
    launcher_version: &str,
    forced_version: Option<&str>,
    os_name: &str,
    os_arch: &str,
    bootstrap_url: &str,
    proxy: Option<&str>,
) -> Result<UpdateOutcome, (UpdaterError, Vec<String>, Vec<String>)> {
    let net = Net {
        agent: format!("RuneLite/{launcher_version}"),
        proxy,
        timeout: REQUEST_TIMEOUT,
        client: OnceCell::new(),
    };
    let ctx = Ctx {
        repo: repo_dir,
        forced: forced_version,
        os: os_name,
        arch: os_arch,
    };
    let mut log = Log::default();
    match update(&net, &ctx, bootstrap_url, &mut log) {
        Ok(updated) => Ok(UpdateOutcome {
            updated,
            stdout: log.out,
            stderr: log.err,
        }),
        Err(e) => Err((e, log.out, log.err)),
    }
}

#[derive(Default)]
struct Log {
    out: Vec<String>,
    err: Vec<String>,
}

struct Ctx<'a> {
    repo: &'a Path,
    forced: Option<&'a str>,
    os: &'a str,
    arch: &'a str,
}

/// One entry of the `expected` map: the retargeted name and path, and the hash if the name kept its version.
struct Wanted {
    name: String,
    path: String,
    hash: Option<String>,
}

fn update(net: &Net, ctx: &Ctx, url: &str, log: &mut Log) -> Result<bool, UpdaterError> {
    let text = match net.get_text(url) {
        Err(e) if e.is_io() => {
            if !has_jars(ctx.repo)? {
                return Err(e);
            }
            log.err.push(format!(
                "Warning: Could not check RuneLite for updates ({e}). Starting with the files already downloaded."
            ));
            return Ok(false);
        }
        other => other?,
    };
    let bootstrap = parse_bootstrap(&text)?;
    fs::create_dir_all(ctx.repo)?;
    let bootstrap = bootstrap.ok_or_else(npe)?;
    let version = bootstrap.version.as_deref();
    let target = ctx.forced.filter(|f| !f.is_empty()).or(version);
    let (wanted, index) = expected(bootstrap.artifacts.ok_or_else(npe)?, version, target, ctx)?;
    let mut updated = delete_stale(ctx, &wanted, &index, log)?;
    let names: Vec<&str> = wanted.iter().map(|w| w.name.as_str()).collect();
    for i in hash_map_order(&names) {
        if ctx.repo.join(&wanted[i].name).exists() {
            continue;
        }
        log.out.push(format!("Downloading {}", wanted[i].name));
        download(net, ctx, &wanted[i])?;
        updated = true;
    }
    log.out.push(if updated {
        format!(
            "Repository updated to RuneLite {}!",
            target.unwrap_or("null")
        )
    } else {
        "Repository is up to date!".to_owned()
    });
    Ok(updated)
}

/// The `expected` map: retargeted name to artifact, a repeated name replacing the earlier entry in place.
fn expected(
    artifacts: Vec<Option<Artifact>>,
    version: Option<&str>,
    target: Option<&str>,
    ctx: &Ctx,
) -> Result<(Vec<Wanted>, HashMap<String, usize>), UpdaterError> {
    let (mut wanted, mut index) = (Vec::new(), HashMap::new());
    for art in artifacts {
        let Artifact {
            name,
            path,
            hash,
            platform,
        } = art.ok_or_else(npe)?;
        if !platforms_match(ctx.os, ctx.arch, Some(&platform)) {
            continue;
        }
        let (Some(version), Some(target), Some(name), Some(path)) = (version, target, name, path)
        else {
            return Err(npe());
        };
        let new_name = retarget_str(&name, version, target);
        let path = retarget_str(&path, version, target);
        let entry = Wanted {
            hash: hash.filter(|_| new_name == name),
            name: new_name,
            path,
        };
        match index.get(&entry.name) {
            Some(&i) => wanted[i] = entry,
            None => {
                index.insert(entry.name.clone(), wanted.len());
                wanted.push(entry);
            }
        }
    }
    Ok((wanted, index))
}

/// Deletes every file that is not expected or whose hash differs, in listing order.
fn delete_stale(
    ctx: &Ctx,
    wanted: &[Wanted],
    index: &HashMap<String, usize>,
    log: &mut Log,
) -> Result<bool, UpdaterError> {
    let mut deleted = false;
    for (name, path) in list_dir(ctx.repo)? {
        let keep = match index.get(&name).map(|&i| &wanted[i]) {
            None => false,
            Some(w) => match &w.hash {
                None => true,
                Some(h) => eq_ignore_case(h, &sha256_hex(&path)?),
            },
        };
        if keep {
            continue;
        }
        let gone = if path.is_dir() {
            fs::remove_dir(&path)
        } else {
            fs::remove_file(&path)
        };
        gone.map_err(|_| {
            UpdaterError::new(IOE, format!("Could not delete {name} to update RuneLite, as another client still has it open; close every VitaLite client and start again"))
        })?;
        log.out.push(format!("Deleted: {name}"));
        deleted = true;
    }
    Ok(deleted)
}

/// Fetches one artifact into `<name>.part`, checks its hash and moves it into place.
fn download(net: &Net, ctx: &Ctx, art: &Wanted) -> Result<(), UpdaterError> {
    let part = ctx.repo.join(format!("{}.part", art.name));
    let mut response = net.send(&art.path)?;
    let status = response.status().as_u16();
    if status != 200 {
        let message = format!("Failed to download {} (status={status})", art.path);
        return Err(UpdaterError::new(IOE, message));
    }
    io::copy(&mut response, &mut fs::File::create(&part)?)?;
    if let Some(expected) = &art.hash {
        let got = sha256_hex(&part)?;
        if !eq_ignore_case(&got, expected) {
            fs::remove_file(&part)?;
            let name = &art.name;
            let message = format!("Hash mismatch for {name} (expected {expected}, got {got})");
            return Err(UpdaterError::new(IOE, message));
        }
    }
    Ok(fs::rename(&part, ctx.repo.join(&art.name))?)
}

/// `RLUpdater.hasJarsAt`.
fn has_jars(repo: &Path) -> Result<bool, UpdaterError> {
    Ok(repo.is_dir()
        && list_dir(repo)?
            .iter()
            .any(|(name, _)| name.ends_with(".jar")))
}

/// `Files.list`, in the order NTFS (and `Path.compareTo` on Windows) gives: names compared by their
/// upper-cased UTF-16 units.
fn list_dir(dir: &Path) -> Result<Vec<(String, PathBuf)>, UpdaterError> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        entries.push((
            entry.file_name().to_string_lossy().into_owned(),
            entry.path(),
        ));
    }
    entries.sort_by_cached_key(|(name, _)| name.encode_utf16().map(upper_unit).collect::<Vec<_>>());
    Ok(entries)
}

/// `HashUtil.computeSha256`: lowercase hex of the SHA-256 of the file; a failure is a `RuntimeException`.
fn sha256_hex(path: &Path) -> Result<String, UpdaterError> {
    let digest = || -> io::Result<String> {
        let mut file = fs::File::open(path)?;
        let (mut hasher, mut buffer) = (Sha256::new(), [0u8; 8192]);
        while let n @ 1.. = file.read(&mut buffer)? {
            hasher.update(&buffer[..n]);
        }
        Ok(hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect())
    };
    digest().map_err(|e| UpdaterError::new(RUNTIME, e.to_string()))
}

/// The order `java.util.HashMap<String, _>` iterates `names` (distinct, in insertion order): bucket by
/// bucket and, as a resize splits each chain keeping its order, by insertion within a bucket. The table
/// starts at 16 buckets and doubles while more than 3/4 of them are entries.
fn hash_map_order(names: &[&str]) -> Vec<usize> {
    let mut capacity = 16usize;
    while names.len() > capacity / 4 * 3 {
        capacity *= 2;
    }
    let bucket = |name: &str| {
        let h = java_hash(name) as u32;
        ((h ^ (h >> 16)) as usize) & (capacity - 1)
    };
    let mut order: Vec<usize> = (0..names.len()).collect();
    order.sort_by_key(|&i| bucket(names[i]));
    order
}

// ───────────────────────────────── Java text helpers ─────────────────────────────────

/// `String.hashCode()`.
fn java_hash(s: &str) -> i32 {
    s.encode_utf16()
        .fold(0i32, |h, u| h.wrapping_mul(31).wrapping_add(i32::from(u)))
}

/// `Character.toUpperCase(char)` and `toLowerCase(char)`: the simple (one char to one char) mappings.
fn upper(c: char) -> char {
    let mut mapped = c.to_uppercase();
    match (mapped.next(), mapped.next()) {
        (Some(u), None) => u,
        _ => c,
    }
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn upper_unit(unit: u16) -> u16 {
    let upper = char::from_u32(u32::from(unit)).map(upper);
    upper
        .and_then(|u| u16::try_from(u32::from(u)).ok())
        .unwrap_or(unit)
}

/// `String.equalsIgnoreCase`: chars are equal when equal, or equal upper-cased, or equal upper- then
/// lower-cased (so dotless `ı` equals `i`, `ſ` equals `s`, the Kelvin sign equals `k`).
fn eq_ignore_case(a: &str, b: &str) -> bool {
    let same =
        |(x, y): (char, char)| x == y || upper(x) == upper(y) || lower(upper(x)) == lower(upper(y));
    a.chars().count() == b.chars().count() && a.chars().zip(b.chars()).all(same)
}

/// `SeamJson.escapeString`: `"` and `\` escaped, every UTF-16 unit outside 0x20..=0x7E as `\uxxxx`.
fn esc(s: Option<&str>) -> String {
    let Some(s) = s else {
        return "null".to_owned();
    };
    let mut out = String::from('"');
    for unit in s.encode_utf16() {
        match unit {
            0x22 => out.push_str("\\\""),
            0x5c => out.push_str("\\\\"),
            0x20..=0x7e => out.push(char::from(unit as u8)),
            _ => {
                let _ = write!(out, "\\u{unit:04x}");
            }
        }
    }
    out + "\""
}

/// `Base64.getDecoder().decode(String)`: padding optional, trailing bits ignored, nothing else loose.
fn java_base64(text: &str) -> Option<Vec<u8>> {
    const LENIENT: base64::engine::GeneralPurpose = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    LENIENT.decode(text).ok()
}

// ───────────────────────────────── the bootstrap document ─────────────────────────────────

struct Bootstrap {
    version: Option<String>,
    artifacts: Option<Vec<Option<Artifact>>>,
}

struct Artifact {
    name: Option<String>,
    path: Option<String>,
    hash: Option<String>,
    platform: Vec<Platform>,
}

fn gson_error(detail: &str) -> UpdaterError {
    UpdaterError::new(GSON, format!("java.lang.IllegalStateException: {detail}"))
}

/// `new Gson().fromJson(text, Bootstrap.class)`: `None` is Gson's `null` for an empty document or `null`.
fn parse_bootstrap(text: &str) -> Result<Option<Bootstrap>, UpdaterError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let body = text.trim_matches([' ', '\t', '\r', '\n']);
    if body.is_empty() || body.eq_ignore_ascii_case("null") {
        return Ok(None);
    }
    let doc = match serde_json::from_str::<Value>(body) {
        Ok(Value::Object(doc)) => doc,
        Err(e) if body.starts_with('{') => return Err(UpdaterError::new(GSON, e.to_string())),
        _ => return Err(expected_object(text)),
    };
    let artifacts = match doc.get("artifacts") {
        None | Some(Value::Null) => None,
        Some(Value::Array(items)) => Some(items.iter().map(artifact_of).collect::<Result<_, _>>()?),
        Some(_) => return Err(gson_error("Expected BEGIN_ARRAY")),
    };
    Ok(Some(Bootstrap {
        version: gson_string(doc.get("version"))?,
        artifacts,
    }))
}

/// Gson's complaint about a document whose first token is not `{`, at the position `JsonReader` reports:
/// after the token when it consumed it (`[`, a quote, an integer that fits a `long`, `true`, `false`), at
/// it for anything else (a fraction, a big number, an unquoted word).
fn expected_object(text: &str) -> UpdaterError {
    let at = text
        .find(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'))
        .unwrap_or(0);
    let rest = &text[at..];
    let word = rest
        .split(|c: char| " \t\x0c\r\n{}[]:,;#=/\\".contains(c))
        .next();
    let word = word.unwrap_or_default();
    let (kind, taken) = match (rest.chars().next(), serde_json::from_str::<Value>(word)) {
        (Some('['), _) => ("BEGIN_ARRAY", 1),
        (Some('"' | '\''), _) => ("STRING", 1),
        (_, Ok(Value::Number(n))) => ("NUMBER", if n.is_i64() { word.len() } else { 0 }),
        _ if word.eq_ignore_ascii_case("true") => ("BOOLEAN", 4),
        _ if word.eq_ignore_ascii_case("false") => ("BOOLEAN", 5),
        _ => ("STRING", 0),
    };
    let line = 1 + text[..at].matches('\n').count();
    let column = at - text[..at].rfind('\n').map_or(0, |i| i + 1) + taken + 1;
    gson_error(&format!(
        "Expected BEGIN_OBJECT but was {kind} at line {line} column {column} path $"
    ))
}

fn artifact_of(v: &Value) -> Result<Option<Artifact>, UpdaterError> {
    let o = match v {
        Value::Null => return Ok(None),
        Value::Object(o) => o,
        _ => return Err(gson_error("Expected BEGIN_OBJECT")),
    };
    Ok(Some(Artifact {
        name: gson_string(o.get("name"))?,
        path: gson_string(o.get("path"))?,
        hash: gson_string(o.get("hash"))?,
        platform: platforms_of(o.get("platform"))?,
    }))
}

/// A `Platform[]` field: absent or null is empty; a null entry would be a `NullPointerException` when read.
fn platforms_of(v: Option<&Value>) -> Result<Vec<Platform>, UpdaterError> {
    let items = match v {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) => items,
        Some(_) => return Err(gson_error("Expected BEGIN_ARRAY")),
    };
    let platform = |p: &Value| {
        let o = p.as_object().ok_or_else(npe)?;
        Ok((gson_string(o.get("name"))?, gson_string(o.get("arch"))?))
    };
    items.iter().map(platform).collect()
}

/// A `String` bean field as Gson reads it: null or absent is `None`, a number or boolean is read as text.
fn gson_string(v: Option<&Value>) -> Result<Option<String>, UpdaterError> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(v @ (Value::Bool(_) | Value::Number(_))) => Ok(Some(v.to_string())),
        Some(_) => Err(gson_error("Expected a string")),
    }
}

// ───────────────────────────────── HTTP ─────────────────────────────────

struct Net<'a> {
    agent: String,
    proxy: Option<&'a str>,
    timeout: Duration,
    client: OnceCell<reqwest::blocking::Client>,
}

impl Net<'_> {
    /// The body of the bootstrap document; a status other than 200 is an `IOException`.
    fn get_text(&self, url: &str) -> Result<String, UpdaterError> {
        let mut response = self.send(url)?;
        let status = response.status().as_u16();
        if status != 200 {
            let message = format!("Failed to fetch bootstrap JSON (status={status})");
            return Err(UpdaterError::new(IOE, message));
        }
        let mut bytes = Vec::new();
        response.read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn client(&self) -> Result<&reqwest::blocking::Client, UpdaterError> {
        if let Some(client) = self.client.get() {
            return Ok(client);
        }
        let mut builder = reqwest::blocking::Client::builder()
            .user_agent(self.agent.as_str())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(None::<Duration>)
            .redirect(reqwest::redirect::Policy::none());
        if let Some(proxy) = self.proxy {
            builder = builder.proxy(reqwest::Proxy::all(proxy)?);
        }
        let built = builder.build()?;
        Ok(self.client.get_or_init(|| built))
    }

    /// A `GET` with `Redirect.ALWAYS`: 301, 302, 303, 307 and 308 are followed, at most four times. As with
    /// the JDK's request timeout, `self.timeout` bounds the wait for each hop's response headers, not its body.
    fn send(&self, url: &str) -> Result<reqwest::blocking::Response, UpdaterError> {
        let (client, mut url, mut redirects) = (self.client()?, parse_url(url)?, 0);
        loop {
            let (reply, headers) = mpsc::channel();
            let request = client.get(url.clone());
            std::thread::Builder::new().spawn(move || drop(reply.send(request.send())))?;
            let response = headers
                .recv_timeout(self.timeout)
                .map_err(|_| UpdaterError::new(TIMED_OUT, "request timed out"))??;
            let status = response.status().as_u16();
            if !matches!(status, 301 | 302 | 303 | 307 | 308) {
                return Ok(response);
            }
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok());
            let location = location.ok_or_else(|| {
                UpdaterError::new(IOE, "java.io.IOException: Invalid redirection")
            })?;
            let next = url
                .join(location)
                .map_err(|e| UpdaterError::new(IAE, e.to_string()))?;
            redirects += 1;
            if redirects >= MAX_REDIRECTS {
                return Ok(response);
            }
            url = parse_url(next.as_str())?;
        }
    }
}

/// `URI.create` and `HttpRequest.Builder.uri`: an `http` or `https` URL with a host, else the JDK's complaint.
fn parse_url(s: &str) -> Result<Url, UpdaterError> {
    let url = Url::parse(s).map_err(|e| {
        let text = e.to_string();
        let text = if text.starts_with("relative URL") {
            "URI with undefined scheme".to_owned()
        } else {
            text
        };
        UpdaterError::new(IAE, text)
    })?;
    match url.scheme() {
        "http" | "https" if url.has_host() => Ok(url),
        "http" | "https" => Err(UpdaterError::new(IAE, format!("unsupported URI {s}"))),
        scheme => Err(UpdaterError::new(
            IAE,
            format!("invalid URI scheme {scheme}"),
        )),
    }
}

// ───────────────────────────────── seam exports ─────────────────────────────────

/// Port of `platformMatches` (`src/main/java/com/tonic/seams/RLUpdaterSeam.java:23`).
pub fn platform_matches(
    os: String,
    arch: String,
    platforms_json: String,
) -> Result<String, String> {
    let mut platforms = None;
    if platforms_json != "NULL" {
        match serde_json::from_str::<Value>(&platforms_json) {
            Ok(array @ Value::Array(_))
                if array
                    .as_array()
                    .is_some_and(|a| a.iter().all(Value::is_object)) =>
            {
                platforms = Some(platforms_of(Some(&array)).map_err(|e| e.to_string())?);
            }
            _ => return Ok("{\"invalidInput\":\"platforms\"}".to_owned()),
        }
    }
    Ok(format!(
        "{{\"matches\":{}}}",
        platforms_match(&os, &arch, platforms.as_deref())
    ))
}

/// Port of `retarget` (`src/main/java/com/tonic/seams/RLUpdaterSeam.java:42`).
pub fn retarget(text: String, version: String, target: String) -> Result<String, String> {
    Ok(retarget_str(&text, &version, &target))
}

/// Port of `runScenario` (`src/main/java/com/tonic/seams/RLUpdaterSeam.java:46`).
pub fn run_scenario(
    seed_files_json: String,
    launcher_version: String,
    target_or_mode: String,
    os: String,
    arch: String,
    server_script_json: String,
) -> Result<String, String> {
    let invalid = |kind: &str| Ok(format!("{{\"invalidInput\":\"{kind}\"}}"));
    let seed = serde_json::from_str::<Value>(&seed_files_json);
    let (Ok(seed), Some(script)) = (seed, parse_script(&server_script_json)) else {
        return invalid("json");
    };
    let (dir_exists, files) = match parse_seed(&seed) {
        Ok(seed) => seed,
        Err(kind) => return invalid(kind),
    };
    let (repo, server) = (temp_repo(), Server::start(script));
    let (Ok(repo), Ok(server)) = (repo, server) else {
        return Err("could not set up the scenario".to_owned());
    };
    let seeded = if dir_exists {
        files
            .iter()
            .try_for_each(|(name, body)| fs::write(repo.join(name), body))
    } else {
        fs::remove_dir(&repo)
    };
    let url = format!("{}/bootstrap.json", server.base);
    let forced = (target_or_mode != "NULL").then_some(target_or_mode.as_str());
    let result = match seeded {
        Ok(()) => run_updater(&repo, &launcher_version, forced, &os, &arch, &url, None),
        Err(e) => Err((e.into(), Vec::new(), Vec::new())),
    };
    let finals = final_files(&repo);
    let repo_text = repo.to_string_lossy().into_owned();
    let _ = fs::remove_dir_all(&repo);
    let normalize = |s: &str| {
        s.replace(&server.base, "http://127.0.0.1:<PORT>")
            .replace(&repo_text, "<REPO>")
    };
    let (updated, error, stdout, stderr) = match result {
        Ok(o) => (o.updated.to_string(), "null".to_owned(), o.stdout, o.stderr),
        Err((e, out, err)) => {
            let message = e.message.as_deref().map(normalize);
            let error = format!(
                "{{\"class\":{},\"message\":{}}}",
                esc(Some(&e.class)),
                esc(message.as_deref())
            );
            ("null".to_owned(), error, out, err)
        }
    };
    let files = finals
        .iter()
        .map(|(name, hash)| format!("{}:{}", esc(Some(name)), esc(Some(hash))))
        .collect::<Vec<_>>()
        .join(",");
    Ok(format!(
        "{{\"updated\":{updated},\"stdout\":{},\"stderr\":{},\"files\":{{{files}}},\"error\":{error}}}",
        lines_json(&stdout, &normalize),
        lines_json(&stderr, &normalize),
    ))
}

/// `(dirExists, files)` of the seed, or the `invalidInput` kind.
type Seed = (bool, Vec<(String, Vec<u8>)>);

fn parse_seed(seed: &Value) -> Result<Seed, &'static str> {
    let seed = seed.as_object().ok_or("seed")?;
    let dir_exists = seed
        .get("dirExists")
        .is_none_or(|d| d.as_bool() == Some(true));
    let mut files = Vec::new();
    for entry in seed
        .get("files")
        .map_or(Ok(&Vec::new()), |f| f.as_array().ok_or("seed"))?
    {
        let entry = entry.as_object().ok_or("seed")?;
        let name = entry.get("name").and_then(Value::as_str).ok_or("seed")?;
        if name.is_empty() || name.contains(['/', '\\']) || name.contains("..") {
            return Err("seed");
        }
        let body = match entry.get("bodyBase64") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::String(s)) => java_base64(s).ok_or("base64")?,
            Some(_) => return Err("seed"),
        };
        files.push((name.to_owned(), body));
    }
    Ok((dir_exists, files))
}

/// A fresh, empty, uniquely named folder under the system temp folder.
fn temp_repo() -> io::Result<PathBuf> {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    loop {
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("vitalite-rlu-{}-{id}", std::process::id()));
        match fs::create_dir(&path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            created => return created.map(|()| path),
        }
    }
}

/// The regular files left in the repository, sorted, with their hashes (the listing stops at an unreadable one).
fn final_files(repo: &Path) -> Vec<(String, String)> {
    let mut files = Vec::new();
    for (name, path) in list_dir(repo).unwrap_or_default() {
        match sha256_hex(&path) {
            Ok(hash) if path.is_file() => files.push((name, hash)),
            Err(_) if path.is_file() => break,
            _ => {}
        }
    }
    files
}

/// `RLUpdaterSeam.linesJson`: what the original printed, one JSON string per line.
fn lines_json(lines: &[String], normalize: &dyn Fn(&str) -> String) -> String {
    let text = normalize(&lines.iter().map(|l| format!("{l}\r\n")).collect::<String>());
    let mut parts: Vec<&str> = text
        .split('\n')
        .map(|p| p.strip_suffix('\r').unwrap_or(p))
        .collect();
    if parts.last() == Some(&"") {
        parts.pop();
    }
    format!(
        "[{}]",
        parts
            .iter()
            .map(|p| esc(Some(p)))
            .collect::<Vec<_>>()
            .join(",")
    )
}

// ───────────────────────────────── the scripted server ─────────────────────────────────

struct Route {
    path: String,
    status: i32,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    /// `body` (a string) has `{BASE}` substituted; `bodyBase64` has not.
    text: bool,
}

struct Script {
    refuse: bool,
    routes: Vec<Route>,
}

/// `SeamHttpServer.isValidScript` and the parse `startServer` does: `None` for a script it would reject.
fn parse_script(text: &str) -> Option<Script> {
    let Value::Object(script) = serde_json::from_str(text).ok()? else {
        return None;
    };
    let refuse = match script.get("refuse") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return None,
    };
    let routes = match script.get("routes") {
        None => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|i| parse_route(i.as_object()?))
            .collect::<Option<_>>()?,
        Some(_) => return None,
    };
    Some(Script { refuse, routes })
}

fn parse_route(route: &Map<String, Value>) -> Option<Route> {
    let string = |key: &str| match route.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(s)) => Some(Some(s.as_str())),
        Some(_) => None,
    };
    let path = match route.get("path") {
        None => "/".to_owned(),
        Some(Value::String(s)) => s.clone(),
        Some(_) => return None,
    };
    let status = match route.get("status") {
        None => 200,
        Some(Value::Number(n)) => java_int(n),
        Some(_) => return None,
    };
    let headers = match route.get("headers") {
        None => Vec::new(),
        Some(Value::Object(h)) => h
            .iter()
            .map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
            .collect::<Option<_>>()?,
        Some(_) => return None,
    };
    let (decoded, text) = (string("bodyBase64")?, string("body")?);
    let (body, text) = match (decoded, text) {
        (Some(b64), _) => (java_base64(b64)?, false),
        (None, Some(text)) => (text.as_bytes().to_vec(), true),
        (None, None) => (Vec::new(), false),
    };
    Some(Route {
        path,
        status,
        headers,
        body,
        text,
    })
}

/// Gson's `JsonPrimitive.getAsInt()`: an integer wraps to 32 bits, a fraction is cut off.
fn java_int(n: &serde_json::Number) -> i32 {
    let wide = n.as_i64().or_else(|| n.as_u64().map(|u| u as i64));
    wide.or_else(|| n.as_f64().map(|f| f as i64))
        .map_or(0, |v| v as i32)
}

/// A loopback HTTP/1.1 server on `127.0.0.1:0`; dropping it stops the accept thread and joins it. With
/// `refuse` the port is reserved and released at once, so connecting to it fails.
struct Server {
    base: String,
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    fn start(script: Script) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let addr = listener.local_addr()?;
        let base = format!("http://{addr}");
        let stop = Arc::new(AtomicBool::new(false));
        let thread = (!script.refuse).then(|| {
            let (stop, base, routes) = (Arc::clone(&stop), base.clone(), script.routes);
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    serve(&stream, &routes, &base);
                }
            })
        });
        Ok(Self {
            base,
            addr,
            stop,
            thread,
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = TcpStream::connect(self.addr);
            let _ = thread.join();
        }
    }
}

/// Answers one request like `SeamHttpServer.handle`: the first route with the request's path, else a 404
/// `not found`; `{BASE}` in a header value or a text body is the server's base URL.
fn serve(stream: &TcpStream, routes: &[Route], base: &str) {
    let mut reader = BufReader::new(stream);
    let (mut request, mut header) = (String::new(), String::new());
    if reader.read_line(&mut request).is_err() {
        return;
    }
    while matches!(reader.read_line(&mut header), Ok(n) if n > 2) {}
    let path = request
        .split(' ')
        .nth(1)
        .and_then(|t| t.split('?').next())
        .unwrap_or("/");
    let (status, headers, body) = match routes.iter().find(|r| r.path == path) {
        Some(r) if r.text => {
            let text = String::from_utf8_lossy(&r.body).replace("{BASE}", base);
            (r.status, &r.headers[..], text.into_bytes())
        }
        Some(r) => (r.status, &r.headers[..], r.body.clone()),
        None => (404, &[][..], b"not found".to_vec()),
    };
    let mut head = format!("HTTP/1.1 {status} \r\n");
    for (name, value) in headers {
        let _ = write!(head, "{name}: {}\r\n", value.replace("{BASE}", base));
    }
    let _ = write!(
        head,
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut out = stream;
    let _ = out
        .write_all(head.as_bytes())
        .and_then(|()| out.write_all(&body));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(json: &str) -> Server {
        Server::start(parse_script(json).expect("valid script")).expect("server starts")
    }

    fn net() -> Net<'static> {
        Net {
            agent: "RuneLite/9".to_owned(),
            proxy: None,
            timeout: REQUEST_TIMEOUT,
            client: OnceCell::new(),
        }
    }

    #[test]
    fn retarget_needs_both_delimiters_and_takes_the_target_literally() {
        let r = |t, v, x| retarget_str(t, v, x);
        assert_eq!(
            r("client-1.13.10.jar", "1.13.10", "1.13.11"),
            "client-1.13.11.jar"
        );
        assert_eq!(r("a/1.0/b-1.0.jar", "1.0", "2"), "a/2/b-2.jar");
        assert_eq!(r("1.0-x", "1.0", "2"), "1.0-x");
        assert_eq!(r("x-1.0", "1.0", "2"), "x-1.0");
        assert_eq!(r("x-1x0.jar", "1.0", "2"), "x-1x0.jar");
        assert_eq!(r("--1.0--", "1.0", "$1\\"), "--$1\\--");
        let empty = |t| retarget_str(t, "", "X");
        assert_eq!(
            [empty("a-.b"), empty("a--b"), empty("-.-"), empty("//")],
            ["a-X.b", "a-X-b", "-X.-", "/X/"]
        );
        assert_eq!([empty(""), empty("/"), empty("a-b")], ["", "/", "a-b"]);
    }

    #[test]
    fn platforms_follow_the_jdk_folding_rules() {
        assert_eq!(
            [
                normalize_os("Darwin"),
                normalize_os("Mac OS X"),
                normalize_os("SunOS")
            ],
            ["win", "macos", "unknown"]
        );
        assert_eq!(
            [
                normalize_arch("x86_64"),
                normalize_arch("X86"),
                normalize_arch("i686"),
                normalize_arch("arm64")
            ],
            ["x64", "x86", "unknown", "aarch64"]
        );
        let named = |n: &str| [(Some(n.to_owned()), None)];
        assert!(platforms_match(
            "Windows 10",
            "amd64",
            Some(&named("W\u{131}N"))
        ));
        assert!(platforms_match("SunOS", "", Some(&named("un\u{212a}nown"))));
        assert!(!platforms_match("W\u{130}NDOWS", "", Some(&named("win"))));
        assert!(platforms_match("Linux", "", Some(&[])) && platforms_match("Linux", "", None));
    }

    #[test]
    fn hash_map_order_matches_the_jdk() {
        let names = "client runelite-api runelite-client http-api injected-client jshell rlawt \
                     discord flatlaf gson guava guice javax-inject jna jna-platform logback-classic \
                     logback-core lombok netty okhttp";
        let names: Vec<String> = names.split(' ').map(|n| format!("{n}-1.0.jar")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let order: Vec<&str> = hash_map_order(&refs).into_iter().map(|i| refs[i]).collect();
        assert_eq!(
            &order[..4],
            [
                "lombok-1.0.jar",
                "okhttp-1.0.jar",
                "jshell-1.0.jar",
                "guava-1.0.jar"
            ]
        );
    }

    #[test]
    fn urls_and_documents_are_rejected_with_the_jdk_texts() {
        let url = |s| parse_url(s).unwrap_err().message.unwrap();
        assert_eq!(
            [url("relative/x.jar"), url("ftp://h/x")],
            ["URI with undefined scheme", "invalid URI scheme ftp"]
        );
        let doc = |t| parse_bootstrap(t).err().and_then(|e| e.message).unwrap();
        assert!(doc("h\u{e9}llo").ends_with("but was STRING at line 1 column 1 path $"));
        assert!(doc(" [1]").ends_with("but was BEGIN_ARRAY at line 1 column 3 path $"));
        assert!(
            parse_bootstrap("  ").unwrap().is_none() && parse_bootstrap("null").unwrap().is_none()
        );
    }

    #[test]
    fn follows_four_redirects_and_returns_the_fifth() {
        let hops = |n: usize| {
            let hop = |i| {
                format!(
                    "{{\"path\":\"/r{i}\",\"status\":302,\"headers\":{{\"Location\":\"{{BASE}}/r{}\"}}}}",
                    i + 1
                )
            };
            let routes: Vec<String> = (0..n).map(hop).collect();
            server(&format!(
                "{{\"routes\":[{},{{\"path\":\"/r{n}\",\"body\":\"hi\"}}]}}",
                routes.join(",")
            ))
        };
        let (four, five) = (hops(4), hops(5));
        let mut reply = net().send(&format!("{}/r0", four.base)).unwrap();
        let mut text = String::new();
        reply.read_to_string(&mut text).unwrap();
        assert_eq!((reply.status().as_u16(), text.as_str()), (200, "hi"));
        let fifth = net().send(&format!("{}/r0", five.base)).unwrap();
        assert_eq!(fifth.status().as_u16(), 302);
        let bare = server("{\"routes\":[{\"path\":\"/r\",\"status\":301}]}");
        let err = net().send(&format!("{}/r", bare.base)).err().unwrap();
        assert_eq!(
            err.to_string(),
            "java.io.IOException: java.io.IOException: Invalid redirection"
        );
    }

    #[test]
    fn a_server_that_never_answers_times_out() {
        let silent = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}/", silent.local_addr().unwrap());
        let net = Net {
            timeout: Duration::from_millis(100),
            ..net()
        };
        assert_eq!(
            net.send(&url).err().unwrap().to_string(),
            "java.net.http.HttpTimeoutException: request timed out"
        );
    }

    #[test]
    fn updates_a_repository_and_refuses_to_leave_a_file_it_cannot_delete() {
        let repo = temp_repo().unwrap();
        fs::write(repo.join("probe"), b"jar bytes").unwrap();
        let hash = sha256_hex(&repo.join("probe")).unwrap();
        fs::remove_file(repo.join("probe")).unwrap();
        let jar = base64::engine::general_purpose::STANDARD.encode(b"jar bytes");
        let boot = format!(
            "{{\\\"version\\\":\\\"1.0\\\",\\\"artifacts\\\":[{{\\\"name\\\":\\\"c-1.0.jar\\\",\\\"path\\\":\\\"{{BASE}}/dl\\\",\\\"hash\\\":\\\"{hash}\\\"}}]}}"
        );
        let served = server(&format!(
            "{{\"routes\":[{{\"path\":\"/b\",\"body\":\"{boot}\"}},{{\"path\":\"/dl\",\"bodyBase64\":\"{jar}\"}}]}}"
        ));
        let run = || {
            run_updater(
                &repo,
                "2.7.1",
                None,
                "Linux",
                "amd64",
                &format!("{}/b", served.base),
                None,
            )
        };
        fs::create_dir(repo.join("sub")).unwrap();
        fs::write(repo.join("sub").join("f"), b"x").unwrap();
        let (err, out, _) = run().unwrap_err();
        assert!(
            out.is_empty()
                && err
                    .message
                    .unwrap()
                    .starts_with("Could not delete sub to update RuneLite")
        );
        fs::remove_dir_all(repo.join("sub")).unwrap();
        fs::write(repo.join("stale.jar"), b"x").unwrap();
        let outcome = run().unwrap();
        assert_eq!(
            outcome.stdout,
            [
                "Deleted: stale.jar",
                "Downloading c-1.0.jar",
                "Repository updated to RuneLite 1.0!"
            ]
        );
        assert_eq!(fs::read(repo.join("c-1.0.jar")).unwrap(), b"jar bytes");
        assert_eq!(run().unwrap().stdout, ["Repository is up to date!"]);
        let _ = fs::remove_dir_all(&repo);
    }
}

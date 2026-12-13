//! The Rust port of `src/main/java/com/tonic/seams/VersioningSeam.java`: VitaLite's version
//! checks (`Versioning`, the HTTP half of `SelfUpdate`, `RuneliteConfigUtil`,
//! `LauncherVersionUtil`).
//!
//! Production code (`rust/host/app`) calls the typed `pub` functions below; the seam exports
//! (`manifest_version`, `live_version`, `latest_tag`, `release_exists`, `launcher_version`,
//! `is_shaded_jar`) are adapters that start a scripted loopback server (`SeamHttpServer`),
//! call them and write the JSON `SeamJson` writes.
//!
//! JDK and Gson behavior that shows through the originals is reproduced: `Manifest`'s byte-level
//! line reader (512-byte line buffer, 8 KiB chunks), Gson 2.8.9's lenient `JsonParser` with its
//! strict trailing check, the different redirect and status-line rules of `HttpURLConnection` and
//! `HttpClient`, `String.split` and `Base64.getDecoder()`.
//!
//! Plain `http://` goes through a small socket client so that the JDK clients' status-line
//! quirks (a status of -7 is a body for one and an `IllegalArgumentException` for the other)
//! stay reproducible; `https://` uses `reqwest`. Known deviations: connections time out after
//! 30 s (the JDK clients never did), response text is decoded as UTF-8 (`HttpURLConnection` used
//! the platform charset), a lone UTF-16 surrogate becomes U+FFFD, `http://` responses must carry
//! a `Content-Length` or end at EOF (no chunked bodies), request paths go through `url::Url`
//! (which folds `.` and `..`), a zip entry with a bad CRC fails where `ZipFile` does not check, and
//! the JDK's stderr warning about a repeated manifest header name is not reproduced.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::error::Error as StdError;
use std::fmt::{self, Write as _};
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, LazyLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const BOOTSTRAP_URL: &str = "https://static.runelite.net/bootstrap.json";
pub const HOMEPAGE_URL: &str = "https://runelite.net";
pub const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/Tonic-Box/VitaLite/releases/latest";
pub const RELEASES_BASE_URL: &str = "https://api.github.com/repos/Tonic-Box/VitaLite/releases/tags";

const GITHUB_ACCEPT: &str = "application/vnd.github.v3+json";
const BROWSER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36";
const LAUNCHER_PROPERTIES: &str = "net/runelite/launcher/launcher.properties";
const LAUNCHER_VERSION_KEY: &str = "runelite.launcher.version=";
const FALLBACK_LAUNCHER_VERSION: &str = "2.7.1";
const TIMEOUT: Duration = Duration::from_secs(30);

const NPE: &str = "java.lang.NullPointerException";
const ISE: &str = "java.lang.IllegalStateException";
const UOE: &str = "java.lang.UnsupportedOperationException";
const IAE: &str = "java.lang.IllegalArgumentException";
const IOE: &str = "java.io.IOException";
const CONNECT: &str = "java.net.ConnectException";
const SYNTAX: &str = "com.google.gson.JsonSyntaxException";

// ───────────────────────────────── public types ─────────────────────────────────

/// A failure, named after the Java exception the original raised.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JavaError {
    pub class: &'static str,
    pub message: Option<String>,
}

impl JavaError {
    fn new(class: &'static str, msg: impl Into<String>) -> Self {
        Self {
            class,
            message: Some(msg.into()),
        }
    }
    fn bare(class: &'static str) -> Self {
        Self {
            class,
            message: None,
        }
    }
}

impl fmt::Display for JavaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.message {
            Some(m) => write!(f, "{}: {m}", self.class),
            None => f.write_str(self.class),
        }
    }
}

impl std::error::Error for JavaError {}

/// What the original printed (the port itself never prints): console lines and stderr lines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diag {
    pub stdout: Vec<String>,
    pub stderr: Vec<String>,
}

/// A result together with what the original printed while computing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome<T> {
    pub value: T,
    pub diag: Diag,
}

impl<T> Outcome<T> {
    fn new(value: T, diag: Diag) -> Self {
        Self { value, diag }
    }
}

// ───────────────────────────────── production API ─────────────────────────────────

/// `Versioning.isLaunchedFromIde(classpath)`.
pub fn is_launched_from_ide(classpath: &str) -> bool {
    ["IntelliJ IDEA", "idea_rt.jar", "eclipse"]
        .iter()
        .any(|ide| classpath.contains(ide))
}

/// `Versioning.isRunningFromShadedJar(jarPath, classpath)`.
pub fn is_running_from_shaded_jar(jar_path: &str, classpath: &str) -> bool {
    (jar_path.contains("shaded") || jar_path.ends_with(".jar")) && !is_launched_from_ide(classpath)
}

/// The main `Implementation-Version` of `new Manifest(new ByteArrayInputStream(bytes))`, with
/// `java.util.jar.Manifest`'s exact acceptance rules. `Err` is the `IOException` it throws. (The
/// JDK's warning about a repeated header name is not reproduced.)
pub fn parse_manifest_impl_version(manifest: &[u8]) -> Result<Option<String>, JavaError> {
    let mut input = ManifestStream {
        data: manifest,
        ..Default::default()
    };
    let mut line = [0u8; 512];
    let mut main = Attributes::new();
    read_attributes(&mut input, &mut line, &mut main)?;
    let (mut in_name, mut skip_empty) = (false, true);
    while let Some(read) = input.read_line(&mut line) {
        let mut len = read - 1;
        if line[len] != b'\n' && line[len] != b'\r' {
            return Err(JavaError::new(IOE, "manifest line too long"));
        }
        if len > 0 && line[len - 1] == b'\r' {
            len -= 1;
        }
        if len == 0 && skip_empty {
            continue;
        }
        skip_empty = false;
        if !in_name {
            if !(line[..4].eq_ignore_ascii_case(b"name") && line[4] == b':' && line[5] == b' ') {
                return Err(JavaError::new(IOE, "invalid manifest format"));
            }
            in_name = true;
        }
        if input.peek() == Some(b' ') {
            continue;
        }
        read_attributes(&mut input, &mut line, &mut Attributes::new())?;
        (in_name, skip_empty) = (false, true);
    }
    Ok(main.remove("implementation-version"))
}

/// `Versioning.getVitaLiteVersionFromBytes`: the manifest's version, `UNKNOWN` for a malformed
/// manifest, or (no version) the live RuneLite version. `None` is the original's
/// `new Manifest(null)`, a `NullPointerException`.
pub fn vita_version_from_manifest(
    manifest: Option<&[u8]>,
    forced: Option<&str>,
    bootstrap_url: &str,
    proxy: Option<&str>,
) -> Result<Outcome<String>, JavaError> {
    let bytes = manifest.ok_or_else(|| JavaError::bare(NPE))?;
    let mut diag = Diag::default();
    let value = match parse_manifest_impl_version(bytes) {
        Err(_) => "UNKNOWN".to_owned(),
        Ok(Some(version)) => version,
        Ok(None) => {
            diag.stdout
                .push("Could not find manifest, assuming dev environment".to_owned());
            live_version_into(forced, bootstrap_url, proxy, &mut diag)
        }
    };
    Ok(Outcome::new(value, diag))
}

/// `RuneliteConfigUtil.getRuneLiteVersion(forced, bootstrapUrl)`: the forced version when
/// non-empty, else `version` from the bootstrap document, else `unknown`.
pub fn live_runelite_version(
    forced: Option<&str>,
    bootstrap_url: &str,
    proxy: Option<&str>,
) -> Outcome<String> {
    let mut diag = Diag::default();
    let value = live_version_into(forced, bootstrap_url, proxy, &mut diag);
    Outcome::new(value, diag)
}

fn github_get(url: &str, agent: &str, proxy: Option<&str>) -> Fetch {
    http_get(Flavor::Client, url, agent, Some(GITHUB_ACCEPT), proxy)
}

/// `Versioning.getLatestVitaLiteReleaseTag(apiUrl)`: `tag_name` of the latest release.
pub fn latest_vitalite_tag(api_url: &str, proxy: Option<&str>) -> Result<String, JavaError> {
    let response = github_get(api_url, "VitaLite-Versioning/1.0", proxy)?;
    if response.status != 200 {
        let message = format!("GitHub API request failed: HTTP {}", response.status);
        return Err(JavaError::new(IOE, message));
    }
    parse_json(&String::from_utf8_lossy(&response.body))?.member("tag_name")
}

/// `SelfUpdate.checkIfReleaseExistsForRLVersion(baseUrl, rlVersion)`: whether
/// `<baseUrl>/<rlVersion>` answers 200 once redirects (at most four) are followed.
pub fn release_exists_for_rl(
    base_url: &str,
    rl_version: &str,
    proxy: Option<&str>,
) -> Result<bool, JavaError> {
    let response = github_get(
        &format!("{base_url}/{rl_version}"),
        "VitaLite-Updater/1.0",
        proxy,
    )?;
    Ok(response.status == 200)
}

/// `RuneliteConfigUtil.getLauncherVersion(homepageUrl)`: the version in the first `.jar` link
/// of the RuneLite home page, `2.7.1` when there is none or the page cannot be read.
pub fn scrape_launcher_version(homepage_url: &str, proxy: Option<&str>) -> Outcome<String> {
    let mut diag = Diag::default();
    let value = scrape_into(homepage_url, proxy, &mut diag);
    Outcome::new(value, diag)
}

/// `LauncherVersionUtil.getLauncherVersionFor`: the version in the installed `RuneLite.jar`
/// (`jar_override`, else the path the OS and environment name), else the home-page version.
#[allow(clippy::too_many_arguments)]
pub fn launcher_version_for(
    os_name: &str,
    local_app_data: Option<&str>,
    app_data: Option<&str>,
    forced: Option<&str>,
    bootstrap_url: &str,
    homepage_url: &str,
    jar_override: Option<&str>,
    proxy: Option<&str>,
) -> Outcome<String> {
    let mut diag = Diag::default();
    let default_version = live_version_into(forced, bootstrap_url, proxy, &mut diag);
    let jar = match jar_override.filter(|p| !p.is_empty()) {
        Some(path) => path.to_owned(),
        None => runelite_jar_path(os_name, local_app_data, app_data),
    };
    let value = if jar.is_empty() || Path::new(&jar).exists() {
        launcher_properties_version(&jar).unwrap_or_else(|e| {
            diag.stderr
                .push(format!("Failed to read RuneLite version: {e}"));
            None
        })
    } else {
        Some(scrape_into(homepage_url, proxy, &mut diag))
    };
    Outcome::new(value.unwrap_or(default_version), diag)
}

/// `LauncherVersionUtil.resolveRuneLiteJarPathString`; `""` when the OS is neither macOS nor
/// Windows (or Windows with no environment). `Darwin` counts as Windows, as in the original.
pub fn runelite_jar_path(os_name: &str, local: Option<&str>, app_data: Option<&str>) -> String {
    let os = os_name.to_lowercase();
    if os.contains("mac") {
        return "/Applications/RuneLite.app/Contents/Resources/RuneLite.jar".to_owned();
    }
    let sibling = |app: &str| match Path::new(app).parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join("Local"),
        _ => PathBuf::from(app),
    };
    match local.map(PathBuf::from).or_else(|| app_data.map(sibling)) {
        Some(dir) if os.contains("win") => {
            let jar = dir.join("RuneLite").join("RuneLite.jar");
            jar.to_string_lossy().into_owned()
        }
        _ => String::new(),
    }
}

// ───────────────────────────────── seam exports ─────────────────────────────────

const INVALID_SCRIPT: &str = "{\"invalidInput\":\"script\"}";

/// Runs `run` with the base URL of a scripted server, or answers `invalidInput` for a bad script.
fn with_server(
    script: &str,
    run: impl FnOnce(&str) -> Result<String, String>,
) -> Result<String, String> {
    let Some(script) = Script::parse(script) else {
        return Ok(INVALID_SCRIPT.to_owned());
    };
    let server = ScriptedServer::start(&script).map_err(|e| e.to_string())?;
    run(&server.base)
}

/// Port of `manifestVersion` (`src/main/java/com/tonic/seams/VersioningSeam.java:19`).
pub fn manifest_version(
    manifest_hex: String,
    server_script_json: String,
) -> Result<String, String> {
    with_server(&server_script_json, |base| {
        let manifest = match manifest_hex.as_str() {
            "NULL" => None,
            hex => match try_hex(hex) {
                Some(bytes) => Some(bytes),
                None => return Ok("{\"invalidInput\":\"hex\"}".to_owned()),
            },
        };
        let url = format!("{base}/bootstrap.json");
        let (value, diag, error) =
            match vita_version_from_manifest(manifest.as_deref(), None, &url, None) {
                Ok(o) => (Some(o.value), o.diag, "null".to_owned()),
                Err(e) => (None, Diag::default(), error_json(&e)),
            };
        let stdout: Vec<String> = diag.stdout.iter().map(|l| esc(Some(l))).collect();
        Ok(format!(
            "{{\"value\":{},\"stdout\":[{}],\"hadStderr\":{},\"error\":{error}}}",
            esc(value.as_deref()),
            stdout.join(","),
            !diag.stderr.is_empty()
        ))
    })
}

/// Port of `liveVersion` (`src/main/java/com/tonic/seams/VersioningSeam.java:67`).
pub fn live_version(forced_or_mode: String, server_script_json: String) -> Result<String, String> {
    with_server(&server_script_json, |base| {
        let forced = match forced_or_mode.as_str() {
            "" => None,
            "EMPTY_PROP" => Some(""),
            other => Some(other),
        };
        Ok(value_json(&live_runelite_version(
            forced,
            &format!("{base}/bootstrap.json"),
            None,
        )))
    })
}

/// Port of `latestTag` (`src/main/java/com/tonic/seams/VersioningSeam.java:96`).
pub fn latest_tag(server_script_json: String) -> Result<String, String> {
    with_server(&server_script_json, |base| {
        let (value, class, message) =
            match latest_vitalite_tag(&format!("{base}/releases/latest"), None) {
                Ok(tag) => (Some(tag), None, None),
                Err(e) => {
                    let local = e
                        .message
                        .as_deref()
                        .is_some_and(|m| m.contains("127.0.0.1"));
                    let message = match e.class {
                        SYNTAX if !local => Some("<json-syntax-error>".to_owned()),
                        CONNECT => Some("<connect-error>".to_owned()),
                        _ if local => Some("<connect-error>".to_owned()),
                        _ => e.message,
                    };
                    (None, Some(e.class), message)
                }
            };
        Ok(format!(
            "{{\"value\":{},\"errorClass\":{},\"errorMessage\":{}}}",
            esc(value.as_deref()),
            esc(class),
            esc(message.as_deref())
        ))
    })
}

/// Port of `releaseExists` (`src/main/java/com/tonic/seams/VersioningSeam.java:124`).
pub fn release_exists(tag: String, server_script_json: String) -> Result<String, String> {
    with_server(&server_script_json, |base| {
        let safe = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+');
        if tag.is_empty() || !tag.chars().all(safe) {
            return Ok("{\"invalidInput\":\"tag\"}".to_owned());
        }
        let (exists, class) =
            match release_exists_for_rl(&format!("{base}/releases/tags"), &tag, None) {
                Ok(exists) => (exists.to_string(), None),
                Err(e) => ("null".to_owned(), Some(e.class)),
            };
        Ok(format!(
            "{{\"exists\":{exists},\"errorClass\":{}}}",
            esc(class)
        ))
    })
}

/// Port of `launcherVersion` (`src/main/java/com/tonic/seams/VersioningSeam.java:146`).
pub fn launcher_version(
    os_name: String,
    local_app_data: String,
    app_data: String,
    jar_base64_or_mode: String,
    server_script_json: String,
) -> Result<String, String> {
    with_server(&server_script_json, |base| {
        let mode = jar_base64_or_mode.as_str();
        let jar = match mode {
            "" | "MISSING" => None,
            text => match java_base64(text) {
                Some(bytes) => Some(bytes),
                None => return Ok("{\"invalidInput\":\"base64\"}".to_owned()),
            },
        };
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let id = (std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed));
        let temp_jar = std::env::temp_dir().join(format!("vitalite-rl-{}-{}.jar", id.0, id.1));
        let jar_override = match &jar {
            Some(bytes) => {
                std::fs::write(&temp_jar, bytes).map_err(|e| e.to_string())?;
                temp_jar.to_string_lossy().into_owned()
            }
            None if mode == "MISSING" => "nonexistent-vitalite-seam-jar-999999.jar".to_owned(),
            None => String::new(),
        };
        let o = launcher_version_for(
            &os_name,
            (local_app_data != "NULL").then_some(local_app_data.as_str()),
            (app_data != "NULL").then_some(app_data.as_str()),
            None,
            &format!("{base}/bootstrap.json"),
            &format!("{base}/homepage"),
            Some(&jar_override),
            None,
        );
        let _ = std::fs::remove_file(&temp_jar);
        Ok(value_json(&o))
    })
}

/// Port of `isShadedJar` (`src/main/java/com/tonic/seams/VersioningSeam.java:201`).
pub fn is_shaded_jar(jar_path: String, classpath: String) -> Result<bool, String> {
    Ok(is_running_from_shaded_jar(&jar_path, &classpath))
}

fn value_json(o: &Outcome<String>) -> String {
    let had_stderr = !o.diag.stderr.is_empty();
    format!(
        "{{\"value\":{},\"hadStderr\":{had_stderr}}}",
        esc(Some(&o.value))
    )
}

fn error_json(e: &JavaError) -> String {
    format!(
        "{{\"class\":{},\"message\":{}}}",
        esc(Some(e.class)),
        esc(e.message.as_deref())
    )
}

/// `SeamJson.escapeString`: `"` and `\` escaped, every UTF-16 unit outside 0x20..=0x7E as `\uxxxx`.
fn esc(s: Option<&str>) -> String {
    let Some(s) = s else { return "null".to_owned() };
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

fn try_hex(hex: &str) -> Option<Vec<u8>> {
    let digits: Vec<u32> = hex.chars().map(|c| c.to_digit(16)).collect::<Option<_>>()?;
    digits.len().is_multiple_of(2).then(|| {
        digits
            .chunks(2)
            .map(|p| ((p[0] << 4) | p[1]) as u8)
            .collect()
    })
}

/// `Base64.getDecoder().decode(String)`: padding optional, trailing bits ignored, nothing else loose.
fn java_base64(text: &str) -> Option<Vec<u8>> {
    let src: Vec<u8> = text
        .chars()
        .map(|c| u8::try_from(c).unwrap_or(b'?'))
        .collect();
    if src.len() < 2 {
        return src.is_empty().then(Vec::new);
    }
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut out, mut bits, mut shift, mut sp) = (Vec::new(), 0u32, 18i32, 0);
    while sp < src.len() {
        let b = src[sp];
        sp += 1;
        if let Some(v) = alphabet.iter().position(|&a| a == b) {
            bits |= (v as u32) << shift;
            shift -= 6;
            if shift < 0 {
                out.extend_from_slice(&[(bits >> 16) as u8, (bits >> 8) as u8, bits as u8]);
                (shift, bits) = (18, 0);
            }
        } else if b == b'=' {
            let second_pad = shift == 6 && src.get(sp) == Some(&b'=');
            sp += usize::from(second_pad);
            if shift == 18 || (shift == 6 && !second_pad) {
                return None;
            }
            break;
        } else {
            return None;
        }
    }
    match shift {
        6 => out.push((bits >> 16) as u8),
        0 => out.extend_from_slice(&[(bits >> 16) as u8, (bits >> 8) as u8]),
        12 => return None,
        _ => {}
    }
    (sp == src.len()).then_some(out)
}

/// `String.split(literal)`: no match gives the whole string, trailing empty pieces are dropped.
fn java_split<'a>(s: &'a str, separator: &str) -> Vec<&'a str> {
    let mut parts: Vec<&str> = s.split(separator).collect();
    while parts.len() > 1 && parts.last() == Some(&"") {
        parts.pop();
    }
    if parts.len() == 1 && parts[0].is_empty() && !s.is_empty() {
        parts.clear();
    }
    parts
}

// ───────────────────────────────── Manifest ─────────────────────────────────

type Attributes = HashMap<String, String>;

/// `Manifest.FastInputStream`: an 8 KiB read-ahead buffer over the manifest bytes.
#[derive(Default)]
struct ManifestStream<'a> {
    data: &'a [u8],
    next: usize,
    buf: Vec<u8>,
    count: usize,
    pos: usize,
}

impl ManifestStream<'_> {
    fn fill(&mut self) {
        self.buf.resize(8192, 0);
        let n = (self.data.len() - self.next).min(self.buf.len());
        self.buf[..n].copy_from_slice(&self.data[self.next..self.next + n]);
        (self.next, self.count, self.pos) = (self.next + n, n, 0);
    }

    fn peek(&mut self) -> Option<u8> {
        if self.pos == self.count {
            self.fill();
        }
        self.buf
            .get(self.pos)
            .copied()
            .filter(|_| self.pos < self.count)
    }

    /// `readLine(byte[])`: up to `b.len()` bytes through the first LF, CR or CRLF; `None` is -1.
    fn read_line(&mut self, b: &mut [u8]) -> Option<usize> {
        let (mut off, mut total) = (0, 0);
        while total < b.len() {
            if self.count == self.pos {
                self.fill();
                if self.count == 0 {
                    return None;
                }
            }
            let maxpos = self.pos + (b.len() - total).min(self.count - self.pos);
            let mut tpos = self.pos;
            let mut c = 0;
            while tpos < maxpos && c != b'\n' && c != b'\r' {
                c = self.buf[tpos];
                tpos += 1;
            }
            if c == b'\r' && tpos < maxpos && self.buf[tpos] == b'\n' {
                tpos += 1;
            }
            let n = tpos - self.pos;
            b[off..off + n].copy_from_slice(&self.buf[self.pos..tpos]);
            (off, total, self.pos) = (off + n, total + n, tpos);
            match self.buf[tpos - 1] {
                b'\n' => break,
                b'\r' => {
                    if self.count == self.pos {
                        self.fill();
                        if self.pos < self.count && self.buf[self.pos] == b'\n' {
                            if total < b.len() {
                                b[off] = b'\n';
                                total += 1;
                            } else {
                                b[off - 1] = b'\n';
                            }
                            self.pos += 1;
                        }
                    }
                    break;
                }
                _ => {}
            }
        }
        Some(total)
    }
}

/// `Attributes.read`: one section, through its blank line (or the end of the data).
fn read_attributes(
    input: &mut ManifestStream,
    line: &mut [u8; 512],
    attrs: &mut Attributes,
) -> Result<(), JavaError> {
    let invalid = |what: &str| JavaError::new(IOE, what);
    let (mut name, mut full): (Option<String>, Vec<u8>) = (None, Vec::new());
    while let Some(read) = input.read_line(line) {
        let mut len = read - 1;
        if line[len] != b'\n' && line[len] != b'\r' {
            return Err(invalid("line too long"));
        }
        if len > 0 && line[len - 1] == b'\r' {
            len -= 1;
        }
        if len == 0 {
            break;
        }
        if line[0] == b' ' {
            if name.is_none() {
                return Err(invalid("misplaced continuation line"));
            }
            full.extend_from_slice(&line[1..len]);
        } else {
            let colon = line[..len].iter().position(|&b| b == b':');
            let Some(i) = colon.filter(|&i| line[i + 1] == b' ') else {
                return Err(invalid("invalid header field"));
            };
            name = Some(line[..i].iter().map(|&b| char::from(b)).collect());
            full = line[i + 2..len].to_vec();
        }
        if input.peek() == Some(b' ') {
            continue;
        }
        let header = name.as_deref().unwrap_or_default();
        let name_char = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
        if !(1..=70).contains(&header.len()) || !header.bytes().all(name_char) {
            return Err(invalid(&format!("invalid header field name: {header}")));
        }
        let value = String::from_utf8_lossy(&std::mem::take(&mut full)).into_owned();
        attrs.insert(header.to_ascii_lowercase(), value);
    }
    Ok(())
}

// ───────────────────────────────── Gson (2.8.9 lenient JsonParser) ─────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(members) => members.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        if let Json::Str(s) = self {
            Some(s)
        } else {
            None
        }
    }

    /// `getAsJsonObject().get(key).getAsString()`.
    fn member(&self, key: &str) -> Result<String, JavaError> {
        let Json::Obj(_) = self else {
            let message = format!("Not a JSON Object: {}", self.render());
            return Err(JavaError::new(ISE, message));
        };
        self.get(key)
            .ok_or_else(|| JavaError::bare(NPE))?
            .as_string()
    }

    /// `getAsString()`.
    fn as_string(&self) -> Result<String, JavaError> {
        match self {
            Json::Str(s) | Json::Num(s) => Ok(s.clone()),
            Json::Bool(b) => Ok(b.to_string()),
            Json::Null => Err(JavaError::new(UOE, "JsonNull")),
            Json::Obj(_) => Err(JavaError::new(UOE, "JsonObject")),
            Json::Arr(items) if items.len() == 1 => items[0].as_string(),
            Json::Arr(_) => Err(JavaError::bare(ISE)),
        }
    }

    /// `JsonElement.toString()`: compact, strings escaped by a non-HTML-safe `JsonWriter`.
    fn render(&self) -> String {
        let join = |items: Vec<String>| items.join(",");
        match self {
            Json::Null => "null".to_owned(),
            Json::Bool(b) => b.to_string(),
            Json::Num(n) => n.clone(),
            Json::Str(s) => render_string(s),
            Json::Arr(items) => format!("[{}]", join(items.iter().map(Json::render).collect())),
            Json::Obj(members) => {
                let pairs = members
                    .iter()
                    .map(|(k, v)| format!("{}:{}", render_string(k), v.render()));
                format!("{{{}}}", join(pairs.collect()))
            }
        }
    }
}

fn render_string(s: &str) -> String {
    let mut out = String::from('"');
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{c}' => out.push_str("\\f"),
            '\0'..='\u{1f}' | '\u{2028}' | '\u{2029}' => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            _ => out.push(c),
        }
    }
    out + "\""
}

/// `JsonParser.parseString`: a lenient read of one value, then only whitespace may follow
/// (unless the value is `null`). Errors are the `JsonSyntaxException`.
fn parse_json(text: &str) -> Result<Json, JavaError> {
    let bad = || JavaError::new(SYNTAX, "malformed JSON");
    let mut r = Reader::default();
    r.chars = text.chars().collect();
    r.pos = usize::from(r.at(0) == Some('\u{feff}'));
    let value = r.document().map_err(|_| bad())?;
    let blank = r
        .rest()
        .iter()
        .all(|c| matches!(c, ' ' | '\n' | '\r' | '\t'));
    if value != Json::Null && !blank {
        return Err(bad());
    }
    Ok(value)
}

struct Fault;

fn is_literal(c: char) -> bool {
    !"/\\;#={}[]:, \t\u{c}\r\n".contains(c)
}

/// Gson's `JsonReader` with `setLenient(true)`, reading the whole document as a `JsonElement`.
#[derive(Default)]
struct Reader {
    chars: Vec<char>,
    pos: usize,
}

impl Reader {
    fn at(&self, i: usize) -> Option<char> {
        self.chars.get(i).copied()
    }

    fn rest(&self) -> &[char] {
        &self.chars[self.pos.min(self.chars.len())..]
    }

    fn take(&mut self, n: usize) -> String {
        let text = self.rest()[..n].iter().collect();
        self.pos += n;
        text
    }

    fn literal_len(&self) -> usize {
        self.rest().iter().take_while(|&&c| is_literal(c)).count()
    }

    fn skip_line(&mut self) {
        while let Some(c) = self.at(self.pos) {
            self.pos += 1;
            if c == '\n' || c == '\r' {
                break;
            }
        }
    }

    /// `nextNonWhitespace`: skips blanks and `/* */`, `//` and `#` comments; `None` at the end.
    fn next(&mut self) -> Result<Option<char>, Fault> {
        while let Some(c) = self.at(self.pos) {
            self.pos += 1;
            match (c, self.at(self.pos)) {
                ('\n' | ' ' | '\r' | '\t', _) => {}
                ('#', _) | ('/', Some('/')) => self.skip_line(),
                ('/', Some('*')) => {
                    let end = self.rest()[1..].windows(2).position(|w| w == ['*', '/']);
                    self.pos += end.ok_or(Fault)? + 3;
                }
                _ => return Ok(Some(c)),
            }
        }
        Ok(None)
    }

    /// The next significant character; an exhausted document is a fault.
    fn ch(&mut self) -> Result<char, Fault> {
        self.next()?.ok_or(Fault)
    }

    /// `Streams.parse`: an empty document (or only the `)]}'` prefix) is `JsonNull`.
    fn document(&mut self) -> Result<Json, Fault> {
        if self.next()?.is_none() {
            return Ok(Json::Null);
        }
        self.pos -= 1;
        if self.rest().starts_with(&[')', ']', '}', '\'', '\n']) {
            self.pos += 5;
        }
        if self.next()?.is_none() {
            return Ok(Json::Null);
        }
        self.pos -= 1;
        self.value(0)
    }

    fn value(&mut self, depth: usize) -> Result<Json, Fault> {
        if depth > 1500 {
            return Err(Fault);
        }
        match self.ch()? {
            quote @ ('"' | '\'') => Ok(Json::Str(self.quoted(quote)?)),
            '[' => self.array(depth),
            '{' => self.object(depth),
            _ => {
                self.pos -= 1;
                self.literal()
            }
        }
    }

    /// Elements; in lenient mode an empty slot (`[1,,2]`, `[,]`, `[1,]`) is a `null` element.
    fn array(&mut self, depth: usize) -> Result<Json, Fault> {
        let (mut items, mut first) = (Vec::new(), true);
        loop {
            if !first && !matches!(self.ch()?, ';' | ',') {
                if self.chars[self.pos - 1] == ']' {
                    return Ok(Json::Arr(items));
                }
                return Err(Fault);
            }
            match self.ch()? {
                ']' if first => return Ok(Json::Arr(items)),
                ']' | ';' | ',' => {
                    self.pos -= 1;
                    items.push(Json::Null);
                }
                _ => {
                    self.pos -= 1;
                    items.push(self.value(depth + 1)?);
                }
            }
            first = false;
        }
    }

    /// Members: names may be quoted either way or bare, `=` and `=>` stand for `:`, `;` for `,`.
    fn object(&mut self, depth: usize) -> Result<Json, Fault> {
        let (mut members, mut first): (Vec<(String, Json)>, bool) = (Vec::new(), true);
        loop {
            if !first && !matches!(self.ch()?, ';' | ',') {
                if self.chars[self.pos - 1] == '}' {
                    return Ok(Json::Obj(members));
                }
                return Err(Fault);
            }
            let name = match self.ch()? {
                quote @ ('"' | '\'') => self.quoted(quote)?,
                '}' if first => return Ok(Json::Obj(members)),
                c if is_literal(c) => {
                    self.pos -= 1;
                    let n = self.literal_len();
                    self.take(n)
                }
                _ => return Err(Fault),
            };
            match self.ch()? {
                ':' => {}
                '=' => self.pos += usize::from(self.at(self.pos) == Some('>')),
                _ => return Err(Fault),
            }
            let value = self.value(depth + 1)?;
            match members.iter_mut().find(|m| m.0 == name) {
                Some(slot) => slot.1 = value,
                None => members.push((name, value)),
            }
            first = false;
        }
    }

    /// A keyword, a number or an unquoted string, in that order of preference.
    fn literal(&mut self) -> Result<Json, Fault> {
        if let Some(keyword) = self.keyword() {
            return Ok(keyword);
        }
        if let Some(n) = self.number() {
            return Ok(Json::Num(self.take(n)));
        }
        match self.literal_len() {
            0 => Err(Fault),
            n => Ok(Json::Str(self.take(n))),
        }
    }

    /// `true`, `false`, `null`, each letter in either case, not followed by a literal character.
    fn keyword(&mut self) -> Option<Json> {
        let (word, value) = match self.at(self.pos)?.to_ascii_lowercase() {
            't' => ("true", Json::Bool(true)),
            'f' => ("false", Json::Bool(false)),
            'n' => ("null", Json::Null),
            _ => return None,
        };
        let matches = |(i, w): (usize, char)| {
            self.at(self.pos + i)
                .is_some_and(|c| c.to_ascii_lowercase() == w)
        };
        if !word.chars().enumerate().all(matches)
            || self.at(self.pos + word.len()).is_some_and(is_literal)
        {
            return None;
        }
        self.pos += word.len();
        Some(value)
    }

    /// Length of a JSON number at the cursor; `None` makes the token an unquoted string.
    fn number(&self) -> Option<usize> {
        // 0 none, 1 sign, 2 digit, 3 point, 4 fraction digit, 5 exponent, 6 exponent sign, 7 exponent digit
        let (mut last, mut zero, mut i) = (0u8, false, 0);
        while let Some(c) = self.at(self.pos + i).filter(|_| i < 1024) {
            match c {
                '-' if last == 0 => last = 1,
                '-' | '+' if last == 5 => last = 6,
                'e' | 'E' if matches!(last, 2 | 4) => last = 5,
                '.' if last == 2 => last = 3,
                '0'..='9' => match last {
                    0 | 1 => (zero, last) = (c == '0', 2),
                    2 if zero => return None,
                    3 => last = 4,
                    5 | 6 => last = 7,
                    _ => {}
                },
                _ if !is_literal(c) => break,
                _ => return None,
            }
            i += 1;
        }
        (i < 1024 && matches!(last, 2 | 4 | 7)).then_some(i)
    }

    /// The rest of a quoted string, escapes decoded; unpaired surrogates become U+FFFD.
    fn quoted(&mut self, quote: char) -> Result<String, Fault> {
        let mut units: Vec<u16> = Vec::new();
        loop {
            let c = self.at(self.pos).ok_or(Fault)?;
            self.pos += 1;
            if c == quote {
                return Ok(String::from_utf16_lossy(&units));
            }
            if c != '\\' {
                units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
                continue;
            }
            let escaped = self.at(self.pos).ok_or(Fault)?;
            self.pos += 1;
            units.push(match escaped {
                'u' => {
                    let hex = self.chars.get(self.pos..self.pos + 4).ok_or(Fault)?;
                    self.pos += 4;
                    let digit = |c: &char| c.to_digit(16).map(|d| d as u16).ok_or(Fault);
                    hex.iter().try_fold(0u16, |v, c| -> Result<u16, Fault> {
                        Ok((v << 4) | digit(c)?)
                    })?
                }
                't' => 9,
                'b' => 8,
                'n' => 10,
                'r' => 13,
                'f' => 12,
                '\n' | '\'' | '"' | '\\' | '/' => escaped as u16,
                _ => return Err(Fault),
            });
        }
    }
}

// ───────────────────────────────── scripted server (SeamHttpServer) ─────────────────────────────────

#[derive(Clone)]
struct Route {
    path: String,
    status: i32,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    /// `body` (a string) is `{BASE}`-substituted; `bodyBase64` is not.
    text: bool,
}

/// A validated server script: `{"refuse": bool, "routes": [{path, status, headers, body | bodyBase64}]}`.
struct Script {
    refuse: bool,
    routes: Vec<Route>,
}

impl Script {
    /// `SeamHttpServer.isValidScript` and the parse `startServer` does, in one pass.
    fn parse(text: &str) -> Option<Script> {
        let json = parse_json(text).ok()?;
        let Json::Obj(_) = json else { return None };
        let refuse = match json.get("refuse") {
            None => false,
            Some(Json::Bool(b)) => *b,
            Some(_) => return None,
        };
        let routes = match json.get("routes") {
            None => Vec::new(),
            Some(Json::Arr(items)) => items.iter().map(Script::route).collect::<Option<_>>()?,
            Some(_) => return None,
        };
        Some(Script { refuse, routes })
    }

    fn route(item: &Json) -> Option<Route> {
        let Json::Obj(_) = item else { return None };
        let path = item.get("path").map_or(Some("/"), Json::as_str)?.to_owned();
        let status = match item.get("status") {
            None => 200,
            Some(Json::Num(n)) => n.parse::<f64>().map_or(0, |f| f as i64 as i32),
            Some(_) => return None,
        };
        let headers = match item.get("headers") {
            None => Vec::new(),
            Some(Json::Obj(members)) => {
                let header = |(k, v): &(String, Json)| Some((k.clone(), v.as_str()?.to_owned()));
                members.iter().map(header).collect::<Option<_>>()?
            }
            Some(_) => return None,
        };
        let (body, text) = match (item.get("bodyBase64"), item.get("body")) {
            (Some(Json::Str(b64)), None | Some(Json::Null | Json::Str(_))) => {
                (java_base64(b64)?, false)
            }
            (None | Some(Json::Null), Some(Json::Str(s))) => (s.clone().into_bytes(), true),
            (None | Some(Json::Null), None | Some(Json::Null)) => (Vec::new(), false),
            _ => return None,
        };
        Some(Route {
            path,
            status,
            headers,
            body,
            text,
        })
    }
}

/// A loopback HTTP/1.1 server on `127.0.0.1:0`; dropping it stops the accept thread and joins it.
struct ScriptedServer {
    base: String,
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ScriptedServer {
    /// With `refuse` the port is reserved and released at once, so connecting fails.
    fn start(script: &Script) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let base = format!("http://{addr}");
        let stop = Arc::new(AtomicBool::new(false));
        let thread = (!script.refuse).then(|| {
            let (stop, base, routes) =
                (stop.clone(), base.clone(), Arc::new(script.routes.clone()));
            std::thread::spawn(move || {
                let mut workers = Vec::new();
                for stream in listener.incoming().flatten() {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let (stop, base, routes) = (stop.clone(), base.clone(), routes.clone());
                    workers.push(std::thread::spawn(move || {
                        respond(stream, &routes, &base, &stop)
                    }));
                }
                workers.into_iter().for_each(|w| drop(w.join()));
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

impl Drop for ScriptedServer {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.stop.store(true, Ordering::Release);
            let _ = TcpStream::connect_timeout(&self.addr, Duration::from_secs(1));
            let _ = thread.join();
        }
    }
}

/// `SeamHttpServer.handle`: the first route whose path equals the request path, else 404.
/// Like `HttpExchange`, the head goes out one byte per UTF-16 unit (high bits dropped).
fn respond(mut stream: TcpStream, routes: &[Route], base: &str, stop: &AtomicBool) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    let (started, mut request, mut chunk) = (Instant::now(), Vec::new(), [0u8; 2048]);
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        let give_up = stop.load(Ordering::Acquire) || started.elapsed() > Duration::from_secs(10);
        match stream.read(&mut chunk) {
            Ok(n @ 1..) if !give_up => request.extend_from_slice(&chunk[..n]),
            Err(e) if !give_up && e.kind() == ErrorKind::WouldBlock => {}
            Err(e) if !give_up && e.kind() == ErrorKind::TimedOut => {}
            _ => return,
        }
    }
    let first = request.split(|&b| b == b'\n').next().unwrap_or_default();
    let line = String::from_utf8_lossy(first);
    let target = line.split_whitespace().nth(1).unwrap_or("/");
    let path = target.split('?').next().unwrap_or("/");
    let (status, headers, payload) = match routes.iter().find(|r| r.path == path) {
        Some(r) if r.text => {
            let text = String::from_utf8_lossy(&r.body).replace("{BASE}", base);
            (r.status, r.headers.as_slice(), text.into_bytes())
        }
        Some(r) => (r.status, r.headers.as_slice(), r.body.clone()),
        None => (404, &[][..], b"not found".to_vec()),
    };
    let known = u16::try_from(status)
        .ok()
        .and_then(|s| reqwest::StatusCode::from_u16(s).ok());
    let reason = known.and_then(|s| s.canonical_reason()).unwrap_or("");
    let bodiless = payload.is_empty() && (status == 204 || status == 304);
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    for (name, value) in headers {
        let _ = write!(head, "{name}: {}\r\n", value.replace("{BASE}", base));
    }
    if !bodiless {
        let _ = write!(head, "Content-Length: {}\r\n", payload.len());
    }
    head.push_str("Connection: close\r\n\r\n");
    let _ = stream.write_all(&head.encode_utf16().map(|u| u as u8).collect::<Vec<u8>>());
    if !bodiless {
        let _ = stream.write_all(&payload);
    }
}

// ───────────────────────────────── HTTP clients ─────────────────────────────────

/// Which JDK client is being mirrored.
#[derive(Clone, Copy, PartialEq)]
enum Flavor {
    /// `HttpURLConnection`: follows 300-303 and 307, at most 20 times; a status of -1 is invalid;
    /// header bytes are Latin-1.
    Url,
    /// `HttpClient` with `Redirect.NORMAL`: follows 301, 302, 303, 307, 308, at most 4 times; the
    /// status is the three characters after `HTTP/1.1 `; header bytes are signed.
    Client,
}

struct Response {
    status: i32,
    location: Option<Vec<u8>>,
    body: Vec<u8>,
}

type Fetch = Result<Response, JavaError>;

fn http_get(
    flavor: Flavor,
    url: &str,
    agent: &str,
    accept: Option<&str>,
    proxy: Option<&str>,
) -> Fetch {
    if flavor == Flavor::Client
        && let Some(msg) = uri_error(url)
    {
        return Err(JavaError::new(IAE, msg));
    }
    let mut current = reqwest::Url::parse(url).map_err(|e| JavaError::new(IAE, e.to_string()))?;
    let mut redirects = 0;
    loop {
        let mut response = match current.scheme() {
            "http" if proxy.is_none() => plain_get(flavor, &current, agent, accept)?,
            _ => tls_get(&current, agent, accept, proxy)?,
        };
        let status = response.status;
        let follows = match flavor {
            Flavor::Client => matches!(status, 301 | 302 | 303 | 307 | 308),
            Flavor::Url => (300..=307).contains(&status) && status != 304 && status != 306,
        };
        let signed = |b: u8| match flavor {
            Flavor::Client if b >= 0x80 => char::from_u32(0xFF00 | u32::from(b)).unwrap_or('?'),
            _ => char::from(b),
        };
        let location: Option<String> = response
            .location
            .as_ref()
            .map(|bytes| bytes.iter().map(|&b| signed(b)).collect());
        if follows && flavor == Flavor::Client {
            let invalid = || JavaError::new(IOE, "java.io.IOException: Invalid redirection");
            let location = location.as_deref().ok_or_else(invalid)?;
            if let Some(message) = uri_error(location) {
                return Err(JavaError::new(IAE, message));
            }
        }
        if let (true, Some(location)) = (follows, location.as_deref()) {
            let next = current
                .join(location)
                .map_err(|e| JavaError::new(IAE, e.to_string()))?;
            redirects += 1;
            let allowed = match flavor {
                Flavor::Client => {
                    redirects < 5
                        && (next.scheme() == "https"
                            || (current.scheme() == "http" && next.scheme() == "http"))
                }
                Flavor::Url if status == 305 => {
                    return Err(JavaError::new(IOE, "Use Proxy redirects are not supported"));
                }
                Flavor::Url if redirects > 20 => {
                    let message = "Server redirected too many  times (20)";
                    return Err(JavaError::new("java.net.ProtocolException", message));
                }
                Flavor::Url => next.scheme() == current.scheme(),
            };
            if allowed {
                current = next;
                continue;
            }
        }
        if flavor == Flavor::Url {
            if status >= 400 {
                let message = match status {
                    404 | 410 => current.to_string(),
                    _ => format!("Server returned HTTP response code: {status} for URL: {current}"),
                };
                return Err(JavaError::new(IOE, message));
            }
            if status == 204 || status == 304 {
                response.body.clear();
            }
        }
        return Ok(response);
    }
}

/// `URI.create`'s complaint about the first character a URI reference may not contain.
fn uri_error(reference: &str) -> Option<String> {
    let illegal = |c: char| c.is_control() || c.is_whitespace() || "\"<>\\^`{|}".contains(c);
    let (mut at, mut part) = (0, "path");
    for c in reference.chars() {
        match c {
            '#' => part = "fragment",
            '?' if part == "path" => part = "query",
            _ if illegal(c) => {
                return Some(format!(
                    "Illegal character in {part} at index {at}: {reference}"
                ));
            }
            _ => {}
        }
        at += c.len_utf16();
    }
    None
}

fn has_conn_refused(err: &(dyn StdError + 'static)) -> bool {
    let mut cur: Option<&(dyn StdError + 'static)> = Some(err);
    while let Some(e) = cur {
        if let Some(ioe) = e.downcast_ref::<std::io::Error>()
            && ioe.kind() == ErrorKind::ConnectionRefused
        {
            return true;
        }
        cur = e.source();
    }
    false
}

fn tls_get(url: &reqwest::Url, agent: &str, accept: Option<&str>, proxy: Option<&str>) -> Fetch {
    let io = |e: reqwest::Error| JavaError::new(IOE, e.to_string());
    let mut builder = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TIMEOUT)
        .user_agent(agent);
    if let Some(p) = proxy {
        builder = builder.proxy(reqwest::Proxy::all(p).map_err(io)?);
    }
    let client = builder.build().map_err(io)?;
    let mut request = client.get(url.clone());
    if let Some(accept) = accept {
        request = request.header("Accept", accept);
    }
    let response = request.send().map_err(|e| {
        let cls = if has_conn_refused(&e) { CONNECT } else { IOE };
        JavaError::new(cls, e.to_string())
    })?;
    let location = response
        .headers()
        .get("location")
        .map(|v| v.as_bytes().to_vec());
    let status = i32::from(response.status().as_u16());
    Ok(Response {
        status,
        location,
        body: response.bytes().map_err(io)?.to_vec(),
    })
}

/// `GET` over a plain socket, one request per connection (`Connection: close`).
fn plain_get(flavor: Flavor, url: &reqwest::Url, agent: &str, accept: Option<&str>) -> Fetch {
    let io = |e: std::io::Error| match e.kind() {
        ErrorKind::ConnectionRefused => JavaError::new(CONNECT, e.to_string()),
        _ => JavaError::new(IOE, e.to_string()),
    };
    let no_address = || JavaError::new(IOE, "no address");
    let addr = url
        .socket_addrs(|| None)
        .map_err(io)?
        .into_iter()
        .next()
        .ok_or_else(no_address)?;
    let mut stream = TcpStream::connect_timeout(&addr, TIMEOUT).map_err(io)?;
    stream.set_read_timeout(Some(TIMEOUT)).map_err(io)?;
    let query = url.query().map(|q| format!("?{q}")).unwrap_or_default();
    let accept = accept
        .map(|a| format!("Accept: {a}\r\n"))
        .unwrap_or_default();
    let (host, port) = (
        url.host_str().unwrap_or_default(),
        url.port_or_known_default(),
    );
    let request = format!(
        "GET {}{query} HTTP/1.1\r\nHost: {host}:{}\r\nUser-Agent: {agent}\r\n{accept}Connection: close\r\n\r\n",
        url.path(),
        port.unwrap_or(80)
    );
    stream.write_all(request.as_bytes()).map_err(io)?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(io)?;
    let invalid = || JavaError::new(IOE, "Invalid Http response");
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(invalid)?;
    let head: String = raw[..end].iter().map(|&b| char::from(b)).collect();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let status = match flavor {
        Flavor::Client => {
            let code: String = status_line.chars().skip(9).take(3).collect();
            let bad = |_| JavaError::new(IAE, format!("For input string: \"{code}\""));
            code.parse::<i32>().map_err(bad)?
        }
        Flavor::Url => {
            let code = status_line
                .split(' ')
                .nth(1)
                .and_then(|s| s.parse::<i32>().ok());
            code.filter(|&s| s != -1).ok_or_else(invalid)?
        }
    };
    let header = |name: &str| {
        let named = |(k, _): &(&str, &str)| k.eq_ignore_ascii_case(name);
        lines
            .clone()
            .find_map(|l| l.split_once(':').filter(named).map(|(_, v)| v.trim()))
    };
    let mut body = raw[end + 4..].to_vec();
    if let Some(length) = header("content-length").and_then(|v| v.parse().ok()) {
        body.truncate(length);
    }
    let location = header("location").map(|v| v.chars().map(|c| c as u32 as u8).collect());
    Ok(Response {
        status,
        location,
        body,
    })
}

/// What a `BufferedReader.readLine` loop appending to a `StringBuilder` leaves.
fn lines_joined(body: &[u8]) -> String {
    String::from_utf8_lossy(body).replace(['\r', '\n'], "")
}

fn live_version_into(
    forced: Option<&str>,
    bootstrap_url: &str,
    proxy: Option<&str>,
    diag: &mut Diag,
) -> String {
    if let Some(version) = forced.filter(|f| !f.is_empty()) {
        return version.to_owned();
    }
    let fetched = http_get(Flavor::Url, bootstrap_url, "Java/11.0.19", None, proxy)
        .and_then(|r| parse_json(&lines_joined(&r.body))?.member("version"));
    fetched.unwrap_or_else(|e| {
        diag.stderr.push(e.to_string());
        "unknown".to_owned()
    })
}

fn scrape_into(homepage_url: &str, proxy: Option<&str>, diag: &mut Diag) -> String {
    match scrape_link_version(homepage_url, proxy) {
        Ok(Some(version)) => version,
        Ok(None) => FALLBACK_LAUNCHER_VERSION.to_owned(),
        Err(e) => {
            diag.stderr.push(e.to_string());
            FALLBACK_LAUNCHER_VERSION.to_owned()
        }
    }
}

static JAR_LINK_RE: LazyLock<Option<regex::Regex>> =
    LazyLock::new(|| regex::Regex::new("https?://[^\"' \\t\\n\\x0B\\x0C\\r]+\\.jar").ok());

fn scrape_link_version(
    homepage_url: &str,
    proxy: Option<&str>,
) -> Result<Option<String>, JavaError> {
    let response = http_get(Flavor::Url, homepage_url, BROWSER_AGENT, None, proxy)?;
    let html = lines_joined(&response.body);
    let link = JAR_LINK_RE
        .as_ref()
        .ok_or_else(|| JavaError::new(ISE, "regex"))?;
    let Some(found) = link.find(&html) else {
        return Ok(None);
    };
    let out_of_bounds = || JavaError::bare("java.lang.ArrayIndexOutOfBoundsException");
    let after = java_split(found.as_str(), "download/")
        .get(1)
        .copied()
        .ok_or_else(out_of_bounds)?;
    let version = java_split(after, "/")
        .first()
        .copied()
        .ok_or_else(out_of_bounds)?;
    Ok(Some(version.to_owned()))
}

/// `LauncherVersionUtil.extractVersionFromJarPath`: the trimmed value of the first
/// `runelite.launcher.version=` line of the jar's `launcher.properties`.
fn launcher_properties_version(jar_path: &str) -> Result<Option<String>, String> {
    let file = std::fs::File::open(jar_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let mut data = Vec::new();
    match archive.by_name(LAUNCHER_PROPERTIES) {
        Ok(mut entry) => entry
            .read_to_end(&mut data)
            .map(drop)
            .map_err(|e| e.to_string())?,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(e.to_string()),
    }
    let trim = |s: &str| s.trim_matches(|c: char| c <= ' ').to_owned();
    let text = String::from_utf8_lossy(&data);
    let value = text
        .split(['\n', '\r'])
        .find_map(|l| trim(l).strip_prefix(LAUNCHER_VERSION_KEY).map(trim));
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn srv(r: &str) -> ScriptedServer {
        let s = Script::parse(&format!("{{\"routes\":[{r}]}}")).expect("script");
        ScriptedServer::start(&s).expect("server")
    }

    #[test]
    fn manifest_reader_matches_the_jdk_line_rules() {
        let v = |m: &str| parse_manifest_impl_version(m.as_bytes());
        let ok = |m: &str| v(m).unwrap();
        let m1 = "Implementation-Version: 1.13.\r\n 10_4\r\n\r\n";
        assert_eq!(ok(m1).as_deref(), Some("1.13.10_4"));
        assert_eq!(
            ok("implementation-version: 2\rx: y\r\r").as_deref(),
            Some("2")
        );
        assert_eq!(ok("A: b\r\nImplementation-Version: 5.5"), None);
        let long = |n: usize| format!("A: {}\r\nImplementation-Version: 9\r\n\r\n", "x".repeat(n));
        assert!(v(&long(508)).is_err());
        assert_eq!(ok(&long(507)).as_deref(), Some("9"));
        let bads = [
            "no colon\r\n",
            "Implementation-Version:1\r\n",
            "A: b\r\n\r\nFoo: bar\r\n",
        ];
        for bad in bads {
            assert!(v(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn gson_parser_is_lenient_inside_and_strict_after() {
        let ver = |t: &str| parse_json(t)?.member("version");
        let oks = [
            "{'version':'1'}",
            "{version: 1}",
            "{\"version\":1;\"x\":2}",
            "/*c*/{\"version\":1}",
            ")]}'\n{\"version\":1}",
        ];
        for ok in oks {
            assert_eq!(ver(ok).as_deref(), Ok("1"), "{ok}");
        }
        assert_eq!(ver("{version=>007}").as_deref(), Ok("007"));
        let bads = [
            "{\"version\":1} x",
            "{\"version\":1,}",
            "{\"version\":\"\\q\"}",
            "{\"version\":",
            "{}//c",
        ];
        for bad in bads {
            let cls = parse_json(bad).map(drop).unwrap_err().class;
            assert_eq!(cls, SYNTAX, "{bad}");
        }
        assert_eq!(parse_json("null garbage"), Ok(Json::Null));
        assert_eq!(parse_json("[1,,2]").unwrap().render(), "[1,null,2]");
        assert_eq!(parse_json("[,]").unwrap().render(), "[null,null]");
    }

    #[test]
    fn java_text_helpers_follow_the_jdk() {
        let sp = java_split("a/download//x.jar", "download/");
        assert_eq!(sp, ["a/", "/x.jar"]);
        assert_eq!(
            (java_split("/", "/").len(), java_split("", "/").len()),
            (0, 1)
        );
        let good = ["QQ", "QQ==", "QR", "QUI=", ""];
        assert!(good.iter().all(|s| java_base64(s).is_some()));
        let bad = ["Q", "QQ=", "QUJD=", "QQ==QQ==", "QQ=x", "a b"];
        assert!(bad.iter().all(|s| java_base64(s).is_none()));
        let e = esc(Some("a\"\\\u{e9}\u{1F600}\u{1}"));
        assert_eq!(e, "\"a\\\"\\\\\\u00e9\\ud83d\\ude00\\u0001\"");
    }

    #[test]
    fn plain_http_clients_follow_the_jdk_redirect_rules() {
        let chain = |hops: usize| {
            let hop = |i: usize| {
                let from = if i == 0 {
                    "/releases/latest".into()
                } else {
                    format!("/c{i}")
                };
                let n = i + 1;
                format!(
                    "{{\"path\":\"{from}\",\"status\":302,\"headers\":{{\"Location\":\"{{BASE}}/c{n}\"}}}}"
                )
            };
            let b = "{\\\"tag_name\\\":\\\"end\\\",\\\"version\\\":\\\"7\\\"}";
            let end = format!("{{\"path\":\"/c{hops}\",\"body\":\"{b}\"}}");
            let rs: Vec<String> = (0..hops).map(hop).chain([end]).collect();
            srv(&rs.join(","))
        };
        let (four, five) = (chain(4), chain(5));
        let u4 = format!("{}/releases/latest", four.base);
        let u5 = format!("{}/releases/latest", five.base);
        assert_eq!(latest_vitalite_tag(&u4, None).unwrap(), "end");
        let err = latest_vitalite_tag(&u5, None).unwrap_err();
        assert_eq!(
            err.message.as_deref(),
            Some("GitHub API request failed: HTTP 302")
        );
        assert_eq!(live_runelite_version(None, &u5, None).value, "7");
        let m = live_runelite_version(None, &format!("{}/nothing", four.base), None);
        assert_eq!((m.value.as_str(), m.diag.stderr.len()), ("unknown", 1));
    }

    #[test]
    fn https_and_client_uri_and_forced_checks() {
        let e1 = latest_vitalite_tag("https://127.0.0.1:1/releases/latest", None).unwrap_err();
        assert_eq!(e1.class, CONNECT);
        let e2 =
            release_exists_for_rl("https://example.invalid/tags", "bad tag", None).unwrap_err();
        assert_eq!(e2.class, IAE);
    }

    #[test]
    fn launcher_version_reads_the_jar_or_scrapes_the_home_page() {
        let r =
            "{\"path\":\"/homepage\",\"body\":\"<a href='{BASE}/download/2.7.5/RuneLite.jar'>\"}";
        let s = srv(r);
        let (h, b) = (format!("{}/homepage", s.base), format!("{}/b", s.base));
        let lv = |f, j| launcher_version_for("Linux", None, None, f, &b, &h, j, None).value;
        assert_eq!(lv(None, Some("no-such.jar")), "2.7.5");
        assert_eq!(lv(Some("1.99.0"), None), "1.99.0");
        let u = format!("{}/nothing", s.base);
        assert_eq!(scrape_launcher_version(&u, None).value, "2.7.1");
        assert_eq!(runelite_jar_path("Linux", Some("x"), Some("y")), "");
        let w = runelite_jar_path("Darwin", Some("L"), None);
        assert_eq!(
            Path::new(&w).file_name().and_then(|n| n.to_str()),
            Some("RuneLite.jar")
        );
    }
}

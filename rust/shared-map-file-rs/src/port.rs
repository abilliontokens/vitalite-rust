//! The Rust port of `api/src/main/java/com/tonic/seams/SharedMapFileSeam.java`: the read-only map files
//! `SharedMapFile` builds once under the VitaLite folder (`<name>-<key>.bin`, an 8-byte little-endian header
//! of [`MAGIC`] and the layout version, then the payload), their keys, and the sweep of files nothing uses.
//!
//! Production code (`collision-map`, `object-map`) calls the typed functions: [`resource_key`], [`file_key`],
//! [`is_complete`], [`remove_stale`], [`open_shared_mmap`] (a read-only mapping the caller slices behind
//! [`HEADER_LEN`]) and [`open_shared_bytes`] (the same file as owned bytes). The seam exports
//! (`key_from_bytes`, `open_info`, `sweep`) are adapters: they plant the files the case lists in a fresh
//! temporary folder, call the production functions and write the JSON `SeamJson` writes. The port never
//! prints.
//!
//! Java behavior that shows through and is reproduced: a file is "complete" when it is a regular file of at
//! least eight bytes that starts with the magic, whatever its format int and body (so a short or foreign file
//! is reused, and a file of another format wins over the payload asked for); `.bin` files of the same prefix
//! but another key are swept whatever their age, `.tmp` files only once `now - mtime` is above an hour (a
//! wrapping `long` subtraction, so a future mtime is never stale); the whole open is retried once when a
//! file vanishes under it; and on Windows the sweep matches names and the current file without regard to case,
//! as `DirectoryStream` globs and `WindowsPath.equals` do. `Base64.getDecoder()`'s acceptance, `Long.parseLong`
//! then `BigDecimal.longValue()` for `mtimeMillis`, and `SeamJson.isStrictJson`'s grammar are ported too.
//!
//! Deviations nothing recorded can see: file system failures surface as `java.io.IOException` with the
//! operating system's text (Java names subclasses and its own texts); a lone surrogate in a planted name
//! becomes U+FFFD; JSON nested deeper than [`MAX_DEPTH`] is rejected; a prefix with glob metacharacters is
//! matched literally (production prefixes are `<name>-`); case is folded for ASCII only; the payload is built
//! before the temporary file is created, so a failing build leaves no empty `.tmp` behind.

#![deny(unsafe_code)]

use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use memmap2::{Mmap, MmapOptions};
use sha2::{Digest, Sha256};

/// `SharedMapFile.MAGIC`: the first four bytes of every complete file, little-endian.
pub const MAGIC: u32 = 0x5650_4D46;
/// `SharedMapFile.HEADER`: the magic and the layout version, both little-endian, ahead of the payload.
pub const HEADER_LEN: usize = 8;
/// A `.tmp` file older than this (strictly) is a dead writer's leftover.
pub const STALE_TEMP_MILLIS: i64 = 3_600_000;
/// The deepest array or object nesting the planted-file JSON reader accepts.
pub const MAX_DEPTH: usize = 256;

// ───────────────────────────────── production API ─────────────────────────────────

/// `SharedMapFile.resourceKeyBytes`: the CRC-32 of the resource in the high word, its length in the low word.
pub fn resource_key(bytes: &[u8]) -> i64 {
    (i64::from(crc32fast::hash(bytes)) << 32) ^ (bytes.len() as i64)
}

/// `SharedMapFile.fileKey`: `Long.toHexString(resourceKey * 31 + format)`, wrapping, lowercase, no padding.
pub fn file_key(resource_key: i64, format: i32) -> String {
    let mixed = resource_key
        .wrapping_mul(31)
        .wrapping_add(i64::from(format));
    format!("{:x}", mixed as u64)
}

/// `SharedMapFile.isCompleteFile`: a regular file of at least [`HEADER_LEN`] bytes that starts with [`MAGIC`].
/// The format int is not looked at.
pub fn is_complete(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let Ok(meta) = file.metadata() else {
        return false;
    };
    let mut magic = [0u8; 4];
    meta.is_file()
        && meta.len() >= HEADER_LEN as u64
        && file.read_exact(&mut magic).is_ok()
        && u32::from_le_bytes(magic) == MAGIC
}

/// `SharedMapFile.removeStaleInDir`: deletes every `.bin` of `dir` whose name starts with `prefix` and is not
/// `current_name`, whatever its age, and every such `.tmp` older than [`STALE_TEMP_MILLIS`] at `now_millis`.
/// Errors are swallowed: a file that cannot be deleted stays, and a `.tmp` whose mtime cannot be read ends the
/// sweep.
pub fn remove_stale(dir: &Path, prefix: &str, current_name: &str, now_millis: i64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return;
        };
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        if !has_prefix(&name, prefix) {
            continue;
        }
        let path = entry.path();
        let stale_bin = name.ends_with(".bin") && !names_equal(&name, current_name);
        let stale_temp = name.ends_with(".tmp")
            && match fs::metadata(&path).and_then(|meta| meta.modified()) {
                Ok(modified) => now_millis.wrapping_sub(unix_millis(modified)) > STALE_TEMP_MILLIS,
                Err(_) => return,
            };
        if stale_bin || stale_temp {
            let _ = fs::remove_file(&path).or_else(|_| fs::remove_dir(&path));
        }
    }
}

/// `SharedMapFile.openIn` without the buffer: opens `<name>-<key_hex>.bin` under `dir`, first building it from
/// `build` (the payload that follows the header) unless a complete file is already there, then sweeps the
/// stale files of the prefix. The file is written under `<name>-<key_hex>.<pid>.tmp`, flushed to disk and
/// renamed into place; a rename that fails is forgiven when a complete file has appeared meanwhile (another
/// client won). The whole open is retried once when a file vanishes under it. Returns a read-only mapping of
/// the whole file, so the payload is `&map[HEADER_LEN..]`.
pub fn open_shared_mmap<F>(
    dir: &Path,
    name: &str,
    key_hex: &str,
    format: i32,
    now_millis: i64,
    build: F,
) -> Result<Mmap, String>
where
    F: FnOnce() -> Result<Vec<u8>, String>,
{
    let prefix = format!("{name}-");
    let stem = format!("{prefix}{key_hex}");
    let current = format!("{stem}.bin");
    let path = dir.join(&current);
    let mut payload = Payload {
        build: Some(build),
        bytes: None,
    };
    let mut opened = open_once(dir, &path, &stem, format, &mut payload);
    if matches!(&opened, Err(e) if e.kind() == io::ErrorKind::NotFound) {
        opened = open_once(dir, &path, &stem, format, &mut payload);
    }
    let map = opened.map_err(|e| e.to_string())?;
    remove_stale(dir, &prefix, &current, now_millis);
    Ok(map)
}

/// [`open_shared_mmap`] with the payload (everything behind the header) copied out of the mapping, which is
/// released before this returns.
pub fn open_shared_bytes<F>(
    dir: &Path,
    name: &str,
    key_hex: &str,
    format: i32,
    now_millis: i64,
    build: F,
) -> Result<Vec<u8>, String>
where
    F: FnOnce() -> Result<Vec<u8>, String>,
{
    let map = open_shared_mmap(dir, name, key_hex, format, now_millis, build)?;
    Ok(map.get(HEADER_LEN..).unwrap_or_default().to_vec())
}

/// The payload of an open: `build` runs once, however many attempts need the bytes.
struct Payload<F> {
    build: Option<F>,
    bytes: Option<Vec<u8>>,
}

impl<F: FnOnce() -> Result<Vec<u8>, String>> Payload<F> {
    fn get(&mut self) -> io::Result<&[u8]> {
        if let Some(build) = self.build.take() {
            self.bytes = Some(build().map_err(io::Error::other)?);
        }
        Ok(self.bytes.as_deref().unwrap_or_default())
    }
}

/// One pass of `openInDir`'s loop: build and publish the file unless it is complete, then map it.
fn open_once<F: FnOnce() -> Result<Vec<u8>, String>>(
    dir: &Path,
    path: &Path,
    stem: &str,
    format: i32,
    payload: &mut Payload<F>,
) -> io::Result<Mmap> {
    if !is_complete(path) {
        fs::create_dir_all(dir)?;
        let temp = dir.join(format!("{stem}.{}.tmp", std::process::id()));
        write_temp(&temp, format, payload.get()?)?;
        // `rename` replaces an existing target on Windows and Unix, as `ATOMIC_MOVE` does.
        if let Err(e) = fs::rename(&temp, path) {
            let _ = fs::remove_file(&temp);
            if !is_complete(path) {
                return Err(e);
            }
        }
    }
    map_readonly(&File::open(path)?)
}

/// Writes header and payload to `temp` and flushes them to disk (`channel.force(true)`).
fn write_temp(temp: &Path, format: i32, payload: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(temp)?;
    let mut header = [0u8; HEADER_LEN];
    header[..4].copy_from_slice(&MAGIC.to_le_bytes());
    header[4..].copy_from_slice(&format.to_le_bytes());
    file.write_all(&header)?;
    file.write_all(payload)?;
    file.sync_all()
}

#[allow(unsafe_code)]
fn map_readonly(file: &File) -> io::Result<Mmap> {
    // SAFETY: a published `.bin` is never modified: writers fill a private `.tmp` and rename it into place,
    // and sweeps delete whole files, so no one truncates or writes the mapped bytes. (A mapped file cannot be
    // deleted or replaced on Windows, and on Unix a replaced file keeps its old contents under the mapping.)
    // `no_probe_handle`: on Windows `Mmap::map` would otherwise create and drop two more file mappings to ask
    // whether the handle could also be mapped writable or executable; a read-only mapping never uses either.
    let map = unsafe { MmapOptions::new().no_probe_handle().map(file) }?;
    if map.len() < HEADER_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "shared map file is shorter than its header",
        ));
    }
    Ok(map)
}

/// Names compare as `java.nio` compares them: ignoring case on Windows, exactly elsewhere.
fn names_equal(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// The `prefix*` glob of `Files.newDirectoryStream`, with the same case rule as [`names_equal`].
fn has_prefix(name: &str, prefix: &str) -> bool {
    name.get(..prefix.len())
        .is_some_and(|head| names_equal(head, prefix))
}

/// `FileTime.toMillis()`: whole milliseconds since the epoch, truncated toward zero.
fn unix_millis(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_millis() as i64,
        Err(before) => -(before.duration().as_millis() as i64),
    }
}

/// `Files.setLastModifiedTime(path, FileTime.fromMillis(millis))`.
fn set_mtime(path: &Path, millis: i64) -> io::Result<()> {
    let offset = Duration::from_millis(millis.unsigned_abs());
    let time = if millis >= 0 {
        UNIX_EPOCH.checked_add(offset)
    } else {
        UNIX_EPOCH.checked_sub(offset)
    };
    let time =
        time.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "mtime out of range"))?;
    OpenOptions::new()
        .write(true)
        .open(path)?
        .set_modified(time)
}

// ───────────────────────────────── Java text rules ─────────────────────────────────

/// `Base64.getDecoder().decode(String)`: the standard alphabet, padding optional (but exact when present),
/// anything outside the alphabet, a lone last character or a misplaced `=` rejected, unused trailing bits
/// ignored. Text reaches the decoder as ISO-8859-1, so every non-ASCII character is rejected either way.
fn java_base64_decode(text: &str) -> Option<Vec<u8>> {
    let src = text.as_bytes();
    let mut out = Vec::with_capacity(src.len() / 4 * 3 + 3);
    let (mut bits, mut shift, mut sp) = (0u32, 18i32, 0usize);
    while sp < src.len() {
        let c = src[sp];
        sp += 1;
        let sextet = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                // padding: only as the last one or two characters of a unit that has two or three
                if shift == 18 {
                    return None;
                }
                if shift == 6 {
                    if sp == src.len() || src[sp] != b'=' {
                        return None;
                    }
                    sp += 1;
                }
                break;
            }
            _ => return None,
        };
        bits |= u32::from(sextet) << shift;
        shift -= 6;
        if shift < 0 {
            out.extend_from_slice(&[(bits >> 16) as u8, (bits >> 8) as u8, bits as u8]);
            (bits, shift) = (0, 18);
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

/// A JSON value with the number kept as written, which is all `parsePlanted` needs from Gson's tree.
enum Val {
    Null,
    Bool,
    Num(String),
    Str(String),
    Arr(Vec<Val>),
    Obj(Vec<(String, Val)>),
}

/// `SeamJson.isStrictJson`'s grammar (RFC 8259 with only space, tab, CR and LF as whitespace) read into a tree.
struct Reader<'a> {
    text: &'a str,
    pos: usize,
    depth: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn digits(&mut self) -> bool {
        let start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        self.pos > start
    }

    fn literal(&mut self, word: &str, value: Val) -> Option<Val> {
        self.text[self.pos..].starts_with(word).then(|| {
            self.pos += word.len();
            value
        })
    }

    fn value(&mut self) -> Option<Val> {
        self.skip_ws();
        match self.peek()? {
            b'{' | b'[' => {
                self.depth += 1;
                let nested = if self.depth > MAX_DEPTH {
                    None
                } else {
                    self.container()
                };
                self.depth -= 1;
                nested
            }
            b'"' => self.string().map(Val::Str),
            b't' | b'f' => self
                .literal("true", Val::Bool)
                .or_else(|| self.literal("false", Val::Bool)),
            b'n' => self.literal("null", Val::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    /// An array or an object: comma-separated members up to the closing bracket, nothing trailing.
    fn container(&mut self) -> Option<Val> {
        let object = self.peek() == Some(b'{');
        let close = if object { b'}' } else { b']' };
        self.pos += 1;
        self.skip_ws();
        let (mut items, mut fields) = (Vec::new(), Vec::new());
        if self.peek() == Some(close) {
            self.pos += 1;
        } else {
            loop {
                if object {
                    self.skip_ws();
                    if self.peek() != Some(b'"') {
                        return None;
                    }
                    let key = self.string()?;
                    self.skip_ws();
                    if self.peek() != Some(b':') {
                        return None;
                    }
                    self.pos += 1;
                    fields.push((key, self.value()?));
                } else {
                    items.push(self.value()?);
                }
                self.skip_ws();
                let end = self.peek()?;
                self.pos += 1;
                if end == close {
                    break;
                }
                if end != b',' {
                    return None;
                }
            }
        }
        Some(if object {
            Val::Obj(fields)
        } else {
            Val::Arr(items)
        })
    }

    /// A string with its escapes resolved; a control character, an unknown escape or a short `\u` is rejected.
    fn string(&mut self) -> Option<String> {
        self.pos += 1;
        let mut units: Vec<u16> = Vec::new();
        let mut chars = self.text[self.pos..].char_indices();
        loop {
            let (at, c) = chars.next()?;
            match c {
                '"' => {
                    self.pos += at + 1;
                    return Some(String::from_utf16_lossy(&units));
                }
                '\u{0}'..='\u{1f}' => return None,
                '\\' => match chars.next()?.1 {
                    '"' => units.push(0x22),
                    '\\' => units.push(0x5C),
                    '/' => units.push(0x2F),
                    'b' => units.push(0x08),
                    'f' => units.push(0x0C),
                    'n' => units.push(0x0A),
                    'r' => units.push(0x0D),
                    't' => units.push(0x09),
                    'u' => {
                        let mut unit = 0u16;
                        for _ in 0..4 {
                            unit = unit << 4 | chars.next()?.1.to_digit(16)? as u16;
                        }
                        units.push(unit);
                    }
                    _ => return None,
                },
                _ => units.extend_from_slice(c.encode_utf16(&mut [0; 2])),
            }
        }
    }

    fn number(&mut self) -> Option<Val> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek()? {
            b'0' => self.pos += 1,
            b'1'..=b'9' => {
                self.digits();
            }
            _ => return None,
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !self.digits() {
                return None;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !self.digits() {
                return None;
            }
        }
        Some(Val::Num(self.text[start..self.pos].to_owned()))
    }
}

/// `LazilyParsedNumber.longValue()`: `Long.parseLong`, else `BigDecimal.longValue()` (the fraction dropped, the
/// low 64 bits of the integer kept).
fn long_value(token: &str) -> i64 {
    if let Ok(value) = token.parse::<i64>() {
        return value;
    }
    let (negative, rest) = token
        .strip_prefix('-')
        .map_or((false, token), |rest| (true, rest));
    let (mantissa, exponent) = rest.split_once(['e', 'E']).unwrap_or((rest, "0"));
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let exponent = exponent
        .parse::<i64>()
        .unwrap_or(if exponent.starts_with('-') {
            i64::MIN
        } else {
            i64::MAX
        });
    // the value is `digits * 10^scale`
    let digits: Vec<u8> = whole.bytes().chain(fraction.bytes()).collect();
    let scale = exponent.clamp(-10_000, 10_000) - fraction.len() as i64;
    let kept = digits
        .len()
        .saturating_sub(scale.min(0).unsigned_abs() as usize);
    let mut magnitude = digits[..kept].iter().fold(0u64, |acc, d| {
        acc.wrapping_mul(10).wrapping_add(u64::from(d - b'0'))
    });
    for _ in 0..scale.clamp(0, 64) {
        magnitude = magnitude.wrapping_mul(10);
    }
    let value = magnitude as i64;
    if negative {
        value.wrapping_neg()
    } else {
        value
    }
}

/// A file the case plants in the folder before the call.
struct Planted {
    name: String,
    bytes: Vec<u8>,
    mtime_millis: Option<i64>,
}

/// `SharedMapFileSeam.parsePlanted` behind `SeamJson.isStrictJson`: an array of `{name, bodyBase64?, mtimeMillis?}`;
/// `None` for anything the seam answers with `{"invalidInput":"planted"}`.
fn parse_planted(text: &str) -> Option<Vec<Planted>> {
    let mut reader = Reader {
        text,
        pos: 0,
        depth: 0,
    };
    let root = reader.value()?;
    reader.skip_ws();
    if reader.pos != text.len() {
        return None;
    }
    let Val::Arr(items) = root else {
        return None;
    };
    items
        .iter()
        .map(|item| {
            let Val::Obj(fields) = item else {
                return None;
            };
            // a repeated key keeps its last value
            let field = |key: &str| fields.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v);
            let Some(Val::Str(name)) = field("name") else {
                return None;
            };
            if is_bad_component(name, false) {
                return None;
            }
            let bytes = match field("bodyBase64") {
                None | Some(Val::Null) => Vec::new(),
                Some(Val::Str(body)) => java_base64_decode(body)?,
                Some(_) => return None,
            };
            let mtime_millis = match field("mtimeMillis") {
                None | Some(Val::Null) => None,
                Some(Val::Num(token)) => Some(long_value(token)),
                Some(_) => return None,
            };
            Some(Planted {
                name: name.clone(),
                bytes,
                mtime_millis,
            })
        })
        .collect()
}

/// The seam's test for a name that must stay inside the folder: a separator, `..`, or (unless `empty_ok`) nothing.
fn is_bad_component(text: &str, empty_ok: bool) -> bool {
    (!empty_ok && text.is_empty()) || text.contains(['/', '\\']) || text.contains("..")
}

// ───────────────────────────────── seam writing ─────────────────────────────────

/// `SeamJson.escapeString`: quotes and backslashes escaped, every UTF-16 unit outside 0x20..=0x7E as `\uXXXX`.
fn quote(text: &str) -> String {
    let mut out = String::from('"');
    for unit in text.encode_utf16() {
        match unit {
            0x22 => out.push_str("\\\""),
            0x5C => out.push_str("\\\\"),
            0x20..=0x7E => out.push(char::from(unit as u8)),
            _ => {
                let _ = write!(out, "\\u{unit:04x}");
            }
        }
    }
    out.push('"');
    out
}

/// `SeamJson.toJson` of a map whose values are already written: compact, keys in insertion order.
fn object(fields: &[(&str, String)]) -> String {
    let fields: Vec<String> = fields
        .iter()
        .map(|(key, value)| format!("{}:{value}", quote(key)))
        .collect();
    format!("{{{}}}", fields.join(","))
}

/// `SeamJson.toJson` of a list of strings.
fn array(items: &[String]) -> String {
    let items: Vec<String> = items.iter().map(|item| quote(item)).collect();
    format!("[{}]", items.join(","))
}

fn invalid(what: &str) -> String {
    object(&[("invalidInput", quote(what))])
}

/// What the seam writes for a `Throwable`.
fn java_error(message: &str) -> String {
    object(&[
        ("class", quote("java.io.IOException")),
        ("message", quote(message)),
    ])
}

fn int_arg(value: i64) -> Result<i32, String> {
    i32::try_from(value).map_err(|_| format!("{value} is not an int"))
}

/// A fresh folder under the system temp folder, removed with its contents when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn create(prefix: &str) -> io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        for _ in 0..100 {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("{prefix}{}-{nanos}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "no unused temporary folder name",
        ))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `Files.write` of every planted file, then its mtime when the case gives one.
fn plant_files(dir: &Path, planted: &[Planted]) -> io::Result<()> {
    for file in planted {
        let target = dir.join(&file.name);
        fs::write(&target, &file.bytes)?;
        if let Some(millis) = file.mtime_millis {
            set_mtime(&target, millis)?;
        }
    }
    Ok(())
}

/// `listDirSorted`: the folder's names in `String.compareTo` order (UTF-16 code units).
fn list_dir_sorted(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    names
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

// ───────────────────────────────── seam exports ─────────────────────────────────

/// Port of `keyFromBytes` (`api/src/main/java/com/tonic/seams/SharedMapFileSeam.java:25`).
pub fn key_from_bytes(resource_base64: String, format: i64) -> Result<String, String> {
    let Some(resource) = java_base64_decode(&resource_base64) else {
        return Ok(invalid("base64"));
    };
    let key = resource_key(&resource);
    let file = file_key(key, int_arg(format)?);
    Ok(object(&[
        ("resourceKey", key.to_string()),
        ("fileKey", quote(&file)),
    ]))
}

/// What `openInfo` answers when planting, opening or measuring the file threw.
fn open_failure(key_hex: &str, message: &str, remaining: String) -> String {
    object(&[
        ("keyHex", quote(key_hex)),
        ("fileName", "null".to_owned()),
        ("fileSize", "-1".to_owned()),
        ("payloadSha256", "null".to_owned()),
        ("payloadLen", "-1".to_owned()),
        ("remaining", remaining),
        ("error", java_error(message)),
    ])
}

/// Port of `openInfo` (`api/src/main/java/com/tonic/seams/SharedMapFileSeam.java:40`).
pub fn open_info(
    name: String,
    key_hex: String,
    format: i64,
    payload_base64: String,
    planted_json: String,
    now_millis: i64,
) -> Result<String, String> {
    if is_bad_component(&name, false) {
        return Ok(invalid("name"));
    }
    if is_bad_component(&key_hex, false) {
        return Ok(invalid("key"));
    }
    let Some(payload) = java_base64_decode(&payload_base64) else {
        return Ok(invalid("payload"));
    };
    if payload.len() & 3 != 0 {
        return Ok(invalid("payloadAlign"));
    }
    let Some(planted) = parse_planted(&planted_json) else {
        return Ok(invalid("planted"));
    };
    let format = int_arg(format)?;
    let file_name = format!("{name}-{key_hex}.bin");
    Ok(TempDir::create("vitalite-smf-")
        .map(|tmp| {
            let dir = tmp.path();
            let opened = plant_files(dir, &planted)
                .map_err(|e| e.to_string())
                .and_then(|()| {
                    open_shared_bytes(dir, &name, &key_hex, format, now_millis, || Ok(payload))
                })
                .and_then(|mapped| {
                    let size = fs::metadata(dir.join(&file_name))
                        .map_err(|e| e.to_string())?
                        .len();
                    Ok((mapped, size))
                });
            let remaining = array(&list_dir_sorted(dir));
            match opened {
                Ok((mapped, size)) => object(&[
                    ("keyHex", quote(&key_hex)),
                    ("fileName", quote(&file_name)),
                    ("fileSize", size.to_string()),
                    ("payloadSha256", quote(&sha256_hex(&mapped))),
                    ("payloadLen", mapped.len().to_string()),
                    ("remaining", remaining),
                    ("error", "null".to_owned()),
                ]),
                Err(message) => open_failure(&key_hex, &message, remaining),
            }
        })
        .unwrap_or_else(|e| open_failure(&key_hex, &e.to_string(), array(&[]))))
}

/// Port of `sweep` (`api/src/main/java/com/tonic/seams/SharedMapFileSeam.java:112`).
pub fn sweep(
    prefix: String,
    current_name: String,
    planted_json: String,
    now_millis: i64,
) -> Result<String, String> {
    if is_bad_component(&prefix, true) {
        return Ok(invalid("prefix"));
    }
    if is_bad_component(&current_name, true) {
        return Ok(invalid("current"));
    }
    let Some(planted) = parse_planted(&planted_json) else {
        return Ok(invalid("planted"));
    };
    let swept = TempDir::create("vitalite-smf-sw-").and_then(|tmp| {
        plant_files(tmp.path(), &planted)?;
        remove_stale(tmp.path(), &prefix, &current_name, now_millis);
        Ok(list_dir_sorted(tmp.path()))
    });
    Ok(match swept {
        Ok(remaining) => object(&[("remaining", array(&remaining))]),
        Err(e) => object(&[("error", java_error(&e.to_string()))]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const NOW: i64 = 1_700_000_000_000;

    fn file(format: i32, body: &[u8]) -> Vec<u8> {
        [&MAGIC.to_le_bytes()[..], &format.to_le_bytes()[..], body].concat()
    }

    fn put(dir: &Path, name: &str, bytes: &[u8], mtime: Option<i64>) {
        fs::write(dir.join(name), bytes).unwrap();
        if let Some(millis) = mtime {
            set_mtime(&dir.join(name), millis).unwrap();
        }
    }

    fn open(dir: &Path, key: &str, format: i32, payload: &[u8]) -> Vec<u8> {
        open_shared_bytes(dir, "collision", key, format, NOW, || Ok(payload.to_vec())).unwrap()
    }

    #[test]
    fn keys_wrap_like_java_longs() {
        assert_eq!(resource_key(&[]), 0);
        assert_eq!(resource_key(b"abc"), (0x3524_41C2_i64 << 32) ^ 3);
        for (key, format, hex) in [
            (0, 0, "0"),
            (0, 2, "2"),
            (0, i32::MAX, "7fffffff"),
            (0, -1, "ffffffffffffffff"),
            (0, i32::MIN, "ffffffff80000000"),
            (i64::MAX, 2, "7fffffffffffffe3"),
            (i64::MIN, 0, "8000000000000000"),
            (4, 0, "7c"),
        ] {
            assert_eq!(file_key(key, format), hex);
        }
    }

    #[test]
    fn mmap_holds_header_and_payload_and_is_reused() {
        let tmp = TempDir::create("smf-test-").unwrap();
        let dir = tmp.path().join("pathfinder");
        let built = Cell::new(0);
        let build = |payload: Vec<u8>| {
            built.set(built.get() + 1);
            Ok(payload)
        };
        let map = open_shared_mmap(&dir, "collision", "abc", 2, NOW, || {
            build(vec![1, 2, 3, 4, 5, 6, 7, 8])
        })
        .unwrap();
        assert_eq!(&map[..4], &MAGIC.to_le_bytes());
        assert_eq!(&map[4..HEADER_LEN], &2i32.to_le_bytes());
        assert_eq!(&map[HEADER_LEN..], &[1, 2, 3, 4, 5, 6, 7, 8]);
        drop(map);
        let again =
            open_shared_mmap(&dir, "collision", "abc", 9, NOW, || build(vec![9; 4])).unwrap();
        assert_eq!(&again[HEADER_LEN..], &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(built.get(), 1);
        assert_eq!(list_dir_sorted(&dir), ["collision-abc.bin"]);
    }

    #[test]
    fn complete_means_the_magic_and_eight_bytes_and_nothing_more() {
        let tmp = TempDir::create("smf-test-").unwrap();
        let dir = tmp.path();
        // reused as they are, whatever the format int and the body
        put(dir, "collision-a.bin", &file(2, &[]), None);
        assert!(open(dir, "a", 2, &[7; 4]).is_empty());
        put(dir, "collision-b.bin", &file(-1, b"foreign"), None);
        assert_eq!(open(dir, "b", 2, &[7; 4]), b"foreign");
        // rebuilt: shorter than the header even with the magic, or another magic
        let big_endian = [&MAGIC.to_be_bytes()[..], &[0, 0, 0, 2]].concat();
        let stale: [&[u8]; 7] = [
            b"",
            b"F",
            &[70, 77, 80, 86],
            &[70, 77, 80, 86, 2, 0, 0],
            &big_endian,
            &[0; 8],
            b"not a map file at all",
        ];
        for (i, bytes) in stale.into_iter().enumerate() {
            let path = dir.join(format!("collision-k{i}.bin"));
            fs::write(&path, bytes).unwrap();
            assert!(!is_complete(&path));
            assert_eq!(open(dir, &format!("k{i}"), 2, &[i as u8; 4]), [i as u8; 4]);
            assert!(is_complete(&path));
        }
        assert!(!is_complete(dir) && !is_complete(&dir.join("missing.bin")));
    }

    #[test]
    fn sweeps_by_prefix_kind_and_age_with_a_strict_boundary() {
        let tmp = TempDir::create("smf-test-").unwrap();
        let dir = tmp.path();
        put(dir, "collision-old.bin", &file(2, b"old"), Some(NOW));
        put(dir, "collision-ancient.bin", b"junk", Some(0));
        put(dir, "objects-key.bin", &file(2, b"theirs"), Some(0));
        put(dir, "objects-key.1.tmp", b"theirs", Some(0));
        put(dir, "collision2-key.bin", &file(2, b"other"), None);
        put(dir, "collision-key.txt", b"text", Some(0));
        put(dir, "collision-key.TMP", b"upper", Some(0));
        put(dir, "collision-t1.tmp", b"", Some(NOW - 3_599_999));
        put(dir, "collision-t2.tmp", b"", Some(NOW - 3_600_000));
        put(dir, "collision-t3.tmp", b"", Some(NOW - 3_600_001));
        put(dir, "collision-t4.tmp", b"", Some(NOW + 3_600_000 * 24));
        remove_stale(dir, "collision-", "collision-key.bin", NOW);
        let kept = "collision-key.TMP collision-key.txt collision-t1.tmp collision-t2.tmp collision-t4.tmp collision2-key.bin objects-key.1.tmp objects-key.bin";
        assert_eq!(list_dir_sorted(dir).join(" "), kept);
        // the subtraction wraps like a Java long: `i64::MIN - mtime` is huge and positive
        remove_stale(dir, "collision-", "collision-key.bin", i64::MIN);
        assert_eq!(
            list_dir_sorted(dir)
                .iter()
                .filter(|n| n.ends_with(".tmp"))
                .count(),
            1
        );
    }

    #[test]
    fn opening_sweeps_once_the_file_is_there_and_a_failed_build_does_neither() {
        let tmp = TempDir::create("smf-test-").unwrap();
        let dir = tmp.path();
        put(dir, "collision-other.bin", &file(1, b"x"), None);
        put(dir, "collision-key.77.tmp", b"half", Some(NOW - 3_600_001));
        put(dir, "collision-key.78.tmp", b"live", Some(NOW - 3_600_000));
        let failed =
            open_shared_bytes(
                dir,
                "collision",
                "key",
                2,
                NOW,
                || Err("no resource".into()),
            );
        assert_eq!(failed.unwrap_err(), "no resource");
        assert_eq!(list_dir_sorted(dir).len(), 3);
        assert_eq!(open(dir, "key", 2, &[5; 4]), [5; 4]);
        assert_eq!(
            list_dir_sorted(dir),
            ["collision-key.78.tmp", "collision-key.bin"]
        );
    }

    #[test]
    fn a_folder_that_vanishes_during_the_build_is_retried_once_without_building_twice() {
        let tmp = TempDir::create("smf-test-").unwrap();
        let dir = tmp.path().join("pathfinder");
        let built = Cell::new(0);
        let payload = open_shared_bytes(&dir, "collision", "key", 2, NOW, || {
            built.set(built.get() + 1);
            fs::remove_dir_all(&dir).unwrap();
            Ok(vec![3; 4])
        })
        .unwrap();
        assert_eq!((payload, built.get()), (vec![3; 4], 1));
        assert_eq!(list_dir_sorted(&dir), ["collision-key.bin"]);
    }

    #[test]
    fn name_case_follows_the_platform() {
        let tmp = TempDir::create("smf-test-").unwrap();
        let dir = tmp.path();
        put(dir, "COLLISION-old.bin", &file(1, b"x"), None);
        put(dir, "Collision-cur.bin", &file(1, b"x"), None);
        remove_stale(dir, "collision-", "collision-cur.bin", NOW);
        let kept = if cfg!(windows) {
            "Collision-cur.bin"
        } else {
            "COLLISION-old.bin Collision-cur.bin"
        };
        assert_eq!(list_dir_sorted(dir).join(" "), kept);
    }

    #[test]
    fn base64_is_the_basic_decoder() {
        assert_eq!(java_base64_decode(""), Some(Vec::new()));
        for pair in "QQ==:41 QQ:41 QR==:41 QUI=:4142 QUJ:4142 QUJDRA==:41424344 QUJDRA:41424344 +/+/:fbffbf AA:00 AAAA:000000".split(' ') {
            let (text, hex) = pair.split_once(':').unwrap();
            let decoded = java_base64_decode(text).unwrap();
            assert_eq!(decoded.iter().map(|b| format!("{b:02x}")).collect::<String>(), hex, "{text}");
        }
        for text in "A = == ==== QQ= QUJD= QUJD== QUJDQQ= QUJDQ Q=JD AA==AAAA QQ=== -_-_"
            .split(' ')
            .chain(["QUJD\n", " QUJD", "QUJD ", "QUJD\u{e9}"])
        {
            assert_eq!(java_base64_decode(text), None, "{text:?}");
        }
    }

    #[test]
    fn mtime_numbers_read_like_gson_longs() {
        let table = "0:0 -0:0 -7:-7 1700000000000:1700000000000 9223372036854775807:9223372036854775807 9223372036854775808:-9223372036854775808 \
            18446744073709551615:-1 18446744073709551616:0 1700000000000.9:1700000000000 -1.9:-1 0.5:0 -0.0:0 1e3:1000 1.6999999e12:1699999900000 \
            1E-2:0 12e+1:120 1e21:3875820019684212736 1e64:0 -1e19:8446744073709551616";
        for pair in table.split(' ') {
            let (token, expected) = pair.split_once(':').unwrap();
            assert_eq!(
                long_value(token),
                expected.parse::<i64>().unwrap(),
                "{token}"
            );
        }
    }

    #[test]
    fn planted_json_is_strict_and_typed() {
        let good = r#" [ {"mtimeMillis":5,"name":"a\u0062c-x.bin","bodyBase64":"QUJD","name":"abc-y.bin"}, {"name":"abc-z.tmp","bodyBase64":null,"mtimeMillis":null,"x":[1,{"y":-1.5e3}]} ]
"#;
        let good = parse_planted(good).unwrap();
        let first = (
            good[0].name.as_str(),
            good[0].bytes.as_slice(),
            good[0].mtime_millis,
        );
        assert_eq!(
            (good.len(), first),
            (2, ("abc-y.bin", &b"ABC"[..], Some(5)))
        );
        assert_eq!((good[1].bytes.len(), good[1].mtime_millis), (0, None));
        let bad = r#"|[|[1,]|[,]|{}|null|[null]|[{}]|[{"name":""}]|[{"name":"a/b"}]|[{"name":"a..b"}]|[{"name":5}]|[{"name":"abc","bodyBase64":"!!"}]|[{"name":"abc","bodyBase64":5}]|[{"name":"abc","mtimeMillis":"5"}]|[01]|[1.]|[+1]|[] []|["a\x"]|["\u12G4"]|[truee]"#;
        for text in bad.split('|').chain(["\u{feff}[]", "[\"a\tb\"]"]) {
            assert!(parse_planted(text).is_none(), "{text:?}");
        }
        assert!(
            parse_planted(&format!(
                "{}{}",
                "[".repeat(MAX_DEPTH + 1),
                "]".repeat(MAX_DEPTH + 1)
            ))
            .is_none()
        );
    }

    #[test]
    fn seam_exports_write_what_the_java_seam_writes() {
        let key = key_from_bytes(String::new(), i64::from(i32::MIN)).unwrap();
        assert_eq!(key, r#"{"resourceKey":0,"fileKey":"ffffffff80000000"}"#);
        assert_eq!(
            key_from_bytes("QQ=".into(), 1).unwrap(),
            r#"{"invalidInput":"base64"}"#
        );
        // eight bytes with the magic are complete: the payload asked for is ignored, the body is empty
        let short = r#"[{"name":"x-k1.bin","bodyBase64":"Rk1QVgIAAAA="}]"#;
        assert_eq!(
            open_info(
                "x".into(),
                "k1".into(),
                7,
                "AAAAAA".into(),
                short.into(),
                NOW
            )
            .unwrap(),
            r#"{"keyHex":"k1","fileName":"x-k1.bin","fileSize":8,"payloadSha256":"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855","payloadLen":0,"remaining":["x-k1.bin"],"error":null}"#
        );
        let planted =
            "[{\"name\":\"h\u{e9}llo.bin\"},{\"name\":\"\u{1f44d} x\"},{\"name\":\"zzz-1.bin\"}]";
        assert_eq!(
            sweep("zzz-".into(), "zzz-2.bin".into(), planted.into(), NOW).unwrap(),
            r#"{"remaining":["h\u00e9llo.bin","\ud83d\udc4d x"]}"#
        );
        assert_eq!(
            sweep("a/b".into(), String::new(), "[]".into(), NOW).unwrap(),
            r#"{"invalidInput":"prefix"}"#
        );
        let unaligned = open_info("n".into(), "k".into(), 0, "AAA".into(), "[]".into(), NOW);
        assert_eq!(unaligned.unwrap(), r#"{"invalidInput":"payloadAlign"}"#);
    }
}

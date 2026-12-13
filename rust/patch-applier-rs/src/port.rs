//! The Rust port of `src/main/java/com/tonic/seams/PatchApplierSeam.java`, i.e. of
//! `PatchApplier.applyPatchesScenario` (the body of `applyPatches`) and of the library code it reads
//! its input with: `ZipInputStream` over the patches (entries in stream order, each one checked as it is
//! read, the stream ending quietly at the first thing that is not a local header), `Properties.load`
//! (JDK 11.0.32, which reuses one line buffer for every line) and jbsdiff's `Patch.patch`
//! (`BytecodePatcher.applyDiff`, over bzip2 or gzip streams). Java exceptions are reported as
//! `PatchError { class, message }`.
//!
//! Not replayed: lone surrogates in a version (`\uD800` becomes U+FFFD), and a diff whose last stream lost
//! only its end-of-stream trailer (commons-compress reads the trailer of a stream the patch consumed to its
//! end, so Java fails where the decoders here do not).

#![forbid(unsafe_code)]

use base64::{Engine, alphabet, engine};
use bzip2::read::BzDecoder;
use flate2::read::GzDecoder;
use flate2::{Crc, Decompress, FlushDecompress, Status};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

type Classes = HashMap<String, Vec<u8>>;
/// An entry read: its name, and the range of the stream holding its data (`None`: it is in the buffer).
type Entry = (String, Option<Range<usize>>);

const IAE: &str = "java.lang.IllegalArgumentException";
/// `System.lineSeparator()`: what `println` ends a line with.
const EOL: &str = if cfg!(windows) { "\r\n" } else { "\n" };

/// A Java exception: its class and its message (`None` is `null`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchError {
    pub class: String,
    pub message: Option<String>,
}

/// What `applyPatches` did: the counts it prints, and the lines it printed to `System.out` / `System.err`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyOutcome {
    pub gamepack_applied: u32,
    pub runelite_applied: u32,
    pub stdout: Vec<String>,
    pub stderr: Vec<String>,
}

fn exc(class: &str, message: impl Into<String>) -> PatchError {
    PatchError {
        class: class.to_string(),
        message: Some(message.into()),
    }
}

fn zip_err(message: impl Into<String>) -> PatchError {
    exc("java.util.zip.ZipException", message)
}

fn eof(message: Option<&str>) -> PatchError {
    let class = "java.io.EOFException".to_string();
    let message = message.map(str::to_string);
    PatchError { class, message }
}

// ---------------------------------------------------------------------------------------------
// Production entry points
// ---------------------------------------------------------------------------------------------

/// `PatchApplier.extractClassName`: after the first `/` (the whole name without one), every `.diff`
/// removed, the remaining slashes turned into dots.
pub fn extract_class_name(zip_entry_name: &str) -> String {
    let rest = zip_entry_name
        .find('/')
        .map_or(zip_entry_name, |i| &zip_entry_name[i + 1..]);
    rest.replace(".diff", "").replace('/', ".")
}

/// `PatchApplier.applyPatches` over the classes of the two buckets, patched in place as the zip streams
/// by (so an error leaves every earlier entry applied). `patches_zip` is `None` when the resource is
/// missing. On failure the exception comes with the lines printed up to it: `(error, stdout, stderr)`.
pub fn apply_patches_in_place(
    patches_zip: Option<&[u8]>,
    repo_dir: &Path,
    gamepack: &mut HashMap<String, Vec<u8>>,
    runelite: &mut HashMap<String, Vec<u8>>,
) -> Result<ApplyOutcome, (PatchError, Vec<String>, Vec<String>)> {
    let mut stdout = vec!["[PatchApplier] Streaming patches from resources...".to_string()];
    let mut stderr = Vec::new();
    match apply(patches_zip, repo_dir, [gamepack, runelite], &mut stderr) {
        Ok([gamepack_applied, runelite_applied]) => {
            stdout.push(format!(
                "[PatchApplier] \u{2713} Applied {gamepack_applied} gamepack patches, {runelite_applied} runelite patches"
            ));
            let (stdout, stderr) = (stdout, stderr);
            Ok(ApplyOutcome {
                gamepack_applied,
                runelite_applied,
                stdout,
                stderr,
            })
        }
        Err(e) => Err((e, stdout, stderr)),
    }
}

fn apply(
    zip: Option<&[u8]>,
    repo: &Path,
    libs: [&mut Classes; 2],
    warnings: &mut Vec<String>,
) -> Result<[u32; 2], PatchError> {
    let Some(zip) = zip else {
        let message =
            "patches.zip not found in resources. Run with --runInjector to generate patches.";
        return Err(exc("java.lang.RuntimeException", message));
    };
    let (mut stream, mut buf, mut applied) = (ZipStream::new(zip), Vec::new(), [0u32; 2]);
    while let Some((name, stored)) = stream.read_entry(&mut buf)? {
        let data = stored.map_or(&buf[..], |r| &zip[r]);
        if name == "metadata.properties" {
            check_version(property(data, "runelite.version")?.as_deref(), repo)?;
        } else if !name.ends_with('/') {
            let prefixes = ["gamepack/", "runelite/"];
            let Some(i) = prefixes.iter().position(|p| name.starts_with(p)) else {
                continue;
            };
            let class = extract_class_name(&name);
            match libs[i].get_mut(&class) {
                None => warnings.push(format!(
                    "[PatchApplier] Warning: No original bytecode for {class}"
                )),
                Some(original) => {
                    *original = apply_diff(original, data)?;
                    applied[i] += 1;
                }
            }
        }
    }
    Ok(applied)
}

/// `PatchApplier.checkVersionIn`: the repository is listed whatever `built` is.
fn check_version(built: Option<&str>, repo: &Path) -> Result<(), PatchError> {
    let io = |e: std::io::Error| {
        use std::io::ErrorKind::{NotADirectory, NotFound, PermissionDenied};
        let class = match e.kind() {
            NotFound => "java.nio.file.NoSuchFileException",
            NotADirectory => "java.nio.file.NotDirectoryException",
            PermissionDenied => "java.nio.file.AccessDeniedException",
            _ => "java.io.IOException",
        };
        exc(class, repo.display().to_string())
    };
    let mut versions = Vec::new();
    for entry in std::fs::read_dir(repo).map_err(io)? {
        let name = entry
            .map_err(io)?
            .file_name()
            .to_string_lossy()
            .into_owned();
        if let Some(v) = name
            .strip_prefix("client-")
            .and_then(|n| n.strip_suffix(".jar"))
        {
            versions.push(v.to_string());
        }
    }
    let found = if versions.len() == 1 {
        versions.pop()
    } else {
        None
    };
    match (built, found) {
        (Some(b), Some(f)) if b != f => {
            let message = format!("patches built for RuneLite {b}, found RuneLite {f}");
            Err(exc("java.lang.IllegalStateException", message))
        }
        _ => Ok(()),
    }
}

// ---------------------------------------------------------------------------------------------
// ZipInputStream
// ---------------------------------------------------------------------------------------------

fn le(b: &[u8]) -> i64 {
    b.iter().rev().fold(0, |a, &x| a << 8 | i64::from(x))
}

fn crc32(data: &[u8]) -> i64 {
    let mut crc = Crc::new();
    crc.update(data);
    i64::from(crc.sum())
}

fn bad_crc(expected: i64, got: i64) -> PatchError {
    zip_err(format!(
        "invalid entry CRC (expected 0x{expected:x} but got 0x{got:x})"
    ))
}

struct ZipStream<'a> {
    z: &'a [u8],
    pos: usize,
    inf: Decompress,
}

impl<'a> ZipStream<'a> {
    fn new(z: &'a [u8]) -> Self {
        let inf = Decompress::new(false);
        ZipStream { z, pos: 0, inf }
    }

    /// `getNextEntry`, then reading the entry to its end, which is where `ZipInputStream` checks it. The
    /// data is a range of the stream for a stored entry, else it has been inflated into `buf`.
    fn read_entry(&mut self, buf: &mut Vec<u8>) -> Result<Option<Entry>, PatchError> {
        let (z, at) = (self.z, self.pos);
        let Some(h) = z.get(at..at + 30).filter(|h| h.starts_with(b"PK\x03\x04")) else {
            return Ok(None);
        };
        let (flag, method) = (le(&h[6..8]), le(&h[8..10]));
        let (nlen, elen) = (le(&h[26..28]) as usize, le(&h[28..30]) as usize);
        let name_end = at + 30 + nlen;
        let name = decode_name(z.get(at + 30..name_end).ok_or_else(|| eof(None))?)?;
        if flag & 1 != 0 {
            return Err(zip_err("encrypted ZIP entry not supported"));
        }
        let desc = flag & 8 != 0;
        if desc && method != 8 {
            return Err(zip_err("only DEFLATED entries can have EXT descriptor"));
        }
        let start = name_end + elen;
        let extra = z.get(name_end..start).ok_or_else(|| eof(None))?;
        let (crc, mut csize, mut size) = match desc {
            true => (-1, -1, -1),
            false => (le(&h[14..18]), le(&h[18..22]), le(&h[22..26])),
        };
        if csize == 0xFFFF_FFFF || size == 0xFFFF_FFFF {
            // `ZipEntry.setExtra0`: the last ZIP64 field of 16 bytes or more holds the sizes
            let mut off = 0;
            while off + 4 < extra.len() {
                let (tag, sz) = (
                    le(&extra[off..off + 2]),
                    le(&extra[off + 2..off + 4]) as usize,
                );
                off += 4;
                if off + sz > extra.len() {
                    break;
                }
                if tag == 1 && sz >= 16 {
                    (size, csize) = (le(&extra[off..off + 8]), le(&extra[off + 8..off + 16]));
                }
                off += sz;
            }
        }
        let (range, end) = match method {
            0 => {
                let end = start.saturating_add(usize::try_from(size).unwrap_or(0));
                let data = z.get(start..end).ok_or_else(|| zip_err("unexpected EOF"))?;
                if !data.is_empty() && crc32(data) != crc {
                    return Err(bad_crc(crc, crc32(data)));
                }
                (Some(start..end), end)
            }
            8 => {
                buf.clear();
                let inf = &mut self.inf;
                inf.reset(false);
                loop {
                    let (tin, tout) = (inf.total_in(), inf.total_out());
                    buf.reserve(16384);
                    let input = z.get(start + tin as usize..).unwrap_or_default();
                    match inf.decompress_vec(input, buf, FlushDecompress::None) {
                        Ok(Status::StreamEnd) => break,
                        Ok(_) if (inf.total_in(), inf.total_out()) == (tin, tout) => {
                            return Err(eof(Some("Unexpected end of ZLIB input stream")));
                        }
                        Ok(_) => {}
                        Err(e) => {
                            return Err(zip_err(e.message().unwrap_or("Invalid ZLIB data format")));
                        }
                    }
                }
                let (read, written) = (inf.total_in() as i64, inf.total_out() as i64);
                let mut end = start + read as usize;
                let (ecrc, ecsize, esize) = if desc {
                    // the descriptor is read as 16 bytes, of which the signature is optional
                    let t = z.get(end..end + 16).ok_or_else(|| eof(None))?;
                    let at = if le(&t[..4]) == 0x0807_4B50 { 4 } else { 0 };
                    end += 12 + at;
                    (
                        le(&t[at..at + 4]),
                        le(&t[at + 4..at + 8]),
                        le(&t[at + 8..at + 12]),
                    )
                } else {
                    (crc, csize, size)
                };
                if esize != written {
                    return Err(zip_err(format!(
                        "invalid entry size (expected {esize} but got {written} bytes)"
                    )));
                }
                if ecsize != read {
                    let message = format!(
                        "invalid entry compressed size (expected {ecsize} but got {read} bytes)"
                    );
                    return Err(zip_err(message));
                }
                if ecrc != crc32(buf) {
                    return Err(bad_crc(ecrc, crc32(buf)));
                }
                (None, end)
            }
            _ => return Err(zip_err("invalid compression method")),
        };
        self.pos = end;
        Ok(Some((name, range)))
    }
}

/// The entry name as `ZipCoder` decodes UTF-8 without replacement: `String.newStringUTF8NoRepl` throws
/// `IllegalArgumentException("malformed input off : <offset>, length : <bytes>")` at the first bad sequence.
fn decode_name(b: &[u8]) -> Result<String, PatchError> {
    std::str::from_utf8(b).map(str::to_string).map_err(|e| {
        let v = e.valid_up_to();
        let after = b.len() - v - 1;
        let overlong = |second: u8| b[v] == 0xE0 && second & 0xE0 == 0x80;
        let (off, len) = match b[v] {
            0xC2..=0xDF => (v + 1, 1),
            0xE0..=0xEF if after >= 2 => (v, 3),
            0xE0..=0xEF if after == 1 && (b[v + 1] & 0xC0 != 0x80 || overlong(b[v + 1])) => (v, 2),
            0xE0..=0xEF => (v + 1, 1),
            0xF0..=0xF7 if after >= 3 => (v, 4),
            _ => (v, 1),
        };
        exc(IAE, format!("malformed input off : {off}, length : {len}"))
    })
}

// ---------------------------------------------------------------------------------------------
// Properties.load
// ---------------------------------------------------------------------------------------------

/// `LineReader` of `java.util.Properties` (JDK 11.0.32): the line buffer lives as long as the reader, so
/// `loadConvert` can read what an earlier, longer line left behind it.
struct Lines<'a> {
    data: &'a [u8],
    off: usize,
    buf: Vec<u16>,
}

impl Lines<'_> {
    /// `LineReader.readLine`: the length of the next logical line, which is in `buf`; `None` at the end.
    fn read_line(&mut self) -> Option<usize> {
        let (mut len, mut skip_white, mut appended, mut backslash) = (0, true, false, false);
        loop {
            let Some(&c) = self.data.get(self.off) else {
                return (len != 0).then(|| if backslash { len - 1 } else { len });
            };
            self.off += 1;
            if skip_white {
                if matches!(c, b' ' | b'\t' | 0x0C) || (!appended && matches!(c, b'\r' | b'\n')) {
                    continue;
                }
                (skip_white, appended) = (false, false);
            }
            if len == 0 && (c == b'#' || c == b'!') {
                let comment = &self.data[self.off..];
                self.off += comment.iter().position(|&b| b == b'\r' || b == b'\n')? + 1;
                skip_white = true;
            } else if c != b'\n' && c != b'\r' {
                self.buf[len] = u16::from(c);
                len += 1;
                if len == self.buf.len() {
                    self.buf.resize(len * 2, 0);
                }
                backslash = c == b'\\' && !backslash;
            } else if len == 0 {
                skip_white = true;
            } else if self.off >= self.data.len() {
                return Some(if backslash { len - 1 } else { len });
            } else if backslash {
                (len, skip_white, appended, backslash) = (len - 1, true, true, false);
                if c == b'\r' && self.data[self.off] == b'\n' {
                    self.off += 1;
                }
            } else {
                return Some(len);
            }
        }
    }

    /// `loadConvert` of `buf[off..off + len]`: escapes resolved; it reads on past `off + len` for a
    /// short `\u` escape, and fails past the end of the buffer.
    fn convert(&self, mut off: usize, len: usize) -> Result<Vec<u16>, PatchError> {
        let end = off + len;
        let at = |i: usize| {
            self.buf.get(i).copied().ok_or_else(|| {
                let message = format!("Index {i} out of bounds for length {}", self.buf.len());
                exc("java.lang.ArrayIndexOutOfBoundsException", message)
            })
        };
        let mut out = Vec::with_capacity(len);
        while off < end {
            let mut c = at(off)?;
            off += 1;
            if c == u16::from(b'\\') {
                c = at(off)?;
                off += 1;
                if c == u16::from(b'u') {
                    let mut value = 0;
                    for _ in 0..4 {
                        let digit =
                            char::from_u32(u32::from(at(off)?)).and_then(|d| d.to_digit(16));
                        value = value << 4
                            | digit.ok_or_else(|| exc(IAE, "Malformed \\uxxxx encoding."))? as u16;
                        off += 1;
                    }
                    c = value;
                } else {
                    c = match u8::try_from(c) {
                        Ok(b't') => 9,
                        Ok(b'r') => 13,
                        Ok(b'n') => 10,
                        Ok(b'f') => 12,
                        _ => c,
                    };
                }
            }
            out.push(c);
        }
        Ok(out)
    }
}

/// `Properties.load(entry)` then `getProperty(key)`: every line is split and converted (a bad escape
/// anywhere throws), and the last value of a repeated key wins.
fn property(data: &[u8], key: &str) -> Result<Option<String>, PatchError> {
    let mut lines = Lines {
        data,
        off: 0,
        buf: vec![0; 1024],
    };
    let mut found = None;
    while let Some(limit) = lines.read_line() {
        let is = |i: usize, set: &[u8]| set.iter().any(|&s| u16::from(s) == lines.buf[i]);
        let (mut key_len, mut value_start, mut has_sep, mut backslash) = (0, limit, false, false);
        while key_len < limit {
            if is(key_len, b"=:") && !backslash {
                (value_start, has_sep) = (key_len + 1, true);
                break;
            } else if is(key_len, b" \t\x0C") && !backslash {
                value_start = key_len + 1;
                break;
            }
            backslash = is(key_len, b"\\") && !backslash;
            key_len += 1;
        }
        while value_start < limit
            && (is(value_start, b" \t\x0C") || (!has_sep && is(value_start, b"=:")))
        {
            has_sep |= !is(value_start, b" \t\x0C");
            value_start += 1;
        }
        let name = lines.convert(0, key_len)?;
        let value = lines.convert(value_start, limit - value_start)?;
        if name.iter().copied().eq(key.encode_utf16()) {
            found = Some(String::from_utf16_lossy(&value));
        }
    }
    Ok(found)
}

// ---------------------------------------------------------------------------------------------
// BytecodePatcher.applyDiff (jbsdiff's Patch.patch)
// ---------------------------------------------------------------------------------------------

fn failed() -> PatchError {
    exc("java.lang.RuntimeException", "Failed to apply diff")
}

fn out_of_memory() -> PatchError {
    exc(
        "java.lang.OutOfMemoryError",
        "Requested array size exceeds VM limit",
    )
}

/// One stream of a patch as `CompressorStreamFactory` opens it: bzip2 or gzip by its magic, with its first
/// block (or header) and first byte read at once, so that a bad stream fails even when nothing is read.
fn open(b: &[u8]) -> Result<Box<dyn Read + '_>, PatchError> {
    let mut rd: Box<dyn Read + '_> =
        if b.starts_with(b"BZh") && b.get(3).is_some_and(|d| (b'1'..=b'9').contains(d)) {
            Box::new(BzDecoder::new(b))
        } else if b.starts_with(&[0x1F, 0x8B]) {
            let gz = GzDecoder::new(b);
            if gz.header().is_none() {
                return Err(failed());
            }
            Box::new(gz)
        } else {
            return Err(failed());
        };
    let mut first = [0u8; 1];
    Ok(match rd.read(&mut first).map_err(|_| failed())? {
        0 => rd,
        _ => Box::new(Cursor::new(first).chain(rd)),
    })
}

/// jbsdiff's `Offset.offtin`: eight bytes, little endian, the sign in the top bit, computed in an `int`.
fn offset(b: &[u8]) -> Result<i32, PatchError> {
    let mut y = i32::from(b[7] & 0x7F);
    for &x in b[..7].iter().rev() {
        y = y.wrapping_mul(256).wrapping_add(i32::from(x));
    }
    if y < 0 {
        return Err(failed());
    }
    Ok(if b[7] & 0x80 != 0 { -y } else { y })
}

/// `BytecodePatcher.applyDiff`: `diff` (`BSDIFF40`, the sizes of the control and diff streams and of the
/// result, then the three streams) applied to `original`. Every failure is the same exception.
fn apply_diff(original: &[u8], diff: &[u8]) -> Result<Vec<u8>, PatchError> {
    if diff.len() < 32 || &diff[..8] != b"BSDIFF40" {
        return Err(failed());
    }
    let (ctrl_len, diff_len, out_len) = (
        offset(&diff[8..16])?,
        offset(&diff[16..24])?,
        offset(&diff[24..32])?,
    );
    if ctrl_len < 0 || diff_len < 0 || out_len < 0 {
        return Err(failed());
    }
    // `ByteArrayInputStream.skip`: nothing for a negative count (these sums are `int`s), at most to the end
    let skip = |n: i32| {
        diff.get(usize::try_from(n).unwrap_or(0)..)
            .unwrap_or_default()
    };
    let diff_at = 32i32.wrapping_add(ctrl_len);
    let mut ctrl = open(skip(32))?;
    let mut data = open(skip(diff_at))?;
    let mut extra = open(skip(diff_at.wrapping_add(diff_len)))?;
    let n = out_len as usize;
    if n > (i32::MAX - 2) as usize {
        return Err(out_of_memory());
    }
    let mut new = Vec::new();
    new.try_reserve_exact(n).map_err(|_| out_of_memory())?;
    new.resize(n, 0);
    let (mut at, mut old) = (0, 0i32);
    while at < n {
        let mut c = [0u8; 24];
        ctrl.read_exact(&mut c).map_err(|_| failed())?;
        let (x, y, seek) = (offset(&c[..8])?, offset(&c[8..16])?, offset(&c[16..])?);
        if x < 0 || y < 0 || at + x as usize + y as usize > n {
            return Err(failed());
        }
        let (x, y) = (x as usize, y as usize);
        let dst = &mut new[at..at + x];
        data.read_exact(dst).map_err(|_| failed())?;
        // the bytes of `original` at `old..`, added where they exist (the position is an `int` and wraps)
        match usize::try_from(old)
            .ok()
            .and_then(|s| original.get(s..s.checked_add(x)?))
        {
            Some(src) => dst
                .iter_mut()
                .zip(src)
                .for_each(|(d, s)| *d = d.wrapping_add(*s)),
            None => {
                for (i, d) in dst.iter_mut().enumerate() {
                    let at_old = usize::try_from(old.wrapping_add(i as i32)).ok();
                    *d = d.wrapping_add(at_old.and_then(|p| original.get(p)).copied().unwrap_or(0));
                }
            }
        }
        extra
            .read_exact(&mut new[at + x..at + x + y])
            .map_err(|_| failed())?;
        at += x + y;
        old = old.wrapping_add(x as i32).wrapping_add(seek);
    }
    // commons-compress reads the trailer of a stream that was consumed to its end: a probe read does the same
    for stream in [&mut ctrl, &mut data, &mut extra] {
        stream.read(&mut [0u8; 1]).map_err(|_| failed())?;
    }
    Ok(new)
}

// ---------------------------------------------------------------------------------------------
// The seam: PatchApplierSeam.applyScenario
// ---------------------------------------------------------------------------------------------

/// `Base64.getDecoder().decode`: padding is optional, but `=` only completes a four-character group;
/// bits past the last whole byte are ignored.
fn decode(s: &str) -> Option<Vec<u8>> {
    let config = engine::GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(engine::DecodePaddingMode::Indifferent);
    if s.contains('=') && !s.len().is_multiple_of(4) {
        return None;
    }
    engine::GeneralPurpose::new(&alphabet::STANDARD, config)
        .decode(s)
        .ok()
}

/// `SeamJson.escapeString`: quotes, backslashes and every UTF-16 unit outside 0x20..0x7E.
fn escape(s: &str) -> String {
    let mut out = String::from("\"");
    for u in s.encode_utf16() {
        match u {
            0x22 | 0x5C => out.extend(['\\', char::from(u as u8)]),
            0x20..=0x7E => out.push(char::from(u as u8)),
            _ => out += &format!("\\u{u:04x}"),
        }
    }
    out + "\""
}

/// `PatchApplierSeam.linesJson`: what `println` wrote, split at `\r?\n` (the empty piece at the end goes).
fn lines_json(lines: &[String]) -> String {
    let raw: String = lines.iter().flat_map(|l| [l.as_str(), EOL]).collect();
    let mut parts: Vec<&str> = raw
        .split('\n')
        .map(|p| p.strip_suffix('\r').unwrap_or(p))
        .collect();
    if parts.last() == Some(&"") {
        parts.pop();
    }
    let parts: Vec<String> = parts.into_iter().map(escape).collect();
    format!("[{}]", parts.join(","))
}

/// `sha256` of the seam: every class of both buckets, `gamepack:` first, each bucket in UTF-16 order.
fn hashes(libs: &[Classes; 2]) -> String {
    let mut items = Vec::new();
    for (prefix, classes) in ["gamepack:", "runelite:"].into_iter().zip(libs) {
        let mut names: Vec<&String> = classes.keys().collect();
        names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        for name in names {
            let hash: String = Sha256::digest(&classes[name])
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            items.push(format!("{}:\"{hash}\"", escape(&format!("{prefix}{name}"))));
        }
    }
    format!("{{{}}}", items.join(","))
}

/// The seam's temporary repository: an empty `client-*.jar` for each name of the list, or no directory.
fn make_repo(jars_csv: &str) -> std::io::Result<PathBuf> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let id = (std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let dir = std::env::temp_dir().join(format!("vitalite-pa-{}-{}", id.0, id.1));
    std::fs::create_dir(&dir)?;
    if jars_csv == "MISSING_DIR" {
        std::fs::remove_dir(&dir)?;
    } else {
        for jar in jars_csv.split(',').map(|j| j.trim_matches(|c| c <= ' ')) {
            if !jar.is_empty() && !jar.contains(['/', '\\']) && !jar.contains("..") {
                std::fs::write(dir.join(jar), [])?;
            }
        }
    }
    Ok(dir)
}

/// Port of `applyScenario` (`src/main/java/com/tonic/seams/PatchApplierSeam.java:16`).
pub fn apply_scenario(
    patches_zip_base64: String,
    repo_client_jars_csv: String,
    names: Vec<String>,
    originals_base64: Vec<String>,
) -> Result<String, String> {
    let invalid = |what: &str| Ok(format!("{{\"invalidInput\":\"{what}\"}}"));
    if names.len() != originals_base64.len() {
        return invalid("arrays");
    }
    let zip = match patches_zip_base64.as_str() {
        "NULL" => None,
        s => match decode(s) {
            Some(zip) => Some(zip),
            None => return invalid("zipBase64"),
        },
    };
    let mut libs = [Classes::new(), Classes::new()];
    for (name, original) in names.iter().zip(&originals_base64) {
        let mut prefixed = ["gamepack:", "runelite:"].iter().enumerate();
        let Some((i, class)) =
            prefixed.find_map(|(i, p)| name.strip_prefix(p).map(|class| (i, class)))
        else {
            return invalid("namePrefix");
        };
        let Some(bytes) = decode(original) else {
            return invalid("origBase64");
        };
        libs[i].insert(class.to_string(), bytes);
    }
    let repo = make_repo(&repo_client_jars_csv);
    let result = match &repo {
        Ok(dir) => {
            let [gamepack, runelite] = &mut libs;
            apply_patches_in_place(zip.as_deref(), dir, gamepack, runelite)
        }
        Err(e) => Err((exc("java.io.IOException", e.to_string()), vec![], vec![])),
    };
    let repo_text = repo
        .as_ref()
        .map_or(String::new(), |d| d.display().to_string());
    if let Ok(dir) = &repo {
        let _ = std::fs::remove_dir_all(dir);
    }
    let (head, stdout, stderr, error) = match result {
        Ok(o) => {
            let (gp, rl) = (o.gamepack_applied, o.runelite_applied);
            let head = format!(
                "\"gpApplied\":{gp},\"rlApplied\":{rl},\"sha256\":{}",
                hashes(&libs)
            );
            (head, o.stdout, o.stderr, "null".to_string())
        }
        Err((e, stdout, stderr)) => {
            let message = e.message.map_or("null".to_string(), |m| {
                escape(&if repo_text.is_empty() {
                    m
                } else {
                    m.replace(&repo_text, "<REPO>")
                })
            });
            let head = "\"gpApplied\":null,\"rlApplied\":null,\"sha256\":null".to_string();
            (
                head,
                stdout,
                stderr,
                format!("{{\"class\":{},\"message\":{message}}}", escape(&e.class)),
            )
        }
    };
    Ok(format!(
        "{{{head},\"stdout\":{},\"stderr\":{},\"error\":{error}}}",
        lines_json(&stdout),
        lines_json(&stderr)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::{DeflateEncoder, GzEncoder};
    use std::io::Write;

    const FIRST: &str = "[PatchApplier] Streaming patches from resources...";
    const WARN: &str = "[PatchApplier] Warning: No original bytecode for ";

    fn gz(data: &[u8]) -> Vec<u8> {
        let mut e = GzEncoder::new(Vec::new(), Compression::default());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    /// jbsdiff's offset: eight bytes, little endian, the sign in the top bit.
    fn off(v: i64) -> [u8; 8] {
        let mut b = v.unsigned_abs().to_le_bytes();
        b[7] |= if v < 0 { 0x80 } else { 0 };
        b
    }

    /// A bsdiff40 patch of gzip streams from control blocks `[diff length, extra length, seek]`.
    fn bsdiff(blocks: &[[i64; 3]], diff: &[u8], extra: &[u8]) -> Vec<u8> {
        let ctrl: Vec<u8> = blocks.iter().flatten().flat_map(|&v| off(v)).collect();
        let (ctrl, diff, extra) = (gz(&ctrl), gz(diff), gz(extra));
        let out: i64 = blocks.iter().map(|b| b[0] + b[1]).sum();
        let sizes = [off(ctrl.len() as i64), off(diff.len() as i64), off(out)].concat();
        [b"BSDIFF40".to_vec(), sizes, ctrl, diff, extra].concat()
    }

    /// A patch that makes `new` out of any original (all of it is "extra" data).
    fn patch(new: &[u8]) -> Vec<u8> {
        bsdiff(&[[0, new.len() as i64, 0]], &[], new)
    }

    /// A local entry: stored with its sizes in the header, or deflated with a data descriptor.
    fn entry(name: &str, data: &[u8], deflated: bool) -> Vec<u8> {
        let mut deflater = DeflateEncoder::new(Vec::new(), Compression::default());
        deflater.write_all(data).unwrap();
        let body = vec![data.to_vec(), deflater.finish().unwrap()].swap_remove(deflated.into());
        let sizes =
            [crc32(data) as u32, body.len() as u32, data.len() as u32].map(u32::to_le_bytes);
        let (flag, header_sizes) = if deflated {
            (8, vec![0; 12])
        } else {
            (0, sizes.concat())
        };
        let head = [
            &b"PK\x03\x04\x14\x00"[..],
            &[flag, 0, flag, 0, 0, 0, 0, 0],
            &header_sizes,
        ];
        let name_len = (name.len() as u16).to_le_bytes();
        let mut z = [
            &head.concat()[..],
            &name_len,
            &[0, 0],
            name.as_bytes(),
            &body,
        ]
        .concat();
        if deflated {
            z.extend([&0x0807_4B50u32.to_le_bytes()[..], &sizes.concat()].concat());
        }
        z
    }

    fn classes(items: &[(&str, &[u8])]) -> Classes {
        items
            .iter()
            .map(|(n, d)| (n.to_string(), d.to_vec()))
            .collect()
    }

    #[test]
    fn applies_in_stream_order_and_reports_what_it_printed() {
        let meta = entry("metadata.properties", b"runelite.version=1.13.10\n", true);
        let zip = [
            meta,
            entry("gamepack/", b"", false),
            entry("gamepack/a.diff", &patch(b"one"), true),
            entry("gamepack/a.diff", &patch(b"two"), false),
            entry("runelite/x/Y.diff", &patch(b"rl"), true),
            entry("runelite/none.diff", &patch(b"?"), true),
            entry("other/z.diff", b"not a patch", true),
        ]
        .concat();
        let repo = make_repo("client-1.13.10.jar").unwrap();
        let (mut gp, mut rl) = (classes(&[("a", b"orig")]), classes(&[("x.Y", b"orig")]));
        let out = apply_patches_in_place(Some(&zip), &repo, &mut gp, &mut rl).unwrap();
        assert_eq!((out.gamepack_applied, out.runelite_applied), (2, 1));
        assert_eq!((&gp["a"][..], &rl["x.Y"][..]), (&b"two"[..], &b"rl"[..]));
        assert_eq!(out.stderr, [format!("{WARN}none")]);
        let applied = "[PatchApplier] \u{2713} Applied 2 gamepack patches, 1 runelite patches";
        assert_eq!(out.stdout, [FIRST, applied]);
        assert_eq!(extract_class_name("runelite/com/x.diff/Y.diff"), "com.x.Y");
        std::fs::remove_dir_all(repo).unwrap();
    }

    #[test]
    fn entries_before_a_failing_metadata_entry_stay_applied() {
        let zip = [
            entry("gamepack/a.diff", &patch(b"done"), true),
            entry("gamepack/gone.diff", &patch(b"x"), true),
            entry("metadata.properties", b"runelite.version=9\n", true),
            entry("gamepack/b.diff", &patch(b"late"), true),
        ]
        .concat();
        let repo = make_repo("client-1.jar,x.txt").unwrap();
        let (mut gp, mut rl) = (classes(&[("a", b"."), ("b", b".")]), Classes::new());
        let mut run = |zip: Option<&[u8]>| apply_patches_in_place(zip, &repo, &mut gp, &mut rl);
        let (e, stdout, stderr) = run(Some(&zip)).unwrap_err();
        let message = "patches built for RuneLite 9, found RuneLite 1";
        assert_eq!(e, exc("java.lang.IllegalStateException", message));
        assert_eq!(
            (stdout, stderr),
            (vec![FIRST.to_string()], vec![format!("{WARN}gone")])
        );
        // no zip at all: the first line is out, then the failure
        let (e, stdout, _) = run(None).unwrap_err();
        assert_eq!(
            (e.class.as_str(), stdout),
            ("java.lang.RuntimeException", vec![FIRST.to_string()])
        );
        assert_eq!((&gp["a"][..], &gp["b"][..]), (&b"done"[..], &b"."[..]));
        std::fs::remove_dir_all(repo).unwrap();
    }

    #[test]
    fn properties_follow_the_jdk_line_reader() {
        let get = |text: &[u8]| property(text, "k");
        let value = |v: &str| Ok(Some(v.to_string()));
        assert_eq!(
            get(b"# c\n! d\n  k : v\\\n   w\\tx\\u0041\\q\n"),
            value("vw\txAq")
        );
        assert_eq!(get(b"k=1\nk 2\n"), value("2"));
        assert_eq!(get(b"a\\ b=1"), Ok(None));
        assert_eq!(
            get(b"k=1\nj=\\u12\n"),
            Err(exc(IAE, "Malformed \\uxxxx encoding."))
        );
        // the line buffer is shared: a short escape reads what the previous, longer line left behind
        assert_eq!(get(b"x=ffffffff\nk=\\u1\n"), value("\u{1fff}"));
    }

    #[test]
    fn a_patch_adds_the_original_at_a_moving_position_and_its_streams_are_complete() {
        // `new[0..2] = [10, 100] + original[0..2]`, `new[2] = 7`, back two, `new[3..5] = [1, 2] + original[0..2]`
        let p = bsdiff(&[[2, 1, -2], [2, 0, 0]], &[10, 100, 1, 2], &[7]);
        assert_eq!(apply_diff(&[1, 2, 3], &p).unwrap(), [11, 102, 7, 2, 4]);
        assert_eq!(apply_diff(&[], &p).unwrap(), [10, 100, 7, 1, 2]);
        assert_eq!(apply_diff(&[], &p[..31]), Err(failed()));
        // the last stream, consumed to its end, has lost a byte of its trailer; and has a bad CRC
        assert_eq!(apply_diff(&[1, 2, 3], &p[..p.len() - 1]), Err(failed()));
        let mut bad = p.clone();
        let crc = bad.len() - 6;
        bad[crc] ^= 1;
        assert_eq!(apply_diff(&[1, 2, 3], &bad), Err(failed()));
    }
}

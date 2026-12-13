//! The Rust port of `src/main/java/com/tonic/seams/ArtifactLoaderSeam.java`: `ArtifactReader` (the repository
//! jars read as `JarFile(file, true)` reads them, then the gamepack jar from the repository server) with the jar
//! verification of JDK 11.0.32 (`JarFile`, `JarVerifier`, `SignatureFileVerifier`, `ManifestEntryVerifier`,
//! `ManifestDigester`, `PKCS7`, `SignerInfo`): signature files, digests, certificate chains in the order
//! `JarEntry.getCertificates()` gives them, and the `SecurityException` texts.
//!
//! `load_artifact_maps` and `file_url_for_jar` are the production entry points; `load_scenario` is the seam
//! export (it feeds them a temporary repository and a scripted loopback server, as `SeamHttpServer` does).
//!
//! Not replayed, each diverging from JDK 11.0.32 only on legacy or crafted jars: DSA (≥1024-bit), BER PKCS#7,
//! pre-2019 timestamp tokens (which keep SHA-1 alive), JDK 1.1 `oldStyle` blocks, canonical `X500Name` matching
//! across differing DER string encodings, malformed Base64 digest `IllegalArgumentException`, multi-`SignerInfo`
//! `signerCache` duplicates, duplicate-name signed entries, invalid MD2/MD5 signature `SecurityException`, and
//! Gson's lenient JSON in `bootstrap.json`. (RSASSA-PSS, non-NIST EC curves and SHA-3 also load as unsigned in
//! JDK 11.0.32.)

#![forbid(unsafe_code)]

use base64::{Engine as _, alphabet, engine};
use num_bigint::BigUint;
use serde_json::{Value, json};
use sha2::{Digest, Sha224, Sha256, Sha384, Sha512};
use std::collections::HashMap;
use std::io::{Cursor, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;
use std::{fs, thread};

pub const BOOTSTRAP_URL: &str = "https://static.runelite.net/bootstrap.json";
pub const GAMEPACK_REPO_BASE: &str = "https://repo.runelite.net";

const IO: &str = "java.io.IOException";
const ZIP: &str = "java.util.zip.ZipException";
const SEC: &str = "java.lang.SecurityException";
const MANIFEST: &str = "META-INF/MANIFEST.MF";
/// Repository jars with one of these in their names are not read (`ArtifactReader.listRepoJarPaths`).
const SKIPPED: &str = "guice javax guava logback-core logback-classic slf4j-api";
const B64: engine::GeneralPurpose = engine::GeneralPurpose::new(
    &alphabet::STANDARD,
    engine::GeneralPurposeConfig::new()
        .with_decode_padding_mode(engine::DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// A signed class: its name, the URL of its jar and its certificates (DER), signer after signer.
pub type Signed = (String, String, Vec<Vec<u8>>);
/// A class read from a jar: its name, its bytes and, when signed, its certificates.
type Found = (String, Vec<u8>, Option<Vec<Vec<u8>>>);
type Classes = HashMap<String, Vec<u8>>;
/// Class names with their bytes, in class-name order.
pub type ClassList = Vec<(String, Vec<u8>)>;

/// What `Main.loadArtifacts` leaves in `Libs`: the maps in class-name order (a later jar overwrites an
/// earlier one), the signed classes, and what the load printed to stderr.
#[derive(Debug, Default)]
pub struct LoadedLibs {
    pub jar_urls: Vec<String>,
    pub runelite: ClassList,
    pub other: ClassList,
    pub gamepack: ClassList,
    pub certs: Vec<Signed>,
    pub stderr: Vec<String>,
}

/// The exception that ended the load (`message` is `None` for a null message) and the stderr lines
/// printed before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadError {
    pub class: String,
    pub message: Option<String>,
    pub stderr: Vec<String>,
}

/// A Java exception on its way out, or (`Skip`) a signature the verifier ignores: the jar counts as unsigned.
enum Fail {
    Exc(&'static str, Option<String>),
    Skip,
}

fn exc(class: &'static str, message: impl Into<String>) -> Fail {
    Fail::Exc(class, Some(message.into()))
}

/// `String` order of Java: by UTF-16 code unit.
fn u16s(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// `File.toURI().toURL().toString()`: the absolute path with `/`, percent-encoded as `URI` quotes a path
/// (ASCII outside the legal set, and non-ASCII space and control characters, as UTF-8).
pub fn file_url_for_jar(path: &Path) -> String {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut p = abs
        .to_string_lossy()
        .replace(if cfg!(windows) { '\\' } else { '\0' }, "/");
    p.insert_str(
        0,
        if p.starts_with("//") {
            "//"
        } else if p.starts_with('/') {
            ""
        } else {
            "/"
        },
    );
    let space = |c: char| "\u{a0}\u{1680}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}".contains(c);
    let legal = |c: char| match c.is_ascii() {
        true => c.is_ascii_alphanumeric() || "-_.!~*'():@&=+$,;/".contains(c),
        false => !(space(c) || ('\u{2000}'..='\u{200a}').contains(&c) || c.is_control()),
    };
    let mut url = String::from("file:");
    for c in p.chars() {
        match legal(c) {
            true => url.push(c),
            false => c
                .encode_utf8(&mut [0; 4])
                .bytes()
                .for_each(|b| url += &format!("%{b:02X}")),
        }
    }
    url
}

fn list_jars(repo: &Path) -> Result<Vec<(String, PathBuf)>, Fail> {
    let dir = fs::read_dir(repo).map_err(|_| Fail::Exc("java.lang.Exception", None))?;
    let named = dir
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()));
    let wanted = |n: &str| n.ends_with(".jar") && !SKIPPED.split(' ').any(|s| n.contains(s));
    let mut jars: Vec<_> = named.filter(|(n, _)| wanted(n)).collect();
    jars.sort_by_key(|(n, _)| u16s(n));
    Ok(jars)
}

fn sorted(map: Classes) -> ClassList {
    let mut v: Vec<_> = map.into_iter().collect();
    v.sort_by_key(|(k, _)| u16s(k));
    v
}

/// `Main.loadArtifacts` and `ArtifactReader.read`: every `*.jar` of `repo_dir` (but the filtered names), in
/// name order, then the gamepack of `forced_version` (else the `bootstrap_url` version) from
/// `gamepack_repo_base`. A jar that cannot be read is reported on stderr and skipped; a `SecurityException`
/// or a gamepack failure ends the load.
pub fn load_artifact_maps(
    repo_dir: &Path,
    forced_version: Option<&str>,
    bootstrap_url: &str,
    gamepack_repo_base: &str,
    proxy: Option<&str>,
) -> Result<LoadedLibs, LoadError> {
    let mut libs = LoadedLibs::default();
    let urls = (bootstrap_url, gamepack_repo_base);
    match fill(&mut libs, repo_dir, forced_version, urls, proxy) {
        Ok(()) => Ok(libs),
        Err(fail) => {
            let (class, message) = match fail {
                Fail::Exc(class, message) => (class, message),
                Fail::Skip => (IO, None),
            };
            Err(LoadError {
                class: class.into(),
                message,
                stderr: libs.stderr,
            })
        }
    }
}

fn fill(
    libs: &mut LoadedLibs,
    repo: &Path,
    forced: Option<&str>,
    (bootstrap, base): (&str, &str),
    proxy: Option<&str>,
) -> Result<(), Fail> {
    let (mut runelite, mut other) = (Classes::new(), Classes::new());
    let mut certs: HashMap<String, (String, Vec<Vec<u8>>)> = HashMap::new();
    for (_, path) in list_jars(repo)? {
        let url = file_url_for_jar(&path);
        let mut found = Vec::new();
        let read = fs::read(&path)
            .map_err(|e| exc(IO, e.to_string()))
            .and_then(|data| read_jar(&data, false, &mut found));
        for (class, bytes, ders) in found {
            if let Some(ders) = ders {
                certs.insert(class.clone(), (url.clone(), ders));
            }
            let bucket = if class.starts_with("net.runelite") {
                &mut runelite
            } else {
                &mut other
            };
            bucket.insert(class, bytes);
        }
        match read {
            Err(Fail::Exc(class, message)) if class != SEC => {
                let text = message.as_deref().unwrap_or("null");
                libs.stderr
                    .push(format!("Error reading JAR from URL: {url} - {text}"));
            }
            Err(fail) => return Err(fail),
            Ok(()) => {}
        }
        libs.jar_urls.push(url);
    }
    let version = match forced.filter(|v| !v.is_empty()) {
        Some(v) => v.to_owned(),
        None => bootstrap_version(bootstrap, proxy, &mut libs.stderr),
    };
    let jar =
        format!("{base}/net/runelite/injected-client/{version}/injected-client-{version}.jar");
    let mut gamepack = Vec::new();
    read_jar(&http_get(&jar, proxy)?, true, &mut gamepack)?;
    let gamepack = gamepack
        .into_iter()
        .map(|(class, bytes, _)| (class, bytes))
        .collect();
    (libs.runelite, libs.other, libs.gamepack) =
        (sorted(runelite), sorted(other), sorted(gamepack));
    libs.certs = certs
        .into_iter()
        .map(|(class, (url, ders))| (class, url, ders))
        .collect();
    libs.certs.sort_by_key(|c| u16s(&c.0));
    Ok(())
}

// ------------------------------------------------------------------------------------------ HTTP

/// Gson's `JsonElement.getAsString`: a primitive's text, or the one element of an array.
fn gson_string(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        v @ (Value::Number(_) | Value::Bool(_)) => Some(v.to_string()),
        Value::Array(a) if a.len() == 1 => gson_string(a.first()),
        _ => None,
    }
}

/// `RuneliteConfigUtil.getRuneLiteVersion`: the `version` of the bootstrap document, else `unknown` (the
/// exception goes to stderr).
fn bootstrap_version(url: &str, proxy: Option<&str>, stderr: &mut Vec<String>) -> String {
    let json = http_get(url, proxy).and_then(|body| {
        let text = String::from_utf8_lossy(&body).replace(['\r', '\n'], "");
        serde_json::from_str::<Value>(&text)
            .map_err(|e| exc("com.google.gson.JsonSyntaxException", e.to_string()))
    });
    let fail = match json {
        Ok(doc) => match gson_string(doc.get("version")) {
            Some(version) => return version,
            None => exc("java.lang.IllegalStateException", "version"),
        },
        Err(fail) => fail,
    };
    if let Fail::Exc(class, message) = fail {
        stderr.push(message.map_or(class.to_owned(), |m| format!("{class}: {m}")));
    }
    "unknown".to_owned()
}

fn net_error(e: &reqwest::Error) -> Fail {
    let chain = std::iter::successors(Some(e as &(dyn std::error::Error + 'static)), |s| {
        s.source()
    });
    let refused = |s: &(dyn std::error::Error + 'static)| {
        s.downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == ErrorKind::ConnectionRefused)
    };
    match chain.into_iter().any(refused) {
        true if cfg!(windows) => exc("java.net.ConnectException", "Connection refused: connect"),
        true => exc(
            "java.net.ConnectException",
            "Connection refused (Connection refused)",
        ),
        false => exc(IO, e.to_string()),
    }
}

/// `HttpURLConnection` as `JarURLConnection` and `URL.openStream` use it: redirects within the scheme (at
/// most 20), `FileNotFoundException` for 404 and 410, `IOException` for any other status of 400 and up.
fn http_get(url: &str, proxy: Option<&str>) -> Result<Vec<u8>, Fail> {
    let io = |e: reqwest::Error| exc(IO, e.to_string());
    let mut builder = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("Java/11.0.19")
        .timeout(Duration::from_secs(300));
    if let Some(p) = proxy {
        builder = builder.proxy(reqwest::Proxy::all(p).map_err(io)?);
    }
    let client = builder.build().map_err(io)?;
    let mut url = reqwest::Url::parse(url)
        .map_err(|e| exc("java.net.MalformedURLException", e.to_string()))?;
    for _ in 0..20 {
        let response = client.get(url.clone()).send().map_err(|e| net_error(&e))?;
        let status = response.status().as_u16();
        let location = response
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok());
        let follow = (300..=307).contains(&status) && !matches!(status, 304 | 306);
        let next = location
            .and_then(|l| url.join(l).ok())
            .filter(|n| follow && n.scheme() == url.scheme());
        if let Some(next) = next {
            url = next;
            continue;
        }
        return match status {
            404 | 410 => Err(exc("java.io.FileNotFoundException", url.to_string())),
            400.. => Err(exc(
                IO,
                format!("Server returned HTTP response code: {status} for URL: {url}"),
            )),
            _ => response.bytes().map(|b| b.to_vec()).map_err(io),
        };
    }
    Err(exc(
        "java.net.ProtocolException",
        "Server redirected too many  times (20)",
    ))
}

// ------------------------------------------------------------------------------------------ jars

struct Jar<'a> {
    ar: zip::ZipArchive<Cursor<&'a [u8]>>,
    names: Vec<String>,
    sizes: Vec<u64>,
}

impl<'a> Jar<'a> {
    /// `ZipFile.Source.initCEN`: the central directory (entry names are UTF-8 whatever their flag says). A
    /// local header is only looked at when its entry is read.
    fn open(z: &'a [u8]) -> Result<Self, Fail> {
        let ar = zip::ZipArchive::new(Cursor::new(z)).map_err(|_| {
            let end = z[z.len().saturating_sub(65_557)..]
                .windows(4)
                .any(|w| w == b"PK\x05\x06");
            exc(
                ZIP,
                match (z.is_empty(), end) {
                    (true, _) => "zip file is empty",
                    (_, true) => "invalid CEN header (bad signature)",
                    _ => "zip END header not found",
                },
            )
        })?;
        let (mut names, mut sizes) = (Vec::new(), Vec::new());
        for i in 0..ar.len() {
            let f = ar
                .by_index_data(i)
                .map_err(|_| exc(ZIP, "invalid CEN header (bad header size)"))?;
            if f.encrypted() {
                return Err(exc(ZIP, "invalid CEN header (encrypted entry)"));
            }
            match f.compression() {
                zip::CompressionMethod::Stored | zip::CompressionMethod::Deflated => {}
                #[allow(deprecated)]
                other => {
                    return Err(exc(
                        ZIP,
                        format!(
                            "invalid CEN header (bad compression method: {})",
                            other.to_u16()
                        ),
                    ));
                }
            }
            names.push(
                String::from_utf8(f.name_raw().to_vec())
                    .map_err(|_| exc(ZIP, "invalid CEN header (bad entry name)"))?,
            );
            sizes.push(f.size());
        }
        Ok(Jar { ar, names, sizes })
    }

    /// `ZipFile.getInputStream` read to the end; nothing is checked against the CRC.
    fn data(&mut self, i: usize) -> Result<Vec<u8>, Fail> {
        let mut f = self
            .ar
            .by_index_raw(i)
            .map_err(|_| exc(ZIP, "ZipFile invalid LOC header (bad signature)"))?;
        let (method, mut raw) = (f.compression(), Vec::new());
        f.read_to_end(&mut raw)
            .map_err(|e| exc(ZIP, e.to_string()))?;
        match method {
            zip::CompressionMethod::Stored => Ok(raw),
            zip::CompressionMethod::Deflated => miniz_oxide::inflate::decompress_to_vec(&raw)
                .map_err(|e| match e.status {
                    miniz_oxide::inflate::TINFLStatus::FailedCannotMakeProgress => exc(
                        "java.io.EOFException",
                        "Unexpected end of ZLIB input stream",
                    ),
                    _ => exc(ZIP, "invalid block type"),
                }),
            _ => Err(exc(ZIP, "invalid compression method")),
        }
    }

    /// `JarFile.getBytes`: a signature-related entry, whole.
    fn meta_bytes(&mut self, i: usize) -> Result<Vec<u8>, Fail> {
        let size = self.sizes[i];
        if size > 16_000_000 {
            let tail = ". Allowed max size: 16000000 bytes. You can use the jdk.jar.maxSignatureFileSize system property to increase the default value.";
            return Err(exc(
                IO,
                format!(
                    "Unsupported size: {size} for JarEntry {}{tail}",
                    self.names[i]
                ),
            ));
        }
        let mut data = self.data(i)?;
        if (data.len() as u64) < size {
            return Err(exc(
                "java.io.EOFException",
                format!("Expected:{size}, read:{}", data.len()),
            ));
        }
        data.truncate(size as usize);
        Ok(data)
    }
}

/// `new JarFile(file, true)` and `getInputStream` + `getCertificates` of every entry that is read, in
/// central-directory order (all of them, or with `top_level` only the classes outside any folder); `out` gets
/// each class, with the certificates of its signers (DER, signer after signer, the signer's certificate
/// first). The verifier is set up at the first entry read, as `JarFile` does.
fn read_jar(data: &[u8], top_level: bool, out: &mut Vec<Found>) -> Result<(), Fail> {
    let mut jar = Jar::open(data)?;
    let mut verifier: Option<Option<Verifier>> = None;
    for i in 0..jar.names.len() {
        let name = jar.names[i].clone();
        let class = name.ends_with(".class") && !name.contains('/');
        if name.ends_with('/') || (top_level && !class) {
            continue;
        }
        if verifier.is_none() {
            verifier = Some(Verifier::init(&mut jar)?);
        }
        let mut bytes = jar.data(i)?;
        let certs = match verifier.as_mut().and_then(Option::as_mut) {
            Some(v) => v.check(&name, &mut bytes, jar.sizes[i])?,
            None => None,
        };
        if let Some(stem) = name.strip_suffix(".class") {
            out.push((stem.replace('/', "."), bytes, certs));
        }
    }
    Ok(())
}

// ------------------------------------------------------------------------------------------ manifests

/// A digest of `MessageDigest` by name or OID; `Md` stands for MD2 and MD5, which are disabled and never run.
#[derive(Clone, Copy, PartialEq)]
enum Dg {
    Md,
    Sha1,
    Sha224,
    Sha256,
    Sha384,
    Sha512,
}

impl Dg {
    fn by_name(name: &str) -> Option<Dg> {
        Some(match name.to_ascii_uppercase().as_str() {
            "MD2" | "MD5" => Dg::Md,
            "SHA" | "SHA1" | "SHA-1" => Dg::Sha1,
            "SHA224" | "SHA-224" => Dg::Sha224,
            "SHA256" | "SHA-256" => Dg::Sha256,
            "SHA384" | "SHA-384" => Dg::Sha384,
            "SHA512" | "SHA-512" => Dg::Sha512,
            _ => return None,
        })
    }

    fn by_oid(oid: &[u8]) -> Option<Dg> {
        match oid {
            [0x2B, 0x0E, 0x03, 0x02, 0x1A] => Some(Dg::Sha1),
            [0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, n @ 1..=4] => {
                Some([Dg::Sha256, Dg::Sha384, Dg::Sha512, Dg::Sha224][usize::from(n - 1)])
            }
            _ => None,
        }
    }

    /// `jdk.jar.disabledAlgorithms`: `MD2, MD5, SHA1 denyAfter 2019-01-01`.
    fn weak(self) -> bool {
        matches!(self, Dg::Md | Dg::Sha1)
    }

    fn hash(self, d: &[u8]) -> Vec<u8> {
        match self {
            Dg::Md => Vec::new(),
            Dg::Sha1 => sha1::Sha1::digest(d).to_vec(),
            Dg::Sha224 => Sha224::digest(d).to_vec(),
            Dg::Sha256 => Sha256::digest(d).to_vec(),
            Dg::Sha384 => Sha384::digest(d).to_vec(),
            Dg::Sha512 => Sha512::digest(d).to_vec(),
        }
    }
}

/// `key` without `suffix`, when it ends with it (ignoring case).
fn prefix<'a>(key: &'a str, suffix: &str) -> Option<&'a str> {
    let n = key.len().checked_sub(suffix.len())?;
    key[n..].eq_ignore_ascii_case(suffix).then_some(&key[..n])
}
#[derive(Default)]
struct Attrs(Vec<(String, String)>);

/// The `<algorithm><suffix>` attributes of a section: the algorithm's text, the digest it names (if any)
/// and the value, decoded.
type Digests<'a> = Vec<(&'a str, Option<Dg>, Vec<u8>)>;

impl Attrs {
    fn put(&mut self, key: String, value: String) {
        match self
            .0
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case(&key))
        {
            Some(e) => e.1 = value,
            None => self.0.push((key, value)),
        }
    }

    /// Values decode as `Base64.getMimeDecoder` does (characters outside the alphabet are skipped).
    fn digests(&self, suffix: &str) -> Digests<'_> {
        let clean = |v: &str| {
            v.bytes()
                .filter(|b| b.is_ascii_alphanumeric() || b"+/=".contains(b))
                .collect::<Vec<_>>()
        };
        let named = self
            .0
            .iter()
            .filter_map(|(k, v)| Some((prefix(k, suffix)?, v)));
        named
            .map(|(a, v)| (a, Dg::by_name(a), B64.decode(clean(v)).unwrap_or_default()))
            .collect()
    }
}

#[derive(Default)]
struct Manifest {
    main: Attrs,
    entries: Vec<(String, Attrs)>,
    index: HashMap<String, usize>,
}

/// `Manifest.FastInputStream.readLine` on the 512-byte buffer: the line without its end (`\n`, `\r\n` or `\r`,
/// where a `\r` in the last byte leaves its `\n` as a blank line), and whether a space starts the next line.
/// A last line without an end is dropped.
struct Lines<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Lines<'a> {
    fn next_line(&mut self) -> Result<Option<(&'a [u8], bool)>, String> {
        let rest = &self.b[self.at..];
        let window = &rest[..rest.len().min(512)];
        let Some(k) = window.iter().position(|&c| c == b'\n' || c == b'\r') else {
            return if window.len() == 512 {
                Err("line too long".into())
            } else {
                Ok(None)
            };
        };
        self.at += k + 1 + usize::from(window[k] == b'\r' && window.get(k + 1) == Some(&b'\n'));
        Ok(Some((&window[..k], self.b.get(self.at) == Some(&b' '))))
    }
}

/// `Attributes.read`: header lines up to the blank line.
fn read_attrs(ls: &mut Lines, attrs: &mut Attrs) -> Result<(), String> {
    let (mut name, mut full) = (String::new(), Vec::new());
    while let Some((c, wrapped)) = ls.next_line()? {
        if c.is_empty() {
            break;
        }
        let value = if c[0] == b' ' {
            if name.is_empty() {
                return Err("misplaced continuation line".into());
            }
            full.extend_from_slice(&c[1..]);
            if wrapped {
                continue;
            }
            String::from_utf8_lossy(&std::mem::take(&mut full)).into_owned()
        } else {
            let colon = c
                .iter()
                .position(|&x| x == b':')
                .filter(|&p| c.get(p + 1) == Some(&b' '));
            let p = colon.ok_or("invalid header field")?;
            name = c[..p].iter().map(|&x| char::from(x)).collect();
            if wrapped {
                full = c[p + 2..].to_vec();
                continue;
            }
            String::from_utf8_lossy(&c[p + 2..]).into_owned()
        };
        if name.is_empty()
            || name.len() > 70
            || !name
                .bytes()
                .all(|x| x.is_ascii_alphanumeric() || b"_-".contains(&x))
        {
            return Err(format!("invalid header field name: {name}"));
        }
        attrs.put(name.clone(), value);
    }
    Ok(())
}

/// `Manifest.read`: the main attributes, then one `Name:` section after another (a name may be wrapped).
fn read_manifest(b: &[u8]) -> Result<Manifest, String> {
    let (mut ls, mut m) = (Lines { b, at: 0 }, Manifest::default());
    read_attrs(&mut ls, &mut m.main)?;
    let (mut name, mut last, mut skip) = (None::<String>, Vec::new(), true);
    while let Some((c, wrapped)) = ls.next_line()? {
        if c.is_empty() && skip {
            continue;
        }
        skip = false;
        if name.is_none() {
            if c.len() < 6 || !c[..6].eq_ignore_ascii_case(b"name: ") {
                return Err("invalid manifest format".into());
            }
            name = Some(String::from_utf8_lossy(&c[6..]).into_owned());
            if wrapped {
                last = c[6..].to_vec();
                continue;
            }
        } else {
            last.extend_from_slice(c.get(1..).unwrap_or_default());
            if wrapped {
                continue;
            }
            name = Some(String::from_utf8_lossy(&std::mem::take(&mut last)).into_owned());
        }
        let section = name.take().unwrap_or_default();
        let i = *m.index.entry(section.clone()).or_insert_with(|| {
            m.entries.push((section, Attrs::default()));
            m.entries.len() - 1
        });
        read_attrs(&mut ls, &mut m.entries[i].1)?;
        skip = true;
    }
    Ok(m)
}

/// A section of the raw manifest: offset, length, length with its blank line.
type Section = (usize, usize, usize);

/// `ManifestDigester`: the raw bytes of the main section and of every named section.
struct Digester {
    raw: Vec<u8>,
    main: Option<Section>,
    sections: HashMap<String, Vec<Section>>,
}

/// `findSection`: (end of the first line, end of the section, start of the next one).
fn find_section(raw: &[u8], offset: usize) -> Option<(isize, isize, usize)> {
    let (mut i, mut last, mut blank, mut first) = (offset, offset as isize - 1, true, None);
    while i < raw.len() {
        if raw[i] == b'\r' || raw[i] == b'\n' {
            first.get_or_insert(i as isize - 1);
            if raw[i] == b'\r' && raw.get(i + 1) == Some(&b'\n') {
                i += 1;
            }
            if blank || i == raw.len() - 1 {
                return Some((first?, if blank { last } else { i as isize }, i + 1));
            }
            (last, blank) = (i as isize, true);
        } else {
            blank = false;
        }
        i += 1;
    }
    None
}

impl Digester {
    fn new(raw: Vec<u8>) -> Self {
        let mut d = Digester {
            main: None,
            sections: HashMap::new(),
            raw,
        };
        let Some((_, end, next)) = find_section(&d.raw, 0) else {
            return d;
        };
        d.main = Some((0, (end + 1) as usize, next));
        let mut start = next;
        while let Some((first, end, next)) = find_section(&d.raw, start) {
            if first - start as isize >= 5
                && d.raw[start..start + 6].eq_ignore_ascii_case(b"name: ")
            {
                let mut lines = Lines {
                    b: &d.raw[start..=end as usize],
                    at: 0,
                };
                let (mut name, mut skip) = (Vec::new(), 6);
                while let Ok(Some((c, wrapped))) = lines.next_line() {
                    name.extend_from_slice(c.get(skip..).unwrap_or_default());
                    skip = 1;
                    if !wrapped {
                        break;
                    }
                }
                let section = (start, (end - start as isize + 1) as usize, next - start);
                d.sections
                    .entry(String::from_utf8_lossy(&name).into_owned())
                    .or_default()
                    .push(section);
            }
            start = next;
        }
        d
    }

    /// The bytes of `sections` that a digest covers: with their blank line, or without (the Netscape workaround).
    fn bytes(&self, sections: &[Section], workaround: bool) -> Vec<u8> {
        let part =
            |&(o, l, lb): &Section| self.raw[o..o + if workaround { l } else { lb }].to_vec();
        sections.iter().flat_map(part).collect()
    }
}

// ------------------------------------------------------------------------------------------ DER, PKCS#7

type Tlv<'a> = (u8, &'a [u8], &'a [u8]);

/// One definite-length DER element (tag, contents, whole encoding) and the bytes after it.
fn tlv(d: &[u8]) -> Option<(Tlv<'_>, &[u8])> {
    let (&tag, rest) = d.split_first()?;
    let (&b, rest) = rest.split_first()?;
    let (len, rest) = if b < 0x80 {
        (usize::from(b), rest)
    } else {
        let n = usize::from(b & 0x7F);
        let (l, rest) = rest.split_at_checked(n).filter(|_| (1..=3).contains(&n))?;
        let len = l.iter().fold(0, |a, &x| a << 8 | usize::from(x));
        ((n == 1 && len >= 0x80) || (n > 1 && l[0] != 0)).then_some((len, rest))?
    };
    let (body, after) = rest.split_at_checked(len)?;
    Some(((tag, body, &d[..d.len() - after.len()]), after))
}

/// The elements a constructed value holds.
fn items(mut d: &[u8]) -> Option<Vec<Tlv<'_>>> {
    let mut out = Vec::new();
    while !d.is_empty() {
        let (t, rest) = tlv(d)?;
        out.push(t);
        d = rest;
    }
    Some(out)
}

/// A certificate's serial number, issuer, subject (whole encodings) and public key info (contents).
fn cert(der: &[u8]) -> Option<[&[u8]; 4]> {
    let ((_, body, _), _) = tlv(der)?;
    let ((_, tbs, _), _) = tlv(body)?;
    let f = items(tbs)?;
    let f = &f[usize::from(f.first()?.0 == 0xA0)..];
    let [serial, _, issuer, _, subject, spki, ..] = f else {
        return None;
    };
    (serial.0 == 2).then_some([serial.1, issuer.2, subject.2, spki.1])
}

/// `SignerInfo.verify`: rejects unsupported critical extensions (`OIDMap`) and `KeyUsage` without
/// `digitalSignature` (bit 0) or `nonRepudiation` (bit 1).
fn signer_cert_ok(der: &[u8]) -> bool {
    let known = |oid: &[u8]| {
        matches!(
            oid,
            [0x55, 0x1D, 14..=21 | 27..=33 | 35..=37 | 46 | 54]
                | [0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x01, 0x01 | 0x0B]
                | [0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x30, 0x01, 0x05]
                | [0x60, 0x86, 0x48, 0x01, 0x86, 0xF8, 0x42, 0x01, 0x01]
        )
    };
    let ok = (|| {
        let f = items(tlv(tlv(der)?.0.1)?.0.1)?;
        let f = &f[usize::from(f.first()?.0 == 0xA0)..];
        let Some(ext_wrap) = f.get(6..)?.iter().find(|t| t.0 == 0xA3) else {
            return Some(true);
        };
        let ((0x30, seq, _), []) = tlv(ext_wrap.1)? else {
            return Some(false);
        };
        for ext in items(seq)? {
            let p = items(ext.1)?;
            let (Some((6, oid, _)), rest) = (p.first(), p.get(1..)?) else {
                return Some(false);
            };
            let (crit, val) = match rest {
                [(1, b, _), (4, v, _)] => (*b != [0], *v),
                [(4, v, _)] => (false, *v),
                _ => return Some(false),
            };
            if crit && !known(oid) {
                return Some(false);
            }
            if *oid == [0x55, 0x1D, 0x0F] {
                let ((3, bits, _), []) = tlv(val)? else {
                    return Some(false);
                };
                let (&u, raw) = bits.split_first()?;
                let n =
                    (u <= 7).then(|| raw.len().saturating_mul(8).checked_sub(usize::from(u)))??;
                if !((n >= 1 && raw[0] & 0x80 != 0) || (n >= 2 && raw[0] & 0x40 != 0)) {
                    return Some(false);
                }
            }
        }
        Some(true)
    })();
    ok.unwrap_or(false)
}

struct Info<'a> {
    issuer: &'a [u8],
    serial: &'a [u8],
    digest: &'a [u8],
    attrs: Option<&'a [u8]>,
    enc: &'a [u8],
    sig: &'a [u8],
}

/// A signer info: `IssuerAndSerialNumber` only, as JDK 11 reads it.
fn info<'a>(t: &Tlv<'a>) -> Option<Info<'a>> {
    let f = items(t.1)?;
    let [_, ias, dg, rest @ ..] = &f[..] else {
        return None;
    };
    let [issuer, serial]: [Tlv; 2] = items(ias.1)?.try_into().ok()?;
    let (attrs, rest) = match rest {
        [a, r @ ..] if a.0 == 0xA0 => (Some(a.2), r),
        r => (None, r),
    };
    let [enc, sig, tail @ ..] = rest else {
        return None;
    };
    let valid = ias.0 == 0x30 && sig.0 == 4 && matches!(tail, [] | [(0xA1, ..)]);
    let (digest, enc) = (items(dg.1)?.first()?.1, items(enc.1)?.first()?.1);
    let (issuer, serial, sig) = (issuer.2, serial.1, sig.1);
    valid.then_some(Info {
        issuer,
        serial,
        digest,
        attrs,
        enc,
        sig,
    })
}

const SIGNED_DATA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02];
const DATA: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01];
const CONTENT_TYPE: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x03];
const MESSAGE_DIGEST: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x04];

/// The first value of the attribute `oid` in a `[0]` set of attributes.
fn attr<'a>(set: &'a [u8], oid: &[u8]) -> Option<&'a [u8]> {
    let (_, body, _) = tlv(set)?.0;
    items(body)?.iter().find_map(|a| {
        let kv = items(a.1)?;
        (kv.first()?.1 == oid).then(|| items(kv.get(1)?.1)?.first().map(|v| v.1))?
    })
}

/// The parts of a `ContentInfo` holding `SignedData` that verification needs.
struct Pkcs7<'a> {
    content_oid: &'a [u8],
    content: Option<&'a [u8]>,
    certs: Vec<&'a [u8]>,
    infos: Vec<Info<'a>>,
}

fn pkcs7(d: &[u8]) -> Option<Pkcs7<'_>> {
    let ((_, ci, _), _) = tlv(d)?;
    let ci = items(ci)?;
    let (oid, wrap) = (ci.first()?, ci.get(1)?);
    let sd = items(tlv(wrap.1)?.0.1)?;
    let [_, _, content_info, rest @ ..] = &sd[..] else {
        return None;
    };
    let content_info = items(content_info.1)?;
    let content = content_info.get(1).and_then(|c| Some(tlv(c.1)?.0.1));
    let (certs, rest): (Vec<&[u8]>, _) = match rest {
        [c, r @ ..] if c.0 == 0xA0 => (
            items(c.1)?
                .iter()
                .filter(|t| t.0 == 0x30)
                .map(|t| t.2)
                .collect(),
            r,
        ),
        r => (Vec::new(), r),
    };
    let signers = match rest {
        [c, s, ..] if c.0 == 0xA1 => s,
        [s, ..] => s,
        [] => return None,
    };
    let infos = items(signers.1)?
        .iter()
        .map(info)
        .collect::<Option<Vec<_>>>()?;
    let valid = ci.len() == 2 && oid.1 == SIGNED_DATA && certs.iter().all(|c| cert(c).is_some());
    valid.then_some(Pkcs7 {
        content_oid: content_info.first()?.1,
        content,
        certs,
        infos,
    })
}

enum Key<'a> {
    Rsa(BigUint, BigUint),
    Ec(u16, &'a [u8]),
}

fn key(spki: &[u8]) -> Option<Key<'_>> {
    let parts = items(spki)?;
    let alg = items(parts.first()?.1)?;
    let bits = parts.get(1)?.1.get(1..)?;
    match alg.first()?.1 {
        [0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01] => {
            let k = items(tlv(bits)?.0.1)?;
            let big = |i: usize| k.get(i).map(|t| BigUint::from_bytes_be(t.1));
            Some(Key::Rsa(big(0)?, big(1)?))
        }
        [0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01] => match alg.get(1)?.1 {
            [0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07] => Some(Key::Ec(256, bits)),
            [0x2B, 0x81, 0x04, 0x00, 0x22] => Some(Key::Ec(384, bits)),
            [0x2B, 0x81, 0x04, 0x00, 0x23] => Some(Key::Ec(521, bits)),
            _ => None,
        },
        _ => None,
    }
}

macro_rules! ecdsa {
    ($curve:ident, $point:expr, $sig:expr, $hash:expr) => {{
        use $curve::ecdsa::{Signature, VerifyingKey, signature::hazmat::PrehashVerifier};
        let key = VerifyingKey::from_sec1_bytes($point).map_err(|_| Fail::Skip)?;
        let sig = Signature::from_der($sig).map_err(|_| Fail::Skip)?;
        key.verify_prehash($hash, &sig).is_ok()
    }};
}

/// Whether `sig` is a valid signature of `data` by `key` under the algorithm `enc` names (`Err(Skip)` when JDK 11
/// could not run it at all: another key type, a signature of the wrong length or shape).
fn verify_sig(key: &Key, enc: &[u8], dg: Dg, data: &[u8], sig: &[u8]) -> Result<bool, Fail> {
    let h = dg.hash(data);
    let rsa = enc.starts_with(&[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01])
        && enc.last() != Some(&0x0A);
    match key {
        Key::Rsa(n, e) if rsa => {
            let len = usize::try_from(n.bits().div_ceil(8)).unwrap_or(0);
            if sig.len() != len {
                return Err(Fail::Skip);
            }
            let s = BigUint::from_bytes_be(sig);
            if s >= *n {
                return Ok(false);
            }
            let m = s.modpow(e, n).to_bytes_be();
            let em = [vec![0; len - m.len().min(len)], m].concat();
            let Some(sep) = em.get(2..).and_then(|t| t.iter().position(|&b| b != 0xFF)) else {
                return Ok(false);
            };
            if em[..2] != [0, 1] || sep < 8 || em[2 + sep] != 0 {
                return Ok(false);
            }
            let hit = (|| {
                let ((_, body, _), rest) = tlv(&em[3 + sep..])?;
                let p = items(body)?;
                let a = items(p.first()?.1)?;
                let same = Dg::by_oid(a.first()?.1) == Some(dg);
                (rest.is_empty() && same && a.get(1).is_none_or(|x| x.0 == 5)).then_some(())?;
                Some(p.get(1)?.1 == h.as_slice())
            })();
            Ok(hit.unwrap_or(false))
        }
        Key::Ec(curve, point) if enc.starts_with(&[0x2A, 0x86, 0x48, 0xCE, 0x3D]) => {
            Ok(match curve {
                256 => ecdsa!(p256, point, sig, &h),
                384 => ecdsa!(p384, point, sig, &h),
                _ => ecdsa!(p521, point, sig, &h),
            })
        }
        _ => Err(Fail::Skip),
    }
}

fn trim0(b: &[u8]) -> &[u8] {
    &b[b.iter().take_while(|&&x| x == 0).count()..]
}

/// (issuer, subject) of a certificate.
fn names(der: &[u8]) -> (&[u8], &[u8]) {
    cert(der).map_or_else(Default::default, |c| (c[1], c[2]))
}

type Chain = Vec<Vec<u8>>;

impl Pkcs7<'_> {
    /// `PKCS7.verify`: the signer infos whose signature over `data` holds, with their certificates.
    fn verify(&self, data: &[u8]) -> Result<Vec<(usize, usize)>, Fail> {
        let mut ok = Vec::new();
        for (i, info) in self.infos.iter().enumerate() {
            if let Some(c) = self.verify_info(info, data)? {
                ok.push((i, c));
            }
        }
        Ok(ok)
    }

    /// `SignerInfo.verify`: `Ok(None)` is the JDK's `null` (a signature that does not hold).
    fn verify_info(&self, info: &Info, data: &[u8]) -> Result<Option<usize>, Fail> {
        let dg = Dg::by_oid(info.digest);
        let signed = match info.attrs {
            None if self.content_oid != DATA || matches!(tlv(data), Some(((0x31, ..), []))) => {
                return Err(Fail::Skip);
            }
            None => data.to_vec(),
            Some(a) => {
                let mut seen = Vec::new();
                for it in items(tlv(a).ok_or(Fail::Skip)?.0.1).ok_or(Fail::Skip)? {
                    let oid = items(it.1)
                        .and_then(|v| Some(v.first()?.1))
                        .ok_or(Fail::Skip)?;
                    if seen.contains(&oid) {
                        return Err(Fail::Skip);
                    }
                    seen.push(oid);
                }
                let (Some(ct), Some(md)) = (attr(a, CONTENT_TYPE), attr(a, MESSAGE_DIGEST)) else {
                    return Err(Fail::Skip);
                };
                if ct != self.content_oid || dg.ok_or(Fail::Skip)?.hash(data) != md {
                    return Ok(None);
                }
                [&[0x31][..], &a[1..]].concat()
            }
        };
        let matches = |c: &[&[u8]; 4]| trim0(c[0]) == trim0(info.serial) && c[1] == info.issuer;
        let Some(ci) = self
            .certs
            .iter()
            .filter_map(|c| cert(c))
            .position(|c| matches(&c))
        else {
            return Ok(None);
        };
        if !signer_cert_ok(self.certs[ci]) {
            return Err(Fail::Skip);
        }
        let spki = cert(self.certs[ci]).map_or(&[][..], |c| c[3]);
        let key = key(spki).ok_or(Fail::Skip)?;
        Ok(verify_sig(&key, info.enc, dg.ok_or(Fail::Skip)?, &signed, info.sig)?.then_some(ci))
    }

    /// `SignerInfo.getCertificateChain`: the signer's certificate, then the issuers found in the block's
    /// certificate set by walking subject to issuer.
    fn chain(&self, user: usize) -> Chain {
        let (mut issuer, subject) = names(self.certs[user]);
        let mut out = vec![self.certs[user].to_vec()];
        if issuer == subject {
            return out;
        }
        let (mut pool, mut start) = (self.certs.clone(), 0);
        while let Some(i) = (start..pool.len()).find(|&i| names(pool[i]).1 == issuer) {
            out.push(pool[i].to_vec());
            let (next, subject) = names(pool[i]);
            if next == subject {
                start = pool.len();
            } else {
                issuer = next;
                pool.swap(start, i);
                start += 1;
            }
        }
        out
    }

    /// `SignerInfo.verifyAlgorithms`: the digest, or the signer's key size, is disabled.
    fn weak(&self, info: usize, cert_index: usize) -> bool {
        let spki = cert(self.certs[cert_index]).map_or(&[][..], |c| c[3]);
        let small = matches!(key(spki), Some(Key::Rsa(n, _)) if n.bits() < 1024);
        small || Dg::by_oid(self.infos[info].digest).is_none_or(Dg::weak)
    }
}

// ------------------------------------------------------------------------------------------ JarVerifier

/// `JarVerifier`: which entries the signature files vouch for, and with which signers.
struct Verifier {
    man: Manifest,
    man_name: String,
    dig: Digester,
    sf_signers: HashMap<String, Vec<Chain>>,
    verified: HashMap<String, Vec<Chain>>,
    sf_data: HashMap<String, Vec<u8>>,
    pending: Vec<(String, Vec<u8>)>,
}

fn update(map: &mut HashMap<String, Vec<Chain>>, name: &str, new: &[Chain]) {
    let signers = map.entry(name.to_owned()).or_default();
    for chain in new {
        if !signers.contains(chain) {
            signers.push(chain.clone());
        }
    }
}

/// The iteration order of a `HashMap` holding `entries` (put in this order): by bucket of its final table,
/// then by insertion (`Manifest.entries` is one, and `SignatureFileVerifier` walks the signature file's).
fn hash_order(entries: &[(String, Attrs)]) -> Vec<&(String, Attrs)> {
    let mut cap = 16;
    while entries.len() * 4 > cap * 3 {
        cap *= 2;
    }
    let bucket = |name: &str| {
        let h = name
            .encode_utf16()
            .fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(i32::from(c)));
        let h = h as u32;
        ((h ^ h >> 16) as usize) & (cap - 1)
    };
    let mut ordered: Vec<_> = entries.iter().collect();
    ordered.sort_by_key(|(name, _)| bucket(name));
    ordered
}

impl Verifier {
    /// `JarFile.maybeInstantiateVerifier` and `initializeVerifier`: `None` when the jar is treated as
    /// unsigned; a `SecurityException` from a signature block ends the read.
    fn init(jar: &mut Jar) -> Result<Option<Verifier>, Fail> {
        let upper: Vec<String> = jar.names.iter().map(|n| n.to_uppercase()).collect();
        let in_meta = |n: &str| {
            n.len() > 9
                && !n.ends_with('/')
                && n.get(..9)
                    .is_some_and(|p| p.eq_ignore_ascii_case("META-INF/"))
        };
        let meta: Vec<usize> = (0..upper.len())
            .filter(|&i| in_meta(&jar.names[i]))
            .collect();
        let signing = |i: &usize| {
            [".SF", ".DSA", ".RSA", ".EC"]
                .iter()
                .any(|s| upper[*i].ends_with(s))
        };
        if !meta.iter().any(signing) {
            return Ok(None);
        }
        let exact = jar.names.iter().rposition(|n| n == MANIFEST);
        let Some(mi) = exact.or_else(|| meta.iter().copied().find(|&i| upper[i] == MANIFEST))
        else {
            return Ok(None);
        };
        let raw = jar.meta_bytes(mi)?;
        let man = read_manifest(&raw).map_err(|m| exc(IO, m))?;
        if meta.iter().filter(|&&i| upper[i] == MANIFEST).count() != 1 {
            return Ok(None);
        }
        let man_name = jar.names[mi].clone();
        let (sf_signers, verified, sf_data) = (HashMap::new(), HashMap::new(), HashMap::new());
        let mut v = Verifier {
            man,
            man_name,
            dig: Digester::new(raw),
            sf_signers,
            verified,
            sf_data,
            pending: Vec::new(),
        };
        for &i in meta.iter().filter(|&i| upper[*i] != MANIFEST && signing(i)) {
            match jar.meta_bytes(i) {
                Ok(b) if !b.is_empty() => v.meta(&upper[i], b)?,
                Err(Fail::Exc(..)) => return Ok(None),
                _ => {}
            }
        }
        let signed = !v.sf_signers.is_empty();
        if let Some(s) = v.sf_signers.remove(&v.man_name) {
            v.verified.insert(v.man_name.clone(), s);
        }
        Ok(signed.then_some(v))
    }

    /// `JarVerifier.processEntry` for a signature file or block.
    fn meta(&mut self, upper: &str, bytes: Vec<u8>) -> Result<(), Fail> {
        if let Some(stem) = upper.strip_suffix(".SF") {
            self.sf_data.insert(stem.to_owned(), bytes.clone());
            let pending = self.pending.iter().filter(|p| p.0 == stem);
            let blocks: Vec<_> = pending.map(|p| p.1.clone()).collect();
            return blocks
                .iter()
                .try_for_each(|b| self.process(stem, b, &bytes));
        }
        let stem = &upper[..upper.rfind('.').unwrap_or(upper.len())];
        let Some(content) = pkcs7(&bytes).map(|p| p.content.map(<[u8]>::to_vec)) else {
            return Ok(());
        };
        match content.or_else(|| self.sf_data.get(stem).cloned()) {
            Some(sf) => self.process(stem, &bytes, &sf),
            None => {
                self.pending.push((stem.to_owned(), bytes));
                Ok(())
            }
        }
    }

    /// `SignatureFileVerifier.process`: a block the verifier cannot use is ignored.
    fn process(&mut self, name: &str, block: &[u8], sf_bytes: &[u8]) -> Result<(), Fail> {
        match self.process_block(name, block, sf_bytes) {
            Err(Fail::Skip) => Ok(()),
            result => result,
        }
    }

    /// `SignatureFileVerifier.process`: the signature of the block over the signature file, the manifest
    /// digests in the file, and the signers it adds to every entry whose section digest holds.
    fn process_block(&mut self, name: &str, block: &[u8], sf_bytes: &[u8]) -> Result<(), Fail> {
        let p7 = pkcs7(block).ok_or(Fail::Skip)?;
        let sf = read_manifest(sf_bytes).map_err(|_| Fail::Skip)?;
        let version = sf
            .main
            .0
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("Signature-Version"));
        if !version.is_some_and(|(_, v)| v.eq_ignore_ascii_case("1.0")) {
            return Ok(());
        }
        let infos = p7.verify(sf_bytes)?;
        if infos.is_empty() {
            return Err(exc(
                SEC,
                format!("cannot verify signature block file {name}"),
            ));
        }
        if infos.iter().any(|&(i, c)| p7.weak(i, c)) {
            return Err(Fail::Skip);
        }
        let signers: Vec<Chain> = infos.iter().map(|&(_, c)| p7.chain(c)).collect();
        let hashes = sf.main.digests("-DIGEST-MANIFEST");
        if !hashes.is_empty() && hashes.iter().all(|h| h.1.is_some_and(Dg::weak)) {
            return Err(Fail::Skip);
        }
        let strong = |dg: &Option<Dg>| dg.filter(|d| !d.weak());
        let whole = hashes
            .iter()
            .any(|(_, dg, want)| strong(dg).is_some_and(|d| d.hash(&self.dig.raw) == *want));
        if !whole {
            let attrs = sf.main.digests("-DIGEST-MANIFEST-MAIN-ATTRIBUTES");
            let usable: Vec<_> = attrs
                .iter()
                .filter_map(|(_, dg, want)| Some((strong(dg)?, want)))
                .collect();
            if !attrs.is_empty() && usable.is_empty() {
                return Err(Fail::Skip);
            }
            if !usable.is_empty() {
                let main = self.dig.bytes(&[self.dig.main.ok_or(Fail::Skip)?], false);
                if usable.iter().any(|(d, want)| d.hash(&main) != **want) {
                    return Err(exc(
                        SEC,
                        "Invalid signature file digest for Manifest main attributes",
                    ));
                }
            }
        }
        let mut workaround = false;
        for (section, attrs) in hash_order(&sf.entries) {
            if whole || self.section_ok(section, attrs, &mut workaround)? {
                let n = section.strip_prefix("./").unwrap_or(section);
                update(
                    &mut self.sf_signers,
                    n.strip_prefix('/').unwrap_or(n),
                    &signers,
                );
            }
        }
        let man_name = self.man_name.clone();
        update(&mut self.sf_signers, &man_name, &signers);
        Ok(())
    }

    /// `SignatureFileVerifier.verifySection`: the digests of a signature file section against the manifest's.
    fn section_ok(&self, name: &str, attrs: &Attrs, workaround: &mut bool) -> Result<bool, Fail> {
        let main = self
            .dig
            .main
            .filter(|_| name == "Manifest-Main-Attributes")
            .map(|m| vec![m]);
        let Some(sections) = self.dig.sections.get(name).cloned().or(main) else {
            return Err(exc(
                SEC,
                format!("no manifest section for signature file entry {name}"),
            ));
        };
        let digests = attrs.digests("-DIGEST");
        if !digests.is_empty() && digests.iter().all(|d| d.1.is_some_and(Dg::weak)) {
            return Err(Fail::Skip);
        }
        let mut verified = false;
        for (alg, dg, want) in &digests {
            let Some(dg) = dg.filter(|d| !d.weak()) else {
                continue;
            };
            let mut ok = dg.hash(&self.dig.bytes(&sections, *workaround)) == *want;
            if !ok && !*workaround && dg.hash(&self.dig.bytes(&sections, true)) == *want {
                (*workaround, ok) = (true, true);
            }
            if !ok {
                return Err(exc(
                    SEC,
                    format!("invalid {alg} signature file digest for {name}"),
                ));
            }
            verified = true;
        }
        Ok(verified)
    }

    /// `VerifierStream` and `getCertificates` for one entry read in full: its digests against the manifest,
    /// and the certificates of the signers that vouch for it.
    fn check(
        &mut self,
        raw: &str,
        data: &mut Vec<u8>,
        declared: u64,
    ) -> Result<Option<Vec<Vec<u8>>>, Fail> {
        data.truncate(usize::try_from(declared).unwrap_or(usize::MAX));
        let name = raw.strip_prefix("./").unwrap_or(raw);
        let name = name.strip_prefix('/').unwrap_or(name);
        if !name.eq_ignore_ascii_case(MANIFEST)
            && (self.sf_signers.contains_key(name) || self.verified.contains_key(name))
        {
            let index = &self.man.index;
            let attrs = index
                .get(name)
                .or_else(|| index.get(&format!("./{name}")))
                .or_else(|| index.get(&format!("/{name}")));
            let digests =
                attrs.map_or_else(Vec::new, |&i| self.man.entries[i].1.digests("-DIGEST"));
            let digests: Vec<_> = digests
                .into_iter()
                .filter_map(|(alg, dg, want)| Some((alg, dg?, want)))
                .collect();
            if digests.is_empty() {
                return Err(exc(SEC, format!("digest missing for {name}")));
            }
            for (alg, dg, want) in digests.iter().filter(|(_, dg, _)| !dg.weak()) {
                if dg.hash(data) != *want {
                    return Err(exc(SEC, format!("{alg} digest error for {name}")));
                }
            }
            if digests.iter().any(|(_, dg, _)| !dg.weak())
                && let Some(s) = self.sf_signers.remove(name)
            {
                self.verified.insert(name.to_owned(), s);
            }
        }
        Ok(self
            .verified
            .get(name)
            .map(|signers| signers.iter().flatten().cloned().collect()))
    }
}

// ------------------------------------------------------------------------------------------ the seam

/// `SeamJson.escapeString`: `"` and `\` escaped, every UTF-16 unit outside `0x20..=0x7E` as `\uXXXX`.
fn esc(s: &str) -> String {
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

/// `SeamHttpServer.isValidScript`.
fn valid_script(v: &Value) -> bool {
    let headers = |h: &Value| {
        h.as_object()
            .is_some_and(|o| o.values().all(Value::is_string))
    };
    let text = |b: &Value| b.is_null() || b.is_string();
    let encoded = |b: &Value| b.is_null() || b.as_str().is_some_and(|s| B64.decode(s).is_ok());
    let route = |r: &Value| {
        r.is_object()
            && r.get("path").is_none_or(Value::is_string)
            && r.get("status").is_none_or(Value::is_number)
            && r.get("headers").is_none_or(headers)
            && r.get("bodyBase64").is_none_or(encoded)
            && r.get("body").is_none_or(text)
    };
    v.is_object()
        && v.get("refuse").is_none_or(Value::is_boolean)
        && v.get("routes")
            .is_none_or(|a| a.as_array().is_some_and(|a| a.iter().all(route)))
}

/// The seed: whether the repository folder exists, and the jars written into it.
fn seed(v: &Value) -> Result<(bool, ClassList), &'static str> {
    let o = v.as_object().ok_or("seed")?;
    let exists = o.get("dirExists").is_none_or(|d| *d == Value::Bool(true));
    let list = match o.get("jars") {
        None => &[][..],
        Some(Value::Array(a)) => a,
        Some(_) => return Err("seed"),
    };
    let jars = list.iter().map(|jar| {
        let name = jar.get("name").and_then(Value::as_str);
        let name = name
            .filter(|n| !n.is_empty() && !n.contains(['/', '\\']) && !n.contains(".."))
            .ok_or("seed")?;
        let body = match jar.get("bodyBase64") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::String(s)) => B64.decode(s).map_err(|_| "base64")?,
            Some(_) => return Err("seed"),
        };
        Ok((name.to_owned(), body))
    });
    Ok((exists, jars.collect::<Result<_, _>>()?))
}

/// `SeamHttpServer.handle`: the first route whose path is the request's, else a 404.
fn respond(mut stream: TcpStream, routes: &[Value], base: &str) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let (mut request, mut chunk) = (Vec::new(), [0u8; 1024]);
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut chunk) {
            Ok(n @ 1..) => request.extend_from_slice(&chunk[..n]),
            _ => return,
        }
    }
    let line = String::from_utf8_lossy(request.split(|&b| b == b'\n').next().unwrap_or_default());
    let path = line
        .split_whitespace()
        .nth(1)
        .and_then(|t| t.split('?').next())
        .unwrap_or("/");
    let route = routes
        .iter()
        .find(|r| r["path"].as_str().unwrap_or("/") == path);
    let text = |s: &str| s.replace("{BASE}", base);
    let status = route.map_or(404, |r| r["status"].as_f64().map_or(200, |f| f as i32));
    let body = match route.map(|r| (r["bodyBase64"].as_str(), r["body"].as_str())) {
        None => b"not found".to_vec(),
        Some((Some(b64), _)) => B64.decode(b64).unwrap_or_default(),
        Some((None, Some(s))) => text(s).into_bytes(),
        Some(_) => Vec::new(),
    };
    let mut head = format!("HTTP/1.1 {status} -\r\nConnection: close\r\n");
    let headers = route.and_then(|r| r["headers"].as_object());
    for (name, value) in headers.into_iter().flatten() {
        head += &format!("{name}: {}\r\n", text(value.as_str().unwrap_or_default()));
    }
    let bodiless = body.is_empty() && matches!(status, 204 | 304);
    if !bodiless {
        head += &format!("Content-Length: {}\r\n", body.len());
    }
    let mut reply = format!("{head}\r\n").into_bytes();
    reply.extend_from_slice(if bodiless { &[] } else { &body });
    let _ = stream.write_all(&reply);
}

/// `SeamJson.toJson` for the document the seam returns.
fn dump(v: &Value) -> String {
    let join = |items: Vec<String>| items.join(",");
    match v {
        Value::String(s) => esc(s),
        Value::Array(a) => format!("[{}]", join(a.iter().map(dump).collect())),
        Value::Object(o) => {
            let pair = |(k, v): (&String, &Value)| format!("{}:{}", esc(k), dump(v));
            format!("{{{}}}", join(o.iter().map(pair).collect()))
        }
        other => other.to_string(),
    }
}

/// Port of `loadScenario` (`src/main/java/com/tonic/seams/ArtifactLoaderSeam.java:22`).
pub fn load_scenario(
    seed_jars_json: String,
    forced_version_or_empty: String,
    gamepack_script_json: String,
) -> Result<String, String> {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let invalid = |what: &str| Ok(format!("{{\"invalidInput\":\"{what}\"}}"));
    let parsed = (
        serde_json::from_str::<Value>(&seed_jars_json),
        serde_json::from_str::<Value>(&gamepack_script_json),
    );
    let (Ok(seed_json), Ok(script)) = parsed else {
        return invalid("json");
    };
    if !valid_script(&script) {
        return invalid("json");
    }
    let (exists, jars) = match seed(&seed_json) {
        Ok(seed) => seed,
        Err(what) => return invalid(what),
    };
    let io = |e: std::io::Error| e.to_string();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let repo = std::env::temp_dir().join(format!("vitalite-al-{}-{count}", std::process::id()));
    fs::create_dir(&repo).map_err(io)?;
    let listener = TcpListener::bind("127.0.0.1:0").map_err(io)?;
    let addr = listener.local_addr().map_err(io)?;
    let listener = (script["refuse"].as_bool() != Some(true)).then_some(listener);
    if let Err(e) = jars
        .iter()
        .try_for_each(|(name, body)| fs::write(repo.join(name), body))
    {
        let _ = fs::remove_dir_all(&repo);
        return Err(e.to_string());
    }
    let names = list_jars(&repo).map(|jars| jars.into_iter().map(|j| j.0).collect::<Vec<_>>());
    if !exists {
        let _ = fs::remove_dir_all(&repo);
    }
    let (base, stop) = (format!("http://{addr}"), AtomicBool::new(false));
    let routes = script["routes"].as_array().map_or(&[][..], Vec::as_slice);
    let forced = (!forced_version_or_empty.is_empty()).then_some(forced_version_or_empty.as_str());
    let result = thread::scope(|s| {
        if let Some(l) = &listener {
            s.spawn(|| {
                l.incoming()
                    .flatten()
                    .take_while(|_| !stop.load(Ordering::Acquire))
                    .for_each(|c| respond(c, routes, &base))
            });
        }
        let loaded = load_artifact_maps(
            &repo,
            forced,
            &format!("{base}/bootstrap.json"),
            &base,
            None,
        );
        stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(addr);
        loaded
    });
    let _ = fs::remove_dir_all(&repo);
    let prefix = file_url_for_jar(&repo.join("x"));
    let norm = |s: &str| {
        let s = s.replace(&base, "http://127.0.0.1:<PORT>");
        s.replace(prefix.trim_end_matches('x'), "file:/<REPO>/")
            .replace(&*repo.to_string_lossy(), "<REPO>")
    };
    let hex = |b: &[u8]| b.iter().fold(String::new(), |s, x| s + &format!("{x:02x}"));
    let sha = |b: &[u8]| hex(&Sha256::digest(b));
    let map = |items: &[(String, Vec<u8>)]| {
        items
            .iter()
            .map(|(k, v)| (k.as_str(), sha(v)))
            .collect::<Value>()
    };
    let (stderr, mut doc) = match &result {
        Ok(libs) => {
            let cert = |(class, url, ders): &Signed| json!({"class": class, "jarUrl": norm(url), "derSha256": ders.iter().map(|d| sha(d)).collect::<Vec<_>>()});
            let certs: Vec<_> = libs.certs.iter().map(cert).collect();
            let (rl, other, gp) = (map(&libs.runelite), map(&libs.other), map(&libs.gamepack));
            let names = names.unwrap_or_default();
            let doc = json!({"jarNames": names, "runelite": rl, "other": other, "gamepack": gp, "certs": certs, "hadJarReadErr": null, "error": null});
            (&libs.stderr, doc)
        }
        Err(e) => {
            let error = json!({"class": e.class, "message": e.message.as_deref().map(norm)});
            let doc = json!({"jarNames": null, "runelite": null, "other": null, "gamepack": null, "certs": null, "hadJarReadErr": null, "error": error}); // recorded-literal: ArtifactLoaderSeam.java:144 writes the same nulls
            (&e.stderr, doc)
        }
    };
    doc["hadJarReadErr"] = json!(
        stderr
            .iter()
            .any(|l| l.contains("Error reading JAR from URL:"))
    );
    Ok(dump(&doc))
}

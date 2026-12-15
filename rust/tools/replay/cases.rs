//! Shared replayer for rust-anything unit crates (plan, Phase 8 step 1).
//!
//! A crate's `tests/replay.rs` includes this file by path and hands [`replay`] its generated
//! `call_json` and its folder. Every case of the crate's `cases.jsonl` then runs through the
//! port in the crate's own process: no Java original, no JDK. The verdict is the one
//! `rust-anything diff` (5.3.1) gives the port, so the two pass and fail together while the gate
//! still runs. Both read the comparison settings the crate's `rust-anything.json` saves, and both
//! compare as its Java driver does:
//!
//! - A result is compared as canonical JSON: object key order counts (not with
//!   `ignore_key_order`) and an integer is never a float. A crate saved with a `float_tolerance`
//!   also passes when every number is within it, key order aside.
//! - A thrown error matches on its class and, for a crate recorded with `messages`, its text.
//!   The port answers with a `"Type: message"` string that the generated `RustAnythingError`
//!   turns into an exception; [`thrown`] repeats that mapping.
//! - A Rust panic never matches, and neither does a case that recorded a changed argument or
//!   printed output: a port has neither.
//!
//! The port is called through the JSON dispatcher, which is not the typed JNI bridge `diff`
//! uses: this proves the port's logic, and leaves that bridge to the façade's Java tests. Whether
//! the recording is still true of the original is not checked, there being no original here.
//! `known-failures.txt` and `known-diffs.jsonl` are not read: every recorded case has to match.
//!
//! The replay runs in an empty temporary folder, as the driver does, so an argument naming a
//! relative folder has it made there and not in the tree. [`replay`] changes its process's
//! working directory meanwhile: keep it the only test of its binary.

use serde_json::{Number, Value, json};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// What `rust-anything diff` reads from the crate's `rust-anything.json`.
struct Settings {
    float_tolerance: Option<f64>,
    ignore_key_order: bool,
    messages: bool,
}

impl Settings {
    fn load(crate_dir: &Path) -> Settings {
        let manifest = crate_dir.join("rust-anything.json");
        let text = std::fs::read_to_string(&manifest)
            .unwrap_or_else(|error| panic!("{}: {error}", manifest.display()));
        let root: Value = serde_json::from_str(&text)
            .unwrap_or_else(|error| panic!("{}: {error}", manifest.display()));
        Settings {
            float_tolerance: root.get("float_tolerance").and_then(Value::as_f64),
            ignore_key_order: flag(&root, "ignore_key_order"),
            messages: flag(&root, "messages"),
        }
    }
}

fn flag(manifest: &Value, key: &str) -> bool {
    manifest.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// Replays every case of `<crate_dir>/cases.jsonl` through `call_json`, as `rust-anything diff`
/// does, and panics naming the cases the port does not reproduce.
pub fn replay(folder: impl AsRef<Path>, call_json: impl Fn(&str, &str) -> String) {
    let crate_dir = folder.as_ref();
    let settings = Settings::load(crate_dir);
    let cases = crate_dir.join("cases.jsonl");
    let text = std::fs::read_to_string(&cases)
        .unwrap_or_else(|error| panic!("{}: {error}", cases.display()));
    let scratch = Scratch::enter();
    let mut mismatches = Vec::new();
    let mut total = 0usize;
    // Split on `\n` alone, as the driver does: an argument may hold U+2028 or U+0085.
    for (index, line) in text
        .split('\n')
        .filter(|line| !line.trim().is_empty())
        .enumerate()
    {
        let number = index + 1;
        let malformed = |what: String| -> ! { panic!("{} line {number}: {what}", cases.display()) };
        let case: Value =
            serde_json::from_str(line).unwrap_or_else(|error| malformed(error.to_string()));
        let name = case["fn"]
            .as_str()
            .unwrap_or_else(|| malformed("no fn".to_owned()));
        let answer = serde_json::from_str(&call_json(name, &case["args"].to_string()))
            .unwrap_or(Value::Null);
        total += 1;
        if !same(&case, &answer, &settings) {
            mismatches.push(format!(
                "  line {number} `{name}` ({}): expected {}, got {}",
                brief(&case["args"]),
                recorded(&case),
                answered(&answer),
            ));
        }
    }
    drop(scratch);
    assert!(
        mismatches.is_empty(),
        "{} of {total} recorded cases mismatch in {}:\n{}",
        mismatches.len(),
        crate_dir.display(),
        mismatches
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n"),
    );
}

/// The empty temporary folder the diff driver runs in, removed on the way out.
struct Scratch {
    previous: PathBuf,
    folder: PathBuf,
}

impl Scratch {
    fn enter() -> Scratch {
        let folder =
            std::env::temp_dir().join(format!("rust-anything-replay-{}", std::process::id()));
        let previous = std::env::current_dir()
            .unwrap_or_else(|error| panic!("the working directory: {error}"));
        std::fs::create_dir_all(&folder)
            .unwrap_or_else(|error| panic!("{}: {error}", folder.display()));
        std::env::set_current_dir(&folder)
            .unwrap_or_else(|error| panic!("{}: {error}", folder.display()));
        Scratch { previous, folder }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Windows keeps a folder open while it is the working directory.
        let _ = std::env::set_current_dir(&self.previous);
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// `RustAnythingDriver.same`, on one case and the port's answer.
fn same(case: &Value, answer: &Value, settings: &Settings) -> bool {
    let has = |value: &Value, key: &str| value.get(key).is_some();
    let effects_same = !has(case, "post") || !(has(case, "args_after") || has(case, "stdout"));
    if !effects_same {
        return false;
    }
    if has(case, "error") {
        let Some(error) = answer.get("error").and_then(Value::as_str) else {
            return false;
        };
        let (class, message) = thrown(error);
        return class == word(&case["error_type"])
            && (!settings.messages || message == word(&case["error"]));
    }
    if !(has(case, "ok") && has(answer, "ok")) {
        return false;
    }
    let (expected, actual) = (&case["ok"], &answer["ok"]);
    exact(expected, actual, settings.ignore_key_order)
        || settings
            .float_tolerance
            .is_some_and(|tolerance| close(expected, actual, tolerance))
}

/// A recorded text, as the driver's `String.valueOf` reads it: absent is `"null"`.
fn word(value: &Value) -> String {
    value.as_str().unwrap_or("null").to_owned()
}

/// The exception the generated `RustAnythingError` throws for a port's error string: the simple
/// name of its class and its message. `"Type: message"` is that exception, a bare resolvable
/// `"Type"` the same with no message, and anything else a `RuntimeException` of the whole string.
fn thrown(error: &str) -> (String, String) {
    match error.split_once(": ") {
        Some((kind, message)) if is_type_name(kind) => make(kind, message),
        _ if !error.contains(": ") && is_type_name(error) && resolves(error) => make(error, "null"),
        _ => ("RuntimeException".to_owned(), error.to_owned()),
    }
}

/// `make`: a type the JVM knows is thrown with the message; any other becomes a
/// `RuntimeException` that carries the whole string.
fn make(kind: &str, message: &str) -> (String, String) {
    if resolves(kind) {
        let simple = kind.rsplit('.').next().unwrap_or(kind);
        (simple.to_owned(), message.to_owned())
    } else {
        ("RuntimeException".to_owned(), format!("{kind}: {message}"))
    }
}

/// `isTypeName`: a Java identifier with dots and dollar signs, starting with a letter.
fn is_type_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '$'))
}

/// For each package the generated `RustAnythingError` looks a class name up under, after the name
/// itself: the `Throwable` classes directly in it that the JDK builds from a message alone and
/// keeps the message of. A class the table does not list is thrown as a `RuntimeException`
/// carrying the whole string, as the bridge throws the abstract ones; that is stricter than the
/// bridge for the few that keep their class but rewrite the message (the formatter, regex and
/// path exceptions). Measured by loading each through the generated `RustAnythingError` on the
/// JDK the recordings were made with, Temurin 11.0.32.1.
#[rustfmt::skip]
const BUILDABLE: [(&str, &[&str]); 9] = [
    ("java.io", &[
        "CharConversionException",
        "EOFException",
        "FileNotFoundException",
        "IOError",
        "IOException",
        "InterruptedIOException",
        "InvalidClassException",
        "InvalidObjectException",
        "NotActiveException",
        "NotSerializableException",
        "OptionalDataException",
        "StreamCorruptedException",
        "SyncFailedException",
        "UTFDataFormatException",
        "UncheckedIOException",
        "UnsupportedEncodingException",
        "WriteAbortedException",
    ]),
    ("java.lang", &[
        "AbstractMethodError",
        "ArithmeticException",
        "ArrayIndexOutOfBoundsException",
        "ArrayStoreException",
        "AssertionError",
        "BootstrapMethodError",
        "ClassCastException",
        "ClassCircularityError",
        "ClassFormatError",
        "ClassNotFoundException",
        "CloneNotSupportedException",
        "EnumConstantNotPresentException",
        "Error",
        "Exception",
        "ExceptionInInitializerError",
        "IllegalAccessError",
        "IllegalAccessException",
        "IllegalArgumentException",
        "IllegalCallerException",
        "IllegalMonitorStateException",
        "IllegalStateException",
        "IllegalThreadStateException",
        "IncompatibleClassChangeError",
        "IndexOutOfBoundsException",
        "InstantiationError",
        "InstantiationException",
        "InternalError",
        "InterruptedException",
        "LayerInstantiationException",
        "LinkageError",
        "NegativeArraySizeException",
        "NoClassDefFoundError",
        "NoSuchFieldError",
        "NoSuchFieldException",
        "NoSuchMethodError",
        "NoSuchMethodException",
        "NullPointerException",
        "NumberFormatException",
        "OutOfMemoryError",
        "ReflectiveOperationException",
        "RuntimeException",
        "SecurityException",
        "StackOverflowError",
        "StringIndexOutOfBoundsException",
        "ThreadDeath",
        "Throwable",
        "TypeNotPresentException",
        "UnknownError",
        "UnsatisfiedLinkError",
        "UnsupportedClassVersionError",
        "UnsupportedOperationException",
        "VerifyError",
    ]),
    ("java.nio.file", &[
        "AccessDeniedException",
        "AtomicMoveNotSupportedException",
        "ClosedDirectoryStreamException",
        "ClosedFileSystemException",
        "ClosedWatchServiceException",
        "DirectoryIteratorException",
        "DirectoryNotEmptyException",
        "FileAlreadyExistsException",
        "FileSystemAlreadyExistsException",
        "FileSystemException",
        "FileSystemLoopException",
        "FileSystemNotFoundException",
        "NoSuchFileException",
        "NotDirectoryException",
        "NotLinkException",
        "ProviderMismatchException",
        "ProviderNotFoundException",
        "ReadOnlyFileSystemException",
    ]),
    ("java.text", &["ParseException"]),
    ("java.time", &["DateTimeException"]),
    ("java.time.format", &["DateTimeParseException"]),
    ("java.util", &[
        "ConcurrentModificationException",
        "EmptyStackException",
        "FormatterClosedException",
        "IllegalFormatException",
        "IllformedLocaleException",
        "InputMismatchException",
        "InvalidPropertiesFormatException",
        "MissingFormatWidthException",
        "MissingResourceException",
        "NoSuchElementException",
        "ServiceConfigurationError",
        "TooManyListenersException",
    ]),
    ("java.util.concurrent", &[
        "BrokenBarrierException",
        "CancellationException",
        "CompletionException",
        "ExecutionException",
        "RejectedExecutionException",
        "TimeoutException",
    ]),
    ("java.util.regex", &[]),
];

/// `resolve`: whether the bridge finds the type. A bare name is looked up under every package of
/// [`BUILDABLE`]. A qualified name of one of those packages is the class of that package or
/// nothing; one from anywhere else is taken as found, the JDK and the classpath deciding that
/// where the bridge runs.
fn resolves(kind: &str) -> bool {
    match kind.rsplit_once('.') {
        None => BUILDABLE.iter().any(|(_, names)| names.contains(&kind)),
        Some((package, simple)) => BUILDABLE
            .iter()
            .find(|(name, _)| *name == package)
            .is_none_or(|(_, names)| names.contains(&simple)),
    }
}

/// The driver's `canonical(a).equals(canonical(b))`: object key order (sorted when the crate
/// ignores it), an integer never a float.
fn exact(expected: &Value, actual: &Value, sort_keys: bool) -> bool {
    let actual = written(actual);
    match (expected, actual) {
        (Value::Number(a), Value::Number(b)) => numeric(a) == numeric(b),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| exact(x, y, sort_keys))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && (sort_keys || a.keys().eq(b.keys()))
                && a.iter()
                    .all(|(key, x)| b.get(key).is_some_and(|y| exact(x, y, sort_keys)))
        }
        _ => expected == actual,
    }
}

/// `tolerance::values_close` with key order ignored, which is how a Java crate has it: every
/// number within `tolerance`, everything else equal.
fn close(expected: &Value, actual: &Value, tolerance: f64) -> bool {
    let actual = written(actual);
    if let (Some(x), Some(y)) = (as_float(expected), as_float(actual)) {
        return near(x, y, tolerance);
    }
    match (expected, actual) {
        (Value::Number(a), Value::Number(b)) => {
            if numeric(a) == numeric(b) {
                return true;
            }
            // Two integers, or the same value written `3` and `3.0`, are a difference.
            if !a.is_f64() && !b.is_f64() {
                return false;
            }
            match (a.as_f64(), b.as_f64()) {
                (Some(x), Some(y)) => x != y && near(x, y, tolerance),
                _ => false,
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| close(x, y, tolerance))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, x)| b.get(key).is_some_and(|y| close(x, y, tolerance)))
        }
        _ => expected == actual,
    }
}

/// `near`: the difference is at most `tolerance` of the larger magnitude, of at least 1.
fn near(expected: f64, actual: f64, tolerance: f64) -> bool {
    (expected - actual).abs() <= tolerance * expected.abs().max(actual.abs()).max(1.0)
}

/// `as_float`: the float a JSON number holds.
fn as_float(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) if n.is_f64() => n.as_f64(),
        _ => None,
    }
}

/// A number as canonical JSON writes it: an integer by its value, a float by its bits.
fn numeric(number: &Number) -> Numeric {
    if number.is_i64() {
        Numeric::Int(i128::from(number.as_i64().unwrap_or(0)))
    } else if number.is_u64() {
        Numeric::Int(i128::from(number.as_u64().unwrap_or(0)))
    } else if let Some(x) = number.as_f64() {
        Numeric::Float(x.to_bits())
    } else {
        Numeric::Other(number.to_string())
    }
}

#[derive(PartialEq, Eq)]
enum Numeric {
    Int(i128),
    Float(u64),
    Other(String),
}

/// A port's value as the driver writes it back to JSON, where `-0.0` is the `{"$num": "-0"}`
/// marker the recording holds, as it is for NaN and the infinities. Everything else is itself.
fn written(value: &Value) -> &Value {
    static NEGATIVE_ZERO: OnceLock<Value> = OnceLock::new();
    match value {
        Value::Number(n) if n.as_f64().is_some_and(|x| x == 0.0 && x.is_sign_negative()) => {
            NEGATIVE_ZERO.get_or_init(|| json!({"$num": "-0"}))
        }
        _ => value,
    }
}

/// A value on one line, cut to 160 characters.
fn brief(value: &Value) -> String {
    let text = value.to_string();
    let mut characters = text.chars();
    let mut brief: String = characters.by_ref().take(160).collect();
    if characters.next().is_some() {
        brief.push('…');
    }
    brief
}

/// What the recording holds for a case: its result, or the exception and its class.
fn recorded(case: &Value) -> String {
    if case.get("error").is_some() {
        format!("{}: {}", word(&case["error_type"]), brief(&case["error"]))
    } else {
        brief(&case["ok"])
    }
}

/// What the port answered, with the class its error string throws.
fn answered(answer: &Value) -> String {
    if let Some(error) = answer.get("error").and_then(Value::as_str) {
        let (class, message) = thrown(error);
        return format!("{class}: {}", brief(&Value::String(message)));
    }
    if answer.get("panic").is_some() {
        return format!("Rust panic: {}", brief(&answer["panic"]));
    }
    brief(&answer["ok"])
}

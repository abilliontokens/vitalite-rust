//! The shared files of the pathfinder's maps (`<name>-<key>.bin` under `~/.runelite/vitalite/pathfinder`), opened
//! for a native map: `shared-map-file-rs` maps the file, building it first when no client has yet, from the payload
//! the unit that owns the map makes of the walker resource.
//!
//! Java keys the file and opens it at most twice. The first open names no resource: a complete file is mapped and its
//! handle returned; otherwise nothing is built, written or swept and the answer is "none" (handle 0). Only then does
//! Java locate the resource, the jar file it is an entry of (the walker's classes come from one at run time) or its
//! bytes, and open again, which builds the file. A complete file is thus mapped without Java having looked for the
//! resource, or Rust having read it.

use crate::transfer::copy_primitive_array;
use jni::objects::{JByteArray, JString};
use jni::strings::JNIString;
use jni::sys::jlong;
use jni::{Env, jni_str};
use memmap2::Mmap;
use shared_map_file_rs::port::{HEADER_LEN, open_shared_mmap};
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// The most a jar entry's claimed size makes the buffer for its bytes reserve before they are read.
const MAX_RESERVED: usize = 1 << 28;

/// A Java exception to throw: its class, dotted or slashed, and its message (`None` for a null message).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JavaException {
    class: String,
    message: Option<String>,
}

impl JavaException {
    pub(crate) fn new(class: impl Into<String>, message: Option<String>) -> Self {
        Self {
            class: class.into(),
            message,
        }
    }

    /// A `java.io.IOException`.
    pub(crate) fn io(message: impl Into<String>) -> Self {
        Self::new("java.io.IOException", Some(message.into()))
    }

    /// The exception a JNI call failed with, as `ThrowRuntimeExAndDefault` reports it.
    pub(crate) fn from_jni(error: &jni::errors::Error) -> Self {
        Self::new("java.lang.RuntimeException", Some(error.to_string()))
    }

    /// The exception `Throwable.toString()` wrote as `text`: `<class>: <message>`, or `<class>` for a null message.
    pub(crate) fn from_text(text: &str) -> Self {
        match text.split_once(": ") {
            Some((class, message)) => Self::new(class, Some(message.to_string())),
            None => Self::new(text, None),
        }
    }

    /// `Throwable.toString()`.
    fn text(&self) -> String {
        match &self.message {
            Some(message) => format!("{}: {message}", self.class),
            None => self.class.clone(),
        }
    }

    /// Throws it, unless an exception is already pending. A class the VM cannot find, or one that is no
    /// `Throwable`, is thrown as a `java.io.IOException` that holds the exception's whole text.
    pub(crate) fn throw(&self, env: &mut Env<'_>) {
        if env.exception_check() {
            return;
        }
        let name = JNIString::from(self.class.replace('.', "/"));
        match env.find_class(&name) {
            Ok(class) => {
                let _ = match &self.message {
                    Some(message) => env.throw_new(&class, JNIString::from(message.as_str())),
                    None => env.throw_new_void(&class),
                };
            }
            Err(_) => env.exception_clear(),
        }
        if !env.exception_check() {
            let _ = env.throw_new(
                jni_str!("java/io/IOException"),
                JNIString::from(self.text()),
            );
        }
    }
}

/// One of the maps: the file it is kept in and the walker resource it is built from.
pub(crate) struct MapFile {
    /// The file's name up to its key: `<name>-<key>.bin`.
    pub name: &'static str,
    /// The layout version of the file.
    pub format: i32,
    /// The resource's name next to `Walker`, which is also what `Missing walker resource <resource>` names.
    pub resource: &'static str,
}

impl MapFile {
    fn missing(&self) -> JavaException {
        JavaException::io(format!("Missing walker resource {}", self.resource))
    }
}

/// What Java says about the file to open.
pub(crate) struct Open<'a> {
    pub key_hex: &'a str,
    pub dir: &'a str,
    pub now_millis: i64,
    /// The jar file the resource is an entry of, if it is in one on disk.
    pub jar_path: Option<&'a str>,
}

/// The bytes of the walker resource, for a file that has to be built: the ones Java passed, else the entry of the
/// jar it named; `None` when it gave neither.
fn resource(
    file: &MapFile,
    jar_path: Option<&str>,
    java_bytes: impl FnOnce() -> Result<Option<Vec<u8>>, JavaException>,
) -> Result<Option<Vec<u8>>, JavaException> {
    if let Some(bytes) = java_bytes()? {
        return Ok(Some(bytes));
    }
    jar_path.map(|jar| jar_entry(jar, file)).transpose()
}

/// The resource as an entry of the jar file `jar`, next to `com.tonic.services.pathfinder.Walker`.
fn jar_entry(jar: &str, file: &MapFile) -> Result<Vec<u8>, JavaException> {
    let unreadable = |error: &dyn std::fmt::Display| JavaException::io(format!("{jar}: {error}"));
    let archive = File::open(jar).map_err(|e| unreadable(&e))?;
    let mut archive = zip::ZipArchive::new(archive).map_err(|e| unreadable(&e))?;
    let entry = format!("com/tonic/services/pathfinder/{}", file.resource);
    let mut entry = match archive.by_name(&entry) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => return Err(file.missing()),
        Err(error) => return Err(unreadable(&error)),
    };
    let mut bytes =
        Vec::with_capacity(usize::try_from(entry.size()).map_or(0, |n| n.min(MAX_RESERVED)));
    entry.read_to_end(&mut bytes).map_err(|e| unreadable(&e))?;
    Ok(bytes)
}

/// Opens the file of a map and returns its mapping: the whole file, header included, so the payload is
/// `&map[HEADER_LEN..]`. A complete file is mapped as it stands. Otherwise `build` makes the payload out of the
/// resource, the bytes Java passed or the entry of the jar it named, and `validate` refuses a payload the map
/// cannot be opened over; a failure of either is returned as it is, not wrapped. When Java passed neither,
/// nothing is built, validated or swept and the answer is `Ok(None)`: Java then finds the resource and opens
/// again. No file is written in that case; the folder of the files is created if it is missing, as
/// `open_shared_mmap` does before it asks for a payload.
pub(crate) fn open_mapped(
    file: &MapFile,
    open: &Open<'_>,
    java_bytes: impl FnOnce() -> Result<Option<Vec<u8>>, JavaException>,
    build: impl FnOnce(&[u8]) -> Result<Vec<u8>, JavaException>,
    validate: impl FnOnce(&[u8]) -> Result<(), JavaException>,
) -> Result<Option<Mmap>, JavaException> {
    let mut failure = None;
    let mut resource_wanted = false;
    let opened = open_shared_mmap(
        Path::new(open.dir),
        file.name,
        open.key_hex,
        file.format,
        open.now_millis,
        || {
            let built = match resource(file, open.jar_path, java_bytes) {
                Ok(Some(bytes)) => build(&bytes),
                Ok(None) => {
                    resource_wanted = true;
                    return Err(String::from("no resource was given"));
                }
                Err(exception) => Err(exception),
            };
            built.map_err(|exception| {
                let text = exception.text();
                failure = Some(exception);
                text
            })
        },
    );
    let map = match opened {
        Ok(map) => map,
        Err(_) if resource_wanted => return Ok(None),
        Err(text) => return Err(failure.unwrap_or_else(|| JavaException::io(text))),
    };
    validate(map.get(HEADER_LEN..).unwrap_or_default())?;
    Ok(Some(map))
}

/// The arguments of `openCollision` and `openObjects`.
pub(crate) struct Args<'a, 'local> {
    pub key_hex: &'a JString<'local>,
    pub dir: &'a JString<'local>,
    pub now_millis: jlong,
    pub jar_path: &'a JString<'local>,
    /// The resource, or null.
    pub bytes: &'a JByteArray<'local>,
}

/// [`open_mapped`] over the arguments of a native: the text is read at once, the resource bytes only if the
/// file has to be built and Java passed them. `None` when the file is not complete and Java passed no resource.
pub(crate) fn open_native<'local>(
    env: &Env<'local>,
    file: &MapFile,
    args: &Args<'_, 'local>,
    build: impl FnOnce(&[u8]) -> Result<Vec<u8>, JavaException>,
    validate: impl FnOnce(&[u8]) -> Result<(), JavaException>,
) -> Result<Option<Mmap>, JavaException> {
    let text = |string: &JString<'_>| {
        string
            .try_to_string(env)
            .map_err(|e| JavaException::from_jni(&e))
    };
    let key_hex = text(args.key_hex)?;
    let dir = text(args.dir)?;
    let jar_path = if args.jar_path.is_null() {
        None
    } else {
        Some(text(args.jar_path)?)
    };
    let open = Open {
        key_hex: &key_hex,
        dir: &dir,
        now_millis: args.now_millis,
        jar_path: jar_path.as_deref(),
    };
    open_mapped(file, &open, || java_bytes(env, args.bytes), build, validate)
}

/// The resource as the bytes of the Java array, if there is one.
fn java_bytes(env: &Env<'_>, array: &JByteArray<'_>) -> Result<Option<Vec<u8>>, JavaException> {
    if array.is_null() {
        return Ok(None);
    }
    let mut raw: Vec<i8> = Vec::new();
    copy_primitive_array(env, array, &mut raw).map_err(|e| JavaException::from_jni(&e))?;
    Ok(Some(raw.into_iter().map(|byte| byte as u8).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    const FILE: MapFile = MapFile {
        name: "testmap",
        format: 7,
        resource: "testmap.dat",
    };
    const KEY: &str = "abc123";

    /// A fresh folder under the system's temporary one, removed when dropped.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "vitalite-shared-map-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn dir(&self) -> &str {
            self.0.to_str().unwrap()
        }

        fn file(&self) -> PathBuf {
            self.0.join(format!("testmap-{KEY}.bin"))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn open_args<'a>(dir: &'a TempDir, jar_path: Option<&'a str>) -> Open<'a> {
        Open {
            key_hex: KEY,
            dir: dir.dir(),
            now_millis: 0,
            jar_path,
        }
    }

    fn no_bytes() -> Result<Option<Vec<u8>>, JavaException> {
        Ok(None)
    }

    fn jar_with(entry: &str, data: &[u8]) -> Vec<u8> {
        let mut jar = std::io::Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(&mut jar);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        writer.start_file(entry, options).unwrap();
        writer.write_all(data).unwrap();
        writer.finish().unwrap();
        jar.into_inner()
    }

    #[test]
    fn exception_text_splits_at_the_first_colon_and_space() {
        assert_eq!(
            JavaException::from_text(
                "java.io.IOException: Not a collision map (bad magic: 0x1234)"
            ),
            JavaException::new(
                "java.io.IOException",
                Some("Not a collision map (bad magic: 0x1234)".to_string())
            )
        );
        assert_eq!(
            JavaException::from_text("java.io.EOFException"),
            JavaException::new("java.io.EOFException", None)
        );
        assert_eq!(
            JavaException::from_text("java.lang.Exception: ")
                .message
                .as_deref(),
            Some("")
        );
        assert_eq!(
            JavaException::from_text("java.io.IOException: a: b").text(),
            "java.io.IOException: a: b"
        );
    }

    #[test]
    fn builds_the_file_from_the_bytes_java_passed() {
        let temp = TempDir::new();
        let map = open_mapped(
            &FILE,
            &open_args(&temp, None),
            || Ok(Some(vec![1, 2, 3])),
            |resource| {
                assert_eq!(resource, [1, 2, 3]);
                Ok(vec![9, 8, 7, 6])
            },
            |payload| {
                assert_eq!(payload, [9, 8, 7, 6]);
                Ok(())
            },
        )
        .unwrap()
        .expect("the file was built");
        // magic and layout version, little-endian, then the payload
        assert_eq!(&map[..], [0x46, 0x4D, 0x50, 0x56, 7, 0, 0, 0, 9, 8, 7, 6]);
        assert_eq!(std::fs::read(temp.file()).unwrap(), &map[..]);
    }

    #[test]
    fn reads_nothing_and_builds_nothing_when_the_file_is_complete() {
        let temp = TempDir::new();
        let mut complete = vec![0x46, 0x4D, 0x50, 0x56, 1, 0, 0, 0];
        complete.extend([5, 5, 5]);
        std::fs::write(temp.file(), &complete).unwrap();

        let touched = Cell::new(false);
        let map = open_mapped(
            &FILE,
            &open_args(&temp, Some("no/such/jar.jar")),
            || {
                touched.set(true);
                no_bytes()
            },
            |_| {
                touched.set(true);
                Ok(Vec::new())
            },
            |payload| {
                assert_eq!(payload, [5, 5, 5]);
                Ok(())
            },
        )
        .unwrap()
        .expect("a complete file is mapped");
        assert!(!touched.get());
        assert_eq!(&map[..], &complete[..]);
    }

    #[test]
    fn builds_from_the_jar_entry_next_to_walker() {
        let temp = TempDir::new();
        let jar = temp.0.join("walker.jar");
        std::fs::write(
            &jar,
            jar_with("com/tonic/services/pathfinder/testmap.dat", &[4, 5, 6]),
        )
        .unwrap();

        let map = open_mapped(
            &FILE,
            &open_args(&temp, jar.to_str()),
            no_bytes,
            |resource| Ok(resource.iter().map(|b| b + 1).collect()),
            |_| Ok(()),
        )
        .unwrap()
        .expect("the file was built from the jar entry");
        assert_eq!(&map[8..], [5, 6, 7]);
    }

    #[test]
    fn a_jar_without_the_entry_is_a_missing_resource() {
        let temp = TempDir::new();
        let jar = temp.0.join("walker.jar");
        std::fs::write(
            &jar,
            jar_with("com/tonic/services/pathfinder/other.dat", &[1]),
        )
        .unwrap();

        let error = open_mapped(
            &FILE,
            &open_args(&temp, jar.to_str()),
            no_bytes,
            |_| Ok(Vec::new()),
            |_| Ok(()),
        )
        .unwrap_err();
        assert_eq!(
            error,
            JavaException::io("Missing walker resource testmap.dat")
        );
        assert!(!temp.file().exists());
    }

    /// The names in the folder of a test, sorted.
    fn listing(temp: &TempDir) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&temp.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// An open with no resource, in a folder where nothing may be built or validated.
    fn open_asking(temp: &TempDir) -> Option<Mmap> {
        open_mapped(
            &FILE,
            &open_args(temp, None),
            no_bytes,
            |_| panic!("nothing is built without a resource"),
            |_| panic!("nothing is validated without a file"),
        )
        .unwrap()
    }

    #[test]
    fn no_resource_and_no_complete_file_answers_none_and_writes_and_sweeps_nothing() {
        let temp = TempDir::new();
        let stale = temp.0.join("testmap-stale.bin");
        std::fs::write(&stale, b"another key's file").unwrap();

        // no file at all
        assert!(open_asking(&temp).is_none());
        assert_eq!(listing(&temp), ["testmap-stale.bin"]);

        // a file shorter than the header, then one with another magic: neither is complete, neither is touched
        for content in [&b"FMP"[..], &[0u8; 12][..]] {
            std::fs::write(temp.file(), content).unwrap();
            assert!(open_asking(&temp).is_none());
            assert_eq!(std::fs::read(temp.file()).unwrap(), content);
            assert_eq!(
                listing(&temp),
                [
                    format!("testmap-{KEY}.bin"),
                    "testmap-stale.bin".to_string()
                ]
            );
        }
    }

    #[test]
    fn a_complete_file_is_mapped_without_a_resource_and_the_stale_files_are_swept() {
        let temp = TempDir::new();
        let mut complete = vec![0x46, 0x4D, 0x50, 0x56, 1, 0, 0, 0];
        complete.extend([5, 5, 5]);
        std::fs::write(temp.file(), &complete).unwrap();
        let stale = temp.0.join("testmap-stale.bin");
        std::fs::write(&stale, b"another key's file").unwrap();

        let map = open_mapped(
            &FILE,
            &open_args(&temp, None),
            no_bytes,
            |_| panic!("nothing is built from a complete file"),
            |payload| {
                assert_eq!(payload, [5, 5, 5]);
                Ok(())
            },
        )
        .unwrap()
        .expect("a complete file is mapped");
        assert_eq!(&map[..], &complete[..]);
        assert!(!stale.exists());
    }

    #[test]
    fn the_open_that_gets_the_resource_builds_what_the_one_without_it_asked_for() {
        let temp = TempDir::new();
        assert!(open_asking(&temp).is_none());
        assert!(!temp.file().exists());

        let built = open_mapped(
            &FILE,
            &open_args(&temp, None),
            || Ok(Some(vec![1, 2])),
            |resource| Ok(resource.iter().map(|byte| byte * 2).collect()),
            |_| Ok(()),
        )
        .unwrap()
        .expect("the resource was given");
        assert_eq!(&built[8..], [2, 4]);

        // from then on an open without a resource maps that file
        let again = open_mapped(
            &FILE,
            &open_args(&temp, None),
            no_bytes,
            |_| panic!("nothing is built from a complete file"),
            |_| Ok(()),
        )
        .unwrap()
        .expect("the file is complete now");
        assert_eq!(&again[..], &built[..]);
    }

    #[test]
    fn a_jar_that_is_not_a_zip_is_an_io_error_naming_it() {
        let temp = TempDir::new();
        let jar = temp.0.join("walker.jar");
        std::fs::write(&jar, b"not a zip").unwrap();
        let error = open_mapped(
            &FILE,
            &open_args(&temp, jar.to_str()),
            no_bytes,
            |_| Ok(Vec::new()),
            |_| Ok(()),
        )
        .unwrap_err();
        assert_eq!(error.class, "java.io.IOException");
        assert!(error.message.unwrap().starts_with(jar.to_str().unwrap()));
    }

    #[test]
    fn a_failed_build_keeps_its_exception_and_leaves_no_file() {
        let temp = TempDir::new();
        let error = open_mapped(
            &FILE,
            &open_args(&temp, None),
            || Ok(Some(vec![1])),
            |_| Err(JavaException::new("java.io.EOFException", None)),
            |_| Ok(()),
        )
        .unwrap_err();
        assert_eq!(error, JavaException::new("java.io.EOFException", None));
        assert!(!temp.file().exists());
    }

    #[test]
    fn a_payload_the_map_refuses_is_its_validation_error() {
        let temp = TempDir::new();
        let error = open_mapped(
            &FILE,
            &open_args(&temp, None),
            || Ok(Some(vec![1])),
            |_| Ok(vec![0xFF]),
            |_| {
                Err(JavaException::new(
                    "java.lang.IndexOutOfBoundsException",
                    None,
                ))
            },
        )
        .unwrap_err();
        assert_eq!(
            error,
            JavaException::new("java.lang.IndexOutOfBoundsException", None)
        );
    }

    #[test]
    fn a_folder_that_cannot_be_made_is_an_io_error() {
        let temp = TempDir::new();
        // a file where the folder should be
        let blocker = temp.0.join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let dir = blocker.join("pathfinder");
        let error = open_mapped(
            &FILE,
            &Open {
                key_hex: KEY,
                dir: dir.to_str().unwrap(),
                now_millis: 0,
                jar_path: None,
            },
            || Ok(Some(vec![1])),
            |_| Ok(vec![1]),
            |_| Ok(()),
        )
        .unwrap_err();
        assert_eq!(error.class, "java.io.IOException");
    }
}

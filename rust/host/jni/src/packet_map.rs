//! `com.tonic.nativebridge.NativePackets` (unit `packet-map`): the packet definitions of `packets.json` and the two
//! dispatchers over them, from `packet-map-rs`.
//!
//! The definitions cross once, in `load`, and live for the rest of the process in one [`PacketStore`] behind a
//! [`RwLock`]. `load` builds the whole store before it takes the write lock and swaps it in, so a `load` that fails
//! leaves the old definitions in place; `analyzeRaw` and `createBuffer` hold the read lock for the length of one call,
//! so calls never wait for each other, only for a `load`, and a call that is under way finishes against the definitions
//! it started with. Every other call names a definition by its index in the store, which is its index in
//! `PacketMapReader.defs`.
//!
//! Every call is one batch and follows ADR-023: the arrays come in through `GetByteArrayRegion`, `GetIntArrayRegion`
//! and `GetLongArrayRegion` into thread-local scratch buffers (a packet as a checked region of the Java array, so a
//! caller that holds a heap buffer passes the buffer's own array and no copy is made in Java), and the answer comes
//! back as primitive arrays inside one `Object[]`, each made by `New<Type>Array` and one `Set<Type>ArrayRegion`.
//! Nothing is called in Java, no field is read, no critical region is taken, no thread is started, and no `String`
//! crosses except in `load` and for the text of a packet that writes one.
//!
//! What is not scratch is the port's own output: `read_values` returns the values of a packet and `write_packet` its
//! buffer in `Vec`s of their own, one allocation each, which the binding copies into the Java arrays.
//!
//! Text arrives as `GetStringUTFChars` gives it, modified UTF-8, which `JNIStr::to_str` decodes. That is exact for every
//! well-formed string: U+0000 is `C0 80` and a supplementary character is a pair of three-byte surrogates, both of which
//! the decoder reads back (the string writers skip a string that holds U+0000, so it has to arrive as one). A string
//! with an unpaired surrogate is not decodable that way: the decoder falls back to a lossy reading of the whole string,
//! so the façade keeps such a string out of the native.
//!
//! Failures are the originals': `createBuffer` throws the buffer's own `ArrayIndexOutOfBoundsException` (no message,
//! which is what C2 gives) for a write past its end and `NumberFormatException` with `Integer.parseInt`'s text for a
//! literal it rejects. A read past the end of the packet is not thrown: `analyzeRaw` answers it in-band, with the
//! cursor it left, because the façade has to put that cursor in the buffer before it throws. A null array is
//! `NullPointerException` and a region the array does not hold `ArrayIndexOutOfBoundsException`, both bugs of the
//! caller, which the façade never makes.

use crate::shared_map::JavaException;
use crate::transfer::{
    ScratchVec, new_byte_array, new_int_array, new_long_array, new_object_array, read_byte_array,
    read_int_array, read_long_array, scratch_i8,
};
use crate::{RegistrationError, format_jni_error};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JByteArray, JClass, JIntArray, JLongArray, JObject, JObjectArray, JString};
use jni::sys::{jint, jobjectArray};
use jni::{Env, EnvUnowned, NativeMethod, jni_str};
use packet_map_rs::port::{Arg, Entry, Packet, PacketStore, WriteError, read_values, write_packet};
use std::ffi::c_void;
use std::ops::Range;
use std::sync::{PoisonError, RwLock, RwLockReadGuard};

const CLASS_NAME: &str = "com/tonic/nativebridge/NativePackets";

/// What `argKinds` says a caller's map held under the name of a write's argument.
const KIND_ABSENT: u8 = 0;
const KIND_INT: u8 = 1;
const KIND_LONG: u8 = 2;
const KIND_STRING: u8 = 3;
const KIND_OTHER: u8 = 4;

/// The definitions of the process: `None` until the first `load`.
static DEFINITIONS: Definitions = Definitions::new();

/// A [`PacketStore`] that is replaced whole and read under a lock.
struct Definitions {
    store: RwLock<Option<PacketStore>>,
}

impl Definitions {
    const fn new() -> Self {
        Self {
            store: RwLock::new(None),
        }
    }

    /// Swaps `store` in for the definitions there are. It was built before the lock was taken, so what a panic leaves
    /// behind in a lock is a whole store, never half of one, and a poisoned lock is as good as any.
    fn replace(&self, store: PacketStore) {
        let mut slot = self.store.write().unwrap_or_else(PoisonError::into_inner);
        *slot = Some(store);
    }

    /// The definitions, held for as long as the guard is.
    fn read(&self) -> RwLockReadGuard<'_, Option<PacketStore>> {
        self.store.read().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The store a guard holds, or the exception a call that comes before the first `load` throws.
fn loaded<'a>(
    guard: &'a RwLockReadGuard<'_, Option<PacketStore>>,
) -> Result<&'a PacketStore, JavaException> {
    guard.as_ref().ok_or_else(|| {
        JavaException::new(
            "java.lang.IllegalStateException",
            Some("packet definitions are not loaded".to_string()),
        )
    })
}

pub fn register(env: &mut Env<'_>) -> Result<(), RegistrationError> {
    let class = env
        .find_class(jni_str!("com/tonic/nativebridge/NativePackets"))
        .map_err(|e| RegistrationError {
            class: CLASS_NAME.to_string(),
            detail: format_jni_error(env, e),
        })?;

    // SAFETY: Each function pointer matches the exact JNI signature of the corresponding
    // static native method in `com.tonic.nativebridge.NativePackets`.
    let methods = [
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("load"),
                jni_str!(
                    "([Ljava/lang/String;[I[I[I[I[Ljava/lang/String;[I[Ljava/lang/String;[I[Ljava/lang/String;[I)V"
                ),
                native_load as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("analyzeRaw"),
                jni_str!("(I[BIII)[Ljava/lang/Object;"),
                native_analyze_raw as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("createBuffer"),
                jni_str!("(I[B[I[J[Ljava/lang/String;)[Ljava/lang/Object;"),
                native_create_buffer as *mut c_void,
            )
        },
    ];

    // SAFETY: Every entry in `methods` matches `NativePackets`'s declared static native signatures.
    unsafe { env.register_native_methods(&class, &methods) }.map_err(|e| RegistrationError {
        class: CLASS_NAME.to_string(),
        detail: format_jni_error(env, e),
    })?;

    Ok(())
}

fn illegal_argument(message: String) -> JavaException {
    JavaException::new("java.lang.IllegalArgumentException", Some(message))
}

fn null_argument(name: &str) -> JavaException {
    JavaException::new(
        "java.lang.NullPointerException",
        Some(format!("{name} is null")),
    )
}

// ---------------------------------------------------------------------------------------------------------------
// load

/// The arguments of `load` as slices: `n` definitions in parallel arrays, and their three lists.
struct Description<'a> {
    names: &'a [String],
    ids: &'a [i32],
    lengths: &'a [i32],
    min_versions: &'a [i32],
    max_versions: &'a [i32],
    args: Flat<'a>,
    reads: Flat<'a>,
    writes: Flat<'a>,
}

/// The lists of all the definitions one after another, and where the list of each starts: the list of definition `i`
/// is `items[offsets[i] .. offsets[i + 1]]`.
#[derive(Clone, Copy)]
struct Flat<'a> {
    items: &'a [String],
    offsets: &'a [i32],
}

impl Flat<'_> {
    /// The `count` lists, each as its own `Vec`. `what` names the list in the exception for offsets that do not
    /// describe `count` lists that tile `items`: `count + 1` of them, the first 0, the last the length of `items`, and
    /// none smaller than the one before.
    fn split(&self, what: &str, count: usize) -> Result<Vec<Vec<String>>, JavaException> {
        let invalid = |detail: String| illegal_argument(format!("{what}: {detail}"));
        let offsets = self.offsets;
        if offsets.len() != count + 1 {
            return Err(invalid(format!(
                "{} offsets for {count} definitions, expected {}",
                offsets.len(),
                count + 1
            )));
        }
        let last = offsets.last().and_then(|&last| usize::try_from(last).ok());
        if offsets.first() != Some(&0) || last != Some(self.items.len()) {
            return Err(invalid(format!(
                "the offsets must run from 0 to {}, the length of the list of every definition's {what}",
                self.items.len()
            )));
        }
        offsets
            .windows(2)
            .enumerate()
            .map(|(index, pair)| {
                let start = usize::try_from(pair[0]).ok();
                let end = usize::try_from(pair[1]).ok();
                start
                    .zip(end)
                    .and_then(|(start, end)| self.items.get(start..end))
                    .map(<[String]>::to_vec)
                    .ok_or_else(|| {
                        invalid(format!(
                            "definition {index} starts at {} and ends at {}",
                            pair[0], pair[1]
                        ))
                    })
            })
            .collect()
    }
}

/// The store the description describes: what `PacketMapReader.defs` holds, in its order. A description that is not of
/// `n` definitions, and a definition `PacketStore::new` refuses (the original would fail on it only when it used it),
/// are an `IllegalArgumentException`.
fn store_of(description: &Description<'_>) -> Result<PacketStore, JavaException> {
    let count = description.names.len();
    for (what, len) in [
        ("packetIds", description.ids.len()),
        ("packetLengths", description.lengths.len()),
        ("minVersions", description.min_versions.len()),
        ("maxVersions", description.max_versions.len()),
    ] {
        if len != count {
            return Err(illegal_argument(format!(
                "{what} has {len} elements for {count} names"
            )));
        }
    }
    let args = description.args.split("args", count)?;
    let reads = description.reads.split("reads", count)?;
    let writes = description.writes.split("writes", count)?;
    let entries = description
        .names
        .iter()
        .enumerate()
        .zip(args.into_iter().zip(reads).zip(writes))
        .map(|((index, name), ((args, reads), writes))| Entry {
            name: name.clone(),
            id: description.ids[index],
            length: description.lengths[index],
            min_version: description.min_versions[index],
            max_version: description.max_versions[index],
            args,
            reads,
            writes,
        })
        .collect();
    PacketStore::new(entries).map_err(illegal_argument)
}

/// `load`: the definitions of `description` replace the ones there are, or, when they cannot be made, nothing changes.
fn load(definitions: &Definitions, description: &Description<'_>) -> Result<(), JavaException> {
    definitions.replace(store_of(description)?);
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// analyzeRaw

/// What `analyzeRaw` finds out of a packet whose id has a definition.
#[derive(Debug, PartialEq, Eq)]
struct Analysis {
    /// Where the definition is in the store.
    index: usize,
    /// The value of each of its reads, in order, or the cursor the first read that went past the packet left.
    outcome: Result<Vec<i64>, i32>,
}

impl Analysis {
    /// The `long[]` of the answer: a value for each read, none when a read faulted.
    fn values(&self) -> &[i64] {
        self.outcome.as_deref().unwrap_or(&[])
    }

    /// The `int[]` of the answer: the definition's index, 0 or 1 for a read that went past the packet, and the cursor
    /// it left (0 when none did).
    fn meta(&self) -> [i32; 3] {
        let index = i32::try_from(self.index).unwrap_or(i32::MAX);
        match self.outcome {
            Ok(_) => [index, 0, 0],
            Err(cursor) => [index, 1, cursor],
        }
    }
}

/// `analyzeRaw` over `store`: the reads of the first definition of `packet_id`, from `start_offset` of what `payload`
/// gives. `None` is a `null` answer: an id no definition has, which does not ask for the payload, or a payload that
/// could not be read (an exception is then pending).
fn analyze(
    store: &PacketStore,
    packet_id: i32,
    start_offset: i32,
    payload: impl FnOnce() -> jni::errors::Result<Option<ScratchVec<i8>>>,
) -> jni::errors::Result<Option<Analysis>> {
    let Some(index) = store.entry_index_by_id(packet_id) else {
        return Ok(None);
    };
    let Some(entry) = store.entry(index) else {
        return Ok(None);
    };
    let Some(region) = payload()? else {
        return Ok(None);
    };
    Ok(Some(Analysis {
        index,
        outcome: read_values(entry, as_unsigned(&region), start_offset),
    }))
}

/// The indexes of `array[offset .. offset + length)` in an array of `array_len`, or `None` when the region is not wholly
/// inside it (a negative offset or length included). The sum is checked, so no `int` pair can wrap it into range.
fn region_of(array_len: usize, offset: jint, length: jint) -> Option<Range<usize>> {
    let start = usize::try_from(offset).ok()?;
    let len = usize::try_from(length).ok()?;
    let end = start.checked_add(len)?;
    (end <= array_len).then_some(start..end)
}

/// Reinterprets the bytes `GetByteArrayRegion` copied (`jbyte` is `i8`) as the `u8` they are, without copying them.
fn as_unsigned(bytes: &[i8]) -> &[u8] {
    // SAFETY: `i8` and `u8` have the same size and alignment and every bit pattern is a valid value of both, so the
    // pointer and the length describe the same memory, as a slice of `u8`, for as long as `bytes` is borrowed.
    unsafe { std::slice::from_raw_parts(bytes.as_ptr().cast::<u8>(), bytes.len()) }
}

/// Copies `payload[array_offset .. array_offset + length)` into a scratch buffer with one `GetByteArrayRegion`. A null
/// array and a region the array does not hold are thrown and answer `None`.
fn read_packet(
    env: &mut Env<'_>,
    payload: &JByteArray<'_>,
    array_offset: jint,
    length: jint,
) -> jni::errors::Result<Option<ScratchVec<i8>>> {
    if payload.is_null() {
        null_argument("payload").throw(env);
        return Ok(None);
    }
    let array_len = payload.len(env)?;
    let Some(range) = region_of(array_len, array_offset, length) else {
        JavaException::new(
            "java.lang.ArrayIndexOutOfBoundsException",
            Some(format!(
                "region [{array_offset}, {array_offset} + {length}) is outside an array of length {array_len}"
            )),
        )
        .throw(env);
        return Ok(None);
    };
    let mut region = scratch_i8(range.len());
    region.as_mut_vec().resize(range.len(), 0);
    if !range.is_empty() {
        payload.get_region(env, array_offset, &mut region)?;
    }
    Ok(Some(region))
}

// ---------------------------------------------------------------------------------------------------------------
// createBuffer

/// What `createBuffer` is asked to write: for each write of the definition, what the caller's map held under the name of
/// its argument. The arrays are parallel; the value is in the one of the write's kind.
struct Values<'a> {
    kinds: &'a [u8],
    ints: &'a [i32],
    longs: &'a [i64],
    /// The strings by position, `None` where the kind is not a string. Empty when no kind is.
    strings: &'a [Option<String>],
}

impl Values<'_> {
    /// The values as the port takes them, for a definition of `writes` writes.
    fn args(&self, writes: usize) -> Result<Vec<Arg<'_>>, JavaException> {
        let (kinds, ints, longs) = (self.kinds.len(), self.ints.len(), self.longs.len());
        if kinds != writes || ints != writes || longs != writes {
            return Err(illegal_argument(format!(
                "argKinds, intValues and longValues have {kinds}, {ints} and {longs} elements for {writes} writes"
            )));
        }
        self.kinds
            .iter()
            .zip(self.ints.iter().zip(self.longs))
            .enumerate()
            .map(|(index, (&kind, (&int, &long)))| match kind {
                KIND_ABSENT => Ok(Arg::Absent),
                KIND_INT => Ok(Arg::Int(int)),
                KIND_LONG => Ok(Arg::Long(long)),
                KIND_STRING => self
                    .strings
                    .get(index)
                    .and_then(Option::as_deref)
                    .map(Arg::Text)
                    .ok_or_else(|| null_argument(&format!("stringValues[{index}]"))),
                KIND_OTHER => Ok(Arg::Other),
                other => Err(illegal_argument(format!(
                    "argKinds[{index}] is {other}, not one of 0 to 4"
                ))),
            })
            .collect()
    }
}

/// `createBuffer` over `store`: the packet of definition `entry_index` written out of `values`. The failures are
/// `createBuffer`'s: an index no definition has and values that are not parallel to the writes are an
/// `IllegalArgumentException`, a write past the end of the buffer its `ArrayIndexOutOfBoundsException` (no message),
/// and a literal `Integer.parseInt` rejects its `NumberFormatException`.
fn create(
    store: &PacketStore,
    entry_index: jint,
    values: &Values<'_>,
) -> Result<Packet, JavaException> {
    let entry = usize::try_from(entry_index)
        .ok()
        .and_then(|index| store.entry(index))
        .ok_or_else(|| illegal_argument(format!("no packet definition at index {entry_index}")))?;
    let args = values.args(entry.writes.len())?;
    write_packet(entry, &args).map_err(|error| match error {
        WriteError::Fault => JavaException::new("java.lang.ArrayIndexOutOfBoundsException", None),
        WriteError::Literal(text) => JavaException::new(
            "java.lang.NumberFormatException",
            Some(format!("For input string: \"{text}\"")),
        ),
    })
}

// ---------------------------------------------------------------------------------------------------------------
// the JNI side

/// Stores an array just made in an element of the result.
fn put<'local>(
    env: &mut Env<'local>,
    out: &JObjectArray<'local>,
    index: usize,
    element: impl Into<JObject<'local>>,
) -> jni::errors::Result<()> {
    let element: JObject<'local> = element.into();
    out.set_element(env, index, &element)
}

/// The string at `index` of `array`, `None` for a null element. The element's local reference is deleted at once, so a
/// long array holds no more than one.
fn read_string<'local>(
    env: &mut Env<'local>,
    array: &JObjectArray<'local, JString<'local>>,
    index: usize,
) -> jni::errors::Result<Option<String>> {
    let element = array.get_element(env, index)?;
    if element.is_null() {
        return Ok(None);
    }
    let text = element.try_to_string(env);
    env.delete_local_ref(element);
    text.map(Some)
}

/// Every string of `array`, `what` naming it in the `NullPointerException` thrown, with `Ok(None)`, for a null one.
fn read_strings<'local>(
    env: &mut Env<'local>,
    array: &JObjectArray<'local, JString<'local>>,
    what: &str,
) -> jni::errors::Result<Option<Vec<String>>> {
    let len = array.len(env)?;
    let mut strings = Vec::with_capacity(len);
    for index in 0..len {
        let Some(text) = read_string(env, array, index)? else {
            null_argument(&format!("{what}[{index}]")).throw(env);
            return Ok(None);
        };
        strings.push(text);
    }
    Ok(Some(strings))
}

/// The strings of the writes whose kind is a string, by position, and `None` for the rest; no vector at all when no kind
/// is a string, so a packet without text makes no `String` and needs no array. A missing array, one too short and a
/// null string are thrown and answer `Ok(None)`.
fn read_text<'local>(
    env: &mut Env<'local>,
    array: &JObjectArray<'local, JString<'local>>,
    kinds: &[u8],
) -> jni::errors::Result<Option<Vec<Option<String>>>> {
    if !kinds.contains(&KIND_STRING) {
        return Ok(Some(Vec::new()));
    }
    if array.is_null() {
        null_argument("stringValues").throw(env);
        return Ok(None);
    }
    let len = array.len(env)?;
    if len < kinds.len() {
        illegal_argument(format!(
            "stringValues has {len} elements for {} writes",
            kinds.len()
        ))
        .throw(env);
        return Ok(None);
    }
    let mut strings = Vec::with_capacity(kinds.len());
    for (index, &kind) in kinds.iter().enumerate() {
        if kind != KIND_STRING {
            strings.push(None);
            continue;
        }
        let Some(text) = read_string(env, array, index)? else {
            null_argument(&format!("stringValues[{index}]")).throw(env);
            return Ok(None);
        };
        strings.push(Some(text));
    }
    Ok(Some(strings))
}

/// The `Object[]` `analyzeRaw` answers: the values and the meta ints.
fn analysis_result<'local>(
    env: &mut Env<'local>,
    analysis: &Analysis,
) -> jni::errors::Result<jobjectArray> {
    let out = new_object_array(env, jni_str!("java/lang/Object"), 2)?;
    let values = new_long_array(env, analysis.values())?;
    put(env, &out, 0, values)?;
    let meta = new_int_array(env, &analysis.meta())?;
    put(env, &out, 1, meta)?;
    Ok(out.into_raw())
}

/// The `Object[]` `createBuffer` answers: the buffer's array and the meta ints (id, `trueLength`, offset).
fn packet_result<'local>(
    env: &mut Env<'local>,
    packet: &Packet,
) -> jni::errors::Result<jobjectArray> {
    let out = new_object_array(env, jni_str!("java/lang/Object"), 2)?;
    let bytes = new_byte_array(env, &packet.bytes)?;
    put(env, &out, 0, bytes)?;
    let meta = new_int_array(env, &[packet.id, packet.true_length, packet.offset])?;
    put(env, &out, 1, meta)?;
    Ok(out.into_raw())
}

#[allow(clippy::too_many_arguments)]
extern "system" fn native_load<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    names: JObjectArray<'local, JString<'local>>,
    packet_ids: JIntArray<'local>,
    packet_lengths: JIntArray<'local>,
    min_versions: JIntArray<'local>,
    max_versions: JIntArray<'local>,
    args_flat: JObjectArray<'local, JString<'local>>,
    arg_offsets: JIntArray<'local>,
    reads_flat: JObjectArray<'local, JString<'local>>,
    read_offsets: JIntArray<'local>,
    writes_flat: JObjectArray<'local, JString<'local>>,
    write_offsets: JIntArray<'local>,
) {
    unowned_env
        .with_env(|env| -> Result<(), jni::errors::Error> {
            for (name, null) in [
                ("names", names.is_null()),
                ("packetIds", packet_ids.is_null()),
                ("packetLengths", packet_lengths.is_null()),
                ("minVersions", min_versions.is_null()),
                ("maxVersions", max_versions.is_null()),
                ("argsFlat", args_flat.is_null()),
                ("argOffsets", arg_offsets.is_null()),
                ("readsFlat", reads_flat.is_null()),
                ("readOffsets", read_offsets.is_null()),
                ("writesFlat", writes_flat.is_null()),
                ("writeOffsets", write_offsets.is_null()),
            ] {
                if null {
                    null_argument(name).throw(env);
                    return Ok(());
                }
            }
            let Some(names) = read_strings(env, &names, "names")? else {
                return Ok(());
            };
            let Some(args) = read_strings(env, &args_flat, "argsFlat")? else {
                return Ok(());
            };
            let Some(reads) = read_strings(env, &reads_flat, "readsFlat")? else {
                return Ok(());
            };
            let Some(writes) = read_strings(env, &writes_flat, "writesFlat")? else {
                return Ok(());
            };
            let ids = read_int_array(env, &packet_ids)?;
            let lengths = read_int_array(env, &packet_lengths)?;
            let mins = read_int_array(env, &min_versions)?;
            let maxs = read_int_array(env, &max_versions)?;
            let arg_offsets = read_int_array(env, &arg_offsets)?;
            let read_offsets = read_int_array(env, &read_offsets)?;
            let write_offsets = read_int_array(env, &write_offsets)?;
            let description = Description {
                names: &names,
                ids: &ids,
                lengths: &lengths,
                min_versions: &mins,
                max_versions: &maxs,
                args: Flat {
                    items: &args,
                    offsets: &arg_offsets,
                },
                reads: Flat {
                    items: &reads,
                    offsets: &read_offsets,
                },
                writes: Flat {
                    items: &writes,
                    offsets: &write_offsets,
                },
            };
            if let Err(exception) = load(&DEFINITIONS, &description) {
                exception.throw(env);
            }
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_analyze_raw<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    packet_id: jint,
    payload: JByteArray<'local>,
    array_offset: jint,
    length: jint,
    start_offset: jint,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            let analysis = {
                let guard = DEFINITIONS.read();
                let store = match loaded(&guard) {
                    Ok(store) => store,
                    Err(exception) => {
                        exception.throw(env);
                        return Ok(std::ptr::null_mut());
                    }
                };
                analyze(store, packet_id, start_offset, || {
                    read_packet(env, &payload, array_offset, length)
                })?
            };
            match analysis {
                Some(analysis) => analysis_result(env, &analysis),
                None => Ok(std::ptr::null_mut()),
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_create_buffer<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    entry_index: jint,
    arg_kinds: JByteArray<'local>,
    int_values: JIntArray<'local>,
    long_values: JLongArray<'local>,
    string_values: JObjectArray<'local, JString<'local>>,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            for (name, null) in [
                ("argKinds", arg_kinds.is_null()),
                ("intValues", int_values.is_null()),
                ("longValues", long_values.is_null()),
            ] {
                if null {
                    null_argument(name).throw(env);
                    return Ok(std::ptr::null_mut());
                }
            }
            let kinds = read_byte_array(env, &arg_kinds)?;
            let ints = read_int_array(env, &int_values)?;
            let longs = read_long_array(env, &long_values)?;
            let Some(strings) = read_text(env, &string_values, &kinds)? else {
                return Ok(std::ptr::null_mut());
            };
            let made = {
                let guard = DEFINITIONS.read();
                loaded(&guard).and_then(|store| {
                    create(
                        store,
                        entry_index,
                        &Values {
                            kinds: &kinds,
                            ints: &ints,
                            longs: &longs,
                            strings: &strings,
                        },
                    )
                })
            };
            match made {
                Ok(packet) => packet_result(env, &packet),
                Err(exception) => {
                    exception.throw(env);
                    Ok(std::ptr::null_mut())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use jni::strings::{JNIStr, JNIString};
    use std::cell::Cell;
    use std::ffi::CStr;

    /// A definition as `packets.json` spells it.
    struct Def {
        name: &'static str,
        id: i32,
        length: i32,
        min: i32,
        max: i32,
        args: &'static [&'static str],
        reads: &'static [&'static str],
        writes: &'static [&'static str],
    }

    const fn def(
        name: &'static str,
        id: i32,
        length: i32,
        args: &'static [&'static str],
        reads: &'static [&'static str],
        writes: &'static [&'static str],
    ) -> Def {
        Def {
            name,
            id,
            length,
            min: i32::MIN,
            max: i32::MAX,
            args,
            reads,
            writes,
        }
    }

    /// What `PacketMapReader.ensureNativeLoaded` flattens `defs` into, in the arrays `load` takes.
    struct Flattened {
        names: Vec<String>,
        ids: Vec<i32>,
        lengths: Vec<i32>,
        mins: Vec<i32>,
        maxs: Vec<i32>,
        args: Vec<String>,
        arg_offsets: Vec<i32>,
        reads: Vec<String>,
        read_offsets: Vec<i32>,
        writes: Vec<String>,
        write_offsets: Vec<i32>,
    }

    fn flatten(defs: &[Def]) -> Flattened {
        let mut flat = Flattened {
            names: Vec::new(),
            ids: Vec::new(),
            lengths: Vec::new(),
            mins: Vec::new(),
            maxs: Vec::new(),
            args: Vec::new(),
            arg_offsets: vec![0],
            reads: Vec::new(),
            read_offsets: vec![0],
            writes: Vec::new(),
            write_offsets: vec![0],
        };
        for d in defs {
            flat.names.push(d.name.to_string());
            flat.ids.push(d.id);
            flat.lengths.push(d.length);
            flat.mins.push(d.min);
            flat.maxs.push(d.max);
            flat.args.extend(d.args.iter().map(|s| s.to_string()));
            flat.arg_offsets.push(flat.args.len() as i32);
            flat.reads.extend(d.reads.iter().map(|s| s.to_string()));
            flat.read_offsets.push(flat.reads.len() as i32);
            flat.writes.extend(d.writes.iter().map(|s| s.to_string()));
            flat.write_offsets.push(flat.writes.len() as i32);
        }
        flat
    }

    impl Flattened {
        fn description(&self) -> Description<'_> {
            Description {
                names: &self.names,
                ids: &self.ids,
                lengths: &self.lengths,
                min_versions: &self.mins,
                max_versions: &self.maxs,
                args: Flat {
                    items: &self.args,
                    offsets: &self.arg_offsets,
                },
                reads: Flat {
                    items: &self.reads,
                    offsets: &self.read_offsets,
                },
                writes: Flat {
                    items: &self.writes,
                    offsets: &self.write_offsets,
                },
            }
        }
    }

    fn store(defs: &[Def]) -> PacketStore {
        store_of(&flatten(defs).description()).expect("the definitions describe a store")
    }

    fn illegal(message: &str) -> JavaException {
        illegal_argument(message.to_string())
    }

    fn array_bounds() -> JavaException {
        JavaException::new("java.lang.ArrayIndexOutOfBoundsException", None)
    }

    // 0: two shorts, as `OP_...` definitions write and read them
    const PAIR: Def = def(
        "OP_PAIR",
        7,
        4,
        &["a", "b"],
        &["readShort", "readShortLE"],
        &["writeShort", "writeShortLE"],
    );
    // 1: three bytes, two of them literals, in a buffer of the default size
    const LITERALS: Def = def(
        "OP_LITERALS",
        8,
        -1,
        &["5", "true", "x"],
        &["readByte", "readByte", "readByte"],
        &["writeByte", "writeByte", "writeByte"],
    );
    // 2: an int into a buffer of one byte
    const TINY: Def = def("OP_TINY", 9, 1, &["v"], &["readInt"], &["writeInt"]);
    // 3: a literal that Integer.parseInt rejects
    const OVERFLOW: Def = def(
        "OP_OVERFLOW",
        10,
        4,
        &["99999999999"],
        &["readByte"],
        &["writeInt"],
    );
    // 4: text, three ways
    const TEXT: Def = def(
        "OP_TEXT",
        11,
        32,
        &["text"],
        &["readStringCp1252NullTerminated"],
        &["writeStringCp1252NullTerminated"],
    );
    const CESU: Def = def(
        "OP_CESU",
        12,
        32,
        &["text"],
        &["readCESU8"],
        &["writeCESU8"],
    );
    // 6: the same id as PAIR
    const PAIR_AGAIN: Def = def("OP_PAIR_LATER", 7, 2, &["c"], &["readByte"], &["writeByte"]);
    // 7: a single literal write, which the caller's value outranks
    const ONE_LITERAL: Def = def("OP_ONE", 13, -1, &["5"], &["readByte"], &["writeByte"]);

    fn standard() -> PacketStore {
        store(&[
            PAIR,
            LITERALS,
            TINY,
            OVERFLOW,
            TEXT,
            CESU,
            PAIR_AGAIN,
            ONE_LITERAL,
        ])
    }

    fn payload(bytes: &[u8]) -> impl FnOnce() -> jni::errors::Result<Option<ScratchVec<i8>>> + '_ {
        move || {
            let mut region = scratch_i8(bytes.len());
            region
                .as_mut_vec()
                .extend(bytes.iter().map(|&byte| byte as i8));
            Ok(Some(region))
        }
    }

    fn analysis(store: &PacketStore, id: i32, start: i32, bytes: &[u8]) -> Option<Analysis> {
        analyze(store, id, start, payload(bytes)).expect("the payload reads")
    }

    fn written(
        store: &PacketStore,
        index: jint,
        kinds: &[u8],
        ints: &[i32],
        longs: &[i64],
        strings: &[Option<&str>],
    ) -> Result<Packet, JavaException> {
        let strings: Vec<Option<String>> = strings.iter().map(|s| s.map(str::to_string)).collect();
        create(
            store,
            index,
            &Values {
                kinds,
                ints,
                longs,
                strings: &strings,
            },
        )
    }

    // ---- load

    #[test]
    fn definitions_are_numbered_in_the_order_they_are_given_and_every_list_is_split_at_its_offsets()
    {
        let store = standard();
        assert_eq!(store.entry(0).map(|e| e.name.as_str()), Some("OP_PAIR"));
        assert_eq!(store.entry(7).map(|e| e.name.as_str()), Some("OP_ONE"));
        assert!(store.entry(8).is_none());
        let literals = store.entry(1).expect("OP_LITERALS");
        assert_eq!(literals.args, ["5", "true", "x"]);
        assert_eq!(literals.reads, ["readByte"; 3]);
        assert_eq!(literals.writes, ["writeByte"; 3]);
        assert_eq!((literals.id, literals.length), (8, -1));
        let pair = store.entry(0).expect("OP_PAIR");
        assert_eq!(pair.writes, ["writeShort", "writeShortLE"]);
        assert_eq!((pair.min_version, pair.max_version), (i32::MIN, i32::MAX));
    }

    #[test]
    fn versions_and_empty_lists_survive_the_flattening() {
        let store = store(&[
            Def {
                min: 242,
                max: 300,
                ..def("A", 1, -1, &[], &[], &[])
            },
            def("B", 2, 3, &["x"], &["readByte"], &[]),
            def("C", 3, 3, &[], &[], &[]),
        ]);
        let a = store.entry(0).expect("A");
        assert_eq!((a.min_version, a.max_version), (242, 300));
        assert!(a.args.is_empty() && a.reads.is_empty() && a.writes.is_empty());
        let b = store.entry(1).expect("B");
        assert_eq!(b.args, ["x"]);
        assert_eq!(b.reads, ["readByte"]);
        assert!(b.writes.is_empty());
        assert!(store.entry(2).expect("C").args.is_empty());
    }

    #[test]
    fn no_definitions_at_all_is_an_empty_store() {
        let store = store(&[]);
        assert!(store.entry(0).is_none());
        assert!(store.entry_index_by_id(0).is_none());
    }

    #[test]
    fn arrays_that_do_not_describe_the_same_number_of_definitions_are_refused() {
        let mut flat = flatten(&[PAIR, LITERALS]);
        flat.ids.pop();
        assert_eq!(
            store_of(&flat.description()).unwrap_err(),
            illegal("packetIds has 1 elements for 2 names")
        );
        let mut flat = flatten(&[PAIR, LITERALS]);
        flat.maxs.push(0);
        assert_eq!(
            store_of(&flat.description()).unwrap_err(),
            illegal("maxVersions has 3 elements for 2 names")
        );
        let mut flat = flatten(&[PAIR, LITERALS]);
        flat.read_offsets.pop();
        assert_eq!(
            store_of(&flat.description()).unwrap_err(),
            illegal("reads: 2 offsets for 2 definitions, expected 3")
        );
    }

    #[test]
    fn offsets_that_do_not_tile_the_list_are_refused() {
        let mut flat = flatten(&[PAIR, LITERALS]);
        flat.arg_offsets[0] = 1;
        assert_eq!(
            store_of(&flat.description()).unwrap_err(),
            illegal(
                "args: the offsets must run from 0 to 5, the length of the list of every definition's args"
            )
        );

        let mut flat = flatten(&[PAIR, LITERALS]);
        flat.write_offsets[2] -= 1;
        assert!(
            store_of(&flat.description()).is_err(),
            "the last offset must be the length"
        );

        let mut flat = flatten(&[PAIR, LITERALS]);
        flat.read_offsets[1] = 100;
        flat.read_offsets[2] = flat.reads.len() as i32;
        assert!(
            store_of(&flat.description()).is_err(),
            "an offset past the list"
        );

        let mut flat = flatten(&[PAIR, LITERALS, TINY]);
        flat.arg_offsets[1] = 4;
        flat.arg_offsets[2] = 3;
        assert_eq!(
            store_of(&flat.description()).unwrap_err(),
            illegal("args: definition 1 starts at 4 and ends at 3")
        );

        let mut flat = flatten(&[PAIR, LITERALS]);
        flat.arg_offsets[1] = -1;
        assert!(store_of(&flat.description()).is_err(), "a negative offset");
    }

    #[test]
    fn a_definition_the_original_could_not_use_is_refused_by_the_port() {
        // `reads` is longer than `args`
        let short = def("OP_SHORT", 1, 2, &["a"], &["readByte", "readByte"], &[]);
        assert_eq!(
            store_of(&flatten(&[short]).description()).unwrap_err(),
            illegal("definition `OP_SHORT` has too few args or a bad length")
        );
        // a length below -1
        let negative = def("OP_NEGATIVE", 2, -2, &[], &[], &[]);
        assert_eq!(
            store_of(&flatten(&[negative]).description()).unwrap_err(),
            illegal("definition `OP_NEGATIVE` has too few args or a bad length")
        );
    }

    #[test]
    fn loading_replaces_the_definitions_whole_and_a_load_that_fails_changes_nothing() {
        let definitions = Definitions::new();
        assert!(definitions.read().is_none());

        load(&definitions, &flatten(&[PAIR, LITERALS]).description()).expect("the first load");
        {
            let guard = definitions.read();
            let first = loaded(&guard).expect("loaded");
            assert_eq!(first.entry_index_by_id(8), Some(1));
        }

        let mut broken = flatten(&[TINY]);
        broken.ids.clear();
        assert!(load(&definitions, &broken.description()).is_err());
        {
            let guard = definitions.read();
            let kept = loaded(&guard).expect("still loaded");
            assert_eq!(
                kept.entry_index_by_id(8),
                Some(1),
                "the old definitions stay"
            );
            assert!(kept.entry_index_by_id(9).is_none());
        }

        load(&definitions, &flatten(&[TINY]).description()).expect("the reload");
        let guard = definitions.read();
        let second = loaded(&guard).expect("loaded");
        assert!(
            second.entry_index_by_id(8).is_none(),
            "the old ids are gone"
        );
        assert_eq!(second.entry_index_by_id(9), Some(0));
    }

    #[test]
    fn a_call_before_the_first_load_is_an_illegal_state() {
        let definitions = Definitions::new();
        let guard = definitions.read();
        assert_eq!(
            loaded(&guard).unwrap_err(),
            JavaException::new(
                "java.lang.IllegalStateException",
                Some("packet definitions are not loaded".to_string())
            )
        );
    }

    // ---- analyzeRaw

    #[test]
    fn an_id_the_definitions_have_is_read_with_a_value_for_every_read_literals_included() {
        let store = standard();
        let found = analysis(&store, 8, 0, &[5, 1, 9]).expect("OP_LITERALS");
        assert_eq!(found.index, 1);
        assert_eq!(found.values(), [5, 1, 9]);
        assert_eq!(found.meta(), [1, 0, 0]);

        let found = analysis(&store, 7, 0, &[0x12, 0x34, 0x78, 0x56]).expect("OP_PAIR");
        assert_eq!(found.values(), [0x1234, 0x5678]);
        assert_eq!(found.meta(), [0, 0, 0]);
    }

    #[test]
    fn the_reads_start_where_the_cursor_is() {
        let store = standard();
        let found = analysis(&store, 8, 2, &[0, 0, 5, 1, 9]).expect("OP_LITERALS");
        assert_eq!(found.values(), [5, 1, 9]);
        // a cursor before the start of the buffer reads nothing
        let found = analysis(&store, 8, -1, &[5, 1, 9]).expect("OP_LITERALS");
        assert_eq!(found.outcome, Err(0));
    }

    #[test]
    fn the_first_definition_of_an_id_is_the_one_read() {
        let store = standard();
        let found = analysis(&store, 7, 0, &[0x12, 0x34, 0x78, 0x56]).expect("OP_PAIR");
        assert_eq!(
            found.index, 0,
            "OP_PAIR_LATER shares the id and is not the one"
        );
        assert_eq!(
            store.entry(6).map(|e| e.name.as_str()),
            Some("OP_PAIR_LATER")
        );
    }

    #[test]
    fn an_id_no_definition_has_is_null_and_its_payload_is_never_asked_for() {
        let store = standard();
        let asked = Cell::new(false);
        let found = analyze(&store, 12345, 0, || {
            asked.set(true);
            Ok(None)
        })
        .expect("no JNI error");
        assert_eq!(found, None);
        assert!(
            !asked.get(),
            "the payload was read for an id with no definition"
        );
        assert_eq!(analysis(&store, i32::MIN, 0, &[1, 2, 3]), None);
        assert_eq!(analysis(&store, -1, 0, &[]), None);
    }

    #[test]
    fn a_payload_that_could_not_be_read_is_null_and_stops_the_read() {
        let store = standard();
        let found = analyze(&store, 8, 0, || Ok(None)).expect("no JNI error");
        assert_eq!(found, None);
    }

    #[test]
    fn a_read_past_the_packet_answers_the_cursor_it_left_and_no_values() {
        let store = standard();
        // readInt moves the cursor before each byte it reads: the third byte of two is the one that faults, at 3
        let tiny = analysis(&store, 9, 0, &[1, 2]).expect("OP_TINY");
        assert_eq!(tiny.outcome, Err(3));
        assert!(tiny.values().is_empty());
        assert_eq!(tiny.meta(), [2, 1, 3]);

        // the first read passes and the second faults: the values read so far are not part of the answer
        let literals = analysis(&store, 8, 0, &[5, 1]).expect("OP_LITERALS");
        assert_eq!(literals.outcome, Err(3));
        assert!(literals.values().is_empty());

        let empty = analysis(&store, 8, 0, &[]).expect("OP_LITERALS");
        assert_eq!(empty.meta(), [1, 1, 1]);
    }

    #[test]
    fn string_reads_answer_minus_one_and_do_not_move_the_cursor() {
        let store = standard();
        let found = analysis(&store, 11, 0, b"hi\0").expect("OP_TEXT");
        assert_eq!(found.values(), [-1]);
        let found = analysis(&store, 11, 0, &[]).expect("OP_TEXT");
        assert_eq!(
            found.values(),
            [-1],
            "nothing is read, so nothing can fault"
        );
    }

    // ---- regions

    #[test]
    fn a_region_is_the_bytes_inside_the_array_and_nothing_else() {
        assert_eq!(region_of(10, 0, 10), Some(0..10));
        assert_eq!(region_of(10, 3, 4), Some(3..7));
        assert_eq!(region_of(10, 10, 0), Some(10..10));
        assert_eq!(region_of(0, 0, 0), Some(0..0));
        assert_eq!(region_of(10, 0, 11), None);
        assert_eq!(region_of(10, 3, 8), None);
        assert_eq!(region_of(10, 11, 0), None);
        assert_eq!(region_of(0, 0, 1), None);
    }

    #[test]
    fn a_region_with_a_negative_offset_or_length_is_refused() {
        assert_eq!(region_of(10, -1, 5), None);
        assert_eq!(region_of(10, 0, -1), None);
        assert_eq!(region_of(10, -3, -3), None);
        assert_eq!(region_of(10, jint::MIN, 0), None);
        assert_eq!(region_of(10, 0, jint::MIN), None);
    }

    #[test]
    fn a_region_whose_end_would_wrap_an_int_is_refused() {
        let longest = jint::MAX as usize;
        assert_eq!(region_of(longest, 0, jint::MAX), Some(0..longest));
        assert_eq!(region_of(longest, jint::MAX, 0), Some(longest..longest));
        assert_eq!(region_of(longest, jint::MAX, 1), None);
        assert_eq!(region_of(longest, 1, jint::MAX), None);
        assert_eq!(region_of(10, jint::MAX, jint::MAX), None);
    }

    #[test]
    fn signed_bytes_read_as_the_unsigned_bytes_they_are() {
        let signed: [i8; 6] = [0, 1, 127, -128, -1, -2];
        assert_eq!(as_unsigned(&signed), [0u8, 1, 127, 128, 255, 254]);
        assert!(as_unsigned(&[]).is_empty());
        // and a packet of high bytes reads as the original reads them: signed bytes, masked to unsigned
        let found = analysis(&standard(), 7, 0, &[0xFF, 0xFE, 0x80, 0x01]).expect("OP_PAIR");
        assert_eq!(found.values(), [0xFFFE, 0x0180]);
    }

    // ---- createBuffer

    #[test]
    fn a_packet_is_written_out_of_the_values_by_the_write_of_each() {
        let store = standard();
        let packet = written(
            &store,
            0,
            &[KIND_INT, KIND_INT],
            &[0x1234, 0x5678],
            &[0, 0],
            &[],
        )
        .expect("OP_PAIR");
        assert_eq!(packet.id, 7);
        assert_eq!(packet.bytes, [0x12, 0x34, 0x78, 0x56]);
        assert_eq!((packet.offset, packet.true_length), (4, 4));
    }

    #[test]
    fn the_buffer_is_as_long_as_the_definition_says_or_two_hundred_for_minus_one() {
        let store = standard();
        let pair = written(&store, 0, &[KIND_INT, KIND_INT], &[1, 2], &[0, 0], &[]).expect("PAIR");
        assert_eq!(pair.bytes.len(), 4);
        let literals = written(
            &store,
            1,
            &[KIND_ABSENT, KIND_ABSENT, KIND_INT],
            &[0, 0, 9],
            &[0, 0, 0],
            &[],
        )
        .expect("OP_LITERALS");
        assert_eq!(literals.bytes.len(), 200);
        assert_eq!(literals.bytes[..4], [5, 1, 9, 0]);
    }

    #[test]
    fn an_absent_value_writes_the_literal_its_name_spells() {
        let store = standard();
        let packet = written(
            &store,
            1,
            &[KIND_ABSENT, KIND_ABSENT, KIND_INT],
            &[0, 0, 9],
            &[0, 0, 0],
            &[],
        )
        .expect("OP_LITERALS");
        // "5", then "true" as 1, then the value of x
        assert_eq!(packet.bytes[..3], [5, 1, 9]);
        assert_eq!((packet.offset, packet.true_length), (3, 3));
    }

    #[test]
    fn a_name_that_is_no_literal_and_has_no_value_writes_nothing() {
        let store = standard();
        let packet = written(
            &store,
            1,
            &[KIND_ABSENT, KIND_ABSENT, KIND_ABSENT],
            &[0, 0, 0],
            &[0, 0, 0],
            &[],
        )
        .expect("OP_LITERALS");
        // "x" is neither a number nor true or false: the buffer is shorter than a full packet
        assert_eq!((packet.offset, packet.true_length), (2, 2));
    }

    #[test]
    fn a_value_the_caller_has_outranks_the_literal_even_when_it_is_zero_and_any_other_value_writes_nothing()
     {
        let store = standard();
        let zero = written(&store, 7, &[KIND_INT], &[0], &[0], &[]).expect("OP_ONE");
        assert_eq!(
            (zero.offset, zero.true_length),
            (1, 1),
            "the caller's zero, not the literal 5"
        );
        assert_eq!(zero.bytes[0], 0);
        let literal = written(&store, 7, &[KIND_ABSENT], &[0], &[0], &[]).expect("OP_ONE");
        assert_eq!((literal.offset, literal.true_length), (1, 1));
        assert_eq!(literal.bytes[0], 5);
        let other = written(&store, 7, &[KIND_OTHER], &[0], &[0], &[]).expect("OP_ONE");
        assert_eq!(
            (other.offset, other.true_length),
            (0, 0),
            "a Boolean writes nothing, the literal included"
        );
        assert!(other.bytes.iter().all(|&b| b == 0));
    }

    #[test]
    fn a_long_goes_whole_to_write_long_and_cut_to_an_int_to_any_other_write() {
        let store = store(&[
            def("OP_LONG", 20, 8, &["count"], &[], &["writeLong"]),
            def("OP_LONG_INT", 21, 4, &["count"], &[], &["writeInt"]),
        ]);
        let whole =
            written(&store, 0, &[KIND_LONG], &[0], &[0x0102_0304_0506_0708], &[]).expect("long");
        assert_eq!(whole.bytes, [1, 2, 3, 4, 5, 6, 7, 8]);
        let cut =
            written(&store, 1, &[KIND_LONG], &[0], &[0x0102_0304_0506_0708], &[]).expect("int");
        assert_eq!(cut.bytes, [5, 6, 7, 8]);
    }

    #[test]
    fn a_literal_integer_parse_rejects_is_a_number_format_exception_with_its_text() {
        let store = standard();
        assert_eq!(
            written(&store, 3, &[KIND_ABSENT], &[0], &[0], &[]).unwrap_err(),
            JavaException::new(
                "java.lang.NumberFormatException",
                Some("For input string: \"99999999999\"".to_string())
            )
        );
        // the same name is no problem when the caller has a value for it
        assert!(written(&store, 3, &[KIND_INT], &[1], &[0], &[]).is_ok());
    }

    #[test]
    fn a_write_past_the_end_of_the_buffer_is_an_array_index_out_of_bounds_with_no_message() {
        let store = standard();
        // four bytes into a buffer of one
        assert_eq!(
            written(&store, 2, &[KIND_INT], &[7], &[0], &[]).unwrap_err(),
            array_bounds()
        );
        // a short, and then a third write that has nowhere to go
        let long_store = self::store(&[def(
            "OP_CRAMPED",
            30,
            2,
            &["a", "b"],
            &[],
            &["writeShort", "writeByte"],
        )]);
        assert_eq!(
            written(&long_store, 0, &[KIND_INT, KIND_INT], &[1, 2], &[0, 0], &[]).unwrap_err(),
            array_bounds()
        );
    }

    #[test]
    fn text_is_written_as_the_string_writers_write_it() {
        let store = standard();
        let hello = written(&store, 4, &[KIND_STRING], &[0], &[0], &[Some("hi")]).expect("text");
        assert_eq!(hello.bytes[..3], [b'h', b'i', 0]);
        assert_eq!((hello.offset, hello.true_length), (3, 3));
        // the euro sign is 0x80 in Windows-1252 and a supplementary character is two UTF-16 units, '?' each
        let euro = written(
            &store,
            4,
            &[KIND_STRING],
            &[0],
            &[0],
            &[Some("\u{20ac}\u{1F600}")],
        )
        .expect("text");
        assert_eq!(euro.bytes[..4], [0x80, b'?', b'?', 0]);
        assert_eq!((euro.offset, euro.true_length), (4, 4));
    }

    #[test]
    fn a_string_with_a_nul_is_not_written_at_all() {
        let store = standard();
        for text in ["a\0b", "\0", "x\0", "\0\u{1F600}"] {
            let nul = written(&store, 4, &[KIND_STRING], &[0], &[0], &[Some(text)]).expect("text");
            assert_eq!((nul.offset, nul.true_length), (0, 0), "{text:?}");
            assert!(nul.bytes.iter().all(|&b| b == 0), "{text:?}");
        }
        // the empty string is written: just its terminator
        let empty = written(&store, 4, &[KIND_STRING], &[0], &[0], &[Some("")]).expect("text");
        assert_eq!((empty.offset, empty.true_length), (1, 1));
    }

    #[test]
    fn cesu_8_writes_each_utf_16_unit_on_its_own_and_counts_what_it_skips() {
        let store = standard();
        let smiley =
            written(&store, 5, &[KIND_STRING], &[0], &[0], &[Some("\u{1F600}")]).expect("cesu");
        // a zero, the length 6 as a variable int, then the two surrogates as three bytes each
        assert_eq!(
            smiley.bytes[..8],
            [0, 6, 0xED, 0xA0, 0xBD, 0xED, 0xB8, 0x80]
        );
        // the cursor is after the 8 bytes; trueLength is 1 for the variable int, 4 more, and the 6 bytes of text
        assert_eq!((smiley.offset, smiley.true_length), (8, 11));
        // a NUL is no reason to skip a CESU-8 string, and it is written as a zero byte
        let nul = written(&store, 5, &[KIND_STRING], &[0], &[0], &[Some("a\0b")]).expect("cesu");
        assert_eq!(nul.bytes[..5], [0, 3, b'a', 0, b'b']);
        assert_eq!(nul.offset, 5);
    }

    #[test]
    fn values_that_are_not_parallel_to_the_writes_or_name_no_kind_are_refused() {
        let store = standard();
        assert_eq!(
            written(&store, 0, &[KIND_INT], &[1], &[0], &[]).unwrap_err(),
            illegal("argKinds, intValues and longValues have 1, 1 and 1 elements for 2 writes")
        );
        assert_eq!(
            written(&store, 0, &[KIND_INT, KIND_INT], &[1, 2], &[0], &[]).unwrap_err(),
            illegal("argKinds, intValues and longValues have 2, 2 and 1 elements for 2 writes")
        );
        assert_eq!(
            written(&store, 0, &[KIND_INT, 5], &[1, 2], &[0, 0], &[]).unwrap_err(),
            illegal("argKinds[1] is 5, not one of 0 to 4")
        );
        assert_eq!(
            written(&store, 0, &[KIND_INT, 255], &[1, 2], &[0, 0], &[]).unwrap_err(),
            illegal("argKinds[1] is 255, not one of 0 to 4")
        );
    }

    #[test]
    fn a_text_kind_without_its_string_is_a_null_pointer() {
        let store = standard();
        let null = |name: &str| null_argument(name);
        assert_eq!(
            written(&store, 4, &[KIND_STRING], &[0], &[0], &[]).unwrap_err(),
            null("stringValues[0]")
        );
        assert_eq!(
            written(&store, 4, &[KIND_STRING], &[0], &[0], &[None]).unwrap_err(),
            null("stringValues[0]")
        );
    }

    #[test]
    fn an_index_no_definition_has_is_refused() {
        let store = standard();
        for index in [-1, 8, 9, jint::MAX, jint::MIN] {
            assert_eq!(
                written(&store, index, &[], &[], &[], &[]).unwrap_err(),
                illegal(&format!("no packet definition at index {index}"))
            );
        }
        // a definition with no writes is a buffer nothing was written to
        let none = self::store(&[def("OP_EMPTY", 40, 0, &[], &[], &[])]);
        let packet = written(&none, 0, &[], &[], &[], &[]).expect("OP_EMPTY");
        assert!(packet.bytes.is_empty());
        assert_eq!((packet.offset, packet.true_length), (0, 0));
    }

    // ---- text across the boundary

    /// What `GetStringUTFChars` hands the binding, as `JString::try_to_string` reads it: `JNIStr::to_str`.
    fn crossing(text: &str) -> String {
        JNIString::new(text).to_str().into_owned()
    }

    #[test]
    fn a_nul_and_a_supplementary_character_survive_modified_utf_8() {
        let encoded = JNIString::new("a\0b\u{1F600}");
        // U+0000 is C0 80 (so the bytes hold no NUL a C string would end at) and U+1F600 is two three-byte surrogates
        assert_eq!(
            encoded.to_bytes(),
            [b'a', 0xC0, 0x80, b'b', 0xED, 0xA0, 0xBD, 0xED, 0xB8, 0x80]
        );
        for text in [
            "a\0b",
            "\0",
            "\0\0",
            "\u{1F600}",
            "a\0\u{1F600}\0b",
            "\u{20ac}uro",
            "\u{FFFE}\u{FFFF}",
            "\u{10FFFF}",
            "",
            "plain ASCII ~ \u{7f}",
        ] {
            assert_eq!(crossing(text), text, "{text:?}");
        }
    }

    #[test]
    fn an_unpaired_surrogate_garbles_the_whole_string_which_is_why_the_facade_keeps_it_out() {
        // "a", an unpaired high surrogate, a NUL, "b": valid modified UTF-8 that the strict decoder rejects
        let bytes = b"a\xED\xA0\x80\xC0\x80b\0";
        let cstr = CStr::from_bytes_with_nul(bytes).expect("a C string");
        let jni_str = JNIStr::from_cstr(cstr).expect("valid modified UTF-8");
        let decoded = jni_str.to_str();
        assert_ne!(decoded, "a\u{FFFD}\0b");
        assert!(
            !decoded.contains('\0'),
            "the NUL is lost with the rest: {decoded:?}"
        );
    }
}

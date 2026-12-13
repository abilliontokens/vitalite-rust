//! `com.tonic.nativebridge.NativeMouse` (unit `mouse-packet`): the mouse movement packet codec over `mouse-packet-rs`.
//!
//! The encoder keeps what `MousePacketEncoder` kept in three statics (the last position and time it encoded), so the
//! registry owns one [`EncoderState`] per handle behind a `Mutex` that a call holds for the length of one `encode`.
//! The decoder is two pure functions of a packet's bytes and has no state.
//!
//! Every call is one batch and follows ADR-023: the arrays come in through `GetIntArrayRegion`, `GetLongArrayRegion`
//! and `GetByteArrayRegion` into thread-local scratch buffers, and the packet comes back as primitive arrays inside one
//! `Object[]`, each made by `New<Type>Array` and one `Set<Type>ArrayRegion`. A packet is a region of a Java array
//! (`payload[array_offset .. array_offset + length)`), so a caller that holds a heap buffer passes the buffer's own
//! array and `decoderTest`, which runs for every packet the client sends, makes no copy in Java and none in Rust beyond
//! that region. Nothing is called in Java, no field is read, no critical region is taken, no `String` is made on the
//! success path, and no thread is started.
//!
//! The one thing that is not scratch is the output of the port itself: `encode` returns its payload and `decode` its
//! samples in `Vec`s of their own, one allocation each, which the binding copies into the Java arrays.
//!
//! Failures are the originals': `decoderDecode` throws the port's `ArrayIndexOutOfBoundsException` (no message) for a
//! read past the buffer, `decoderTest` answers `false` where the original's `catch` does, and `encoderEncode` throws
//! `IllegalStateException` for a handle that is not open. `closeEncoder` and `encoderReset` ignore such a handle. A null
//! array is `NullPointerException` and a region the array does not hold `ArrayIndexOutOfBoundsException`, as
//! `GetByteArrayRegion` itself would throw it: both are bugs of the caller, which the façade never makes.

use crate::registry::HandleRegistry;
use crate::shared_map::JavaException;
use crate::transfer::{
    ScratchVec, new_byte_array, new_int_array, new_long_array, new_object_array, read_int_array,
    read_long_array, scratch_i8, scratch_i32, scratch_i64, scratch_u8,
};
use crate::{RegistrationError, format_jni_error};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JByteArray, JClass, JIntArray, JLongArray, JObject, JObjectArray};
use jni::sys::{jboolean, jint, jlong, jobjectArray};
use jni::{Env, EnvUnowned, NativeMethod, jni_str};
use mouse_packet_rs::port::{self, Decoded, DecodedSample, EncodeOutcome, EncoderState, Stats};
use std::ffi::c_void;
use std::ops::Range;
use std::sync::{Mutex, MutexGuard};

const CLASS_NAME: &str = "com/tonic/nativebridge/NativeMouse";

/// The elements of the `Object[]` `decoderDecode` returns: x, y, time, dx, dy, ticks, kind of every sample, then the
/// meta ints.
const DECODE_ELEMENTS: usize = 8;

/// The encoders, each behind the lock one `encode` holds.
static ENCODERS: HandleRegistry<Mutex<EncoderState>> = HandleRegistry::new();

pub fn register(env: &mut Env<'_>) -> Result<(), RegistrationError> {
    let class = env
        .find_class(jni_str!("com/tonic/nativebridge/NativeMouse"))
        .map_err(|e| RegistrationError {
            class: CLASS_NAME.to_string(),
            detail: format_jni_error(env, e),
        })?;

    // SAFETY: Each function pointer matches the exact JNI signature of the corresponding
    // static native method in `com.tonic.nativebridge.NativeMouse`.
    let methods = [
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("createEncoder"),
                jni_str!("()J"),
                native_create_encoder as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("closeEncoder"),
                jni_str!("(J)V"),
                native_close_encoder as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("encoderReset"),
                jni_str!("(J)V"),
                native_encoder_reset as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("encoderEncode"),
                jni_str!("(J[I[I[J)[Ljava/lang/Object;"),
                native_encoder_encode as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("decoderDecode"),
                jni_str!("([BIII)[Ljava/lang/Object;"),
                native_decoder_decode as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("decoderTest"),
                jni_str!("([BIII)Z"),
                native_decoder_test as *mut c_void,
            )
        },
    ];

    // SAFETY: Every entry in `methods` matches `NativeMouse`'s declared static native signatures.
    unsafe { env.register_native_methods(&class, &methods) }.map_err(|e| RegistrationError {
        class: CLASS_NAME.to_string(),
        detail: format_jni_error(env, e),
    })?;

    Ok(())
}

/// The state of an encoder, whichever thread panicked holding it: `encode` moves the state on in one assignment at its
/// end, so what a panic leaves behind is a whole state.
fn state_of(encoder: &Mutex<EncoderState>) -> MutexGuard<'_, EncoderState> {
    match encoder.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// `encoderReset`: the encoder of `handle` back to a fresh one's state; a handle that is not open is ignored.
fn reset(handle: jlong) {
    if let Some(encoder) = ENCODERS.get(handle) {
        *state_of(&encoder) = EncoderState::new();
    }
}

/// `encoderEncode`: the packet the encoder of `handle` makes of the points, `None` for a handle that is not open.
fn encode(handle: jlong, xs: &[i32], ys: &[i32], ts: &[i64]) -> Option<EncodeOutcome> {
    let encoder = ENCODERS.get(handle)?;
    let outcome = port::encode(&mut state_of(&encoder), xs, ys, ts);
    Some(outcome)
}

/// The meta ints of an encoded packet: how many points it used up, then how many samples of each scheme it holds.
fn encode_meta(consumed: i32, stats: &Stats) -> [i32; 5] {
    [
        consumed,
        stats.small,
        stats.medium,
        stats.large,
        stats.xlarge,
    ]
}

/// The meta ints of a decoded packet: the average and remainder of its header, how many samples of each scheme it
/// holds, and where the reader stopped.
fn decode_meta(decoded: &Decoded) -> [i32; 7] {
    [
        decoded.avg,
        decoded.remainder,
        decoded.stats.small,
        decoded.stats.medium,
        decoded.stats.large,
        decoded.stats.xlarge,
        decoded.end_offset,
    ]
}

/// The code of a sample's kind in `kinds`: its index in the façade's `{"SMALL", "MEDIUM", "LARGE", "XLARGE"}`. The port
/// names a sample one of those four and nothing else, XLARGE being the last.
fn kind_code(kind: &str) -> u8 {
    match kind {
        "SMALL" => 0,
        "MEDIUM" => 1,
        "LARGE" => 2,
        _ => 3,
    }
}

/// The columns of a decoded packet's samples, in scratch buffers that keep their capacity between calls.
struct Columns {
    xs: ScratchVec<i32>,
    ys: ScratchVec<i32>,
    times: ScratchVec<i64>,
    dxs: ScratchVec<i32>,
    dys: ScratchVec<i32>,
    dticks: ScratchVec<i32>,
    kinds: ScratchVec<u8>,
}

impl Columns {
    fn of(samples: &[DecodedSample]) -> Self {
        let n = samples.len();
        let mut columns = Self {
            xs: scratch_i32(n),
            ys: scratch_i32(n),
            times: scratch_i64(n),
            dxs: scratch_i32(n),
            dys: scratch_i32(n),
            dticks: scratch_i32(n),
            kinds: scratch_u8(n),
        };
        columns.xs.as_mut_vec().extend(samples.iter().map(|s| s.x));
        columns.ys.as_mut_vec().extend(samples.iter().map(|s| s.y));
        columns
            .times
            .as_mut_vec()
            .extend(samples.iter().map(|s| s.timestamp));
        columns
            .dxs
            .as_mut_vec()
            .extend(samples.iter().map(|s| s.dx));
        columns
            .dys
            .as_mut_vec()
            .extend(samples.iter().map(|s| s.dy));
        columns
            .dticks
            .as_mut_vec()
            .extend(samples.iter().map(|s| s.dticks));
        columns
            .kinds
            .as_mut_vec()
            .extend(samples.iter().map(|s| kind_code(s.kind)));
        columns
    }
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

fn null_argument(name: &str) -> JavaException {
    JavaException::new(
        "java.lang.NullPointerException",
        Some(format!("{name} is null")),
    )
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

/// The `Object[]` `decoderDecode` answers for a decoded packet: the seven sample columns, then the meta ints.
fn decoded_result<'local>(
    env: &mut Env<'local>,
    decoded: &Decoded,
) -> jni::errors::Result<jobjectArray> {
    let columns = Columns::of(&decoded.samples);
    let out = new_object_array(env, jni_str!("java/lang/Object"), DECODE_ELEMENTS)?;
    let xs = new_int_array(env, &columns.xs)?;
    put(env, &out, 0, xs)?;
    let ys = new_int_array(env, &columns.ys)?;
    put(env, &out, 1, ys)?;
    let times = new_long_array(env, &columns.times)?;
    put(env, &out, 2, times)?;
    let dxs = new_int_array(env, &columns.dxs)?;
    put(env, &out, 3, dxs)?;
    let dys = new_int_array(env, &columns.dys)?;
    put(env, &out, 4, dys)?;
    let dticks = new_int_array(env, &columns.dticks)?;
    put(env, &out, 5, dticks)?;
    let kinds = new_byte_array(env, &columns.kinds)?;
    put(env, &out, 6, kinds)?;
    let meta = new_int_array(env, &decode_meta(decoded))?;
    put(env, &out, 7, meta)?;
    Ok(out.into_raw())
}

extern "system" fn native_create_encoder<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
) -> jlong {
    unowned_env
        .with_env(|_env| -> Result<jlong, jni::errors::Error> {
            Ok(ENCODERS.insert(Mutex::new(EncoderState::new())))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_close_encoder<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    unowned_env
        .with_env(|_env| -> Result<(), jni::errors::Error> {
            ENCODERS.remove(handle);
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_encoder_reset<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    unowned_env
        .with_env(|_env| -> Result<(), jni::errors::Error> {
            reset(handle);
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_encoder_encode<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    xs: JIntArray<'local>,
    ys: JIntArray<'local>,
    ts: JLongArray<'local>,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            for (name, null) in [
                ("xs", xs.is_null()),
                ("ys", ys.is_null()),
                ("ts", ts.is_null()),
            ] {
                if null {
                    null_argument(name).throw(env);
                    return Ok(std::ptr::null_mut());
                }
            }
            let xs = read_int_array(env, &xs)?;
            let ys = read_int_array(env, &ys)?;
            let ts = read_long_array(env, &ts)?;
            match encode(handle, &xs, &ys, &ts) {
                None => {
                    JavaException::new(
                        "java.lang.IllegalStateException",
                        Some(format!("mouse encoder {handle} is not open")),
                    )
                    .throw(env);
                    Ok(std::ptr::null_mut())
                }
                Some(EncodeOutcome::NoPacket) => Ok(std::ptr::null_mut()),
                Some(EncodeOutcome::Packet {
                    payload,
                    consumed,
                    stats,
                }) => {
                    let out = new_object_array(env, jni_str!("java/lang/Object"), 2)?;
                    let bytes = new_byte_array(env, &payload)?;
                    put(env, &out, 0, bytes)?;
                    let meta = new_int_array(env, &encode_meta(consumed, &stats))?;
                    put(env, &out, 1, meta)?;
                    Ok(out.into_raw())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_decoder_decode<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    payload: JByteArray<'local>,
    array_offset: jint,
    length: jint,
    start_offset: jint,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            let Some(region) = read_packet(env, &payload, array_offset, length)? else {
                return Ok(std::ptr::null_mut());
            };
            match port::decode(as_unsigned(&region), start_offset) {
                Ok(decoded) => decoded_result(env, &decoded),
                Err(error) => {
                    JavaException::new(error.class, error.message).throw(env);
                    Ok(std::ptr::null_mut())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_decoder_test<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    payload: JByteArray<'local>,
    array_offset: jint,
    length: jint,
    start_offset: jint,
) -> jboolean {
    unowned_env
        .with_env(|env| -> Result<jboolean, jni::errors::Error> {
            let Some(region) = read_packet(env, &payload, array_offset, length)? else {
                return Ok(false);
            };
            Ok(port::test(as_unsigned(&region), start_offset))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet_of(
        handle: jlong,
        xs: &[i32],
        ys: &[i32],
        ts: &[i64],
    ) -> Option<(Vec<u8>, i32, Stats)> {
        match encode(handle, xs, ys, ts)? {
            EncodeOutcome::NoPacket => None,
            EncodeOutcome::Packet {
                payload,
                consumed,
                stats,
            } => Some((payload, consumed, stats)),
        }
    }

    fn open() -> jlong {
        ENCODERS.insert(Mutex::new(EncoderState::new()))
    }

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
        assert_eq!(region_of(10, 5, jint::MAX), None);
    }

    #[test]
    fn signed_bytes_read_as_the_unsigned_bytes_they_are() {
        let signed: [i8; 6] = [0, 1, 127, -128, -1, -2];
        assert_eq!(as_unsigned(&signed), [0u8, 1, 127, 128, 255, 254]);
        assert!(as_unsigned(&[]).is_empty());
    }

    #[test]
    fn a_handle_that_is_not_open_makes_no_packet_and_changes_nothing() {
        let (xs, ys, ts) = ([5], [6], [1000i64]);
        assert!(encode(0, &xs, &ys, &ts).is_none());
        assert!(encode(-1, &xs, &ys, &ts).is_none());
        assert!(encode(jlong::MAX, &xs, &ys, &ts).is_none());
        reset(0);
        reset(-7);
        ENCODERS.remove(0);
    }

    #[test]
    fn an_encoder_remembers_the_last_position_between_calls_until_it_is_reset() {
        let handle = open();
        // the first point of a fresh encoder is an xlarge sample: a position, and the largest tick count
        let (payload, consumed, stats) = packet_of(handle, &[100], &[200], &[1000]).unwrap();
        assert_eq!(payload, [8, 0, 0, 0xFF, 0xFF, 0x00, 0xC8, 0x00, 0x64]);
        assert_eq!(consumed, 1);
        assert_eq!(encode_meta(consumed, &stats), [1, 0, 0, 0, 1]);

        // the same position again is a duplicate: consumed, and no packet
        assert!(packet_of(handle, &[100], &[200], &[1020]).is_none());
        // a step of 5, 3 one tick later is a small sample against the position the first call left
        let (payload, consumed, stats) = packet_of(handle, &[105], &[203], &[1020]).unwrap();
        assert_eq!(payload, [4, 0, 0, 0x19, 0x63]);
        assert_eq!(encode_meta(consumed, &stats), [1, 1, 0, 0, 0]);

        reset(handle);
        let (payload, _, _) = packet_of(handle, &[105], &[203], &[1040]).unwrap();
        assert_eq!(payload[0], 8, "a reset encoder starts over with a position");
        ENCODERS.remove(handle);
    }

    #[test]
    fn encoders_do_not_share_state_and_a_closed_handle_is_never_open_again() {
        let first = open();
        let second = open();
        assert!(packet_of(first, &[10], &[10], &[100]).is_some());
        // the second encoder has seen nothing, so (10, 10) is a move to it
        assert!(packet_of(second, &[10], &[10], &[100]).is_some());
        // and a duplicate to the first
        assert!(packet_of(first, &[10], &[10], &[120]).is_none());

        assert!(ENCODERS.remove(first).is_some());
        assert!(encode(first, &[10], &[10], &[140]).is_none());
        let reused = open();
        assert!(
            encode(first, &[10], &[10], &[140]).is_none(),
            "the slot of a closed handle belongs to its new handle only"
        );
        assert!(packet_of(reused, &[10], &[10], &[140]).is_some());
        ENCODERS.remove(second);
        ENCODERS.remove(reused);
    }

    #[test]
    fn the_shortest_array_sets_how_many_points_there_are() {
        let handle = open();
        let (_, consumed, _) =
            packet_of(handle, &[1, 2, 3], &[1, 2], &[100, 120, 140, 160]).unwrap();
        assert_eq!(consumed, 2);
        ENCODERS.remove(handle);
    }

    #[test]
    fn a_decoded_packet_comes_back_as_columns_and_meta_ints() {
        let packet = [
            0x0A, 0x00, 0x00, 0xFF, 0xFF, 0x00, 0xC8, 0x00, 0x64, 0x19, 0x63,
        ];
        let decoded = port::decode(&packet, 0).unwrap();
        let columns = Columns::of(&decoded.samples);
        assert_eq!(&*columns.xs, &[100, 105]);
        assert_eq!(&*columns.ys, &[200, 203]);
        assert_eq!(&*columns.times, &[8191 * 20, 8191 * 20 + 20]);
        assert_eq!(&*columns.dxs, &[0, 5]);
        assert_eq!(&*columns.dys, &[0, 3]);
        assert_eq!(&*columns.dticks, &[8191, 1]);
        assert_eq!(&*columns.kinds, &[3, 0]);
        // avg 0, remainder 0, one small and one xlarge sample, and the reader stopped at the end
        assert_eq!(decode_meta(&decoded), [0, 0, 1, 0, 0, 1, 11]);
    }

    #[test]
    fn the_kind_code_of_every_sample_agrees_with_the_stats_counter_of_its_scheme() {
        // a header (total 18, average 7, remainder 3), then one sample of each scheme: small, medium, large, xlarge
        let header: [u8; 3] = [18, 7, 3];
        let small: [u8; 2] = [0x10, 0x41];
        let medium: [u8; 3] = [0x81, 0x80, 0x80];
        let large: [u8; 5] = [0xC0, 0x00, 0x64, 0x00, 0x64];
        let xlarge: [u8; 6] = [0xE0, 0x01, 0x00, 0xC8, 0x00, 0xC8];
        let packet = [&header[..], &small, &medium, &large, &xlarge].concat();
        let decoded = port::decode(&packet, 0).unwrap();
        let columns = Columns::of(&decoded.samples);
        assert_eq!(&*columns.kinds, &[0, 1, 2, 3]);
        assert_eq!(decode_meta(&decoded), [7, 3, 1, 1, 1, 1, 19]);
    }
}

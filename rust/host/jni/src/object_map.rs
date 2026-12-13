//! `com.tonic.nativebridge.NativeObjects` (unit `object-map`): the object ids at each world tile, mapped from their
//! shared file once per load and queried through a handle.
//!
//! The registry keeps the mapping of each open file; every query cuts the view of the map out of the mapped payload
//! (reading its header and nothing else) and answers from the pages it visits. A payload that does not fit its
//! header is refused where Java's constructor refuses it, and a tile whose entries are inconsistent throws where
//! Java's `getObjects` throws. A handle that is not open makes a query throw `IllegalStateException`; a view that no
//! longer opens (the mapped file was corrupted in place after the open validated it) makes `hasObjects`, `size` and
//! `version`, which declare no checked exception, answer the type's default.

use crate::registry::HandleRegistry;
use crate::shared_map::{Args, JavaException, MapFile, open_native};
use crate::transfer::new_int_array;
use crate::{RegistrationError, format_jni_error};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jboolean, jint, jintArray, jlong};
use jni::{Env, EnvUnowned, NativeMethod, jni_str};
use memmap2::Mmap;
use object_map_rs::port::{FORMAT, ObjectMap, try_build_payload, try_open_payload};
use shared_map_file_rs::port::HEADER_LEN;
use std::ffi::c_void;
use std::sync::Arc;

const CLASS_NAME: &str = "com/tonic/nativebridge/NativeObjects";

/// What the port reports when the original throws: the exception's class and message (`None` for a null message),
/// for building the payload, for opening it and for `getObjects` alike.
type PortError = object_map_rs::port::JavaError;

const FILE: MapFile = MapFile {
    name: "objects",
    format: FORMAT,
    resource: "objects.dat",
};

/// The mapped files of the open object maps.
static MAPS: HandleRegistry<Mmap> = HandleRegistry::new();

pub fn register(env: &mut Env<'_>) -> Result<(), RegistrationError> {
    let class = env
        .find_class(jni_str!("com/tonic/nativebridge/NativeObjects"))
        .map_err(|e| RegistrationError {
            class: CLASS_NAME.to_string(),
            detail: format_jni_error(env, e),
        })?;

    // SAFETY: Each function pointer matches the exact JNI signature of the corresponding
    // static native method in `com.tonic.nativebridge.NativeObjects`.
    let methods = [
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("openObjects"),
                jni_str!("(Ljava/lang/String;Ljava/lang/String;JLjava/lang/String;[B)J"),
                native_open_objects as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("getObjects"),
                jni_str!("(JIII)[I"),
                native_get_objects as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("hasObjects"),
                jni_str!("(JIII)Z"),
                native_has_objects as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("size"),
                jni_str!("(J)I"),
                native_size as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("version"),
                jni_str!("(J)I"),
                native_version as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("closeObjects"),
                jni_str!("(J)V"),
                native_close_objects as *mut c_void,
            )
        },
    ];

    // SAFETY: Every entry in `methods` matches `NativeObjects`'s declared static native signatures.
    unsafe { env.register_native_methods(&class, &methods) }.map_err(|e| RegistrationError {
        class: CLASS_NAME.to_string(),
        detail: format_jni_error(env, e),
    })?;

    Ok(())
}

fn exception_of(error: &PortError) -> JavaException {
    JavaException::new(error.java_class(), error.message().map(str::to_string))
}

/// The payload a saved object map makes, or the exception Java throws reading it.
fn build(objects_dat: &[u8]) -> Result<Vec<u8>, JavaException> {
    try_build_payload(objects_dat).map_err(|error| exception_of(&error))
}

/// Refuses a payload that does not fit its header, as the constructor of `ObjectMap` would.
fn validate(payload: &[u8]) -> Result<(), JavaException> {
    try_open_payload(payload)
        .map(drop)
        .map_err(|error| exception_of(&error))
}

/// The mapped file of `handle`; `None` after throwing `IllegalStateException` when it is not open.
fn lookup(env: &mut Env<'_>, handle: jlong) -> Option<Arc<Mmap>> {
    let found = MAPS.get(handle);
    if found.is_none() {
        JavaException::new(
            "java.lang.IllegalStateException",
            Some("Unknown object map handle".to_string()),
        )
        .throw(env);
    }
    found
}

/// The view of a mapped file that the queries read through. `openObjects` validated the payload, so opening it
/// again can only fail if the mapped file was corrupted in place, where the original reads whatever the file holds.
/// `getObjects` throws what that open throws; the queries that declare no checked exception answer the type's
/// default instead.
fn view(mapped: &Mmap) -> Result<ObjectMap<'_>, PortError> {
    try_open_payload(mapped.get(HEADER_LEN..).unwrap_or_default())
}

extern "system" fn native_open_objects<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    key_hex: JString<'local>,
    dir: JString<'local>,
    now_millis: jlong,
    jar_path: JString<'local>,
    dat: JByteArray<'local>,
) -> jlong {
    unowned_env
        .with_env(|env| -> Result<jlong, jni::errors::Error> {
            let args = Args {
                key_hex: &key_hex,
                dir: &dir,
                now_millis,
                jar_path: &jar_path,
                bytes: &dat,
            };
            match open_native(env, &FILE, &args, build, validate) {
                Ok(Some(map)) => Ok(MAPS.insert(map)),
                // no complete file and no resource given: nothing was built, Java finds the resource and opens again
                Ok(None) => Ok(0),
                Err(exception) => {
                    exception.throw(env);
                    Ok(0)
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_get_objects<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    x: jint,
    y: jint,
    z: jint,
) -> jintArray {
    unowned_env
        .with_env(|env| -> Result<jintArray, jni::errors::Error> {
            let Some(mapped) = lookup(env, handle) else {
                return Ok(std::ptr::null_mut());
            };
            match view(&mapped).and_then(|map| map.get_objects(x, y, z)) {
                Ok(ids) => Ok(new_int_array(env, &ids)?.into_raw()),
                Err(error) => {
                    exception_of(&error).throw(env);
                    Ok(std::ptr::null_mut())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_has_objects<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    x: jint,
    y: jint,
    z: jint,
) -> jboolean {
    unowned_env
        .with_env(|env| -> Result<jboolean, jni::errors::Error> {
            let Some(mapped) = lookup(env, handle) else {
                return Ok(false);
            };
            Ok(view(&mapped).is_ok_and(|map| map.has_objects(x, y, z)))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_size<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jint {
    unowned_env
        .with_env(|env| -> Result<jint, jni::errors::Error> {
            let Some(mapped) = lookup(env, handle) else {
                return Ok(0);
            };
            Ok(view(&mapped).map_or(0, |map| map.size()))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_version<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jint {
    unowned_env
        .with_env(|env| -> Result<jint, jni::errors::Error> {
            let Some(mapped) = lookup(env, handle) else {
                return Ok(0);
            };
            Ok(view(&mapped).map_or(0, |map| map.version()))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_close_objects<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    unowned_env
        .with_env(|_env| -> Result<(), jni::errors::Error> {
            MAPS.remove(handle);
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_payload_that_does_not_fit_its_header_is_refused_with_the_exception_java_throws() {
        // too short for the four counts of the header: `ByteBuffer.getInt` throws with no message
        assert_eq!(
            validate(&[2, 0, 0, 0]).unwrap_err(),
            JavaException::new("java.lang.IndexOutOfBoundsException", None)
        );
    }

    #[test]
    fn a_saved_map_that_ends_inside_a_value_fails_with_a_message_less_eof() {
        // the version, then an entry count whose varint never ends
        assert_eq!(
            build(&[0, 0, 0, 2, 0x80]).unwrap_err(),
            JavaException::new("java.io.EOFException", None)
        );
    }

    #[test]
    fn a_saved_map_of_another_version_fails_with_the_io_exception_java_throws() {
        assert_eq!(
            build(&[0, 0, 0, 3, 0]).unwrap_err(),
            JavaException::new(
                "java.io.IOException",
                Some("Unsupported compressed format version: 3".to_string())
            )
        );
    }
}

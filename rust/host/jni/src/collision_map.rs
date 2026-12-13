//! `com.tonic.nativebridge.NativeCollision` (unit `collision-map`): the world's collision map, mapped from its
//! shared file once per load and queried through a handle.
//!
//! The registry keeps the mapping of each open file; every query cuts the view of the map out of the mapped payload
//! (reading its header and nothing else) and answers from the pages it visits. A handle that is not open makes a
//! query throw `IllegalStateException`; a view that no longer opens (the mapped file was corrupted in place after the
//! open validated it) makes it answer the type's default, as none of these natives declares a checked exception.

use crate::registry::HandleRegistry;
use crate::shared_map::{Args, JavaException, MapFile, open_native};
use crate::transfer::new_int_array;
use crate::{RegistrationError, format_jni_error};
use collision_map_rs::port::{CollisionMap, FORMAT, build_payload, open_payload};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jboolean, jbyte, jint, jintArray, jlong, jshort};
use jni::{Env, EnvUnowned, NativeMethod, jni_str};
use memmap2::Mmap;
use shared_map_file_rs::port::HEADER_LEN;
use std::ffi::c_void;

const CLASS_NAME: &str = "com/tonic/nativebridge/NativeCollision";

const FILE: MapFile = MapFile {
    name: "collision",
    format: FORMAT,
    resource: "collision.dat",
};

/// The mapped files of the open collision maps.
static MAPS: HandleRegistry<Mmap> = HandleRegistry::new();

pub fn register(env: &mut Env<'_>) -> Result<(), RegistrationError> {
    let class = env
        .find_class(jni_str!("com/tonic/nativebridge/NativeCollision"))
        .map_err(|e| RegistrationError {
            class: CLASS_NAME.to_string(),
            detail: format_jni_error(env, e),
        })?;

    // SAFETY: Each function pointer matches the exact JNI signature of the corresponding
    // static native method in `com.tonic.nativebridge.NativeCollision`.
    let methods = [
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("openCollision"),
                jni_str!("(Ljava/lang/String;Ljava/lang/String;JLjava/lang/String;[B)J"),
                native_open_collision as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("all"),
                jni_str!("(JSSB)B"),
                native_all as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("walkable"),
                jni_str!("(JSSB)Z"),
                native_walkable as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("n"),
                jni_str!("(JSSB)B"),
                native_n as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("e"),
                jni_str!("(JSSB)B"),
                native_e as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("nearestWalkable"),
                jni_str!("(JIIBI)[I"),
                native_nearest_walkable as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("closeCollision"),
                jni_str!("(J)V"),
                native_close_collision as *mut c_void,
            )
        },
    ];

    // SAFETY: Every entry in `methods` matches `NativeCollision`'s declared static native signatures.
    unsafe { env.register_native_methods(&class, &methods) }.map_err(|e| RegistrationError {
        class: CLASS_NAME.to_string(),
        detail: format_jni_error(env, e),
    })?;

    Ok(())
}

/// The payload a gzip'd vcol resource makes, or the exception Java throws reading it.
fn build(gzip: &[u8]) -> Result<Vec<u8>, JavaException> {
    build_payload(gzip).map_err(|text| JavaException::from_text(&text))
}

/// Refuses a payload the map cannot be opened over, as the constructor of `GlobalCollisionMap` would.
fn validate(payload: &[u8]) -> Result<(), JavaException> {
    open_payload(payload)
        .map(drop)
        .map_err(|text| JavaException::from_text(&text))
}

/// The handle names no open map.
pub(crate) struct UnknownHandle;

/// Lends the map of `handle` to `lend`. `Err` when the handle is not open, and `Ok(None)` when the map no longer
/// opens: `openCollision` validated the payload, so that can only mean the mapped file was corrupted in place, where
/// the original reads whatever the file holds.
pub(crate) fn with_map<T>(
    handle: jlong,
    lend: impl FnOnce(&CollisionMap<'_>) -> T,
) -> Result<Option<T>, UnknownHandle> {
    let mapped = MAPS.get(handle).ok_or(UnknownHandle)?;
    let payload = mapped.get(HEADER_LEN..).unwrap_or_default();
    Ok(open_payload(payload).ok().map(|map| lend(&map)))
}

/// Answers `query` from the map of `handle`. `None` after throwing `IllegalStateException` when the handle is not
/// open, and `None` without an exception when the map no longer opens (see `with_map`). The natives that call this
/// declare no checked exception, so that case answers the type's default instead of throwing the `IOException` that
/// opening the payload reports.
fn query<T>(
    env: &mut Env<'_>,
    handle: jlong,
    query: impl FnOnce(&CollisionMap<'_>) -> T,
) -> Option<T> {
    match with_map(handle, query) {
        Ok(answer) => answer,
        Err(UnknownHandle) => {
            JavaException::new(
                "java.lang.IllegalStateException",
                Some("Unknown collision map handle".to_string()),
            )
            .throw(env);
            None
        }
    }
}

extern "system" fn native_open_collision<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    key_hex: JString<'local>,
    dir: JString<'local>,
    now_millis: jlong,
    jar_path: JString<'local>,
    gzip: JByteArray<'local>,
) -> jlong {
    unowned_env
        .with_env(|env| -> Result<jlong, jni::errors::Error> {
            let args = Args {
                key_hex: &key_hex,
                dir: &dir,
                now_millis,
                jar_path: &jar_path,
                bytes: &gzip,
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

extern "system" fn native_all<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    x: jshort,
    y: jshort,
    z: jbyte,
) -> jbyte {
    unowned_env
        .with_env(|env| -> Result<jbyte, jni::errors::Error> {
            Ok(query(env, handle, |map| map.all(x, y, z)).unwrap_or_default())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_walkable<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    x: jshort,
    y: jshort,
    z: jbyte,
) -> jboolean {
    unowned_env
        .with_env(|env| -> Result<jboolean, jni::errors::Error> {
            Ok(query(env, handle, |map| map.walkable_xyz(x, y, z)).unwrap_or_default())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_n<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    x: jshort,
    y: jshort,
    z: jbyte,
) -> jbyte {
    unowned_env
        .with_env(|env| -> Result<jbyte, jni::errors::Error> {
            Ok(query(env, handle, |map| map.n(x, y, z)).unwrap_or_default())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_e<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    x: jshort,
    y: jshort,
    z: jbyte,
) -> jbyte {
    unowned_env
        .with_env(|env| -> Result<jbyte, jni::errors::Error> {
            Ok(query(env, handle, |map| map.e(x, y, z)).unwrap_or_default())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_nearest_walkable<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    x: jint,
    y: jint,
    z: jbyte,
    radius: jint,
) -> jintArray {
    unowned_env
        .with_env(|env| -> Result<jintArray, jni::errors::Error> {
            let found = query(env, handle, |map| {
                map.nearest_walkable_euclidean(x, y, z, radius)
            });
            match found {
                Some(Some((found_x, found_y))) => {
                    Ok(new_int_array(env, &[found_x, found_y])?.into_raw())
                }
                _ => Ok(std::ptr::null_mut()),
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_close_collision<'local>(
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
    fn a_payload_cut_short_is_refused_with_the_io_exception_java_throws() {
        assert_eq!(
            validate(&[1, 0, 0, 0]).unwrap_err(),
            JavaException::new(
                "java.io.IOException",
                Some("Corrupt collision map data".to_string())
            )
        );
    }

    #[test]
    fn a_resource_that_is_not_gzip_fails_with_the_zip_exception_java_throws() {
        assert_eq!(
            build(b"not gzip at all").unwrap_err(),
            JavaException::new(
                "java.util.zip.ZipException",
                Some("Not in GZIP format".to_string())
            )
        );
    }
}

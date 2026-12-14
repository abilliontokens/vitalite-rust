//! `com.tonic.nativebridge.NativeProfiles` (unit `profiles-store`): the encrypted profile store over
//! `profiles-store-rs`, behind `ProfilesSession`'s unchanged API.
//!
//! `openStore` resolves the store key here, in the binding: a key the caller passes crosses as the
//! Base64 text the store holds (decoded lazily, as Java decoded it), and a null key derives the key
//! from the live device id — the identity module's probe over `device-id-rs`, fed into the port's
//! `key_from_device_id` — which is what `ProfilesSession.generateAESKey` computes in Java. A probe
//! that cannot run leaves the unknown device id, as the port's `derive_key(None)` does.
//!
//! `applyOp` runs one operation, as the seam's script ops are written, and answers
//! `{detail, stateJson}`: the operation's detail (the seam's, for queries and removals) and the held
//! state (legacy profiles, Jagex accounts, load error, migrated flag) the Java mirror is rebuilt
//! from. An operation the store refuses throws as `ProfilesSession` throws it. One call per store
//! operation (ADR-023: per user action, not per tick); nothing is called in Java.

use crate::identity::vanilla_get_device_id;
use crate::registry::HandleRegistry;
use crate::shared_map::JavaException;
use crate::transfer::new_object_array;
use crate::{RegistrationError, format_jni_error};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JClass, JObject, JString};
use jni::sys::{jint, jlong, jobjectArray};
use jni::{Env, EnvUnowned, NativeMethod, jni_str};
use profiles_store_rs::port::{OpError, Session, StoreKey, key_from_device_id};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

const CLASS_NAME: &str = "com/tonic/nativebridge/NativeProfiles";

/// `DeviceID.UNKNOWN_DEVICE_ID`: what the probe leaves when it cannot read a device id.
const UNKNOWN_DEVICE_ID: &str = "12345678-0000-0000-0000-123456789012";

/// The open stores, each behind the lock one operation holds.
static STORES: HandleRegistry<Mutex<Session>> = HandleRegistry::new();

pub fn register(env: &mut Env<'_>) -> Result<(), RegistrationError> {
    let class = env
        .find_class(jni_str!("com/tonic/nativebridge/NativeProfiles"))
        .map_err(|e| RegistrationError {
            class: CLASS_NAME.to_string(),
            detail: format_jni_error(env, e),
        })?;

    // SAFETY: Each function pointer has the exact JNI signature of its method:
    // `(Ljava/lang/String;Ljava/lang/String;I)J` for `openStore` and
    // `(JLjava/lang/String;)[Ljava/lang/Object;` for `applyOp`.
    let methods = [
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("openStore"),
                jni_str!("(Ljava/lang/String;Ljava/lang/String;I)J"),
                native_open_store as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("applyOp"),
                jni_str!("(JLjava/lang/String;)[Ljava/lang/Object;"),
                native_apply_op as *mut c_void,
            )
        },
    ];

    // SAFETY: Every entry in `methods` matches `NativeProfiles`' declared static native signature.
    unsafe { env.register_native_methods(&class, &methods) }.map_err(|e| RegistrationError {
        class: CLASS_NAME.to_string(),
        detail: format_jni_error(env, e),
    })?;

    Ok(())
}

/// The key a store is opened with: the caller's Base64 text when it passes one, else the device key
/// derived here from the live probe's id for `os_type` (`OS` numbers it: 1 Windows, 2 macOS, 3 Linux).
fn store_key(base64_key: Option<String>, os_type: i32) -> StoreKey {
    match base64_key {
        Some(text) => StoreKey::Text(text),
        None => {
            let device_id = match vanilla_get_device_id(os_type) {
                Ok(id) => id,
                Err(_) => UNKNOWN_DEVICE_ID.to_string(),
            };
            StoreKey::Raw(key_from_device_id(&device_id))
        }
    }
}

/// Opens a store over `file` (not loaded, as the Java constructor leaves it) and returns its handle.
fn open_store(file: &str, base64_key: Option<String>, os_type: i32) -> i64 {
    let session = Session::open(PathBuf::from(file), store_key(base64_key, os_type));
    STORES.insert(Mutex::new(session))
}

/// The state of a store, whichever thread panicked holding it: the lock is held for one operation,
/// which either completes or rolls itself back, so the state behind a poisoned lock is whole.
fn session_of(store: &Mutex<Session>) -> MutexGuard<'_, Session> {
    match store.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// One operation on the store `handle`: its detail and the state it now holds, or the exception
/// `ProfilesSession` throws for it.
fn apply_op(handle: i64, op_json: &str) -> Result<(Option<String>, String), OpError> {
    let store = STORES.get(handle).ok_or_else(|| OpError {
        class: "java.lang.IllegalStateException".to_string(),
        message: Some(format!("unknown profiles store handle {handle}")),
    })?;
    let mut session = session_of(&store);
    let detail = session.apply(op_json)?;
    Ok((detail, session.state_json()))
}

extern "system" fn native_open_store<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    file: JString<'local>,
    base64_key: JString<'local>,
    os_type: jint,
) -> jlong {
    unowned_env
        .with_env(|env| -> Result<jlong, jni::errors::Error> {
            if file.is_null() {
                JavaException::new(
                    "java.lang.NullPointerException",
                    Some("file is null".to_string()),
                )
                .throw(env);
                return Ok(0);
            }
            let path = file.try_to_string(env)?;
            let key = if base64_key.is_null() {
                None
            } else {
                Some(base64_key.try_to_string(env)?)
            };
            Ok(open_store(&path, key, os_type))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_apply_op<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    op_json: JString<'local>,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            if op_json.is_null() {
                JavaException::new(
                    "java.lang.NullPointerException",
                    Some("opJson is null".to_string()),
                )
                .throw(env);
                return Ok(std::ptr::null_mut());
            }
            let op = op_json.try_to_string(env)?;
            match apply_op(handle, &op) {
                Ok((detail, state)) => {
                    let out = new_object_array(env, jni_str!("java/lang/Object"), 2)?;
                    if let Some(detail) = detail {
                        let text = env.new_string(detail)?;
                        let obj: JObject<'_> = text.into();
                        out.set_element(env, 0, &obj)?;
                    }
                    let text = env.new_string(state)?;
                    let obj: JObject<'_> = text.into();
                    out.set_element(env, 1, &obj)?;
                    Ok(out.into_raw())
                }
                Err(error) => {
                    JavaException::new(error.class, error.message).throw(env);
                    Ok(std::ptr::null_mut())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "0qq6QMM5oi03QmqBX0uITrP/cXaUCObZ/PH0AkcakHc=";
    const ADD_JAGEX: &str = "{\"op\":\"addJagex\",\"account\":{\"label\":\"Main\",\"sessionId\":\"sess\",\"characters\":[{\"accountId\":\"char-1\",\"bankPin\":\"4321\"}],\"selectedCharacterId\":\"char-1\"}}";

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "vitalite-profiles-test-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn os_type() -> i32 {
        match std::env::consts::OS {
            "windows" => 1,
            "macos" => 2,
            "linux" => 3,
            _ => 4,
        }
    }

    #[test]
    fn explicit_key_store_round_trips() {
        let dir = temp_dir("explicit");
        let file = dir.join("profiles.db");
        let path = file.to_str().unwrap().to_string();

        let handle = open_store(&path, Some(KEY.to_string()), 1);
        let (detail, _) = apply_op(handle, ADD_JAGEX).unwrap();
        assert!(detail.is_none());
        let (detail, state) = apply_op(handle, "{\"op\":\"getJagexList\"}").unwrap();
        assert!(detail.unwrap().contains("\"label\":\"Main\""));
        assert!(state.contains("\"selectedCharacterId\":\"char-1\""));

        let reopened = open_store(&path, Some(KEY.to_string()), 1);
        apply_op(reopened, "{\"op\":\"load\"}").unwrap();
        let (detail, _) = apply_op(reopened, "{\"op\":\"getJagexList\"}").unwrap();
        assert!(detail.unwrap().contains("\"accountId\":\"char-1\""));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn null_key_derives_from_live_device_id() {
        let dir = temp_dir("derived");
        let file = dir.join("profiles.db");
        let path = file.to_str().unwrap().to_string();
        let os_type = os_type();

        let handle = open_store(&path, None, os_type);
        apply_op(handle, ADD_JAGEX).unwrap();

        // The store the derivation names: a fresh session keyed with SHA-256 of the live probe's id
        // loads back what the null-key store saved.
        let device_id = match vanilla_get_device_id(os_type) {
            Ok(id) => id,
            Err(_) => UNKNOWN_DEVICE_ID.to_string(),
        };
        let mut expected = Session::open(file, StoreKey::Raw(key_from_device_id(&device_id)));
        expected.apply("{\"op\":\"load\"}").unwrap();
        let detail = expected.apply("{\"op\":\"getJagexList\"}").unwrap();
        assert!(detail.unwrap().contains("\"label\":\"Main\""));

        let _ = std::fs::remove_dir_all(&dir);
    }
}

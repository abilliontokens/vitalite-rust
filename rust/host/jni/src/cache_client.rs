use crate::transfer::{new_byte_array, new_object_array, read_int_array};
use crate::{RegistrationError, format_jni_error};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JClass, JIntArray, JObject, JString};
use jni::sys::{jint, jobjectArray};
use jni::{Env, EnvUnowned, NativeMethod, jni_str};
use std::ffi::c_void;

const CLASS_NAME: &str = "com/tonic/nativebridge/NativeCache";

pub fn register(env: &mut Env<'_>) -> Result<(), RegistrationError> {
    let class = env
        .find_class(jni_str!("com/tonic/nativebridge/NativeCache"))
        .map_err(|e| RegistrationError {
            class: CLASS_NAME.to_string(),
            detail: format_jni_error(env, e),
        })?;

    // SAFETY: `native_fetch_master_index` has the exact JNI signature
    // `(Ljava/lang/String;II[II)[Ljava/lang/Object;`.
    let methods = [unsafe {
        NativeMethod::from_raw_parts(
            jni_str!("fetchMasterIndex"),
            jni_str!("(Ljava/lang/String;II[II)[Ljava/lang/Object;"),
            native_fetch_master_index as *mut c_void,
        )
    }];

    // SAFETY: Every entry in `methods` matches `NativeCache`'s declared static native signature.
    unsafe { env.register_native_methods(&class, &methods) }.map_err(|e| RegistrationError {
        class: CLASS_NAME.to_string(),
        detail: format_jni_error(env, e),
    })?;

    Ok(())
}

extern "system" fn native_fetch_master_index<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    host: JString<'local>,
    port: jint,
    revision: jint,
    keys: JIntArray<'local>,
    timeout_seconds: jint,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            let out = new_object_array(env, jni_str!("java/lang/Object"), 2)?;

            if host.is_null() {
                let err = env.new_string("host is null")?;
                out.set_element(env, 1, &err)?;
                return Ok(out.into_raw());
            }

            if keys.is_null() {
                return Ok(out.into_raw());
            }

            let host_str = host.try_to_string(env)?;
            let keys_buf = read_int_array(env, &keys)?;

            let result = cache_client_rs::port::fetch_master_index(
                &host_str,
                port,
                revision,
                &keys_buf,
                timeout_seconds,
            );

            if let Some(index) = result.index {
                let jbytes = new_byte_array(env, &index)?;
                let obj: JObject<'_> = jbytes.into();
                out.set_element(env, 0, &obj)?;
            }
            if let Some(severe) = result.severe {
                let jmsg = env.new_string(severe)?;
                let obj: JObject<'_> = jmsg.into();
                out.set_element(env, 1, &obj)?;
            }

            Ok(out.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

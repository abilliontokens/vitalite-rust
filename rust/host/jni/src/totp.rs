use crate::{RegistrationError, format_jni_error};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JClass, JString, JThrowable};
use jni::strings::JNIString;
use jni::sys::{jlong, jstring};
use jni::{Env, EnvUnowned, NativeMethod, jni_sig, jni_str};
use std::ffi::c_void;

const CLASS_NAME: &str = "com/tonic/nativebridge/NativeTotp";

pub fn register(env: &mut Env<'_>) -> Result<(), RegistrationError> {
    let class = env
        .find_class(jni_str!("com/tonic/nativebridge/NativeTotp"))
        .map_err(|e| RegistrationError {
            class: CLASS_NAME.to_string(),
            detail: format_jni_error(env, e),
        })?;

    // SAFETY: `native_get_code` has the exact JNI signature `(Ljava/lang/String;J)Ljava/lang/String;`.
    let methods = [unsafe {
        NativeMethod::from_raw_parts(
            jni_str!("getCode"),
            jni_str!("(Ljava/lang/String;J)Ljava/lang/String;"),
            native_get_code as *mut c_void,
        )
    }];

    // SAFETY: Every entry in `methods` matches `NativeTotp`'s declared static native signature.
    unsafe { env.register_native_methods(&class, &methods) }.map_err(|e| RegistrationError {
        class: CLASS_NAME.to_string(),
        detail: format_jni_error(env, e),
    })?;

    Ok(())
}

extern "system" fn native_get_code<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    secret: JString<'local>,
    now_millis: jlong,
) -> jstring {
    unowned_env
        .with_env(|env| -> Result<jstring, jni::errors::Error> {
            if secret.is_null() {
                if let Ok(cls) = env.find_class(jni_str!("java/lang/NullPointerException"))
                    && let Ok(obj) = env.new_object(&cls, jni_sig!("()V"), &[])
                    && let Ok(thr) = env.cast_local::<JThrowable>(obj)
                {
                    let _ = env.throw(thr);
                }
                return Ok(std::ptr::null_mut());
            }
            let secret_str = secret.try_to_string(env)?;
            match totp_rs::port::code_at(secret_str, now_millis) {
                Ok(code) => Ok(env.new_string(code)?.into_raw()),
                Err(err) => {
                    throw_port_error(env, &err);
                    Ok(std::ptr::null_mut())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

fn throw_port_error(env: &mut Env<'_>, err: &str) {
    let (exc_class, msg) = if let Some((ty, rest)) = err.split_once(": ") {
        let cls = match ty {
            "IllegalArgumentException" => jni_str!("java/lang/IllegalArgumentException"),
            "ArrayIndexOutOfBoundsException" => {
                jni_str!("java/lang/ArrayIndexOutOfBoundsException")
            }
            "NullPointerException" => jni_str!("java/lang/NullPointerException"),
            _ => jni_str!("java/lang/RuntimeException"),
        };
        (cls, rest)
    } else {
        (jni_str!("java/lang/RuntimeException"), err)
    };
    let _ = env.throw_new(exc_class, JNIString::from(msg));
}

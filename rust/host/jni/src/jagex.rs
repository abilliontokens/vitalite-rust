//! `com.tonic.nativebridge.NativeJagex` (unit `jagex-auth`): the Jagex auth client and the
//! browser sign-in loopback over `jagex-auth-rs`, behind `JagexAuthClient`'s and
//! `JagexLogin`'s unchanged APIs.
//!
//! One crossing per HTTP request and per sign-in phase (ADR-023: per user action, not per
//! tick). `loginPoll` blocks the calling worker thread as `JagexLogin.await` does; the login
//! handle is shared (`Arc`) with no lock held across the poll, so `loginCancel` from another
//! thread sets the cancel flag and the blocked accept ends within one poll slice. An auth
//! failure the Java caller handles as a value comes back in-band as
//! `{kind, httpStatus, detail}`; an exception the original lets escape is thrown.

use crate::registry::HandleRegistry;
use crate::shared_map::JavaException;
use crate::transfer::new_object_array;
use crate::{RegistrationError, format_jni_error};
use jagex_auth_rs::port::{
    AuthClient, AuthError, HttpProxy, LoginAttempt, LoginOutcome, ProxyConfig, authorize_url,
    random_token,
};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JClass, JObject, JString};
use jni::sys::{jint, jlong, jobjectArray, jstring};
use jni::{Env, EnvUnowned, NativeMethod, jni_str};
use std::ffi::c_void;
use std::sync::Arc;

const CLASS_NAME: &str = "com/tonic/nativebridge/NativeJagex";

/// The open auth clients, each with its own cookie jar.
static CLIENTS: HandleRegistry<AuthClient> = HandleRegistry::new();

/// The bound sign-ins; shared so a poll and a cancel from two threads meet without a lock.
static LOGINS: HandleRegistry<LoginAttempt> = HandleRegistry::new();

pub fn register(env: &mut Env<'_>) -> Result<(), RegistrationError> {
    let class = env
        .find_class(jni_str!("com/tonic/nativebridge/NativeJagex"))
        .map_err(|e| RegistrationError {
            class: CLASS_NAME.to_string(),
            detail: format_jni_error(env, e),
        })?;

    // SAFETY: Each function pointer has the exact JNI signature of its method:
    // `(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)J`
    // for `authClientNew`, `(J)V` for `authClientClose`, `(JLjava/lang/String;)[Ljava/lang/String;`
    // for `createSession` and `listCharacters`,
    // `(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;` for `buildAuthorizeUrl`,
    // `(I)Ljava/lang/String;` for `randomToken`, `(ILjava/lang/String;)J` for `loginNew`,
    // `(JJ)[Ljava/lang/String;` for `loginPoll`, and `(J)V` for `loginCancel` and `loginClose`.
    let methods = [
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("authClientNew"),
                jni_str!(
                    "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)J"
                ),
                native_auth_client_new as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("authClientClose"),
                jni_str!("(J)V"),
                native_auth_client_close as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("createSession"),
                jni_str!("(JLjava/lang/String;)[Ljava/lang/String;"),
                native_create_session as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("listCharacters"),
                jni_str!("(JLjava/lang/String;)[Ljava/lang/String;"),
                native_list_characters as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("buildAuthorizeUrl"),
                jni_str!("(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;"),
                native_build_authorize_url as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("randomToken"),
                jni_str!("(I)Ljava/lang/String;"),
                native_random_token as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("loginNew"),
                jni_str!("(ILjava/lang/String;)J"),
                native_login_new as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("loginPoll"),
                jni_str!("(JJ)[Ljava/lang/String;"),
                native_login_poll as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("loginCancel"),
                jni_str!("(J)V"),
                native_login_cancel as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("loginClose"),
                jni_str!("(J)V"),
                native_login_close as *mut c_void,
            )
        },
    ];

    // SAFETY: Every entry in `methods` matches `NativeJagex`'s declared static native signature.
    unsafe { env.register_native_methods(&class, &methods) }.map_err(|e| RegistrationError {
        class: CLASS_NAME.to_string(),
        detail: format_jni_error(env, e),
    })?;

    Ok(())
}

fn unknown_handle(what: &str, handle: jlong) -> JavaException {
    JavaException::new(
        "java.lang.IllegalStateException",
        Some(format!("unknown {what} handle {handle}")),
    )
}

/// One scheme's proxy from the façade's raw property values, as the JDK's default
/// selector reads them (probed): no host means no proxy; an absent, zero or
/// non-numeric port takes the scheme default (80 http, 443 https); a numeric port
/// outside 1..=65535 is kept as the error the selector throws when selected.
fn proxy_endpoint(
    host: Option<String>,
    port_text: Option<String>,
    https: bool,
) -> (Option<HttpProxy>, Option<String>) {
    let Some(host) = host else {
        return (None, None);
    };
    let default_port = if https { 443 } else { 80 };
    let with_default = || {
        (
            Some(HttpProxy {
                host: host.clone(),
                port: default_port,
            }),
            None,
        )
    };
    match port_text {
        None => with_default(),
        Some(text) => match text.parse::<i64>() {
            Ok(value) if (1..=65535).contains(&value) => (
                Some(HttpProxy {
                    host,
                    port: value as u16,
                }),
                None,
            ),
            Ok(0) => with_default(),
            Ok(value) => (None, Some(value.to_string())),
            Err(_) => with_default(),
        },
    }
}

/// Opens an auth client over `base_url` with `proxies` and returns its handle.
fn auth_client_new(base_url: &str, proxies: ProxyConfig) -> jlong {
    CLIENTS.insert(AuthClient::new(base_url, proxies))
}

/// The in-band items for an auth failure, or the exception it throws instead: an exception
/// the original lets escape (`Thrown`) is thrown, the three handled shapes come back as
/// `{kind, httpStatus, detail}` (the detail only for `UNREACHABLE`, the rest is rebuilt by
/// the façade's factories from the status).
fn auth_error_items(error: AuthError) -> Result<Vec<Option<String>>, JavaException> {
    match error {
        AuthError::Thrown(thrown) => Err(JavaException::new(thrown.class, thrown.message)),
        AuthError::Rejected(status) => Ok(vec![
            Some("REJECTED".to_string()),
            Some(status.to_string()),
            Some(String::new()),
        ]),
        AuthError::Cloudflare(status) => Ok(vec![
            Some("CLOUDFLARE".to_string()),
            Some(status.to_string()),
            Some(String::new()),
        ]),
        AuthError::Unreachable(detail) | AuthError::Connect(detail) => Ok(vec![
            Some("UNREACHABLE".to_string()),
            Some("0".to_string()),
            Some(detail),
        ]),
    }
}

/// The `String[]` items of one `createSession` call.
fn create_session(
    handle: jlong,
    id_token: Option<&str>,
) -> Result<Vec<Option<String>>, JavaException> {
    let client = CLIENTS
        .get(handle)
        .ok_or_else(|| unknown_handle("auth client", handle))?;
    match client.create_session(id_token) {
        Ok(session_id) => Ok(vec![Some(String::new()), Some(session_id)]),
        Err(error) => auth_error_items(error),
    }
}

/// The `String[]` items of one `listCharacters` call: `{"", name, id, ...}` on success.
fn list_characters(
    handle: jlong,
    session_id: Option<&str>,
) -> Result<Vec<Option<String>>, JavaException> {
    let client = CLIENTS
        .get(handle)
        .ok_or_else(|| unknown_handle("auth client", handle))?;
    match client.list_characters(session_id) {
        Ok(characters) => {
            let mut items = vec![Some(String::new())];
            for (name, id) in characters {
                items.push(name);
                items.push(Some(id));
            }
            Ok(items)
        }
        Err(error) => auth_error_items(error),
    }
}

/// Binds a sign-in loopback and returns its handle; the bind's exception is thrown as the
/// original's is (`BindException`, or `IllegalArgumentException` for an out-of-range port).
fn login_new(port: jint, state: String) -> Result<jlong, JavaException> {
    let attempt = LoginAttempt::bind(
        i64::from(port),
        state,
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )
    .map_err(|error| JavaException::new(error.class, error.message))?;
    Ok(LOGINS.insert(attempt))
}

/// The `String[]` items of one `loginPoll` call.
fn login_poll(handle: jlong, timeout_ms: jlong) -> Result<Vec<Option<String>>, JavaException> {
    let attempt = LOGINS
        .get(handle)
        .ok_or_else(|| unknown_handle("login", handle))?;
    match attempt.poll(timeout_ms) {
        Ok(token) => Ok(vec![Some(String::new()), Some(token)]),
        Err(LoginOutcome::Kind(kind)) => Ok(vec![
            Some(kind.name().to_string()),
            Some(String::new()),
            Some(kind.message().to_string()),
        ]),
        Err(LoginOutcome::Thrown(thrown)) => Err(JavaException::new(thrown.class, thrown.message)),
    }
}

/// Sets one sign-in's cancel flag: a blocked `loginPoll` on another thread notices within
/// one accept slice and reports `CANCELLED`.
fn login_cancel(handle: jlong) {
    // A cancel racing the worker's close (or after it) is a no-op, as cancelling a
    // finished Java await is: the poll already reported its outcome.
    if let Some(attempt) = LOGINS.get(handle) {
        attempt.cancel();
    }
}

fn opt_string(env: &Env<'_>, value: &JString<'_>) -> Result<Option<String>, jni::errors::Error> {
    if value.is_null() {
        Ok(None)
    } else {
        Ok(Some(value.try_to_string(env)?))
    }
}

/// A `String[]` of `items` (null elements stay null), or a thrown exception's null array.
fn string_array(
    env: &mut Env<'_>,
    items: &[Option<String>],
) -> Result<jobjectArray, jni::errors::Error> {
    let out = new_object_array(env, jni_str!("java/lang/String"), items.len())?;
    for (index, item) in items.iter().enumerate() {
        let obj: JObject<'_> = match item {
            Some(text) => {
                let value = env.new_string(text)?;
                value.into()
            }
            None => JObject::null(),
        };
        out.set_element(env, index, &obj)?;
    }
    Ok(out.into_raw())
}
fn throw_null() -> JavaException {
    JavaException::new("java.lang.NullPointerException", None)
}

/// Runs one items-producing call as a native array result: the exception it reports is
/// thrown and the array is null, as the profiles binding does.
fn array_native(
    env: &mut Env<'_>,
    result: Result<Vec<Option<String>>, JavaException>,
) -> Result<jobjectArray, jni::errors::Error> {
    match result {
        Ok(items) => string_array(env, &items),
        Err(error) => {
            error.throw(env);
            Ok(std::ptr::null_mut())
        }
    }
}
extern "system" fn native_auth_client_new<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    base_url: JString<'local>,
    http_host: JString<'local>,
    http_port: JString<'local>,
    https_host: JString<'local>,
    https_port: JString<'local>,
    non_proxy: JString<'local>,
) -> jlong {
    unowned_env
        .with_env(|env| -> Result<jlong, jni::errors::Error> {
            if base_url.is_null() {
                throw_null().throw(env);
                return Ok(0);
            }
            let base_url = base_url.try_to_string(env)?;
            let (http, http_port_error) = proxy_endpoint(
                opt_string(env, &http_host)?,
                opt_string(env, &http_port)?,
                false,
            );
            let (https, https_port_error) = proxy_endpoint(
                opt_string(env, &https_host)?,
                opt_string(env, &https_port)?,
                true,
            );
            let proxies = ProxyConfig {
                http,
                https,
                http_port_error,
                https_port_error,
                non_proxy_hosts: opt_string(env, &non_proxy)?,
            };
            Ok(auth_client_new(&base_url, proxies))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_auth_client_close<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    unowned_env
        .with_env(|_env| -> Result<(), jni::errors::Error> {
            CLIENTS.remove(handle);
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>();
}

extern "system" fn native_create_session<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    id_token: JString<'local>,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            let token = opt_string(env, &id_token)?;
            array_native(env, create_session(handle, token.as_deref()))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_list_characters<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    session_id: JString<'local>,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            let session = opt_string(env, &session_id)?;
            array_native(env, list_characters(handle, session.as_deref()))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_build_authorize_url<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    state: JString<'local>,
    nonce: JString<'local>,
) -> jstring {
    unowned_env
        .with_env(|env| -> Result<jstring, jni::errors::Error> {
            if state.is_null() || nonce.is_null() {
                throw_null().throw(env);
                return Ok(std::ptr::null_mut());
            }
            let state = state.try_to_string(env)?;
            let nonce = nonce.try_to_string(env)?;
            let url = authorize_url(&state, &nonce);
            Ok(env.new_string(url)?.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_random_token<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    num_bytes: jint,
) -> jstring {
    unowned_env
        .with_env(|env| -> Result<jstring, jni::errors::Error> {
            if num_bytes < 0 {
                JavaException::new(
                    "java.lang.NegativeArraySizeException",
                    Some(num_bytes.to_string()),
                )
                .throw(env);
                return Ok(std::ptr::null_mut());
            }
            let token = random_token(num_bytes as usize);
            Ok(env.new_string(token)?.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_login_new<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    port: jint,
    state: JString<'local>,
) -> jlong {
    unowned_env
        .with_env(|env| -> Result<jlong, jni::errors::Error> {
            if state.is_null() {
                throw_null().throw(env);
                return Ok(0);
            }
            let state = state.try_to_string(env)?;
            match login_new(port, state) {
                Ok(handle) => Ok(handle),
                Err(error) => {
                    error.throw(env);
                    Ok(0)
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_login_poll<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    timeout_ms: jlong,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            array_native(env, login_poll(handle, timeout_ms))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_login_cancel<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    unowned_env
        .with_env(|_env| -> Result<(), jni::errors::Error> {
            login_cancel(handle);
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_login_close<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    unowned_env
        .with_env(|_env| -> Result<(), jni::errors::Error> {
            LOGINS.remove(handle);
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_port_rules() {
        // No host: no proxy and no error, whatever the port text is.
        assert_eq!(
            proxy_endpoint(None, Some("99999".to_string()), true),
            (None, None)
        );
        // Absent, zero and non-numeric ports take the scheme default (80 http, 443 https).
        for https in [false, true] {
            let default = if https { 443 } else { 80 };
            for text in [None, Some("0".to_string()), Some("abc".to_string())] {
                let (proxy, error) = proxy_endpoint(Some("proxy.example".to_string()), text, https);
                assert_eq!(error, None);
                assert_eq!(proxy.unwrap().port, default);
            }
        }
        let (proxy, error) = proxy_endpoint(
            Some("proxy.example".to_string()),
            Some("8080".to_string()),
            false,
        );
        assert_eq!(error, None);
        assert_eq!(proxy.unwrap().port, 8080);
        // Numeric but out of range is kept as the selector's error text.
        for text in ["99999", "-1", "65536"] {
            let (proxy, error) = proxy_endpoint(
                Some("proxy.example".to_string()),
                Some(text.to_string()),
                true,
            );
            assert!(proxy.is_none());
            assert_eq!(error.as_deref(), Some(text));
        }
    }

    #[test]
    fn unknown_handles_are_refused_except_cancel() {
        assert!(create_session(-1, None).is_err());
        assert!(list_characters(0, None).is_err());
        assert!(login_poll(0, 0).is_err());
        // Cancelling an unknown or zero handle is a no-op (a cancel racing close).
        login_cancel(0);
        login_cancel(999_999);
    }

    #[test]
    fn refused_connect_is_unreachable_not_silent() {
        // A port bound and closed again refuses the connect, as a dead service does: the
        // production shape is UNREACHABLE with the JDK's connect text. Tests run in
        // parallel, so another test's listener can take the just-freed port and accept,
        // reset or hold the connection; only a genuine refusal counts, and any other
        // outcome retries with a fresh port.
        let mut last = (String::new(), String::new(), String::new());
        for _ in 0..8 {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            drop(listener);
            let handle =
                auth_client_new(&format!("http://127.0.0.1:{port}"), ProxyConfig::default());
            let items = create_session(handle, Some("token")).unwrap();
            CLIENTS.remove(handle);
            let outcome: Vec<String> = items
                .iter()
                .map(|item| item.clone().unwrap_or_default())
                .collect();
            if outcome[0] == "UNREACHABLE"
                && outcome[1] == "0"
                && outcome[2].starts_with("Connection refused")
            {
                return;
            }
            last = (outcome[0].clone(), outcome[1].clone(), outcome[2].clone());
        }
        panic!("a closed port never refused the connect; last outcome {last:?}");
    }

    #[test]
    fn login_cancel_before_poll_reports_cancelled() {
        let handle = login_new(0, "state".to_string()).unwrap();
        login_cancel(handle);
        let items = login_poll(handle, 50).unwrap();
        assert_eq!(items[0].as_deref(), Some("CANCELLED"));
        LOGINS.remove(handle);
    }
}

//! `com.tonic.nativebridge.NativeIdentity` (unit `device-id`): the hardware id probe over `device-id-rs`.
//!
//! The probe runs the OS's own command and parses its output, as `DeviceID.vanillaGetDeviceID` does, so nothing is
//! called in Java and no field is read: the command line is split as `Runtime.exec(String)` splits it, the process's
//! output is read line by line, and the parsers are the port's. The command differs per OS, so one call is one probe
//! (ADR-023: per user action, not per tick).

use crate::shared_map::JavaException;
use crate::{RegistrationError, format_jni_error};
use device_id_rs::port::{parse_linux, parse_mac, parse_windows};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JClass, JString};
use jni::sys::{jint, jstring};
use jni::{Env, EnvUnowned, NativeMethod, jni_str};
use std::ffi::c_void;
use std::process::{Command, Stdio};

const CLASS_NAME: &str = "com/tonic/nativebridge/NativeIdentity";

/// `DeviceID.UNKNOWN_DEVICE_ID`.
const UNKNOWN_DEVICE_ID: &str = "12345678-0000-0000-0000-123456789012";

pub fn register(env: &mut Env<'_>) -> Result<(), RegistrationError> {
    let class = env
        .find_class(jni_str!("com/tonic/nativebridge/NativeIdentity"))
        .map_err(|e| RegistrationError {
            class: CLASS_NAME.to_string(),
            detail: format_jni_error(env, e),
        })?;

    // SAFETY: Each function pointer has the exact JNI signature of its method: `(I)Ljava/lang/String;` for
    // `vanillaGetDeviceID` and `(ILjava/lang/String;)Ljava/lang/String;` for `parse`.
    let methods = [
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("vanillaGetDeviceID"),
                jni_str!("(I)Ljava/lang/String;"),
                native_vanilla_get_device_id as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("parse"),
                jni_str!("(ILjava/lang/String;)Ljava/lang/String;"),
                native_parse as *mut c_void,
            )
        },
    ];

    // SAFETY: Every entry in `methods` matches `NativeIdentity`'s declared static native signature.
    unsafe { env.register_native_methods(&class, &methods) }.map_err(|e| RegistrationError {
        class: CLASS_NAME.to_string(),
        detail: format_jni_error(env, e),
    })?;

    Ok(())
}

/// The command line of an OS, as `DeviceID.vanillaGetDeviceID` writes it, or `None` for an OS it does not know.
fn command_line(os_type: i32) -> Option<&'static str> {
    match os_type {
        1 => Some("wmic csproduct get UUID"),
        2 => Some("system_profiler SPHardwareDataType | awk '/UUID/ { print $3; }'"),
        3 => Some("cat /etc/machine-id"),
        _ => None,
    }
}

/// Runs a command line as `Runtime.exec(String)` does (no shell, split on single spaces) and returns its output, each
/// line followed by a newline, or `None` when it cannot run.
fn exec(command: &str) -> Option<String> {
    let mut words = command.trim().split(' ');
    let program = words.next()?;
    let output = Command::new(program)
        .args(words)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let mut text = String::new();
    // Java's InputStreamReader decodes the platform charset: UTF-8 on these platforms
    let mut lines = output.stdout.split(|&b| b == b'\n').peekable();
    while let Some(line) = lines.next() {
        if lines.peek().is_none() {
            // the last piece after the final newline is not a line
            break;
        }
        text.push_str(&String::from_utf8_lossy(line));
        text.push('\n');
    }
    Some(text)
}

/// The value a parser's JSON document holds, or the exception it reports.
fn parsed(document: &str) -> Result<String, JavaException> {
    let value: serde_json::Value = serde_json::from_str(document)
        .map_err(|e| JavaException::new("java.lang.IllegalStateException", Some(e.to_string())))?;
    if let Some(value) = value.get("value").and_then(|v| v.as_str()) {
        return Ok(value.to_string());
    }
    if value.get("value").is_some_and(|v| v.is_null()) {
        let error = &value["error"];
        let class = error["class"]
            .as_str()
            .unwrap_or("java.lang.RuntimeException");
        let message = error["message"].as_str().map(str::to_string);
        return Err(JavaException::new(class, message));
    }
    Err(JavaException::new(
        "java.lang.IllegalStateException",
        Some("the parser answered neither a value nor an error".to_string()),
    ))
}

/// `DeviceID.vanillaGetDeviceID`: the id for an OS, run and parsed as the original does. A parse that throws is
/// swallowed, as the original's catch does, and leaves the id unknown (the Windows fallback then runs).
pub(crate) fn vanilla_get_device_id(os_type: i32) -> Result<String, JavaException> {
    let Some(command) = command_line(os_type) else {
        return Ok("Unknown".to_string());
    };
    let mut device_id = UNKNOWN_DEVICE_ID.to_string();
    if let Some(output) = exec(command) {
        let document = match os_type {
            1 => parse_windows(output),
            2 => parse_mac(output),
            _ => parse_linux(output),
        };
        // a parser or the parse that throws is swallowed, as the original's catch does: the id stays unknown
        if let Ok(document) = document
            && let Ok(id) = parsed(&document)
        {
            device_id = id;
        }
    }
    if os_type == 1 && (device_id.is_empty() || device_id == UNKNOWN_DEVICE_ID) {
        device_id = windows_product_uuid();
    }
    Ok(device_id)
}

/// `DeviceID.windowsProductUuid`: powershell's product UUID, else the unknown id.
fn windows_product_uuid() -> String {
    let output = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "(Get-CimInstance Win32_ComputerSystemProduct).UUID",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    if let Ok(output) = output {
        let text = String::from_utf8_lossy(&output.stdout);
        let line = text.lines().next().unwrap_or("");
        if !line.trim().is_empty() {
            return line.trim().to_string();
        }
    }
    UNKNOWN_DEVICE_ID.to_string()
}

extern "system" fn native_vanilla_get_device_id<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    os_type: jint,
) -> jstring {
    unowned_env
        .with_env(|env| -> Result<jstring, jni::errors::Error> {
            match vanilla_get_device_id(os_type) {
                Ok(id) => Ok(env.new_string(id)?.into_raw()),
                Err(error) => {
                    error.throw(env);
                    Ok(std::ptr::null_mut())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// `DeviceID.parse(osType, output)`: one of the parsers, whose exception is thrown as the original's is.
fn parse(os_type: i32, output: String) -> Result<String, JavaException> {
    let document = match os_type {
        1 => parse_windows(output),
        2 => parse_mac(output),
        _ => parse_linux(output),
    }
    .map_err(|message| JavaException::new("java.lang.IllegalStateException", Some(message)))?;
    parsed(&document)
}

extern "system" fn native_parse<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    os_type: jint,
    output: JString<'local>,
) -> jstring {
    unowned_env
        .with_env(|env| -> Result<jstring, jni::errors::Error> {
            if output.is_null() {
                return Ok(std::ptr::null_mut());
            }
            let text = output.try_to_string(env)?;
            match parse(os_type, text) {
                Ok(id) => Ok(env.new_string(id)?.into_raw()),
                Err(error) => {
                    error.throw(env);
                    Ok(std::ptr::null_mut())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_os_runs_nothing() {
        assert_eq!(vanilla_get_device_id(4).unwrap(), "Unknown");
        assert_eq!(command_line(0), None);
        assert_eq!(command_line(-1), None);
    }

    #[test]
    fn a_parser_document_gives_its_value_or_its_exception() {
        assert_eq!(parsed(r#"{"value":"abc","error":null}"#).unwrap(), "abc");
        let error = parsed(
            r#"{"value":null,"error":{"class":"java.lang.StringIndexOutOfBoundsException","message":"begin -1, end 3, length 3"}}"#,
        )
        .unwrap_err();
        assert_eq!(
            format!("{error:?}"),
            r#"JavaException { class: "java.lang.StringIndexOutOfBoundsException", message: Some("begin -1, end 3, length 3") }"#
        );
    }

    #[cfg(windows)]
    #[test]
    fn exec_splits_like_runtime_exec_and_keeps_the_line_endings() {
        // cmd is a real program of every Windows box; its output of /c echo is the text, wrapped as the reader gives it
        let output = exec("cmd /c echo hello").expect("cmd runs");
        assert!(output.starts_with("hello"), "{output:?}");
        assert!(output.ends_with('\n'));
        // a program that does not exist cannot run: no output, as the original's catch leaves the id unknown
        assert_eq!(exec("this-program-does-not-exist-anywhere"), None);
    }

    #[cfg(unix)]
    #[test]
    fn exec_splits_like_runtime_exec_and_keeps_the_line_endings() {
        // echo is a real program of every Unix box
        let output = exec("echo hello").expect("echo runs");
        assert!(output.starts_with("hello"), "{output:?}");
        assert!(output.ends_with('\n'));
        assert_eq!(exec("this-program-does-not-exist-anywhere"), None);
        assert!(exec("cat /etc/machine-id").is_some());
    }
}

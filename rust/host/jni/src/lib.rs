mod cache_client;
mod collision_map;
mod hub;
mod identity;
mod jagex;
mod mouse_packet;
mod object_map;
mod packet_map;
mod pathfinder;
mod profiler;
mod profiles;
mod rapids;
pub mod registry;
mod scene_reach;
mod sea_graph;
mod sea_map;
mod sea_planner;
mod shared_map;
mod totp;
mod trajectory;
pub mod transfer;
use std::ffi::c_void;

/// Structured Java exception to throw back across JNI.
#[derive(Debug, Clone)]
pub struct JavaThrow {
    pub class: &'static str,
    pub message: String,
}

impl JavaThrow {
    pub fn new(class: &'static str, message: impl Into<String>) -> Self {
        Self {
            class,
            message: message.into(),
        }
    }
}

/// Error returned when binding native methods to a Java class fails.
#[derive(Debug, Clone)]
pub struct RegistrationError {
    pub class: String,
    pub detail: String,
}

impl std::fmt::Display for RegistrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.class, self.detail)
    }
}

pub(crate) fn format_jni_error(env: &mut jni::Env<'_>, err: jni::errors::Error) -> String {
    if env.exception_check() {
        env.exception_clear();
    }
    err.to_string()
}

/// Registers every native method across all domains via `RegisterNatives`.
pub fn register_all(env: &mut jni::Env<'_>) -> Result<(), RegistrationError> {
    totp::register(env)?;
    cache_client::register(env)?;
    scene_reach::register(env)?;
    collision_map::register(env)?;
    pathfinder::register(env)?;
    object_map::register(env)?;
    hub::register(env)?;
    sea_map::register(env)?;
    sea_graph::register(env)?;
    rapids::register(env)?;
    sea_planner::register(env)?;
    mouse_packet::register(env)?;
    packet_map::register(env)?;
    trajectory::register(env)?;
    identity::register(env)?;
    profiles::register(env)?;
    jagex::register(env)?;
    profiler::register(env)?;
    Ok(())
}
/// Entry point when loaded via `System.load` (`-Dvitalite.native.lib=...`).
///
/// # Safety
/// Called by the JVM loader with a valid `JavaVM` pointer.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn JNI_OnLoad(
    vm: *mut jni::sys::JavaVM,
    _reserved: *mut c_void,
) -> jni::sys::jint {
    if vm.is_null() {
        return jni::sys::JNI_ERR;
    }

    let java_vm = unsafe { jni::JavaVM::from_raw(vm) };

    let res = java_vm.attach_current_thread(|env| -> Result<(), jni::errors::Error> {
        if let Err(err) = register_all(env) {
            eprintln!("Native registration failed: {err}");
            return Err(jni::errors::Error::JniCall(jni::errors::JniError::Unknown));
        }
        Ok(())
    });
    match res {
        Ok(()) => jni::sys::JNI_VERSION_1_8,
        Err(_) => jni::sys::JNI_ERR,
    }
}

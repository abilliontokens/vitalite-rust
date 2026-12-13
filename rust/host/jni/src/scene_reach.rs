use crate::transfer::{
    new_boolean_array, new_int_array, new_long_array, read_int_array, read_long_array,
    scratch_bool, scratch_i32,
};
use crate::{RegistrationError, format_jni_error};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JClass, JIntArray, JLongArray};
use jni::strings::JNIString;
use jni::sys::{jbooleanArray, jint, jintArray, jlongArray};
use jni::{Env, EnvUnowned, NativeMethod, jni_str};
use std::ffi::c_void;

const CLASS_NAME: &str = "com/tonic/nativebridge/NativeReach";

pub fn register(env: &mut Env<'_>) -> Result<(), RegistrationError> {
    let class = env
        .find_class(jni_str!("com/tonic/nativebridge/NativeReach"))
        .map_err(|e| RegistrationError {
            class: CLASS_NAME.to_string(),
            detail: format_jni_error(env, e),
        })?;

    // SAFETY: Each function pointer matches the exact JNI signature of the corresponding
    // static native method in `com.tonic.nativebridge.NativeReach`.
    let methods = [
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("flood"),
                jni_str!("([IIIII)[Z"),
                native_flood as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("walkDistances"),
                jni_str!("([IIIII)[I"),
                native_walk_distances as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("strategicPath"),
                jni_str!("(IIII[IIIIIIII[J[J[J)[J"),
                native_strategic_path as *mut c_void,
            )
        },
    ];

    // SAFETY: Every entry in `methods` matches `NativeReach`'s declared static native signatures.
    unsafe { env.register_native_methods(&class, &methods) }.map_err(|e| RegistrationError {
        class: CLASS_NAME.to_string(),
        detail: format_jni_error(env, e),
    })?;

    Ok(())
}

fn checked_grid_len(size_x: jint, size_y: jint) -> Option<(usize, usize, usize)> {
    let sx = usize::try_from(size_x).ok()?;
    let sy = usize::try_from(size_y).ok()?;
    let total = sx.checked_mul(sy)?;
    Some((sx, sy, total))
}

extern "system" fn native_flood<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    flags: JIntArray<'local>,
    size_x: jint,
    size_y: jint,
    start_x: jint,
    start_y: jint,
) -> jbooleanArray {
    unowned_env
        .with_env(|env| -> Result<jbooleanArray, jni::errors::Error> {
            let Some((sx, sy, total)) = checked_grid_len(size_x, size_y) else {
                let _ = env.throw_new(
                    jni_str!("java/lang/IllegalArgumentException"),
                    JNIString::from("bad scene dimensions"),
                );
                return Ok(std::ptr::null_mut());
            };
            if flags.is_null() {
                let _ = env.throw_new(
                    jni_str!("java/lang/NullPointerException"),
                    JNIString::from("flags is null"),
                );
                return Ok(std::ptr::null_mut());
            }
            let flags_buf = read_int_array(env, &flags)?;
            if flags_buf.len() < total {
                let _ = env.throw_new(
                    jni_str!("java/lang/IllegalArgumentException"),
                    JNIString::from("bad scene dimensions"),
                );
                return Ok(std::ptr::null_mut());
            }
            let mut out = scratch_bool(total);
            scene_reach_rs::port::flood_scene(
                &flags_buf,
                sx,
                sy,
                0,
                sx,
                sy,
                start_x,
                start_y,
                out.as_mut_vec(),
            );
            Ok(new_boolean_array(env, &out)?.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_walk_distances<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    flags: JIntArray<'local>,
    size_x: jint,
    size_y: jint,
    start_x: jint,
    start_y: jint,
) -> jintArray {
    unowned_env
        .with_env(|env| -> Result<jintArray, jni::errors::Error> {
            let Some((sx, sy, total)) = checked_grid_len(size_x, size_y) else {
                let _ = env.throw_new(
                    jni_str!("java/lang/IllegalArgumentException"),
                    JNIString::from("bad walkDistances dimensions"),
                );
                return Ok(std::ptr::null_mut());
            };
            if flags.is_null() {
                let _ = env.throw_new(
                    jni_str!("java/lang/NullPointerException"),
                    JNIString::from("flags is null"),
                );
                return Ok(std::ptr::null_mut());
            }
            let flags_buf = read_int_array(env, &flags)?;
            if flags_buf.len() < total {
                let _ = env.throw_new(
                    jni_str!("java/lang/IllegalArgumentException"),
                    JNIString::from("bad walkDistances dimensions"),
                );
                return Ok(std::ptr::null_mut());
            }
            let mut out = scratch_i32(total);
            scene_reach_rs::port::walk_distances_scene(
                &flags_buf,
                sx,
                sy,
                start_x,
                start_y,
                out.as_mut_vec(),
            );
            Ok(new_int_array(env, &out)?.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[allow(clippy::too_many_arguments)]
extern "system" fn native_strategic_path<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    scene_size: jint,
    base_x: jint,
    base_y: jint,
    plane: jint,
    local_flags: JIntArray<'local>,
    local_w: jint,
    local_h: jint,
    local_base_x: jint,
    local_base_y: jint,
    local_plane: jint,
    start_x: jint,
    start_y: jint,
    goals: JLongArray<'local>,
    dangerous: JLongArray<'local>,
    impassible: JLongArray<'local>,
) -> jlongArray {
    unowned_env
        .with_env(|env| -> Result<jlongArray, jni::errors::Error> {
            let local_buf = if local_flags.is_null() || local_w < 0 {
                None
            } else {
                let Some((lw, lh, total)) = checked_grid_len(local_w, local_h) else {
                    let _ = env.throw_new(
                        jni_str!("java/lang/IllegalArgumentException"),
                        JNIString::from("bad local flags dimensions"),
                    );
                    return Ok(std::ptr::null_mut());
                };
                let buf = read_int_array(env, &local_flags)?;
                if buf.len() != total {
                    let _ = env.throw_new(
                        jni_str!("java/lang/IllegalArgumentException"),
                        JNIString::from("local flags length mismatch"),
                    );
                    return Ok(std::ptr::null_mut());
                }
                Some((buf, lw, lh))
            };

            let goals_buf = if goals.is_null() {
                None
            } else {
                Some(read_long_array(env, &goals)?)
            };
            let dangerous_buf = if dangerous.is_null() {
                None
            } else {
                Some(read_long_array(env, &dangerous)?)
            };
            let impassible_buf = if impassible.is_null() {
                None
            } else {
                Some(read_long_array(env, &impassible)?)
            };

            let (lf_slice, lw, lh) = match &local_buf {
                Some((buf, w, h)) => (Some(&buf[..]), *w, *h),
                None => (None, 0, 0),
            };
            let g_slice: &[i64] = goals_buf.as_deref().unwrap_or(&[]);
            let d_slice: &[i64] = dangerous_buf.as_deref().unwrap_or(&[]);
            let i_slice: &[i64] = impassible_buf.as_deref().unwrap_or(&[]);

            match scene_reach_rs::port::strategic_path_scene(
                scene_size,
                base_x,
                base_y,
                plane,
                lf_slice,
                lw,
                lh,
                local_base_x,
                local_base_y,
                local_plane,
                start_x,
                start_y,
                g_slice,
                d_slice,
                i_slice,
            ) {
                Ok(Some(path)) => Ok(new_long_array(env, &path)?.into_raw()),
                Ok(None) => Ok(std::ptr::null_mut()),
                Err(msg) => {
                    let cls = if msg.starts_with("Index ") {
                        jni_str!("java/lang/ArrayIndexOutOfBoundsException")
                    } else {
                        jni_str!("java/lang/IllegalArgumentException")
                    };
                    let _ = env.throw_new(cls, JNIString::from(msg));
                    Ok(std::ptr::null_mut())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

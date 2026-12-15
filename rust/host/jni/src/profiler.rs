//! `com.tonic.nativebridge.NativeProfiler`: the Phase 6 profiler units over
//! `gc-pause-stats-rs`, `frame-stats-rs`, `heap-diff-rs` and `dcmd-parsers-rs`.
//!
//! One crossing per `getStatistics()` call, per `GET /profiler/frames`, per heap
//! capture or diff and per diagnostic-command output (ADR-023). Results cross as
//! parallel primitive and `String` arrays in an `Object[]`; nothing parses JSON
//! on the way back. A failure the original throws is thrown here at the same
//! point: a `NullPointerException` for a null text or array argument (the
//! originals dereference them at once) and the port's `NumberFormatException`
//! verbatim. `stack-analyzer` and `profiler-json` will register additively on
//! this class in a later wiring.

use crate::shared_map::JavaException;
use crate::transfer::{
    new_double_array, new_int_array, new_long_array, new_object_array, read_long_array,
};
use crate::{RegistrationError, format_jni_error};
use heap_diff_rs::port::{ClassCount, heap_diff, parse_histogram, readable};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JClass, JLongArray, JObject, JObjectArray, JString};
use jni::sys::{jdoubleArray, jlong, jlongArray, jobjectArray, jstring};
use jni::{Env, EnvUnowned, NativeMethod, jni_str};
use std::ffi::c_void;

const CLASS_NAME: &str = "com/tonic/nativebridge/NativeProfiler";

pub fn register(env: &mut Env<'_>) -> Result<(), RegistrationError> {
    let class = env
        .find_class(jni_str!("com/tonic/nativebridge/NativeProfiler"))
        .map_err(|e| RegistrationError {
            class: CLASS_NAME.to_string(),
            detail: format_jni_error(env, e),
        })?;

    // SAFETY: Every function pointer has the exact JNI signature of its method:
    // `gcStatistics` `([J)[J`, `frameTimes` `([JJ)[D`, `heapParse`
    // `(Ljava/lang/String;J)[Ljava/lang/Object;`, `heapDiff`
    // `([Ljava/lang/String;[Ljava/lang/String;[J[J[Ljava/lang/String;[Ljava/lang/String;[J[J)[Ljava/lang/Object;`,
    // `readableClassName` `(Ljava/lang/String;)Ljava/lang/String;` and
    // `parseCodeList`, `parseCodeCache` and `parseVmFlags`
    // `(Ljava/lang/String;)[Ljava/lang/Object;`.
    let methods = [
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("gcStatistics"),
                jni_str!("([J)[J"),
                native_gc_statistics as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("frameTimes"),
                jni_str!("([JJ)[D"),
                native_frame_times as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("heapParse"),
                jni_str!("(Ljava/lang/String;J)[Ljava/lang/Object;"),
                native_heap_parse as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("heapDiff"),
                jni_str!(
                    "([Ljava/lang/String;[Ljava/lang/String;[J[J[Ljava/lang/String;[Ljava/lang/String;[J[J)[Ljava/lang/Object;"
                ),
                native_heap_diff as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("readableClassName"),
                jni_str!("(Ljava/lang/String;)Ljava/lang/String;"),
                native_readable_class_name as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("parseCodeList"),
                jni_str!("(Ljava/lang/String;)[Ljava/lang/Object;"),
                native_parse_code_list as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("parseCodeCache"),
                jni_str!("(Ljava/lang/String;)[Ljava/lang/Object;"),
                native_parse_code_cache as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("parseVmFlags"),
                jni_str!("(Ljava/lang/String;)[Ljava/lang/Object;"),
                native_parse_vm_flags as *mut c_void,
            )
        },
    ];

    // SAFETY: Every entry in `methods` matches `NativeProfiler`'s declared static native signature.
    unsafe { env.register_native_methods(&class, &methods) }.map_err(|e| RegistrationError {
        class: CLASS_NAME.to_string(),
        detail: format_jni_error(env, e),
    })?;

    Ok(())
}

/// The `NullPointerException` the originals throw on a null argument (JDK 11:
/// no message).
fn null_argument() -> JavaException {
    JavaException::new("java.lang.NullPointerException", None)
}

/// A port error written `<class>: <message>` (the ports' only failures are
/// `NumberFormatException`s from the numeric parses) as the exception the
/// original throws.
fn port_error(text: &str) -> JavaException {
    match text.split_once(": ") {
        Some(("NumberFormatException", message)) => {
            JavaException::new("java.lang.NumberFormatException", Some(message.to_string()))
        }
        Some((class, message)) if class.contains('.') => {
            JavaException::new(class, Some(message.to_string()))
        }
        Some((class, message)) => {
            JavaException::new(format!("java.lang.{class}"), Some(message.to_string()))
        }
        None => JavaException::new("java.lang.RuntimeException", Some(text.to_string())),
    }
}

/// Stores an array just made in an element of the result.
fn put<'local>(
    env: &mut Env<'local>,
    out: &JObjectArray<'local>,
    index: usize,
    element: impl Into<JObject<'local>>,
) -> jni::errors::Result<()> {
    let element: JObject<'local> = element.into();
    out.set_element(env, index, &element)?;
    env.delete_local_ref(element);
    Ok(())
}

/// A `String[]` of `items`.
fn string_array<'local>(
    env: &mut Env<'local>,
    items: &[String],
) -> jni::errors::Result<JObjectArray<'local>> {
    let out = new_object_array(env, jni_str!("java/lang/String"), items.len())?;
    for (index, item) in items.iter().enumerate() {
        let value = env.new_string(item)?;
        put(env, &out, index, value)?;
    }
    Ok(out)
}

/// Every string of `array`, with the `NullPointerException` thrown and `None`
/// answered for a null array or a null element: the Java lists these arrays are
/// flattened from hold no nulls (a parse's captures and totals never do), and
/// the seam's transport cannot carry one either.
fn read_strings<'local>(
    env: &mut Env<'local>,
    array: &JObjectArray<'local, JString<'local>>,
) -> jni::errors::Result<Option<Vec<String>>> {
    if array.is_null() {
        null_argument().throw(env);
        return Ok(None);
    }
    let len = array.len(env)?;
    let mut strings = Vec::with_capacity(len);
    for index in 0..len {
        let element = array.get_element(env, index)?;
        if element.is_null() {
            null_argument().throw(env);
            return Ok(None);
        }
        let text = element.try_to_string(env);
        env.delete_local_ref(element);
        strings.push(text?);
    }
    Ok(Some(strings))
}

/// One class list flattened as typed rows: `None` once an exception is thrown.
fn read_counts<'local>(
    env: &mut Env<'local>,
    names: &JObjectArray<'local, JString<'local>>,
    modules: &JObjectArray<'local, JString<'local>>,
    instances: &JLongArray<'local>,
    bytes: &JLongArray<'local>,
    what: &str,
) -> jni::errors::Result<Option<Vec<ClassCount>>> {
    if names.is_null() || modules.is_null() || instances.is_null() || bytes.is_null() {
        null_argument().throw(env);
        return Ok(None);
    }
    let (Some(names), Some(modules)) = (read_strings(env, names)?, read_strings(env, modules)?)
    else {
        return Ok(None);
    };
    let instances = read_long_array(env, instances)?;
    let bytes = read_long_array(env, bytes)?;
    if modules.len() != names.len() || instances.len() != names.len() || bytes.len() != names.len()
    {
        JavaException::new(
            "java.lang.IllegalArgumentException",
            Some(format!("{what} arrays have different lengths")),
        )
        .throw(env);
        return Ok(None);
    }
    let counts = names
        .into_iter()
        .zip(modules)
        .zip(instances.iter().copied())
        .zip(bytes.iter().copied())
        .map(|(((name, module), instances), bytes)| ClassCount {
            name,
            module,
            instances,
            bytes,
        })
        .collect();
    Ok(Some(counts))
}

extern "system" fn native_gc_statistics<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    durations_ms: JLongArray<'local>,
) -> jlongArray {
    unowned_env
        .with_env(|env| -> Result<jlongArray, jni::errors::Error> {
            if durations_ms.is_null() {
                null_argument().throw(env);
                return Ok(std::ptr::null_mut());
            }
            let durations = read_long_array(env, &durations_ms)?;
            let stats = gc_pause_stats_rs::port::gc_statistics(&durations);
            Ok(new_long_array(env, &stats)?.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_frame_times<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    window: JLongArray<'local>,
    now: jlong,
) -> jdoubleArray {
    unowned_env
        .with_env(|env| -> Result<jdoubleArray, jni::errors::Error> {
            if window.is_null() {
                null_argument().throw(env);
                return Ok(std::ptr::null_mut());
            }
            let window = read_long_array(env, &window)?;
            let stats = frame_stats_rs::port::frame_times_window(&window, now);
            Ok(new_double_array(env, &stats)?.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// The columns of a class list, as parallel arrays.
fn columns(counts: &[ClassCount]) -> (Vec<String>, Vec<String>, Vec<i64>, Vec<i64>) {
    (
        counts.iter().map(|count| count.name.clone()).collect(),
        counts.iter().map(|count| count.module.clone()).collect(),
        counts.iter().map(|count| count.instances).collect(),
        counts.iter().map(|count| count.bytes).collect(),
    )
}

extern "system" fn native_heap_parse<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    text: JString<'local>,
    time: jlong,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            if text.is_null() {
                null_argument().throw(env);
                return Ok(std::ptr::null_mut());
            }
            let text = text.try_to_string(env)?;
            let snapshot = match parse_histogram(&text, time) {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    port_error(&error).throw(env);
                    return Ok(std::ptr::null_mut());
                }
            };
            let (names, modules, instances, bytes) = columns(&snapshot.classes);
            let out = new_object_array(env, jni_str!("java/lang/Object"), 5)?;
            let names_array = string_array(env, &names)?;
            put(env, &out, 0, names_array)?;
            let modules_array = string_array(env, &modules)?;
            put(env, &out, 1, modules_array)?;
            let instances_array = new_long_array(env, &instances)?;
            put(env, &out, 2, instances_array)?;
            let bytes_array = new_long_array(env, &bytes)?;
            put(env, &out, 3, bytes_array)?;
            let totals = new_long_array(env, &[snapshot.total_instances, snapshot.total_bytes])?;
            put(env, &out, 4, totals)?;
            Ok(out.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_heap_diff<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    before_names: JObjectArray<'local, JString<'local>>,
    before_modules: JObjectArray<'local, JString<'local>>,
    before_instances: JLongArray<'local>,
    before_bytes: JLongArray<'local>,
    after_names: JObjectArray<'local, JString<'local>>,
    after_modules: JObjectArray<'local, JString<'local>>,
    after_instances: JLongArray<'local>,
    after_bytes: JLongArray<'local>,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            // `diffOf` totals the before list first, then the after list; a null
            // before list is the empty heap, a null after list dereferences.
            let before = if before_names.is_null() {
                None
            } else {
                match read_counts(
                    env,
                    &before_names,
                    &before_modules,
                    &before_instances,
                    &before_bytes,
                    "before",
                )? {
                    Some(counts) => Some(counts),
                    None => return Ok(std::ptr::null_mut()),
                }
            };
            let Some(after) = read_counts(
                env,
                &after_names,
                &after_modules,
                &after_instances,
                &after_bytes,
                "after",
            )?
            else {
                return Ok(std::ptr::null_mut());
            };
            let rows = heap_diff(before.as_deref(), &after);
            let names: Vec<String> = rows.iter().map(|row| row.name.clone()).collect();
            let modules: Vec<String> = rows.iter().map(|row| row.module.clone()).collect();
            let instances_before: Vec<i64> = rows.iter().map(|row| row.instances_before).collect();
            let instances_after: Vec<i64> = rows.iter().map(|row| row.instances_after).collect();
            let bytes_before: Vec<i64> = rows.iter().map(|row| row.bytes_before).collect();
            let bytes_after: Vec<i64> = rows.iter().map(|row| row.bytes_after).collect();
            let out = new_object_array(env, jni_str!("java/lang/Object"), 6)?;
            let names_array = string_array(env, &names)?;
            put(env, &out, 0, names_array)?;
            let modules_array = string_array(env, &modules)?;
            put(env, &out, 1, modules_array)?;
            let before_array = new_long_array(env, &instances_before)?;
            put(env, &out, 2, before_array)?;
            let after_array = new_long_array(env, &instances_after)?;
            put(env, &out, 3, after_array)?;
            let bytes_before_array = new_long_array(env, &bytes_before)?;
            put(env, &out, 4, bytes_before_array)?;
            let bytes_after_array = new_long_array(env, &bytes_after)?;
            put(env, &out, 5, bytes_after_array)?;
            Ok(out.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_readable_class_name<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    jvm_name: JString<'local>,
) -> jstring {
    unowned_env
        .with_env(|env| -> Result<jstring, jni::errors::Error> {
            if jvm_name.is_null() {
                null_argument().throw(env);
                return Ok(std::ptr::null_mut());
            }
            let name = jvm_name.try_to_string(env)?;
            Ok(env.new_string(readable(&name))?.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

/// The text of a command output, or the `NullPointerException` the parse throws
/// on it, thrown and answered as `None`.
fn output_text<'local>(
    env: &mut Env<'local>,
    output: &JString<'local>,
) -> jni::errors::Result<Option<String>> {
    if output.is_null() {
        null_argument().throw(env);
        return Ok(None);
    }
    Ok(Some(output.try_to_string(env)?))
}

extern "system" fn native_parse_code_list<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    output: JString<'local>,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            let Some(output) = output_text(env, &output)? else {
                return Ok(std::ptr::null_mut());
            };
            let methods = match dcmd_parsers_rs::port::parse_code_list(&output) {
                Ok(methods) => methods,
                Err(error) => {
                    port_error(&error).throw(env);
                    return Ok(std::ptr::null_mut());
                }
            };
            let names: Vec<String> = methods.iter().map(|method| method.3.clone()).collect();
            let signatures: Vec<String> = methods.iter().map(|method| method.4.clone()).collect();
            let int_column = |pick: fn(&dcmd_parsers_rs::port::CodeMethod) -> i64| {
                methods
                    .iter()
                    .map(|method| pick(method) as i32)
                    .collect::<Vec<i32>>()
            };
            let out = new_object_array(env, jni_str!("java/lang/Object"), 6)?;
            let compile_ids = new_int_array(env, &int_column(|m| m.0))?;
            put(env, &out, 0, compile_ids)?;
            let tiers = new_int_array(env, &int_column(|m| m.1))?;
            put(env, &out, 1, tiers)?;
            let states = new_int_array(env, &int_column(|m| m.2))?;
            put(env, &out, 2, states)?;
            let names_array = string_array(env, &names)?;
            put(env, &out, 3, names_array)?;
            let signatures_array = string_array(env, &signatures)?;
            put(env, &out, 4, signatures_array)?;
            let code_sizes: Vec<i64> = methods.iter().map(|method| method.5).collect();
            let sizes_array = new_long_array(env, &code_sizes)?;
            put(env, &out, 5, sizes_array)?;
            Ok(out.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_parse_code_cache<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    output: JString<'local>,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            let Some(output) = output_text(env, &output)? else {
                return Ok(std::ptr::null_mut());
            };
            let cache = match dcmd_parsers_rs::port::parse_code_cache(&output) {
                Ok(cache) => cache,
                Err(error) => {
                    port_error(&error).throw(env);
                    return Ok(std::ptr::null_mut());
                }
            };
            let names: Vec<String> = cache
                .segments
                .iter()
                .map(|segment| segment.0.clone())
                .collect();
            let mut kb = Vec::with_capacity(cache.segments.len() * 4);
            for segment in &cache.segments {
                kb.extend([segment.1, segment.2, segment.3, segment.4]);
            }
            let counts = [
                cache.blobs as i32,
                cache.nmethods as i32,
                cache.adapters as i32,
            ];
            let out = new_object_array(env, jni_str!("java/lang/Object"), 4)?;
            let names_array = string_array(env, &names)?;
            put(env, &out, 0, names_array)?;
            let kb_array = new_long_array(env, &kb)?;
            put(env, &out, 1, kb_array)?;
            let counts_array = new_int_array(env, &counts)?;
            put(env, &out, 2, counts_array)?;
            let compilation = env.new_string(cache.compilation)?;
            put(env, &out, 3, compilation)?;
            Ok(out.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_parse_vm_flags<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    output: JString<'local>,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            let Some(output) = output_text(env, &output)? else {
                return Ok(std::ptr::null_mut());
            };
            let flags = match dcmd_parsers_rs::port::parse_vm_flags(&output) {
                Ok(flags) => flags,
                Err(error) => {
                    port_error(&error).throw(env);
                    return Ok(std::ptr::null_mut());
                }
            };
            let column = |pick: fn(&dcmd_parsers_rs::port::Flag) -> &String| {
                flags
                    .iter()
                    .map(|flag| pick(flag).clone())
                    .collect::<Vec<String>>()
            };
            let out = new_object_array(env, jni_str!("java/lang/Object"), 5)?;
            let types_array = string_array(env, &column(|f| &f.0))?;
            put(env, &out, 0, types_array)?;
            let names_array = string_array(env, &column(|f| &f.1))?;
            put(env, &out, 1, names_array)?;
            let values_array = string_array(env, &column(|f| &f.2))?;
            put(env, &out, 2, values_array)?;
            let kinds_array = string_array(env, &column(|f| &f.3))?;
            put(env, &out, 3, kinds_array)?;
            let origins_array = string_array(env, &column(|f| &f.4))?;
            put(env, &out, 4, origins_array)?;
            Ok(out.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

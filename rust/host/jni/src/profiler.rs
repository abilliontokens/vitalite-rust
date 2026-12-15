//! `com.tonic.nativebridge.NativeProfiler`: the Phase 6 profiler units over
//! `gc-pause-stats-rs`, `frame-stats-rs`, `heap-diff-rs`, `dcmd-parsers-rs`,
//! `stack-analyzer-rs` and `profiler-json-rs`.
//!
//! One crossing per `getStatistics()` call, per `GET /profiler/frames`, per heap
//! capture or diff, per diagnostic-command output, per recording analysis and
//! per HTTP request (ADR-023). Inputs cross as parallel primitive and `String`
//! arrays. A failure the original throws is thrown here at the same point: a
//! `NullPointerException` for a null text or array argument (the originals
//! dereference them at once) and the port's `NumberFormatException` verbatim.

use crate::shared_map::JavaException;
use crate::transfer::{
    new_double_array, new_int_array, new_long_array, new_object_array, read_boolean_array,
    read_double_array, read_int_array, read_long_array,
};
use crate::{RegistrationError, format_jni_error};
use heap_diff_rs::port::{ClassCount, heap_diff, parse_histogram, readable};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{
    JBooleanArray, JClass, JDoubleArray, JIntArray, JLongArray, JObject, JObjectArray, JString,
};
use jni::sys::{jboolean, jdoubleArray, jint, jlong, jlongArray, jobjectArray, jstring};
use jni::{Env, EnvUnowned, NativeMethod, jni_str};
use stack_analyzer_rs::port::{Event, EventKind, FlameNode, Frame, HashSim, Results, TreeNode};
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
    // `(Ljava/lang/String;)[Ljava/lang/Object;`, `analyzeAll`
    // `([I[Z[Ljava/lang/String;[J[Ljava/lang/String;[Ljava/lang/String;[I[Ljava/lang/String;[Ljava/lang/String;ILjava/lang/String;IJJZZ)Ljava/lang/String;`,
    // `renderMethodsJson`
    // `([Ljava/lang/String;[Ljava/lang/String;[Ljava/lang/String;[J[JJJZJIIILjava/lang/String;)Ljava/lang/String;`,
    // `renderAllocRowsJson`
    // `([Ljava/lang/String;[J[JJJZLjava/lang/String;)Ljava/lang/String;`,
    // `renderLockRowsJson` `([Ljava/lang/String;[JILjava/lang/String;)Ljava/lang/String;`,
    // `renderExactJson`
    // `([Ljava/lang/String;[J[D[D[D[DJZ)Ljava/lang/String;`, and
    // `renderMethodJson`
    // `(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;III[Ljava/lang/String;[I[Ljava/lang/String;[I)Ljava/lang/String;`.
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
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("analyzeAll"),
                jni_str!(
                    "([I[Z[Ljava/lang/String;[J[Ljava/lang/String;[Ljava/lang/String;[I[Ljava/lang/String;[Ljava/lang/String;ILjava/lang/String;IJJZZ)Ljava/lang/String;"
                ),
                native_analyze_all as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("renderMethodsJson"),
                jni_str!(
                    "([Ljava/lang/String;[Ljava/lang/String;[Ljava/lang/String;[J[JJJZJIIILjava/lang/String;)Ljava/lang/String;"
                ),
                native_render_methods_json as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("renderAllocRowsJson"),
                jni_str!("([Ljava/lang/String;[J[JJJZLjava/lang/String;)Ljava/lang/String;"),
                native_render_alloc_rows_json as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("renderLockRowsJson"),
                jni_str!("([Ljava/lang/String;[JILjava/lang/String;)Ljava/lang/String;"),
                native_render_lock_rows_json as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("renderExactJson"),
                jni_str!("([Ljava/lang/String;[J[D[D[D[DJZ)Ljava/lang/String;"),
                native_render_exact_json as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("renderMethodJson"),
                jni_str!(
                    "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;III[Ljava/lang/String;[I[Ljava/lang/String;[I)Ljava/lang/String;"
                ),
                native_render_method_json as *mut c_void,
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

/// The `IllegalArgumentException` for parallel arrays whose lengths disagree: a
/// façade contract the production callers always keep (they flatten one list).
fn illegal_argument(message: impl Into<String>) -> JavaException {
    JavaException::new("java.lang.IllegalArgumentException", Some(message.into()))
}

/// Every element of `array`, null elements kept as `None` (the event columns
/// hold nulls outside their kind), with the `NullPointerException` thrown and
/// `None` answered for a null array.
fn read_optional_strings<'local>(
    env: &mut Env<'local>,
    array: &JObjectArray<'local, JString<'local>>,
) -> jni::errors::Result<Option<Vec<Option<String>>>> {
    if array.is_null() {
        null_argument().throw(env);
        return Ok(None);
    }
    let len = array.len(env)?;
    let mut strings = Vec::with_capacity(len);
    for index in 0..len {
        let element = array.get_element(env, index)?;
        if element.is_null() {
            strings.push(None);
            continue;
        }
        let text = element.try_to_string(env);
        env.delete_local_ref(element);
        strings.push(Some(text?));
    }
    Ok(Some(strings))
}

/// `SeamJson.escapeString`, as the stack port's serializer writes it: quote,
/// backslash, and every UTF-16 code unit below 0x20 or above 0x7E as a
/// lowercase `\uXXXX` escape.
fn push_escaped(out: &mut String, value: &str) {
    out.push('"');
    for unit in value.encode_utf16() {
        match unit {
            0x22 => out.push_str("\\\""),
            0x5c => out.push_str("\\\\"),
            0x20..=0x7e => out.push(unit as u8 as char),
            _ => out.push_str(&format!("\\u{unit:04x}")),
        }
    }
    out.push('"');
}

enum JsonField<'a> {
    Num(i64),
    Str(&'a str),
    Raw(String),
}

fn json_object(fields: &[(&str, JsonField<'_>)]) -> String {
    let mut out = String::from("{");
    for (index, (key, field)) in fields.iter().enumerate() {
        out.push_str(if index == 0 { "" } else { "," });
        push_escaped(&mut out, key);
        out.push(':');
        match field {
            JsonField::Num(value) => out.push_str(&value.to_string()),
            JsonField::Str(value) => push_escaped(&mut out, value),
            JsonField::Raw(value) => out.push_str(value),
        }
    }
    out.push('}');
    out
}

fn json_objects<T, const N: usize>(
    items: &[T],
    fields: impl Fn(&T) -> [(&str, JsonField<'_>); N],
) -> String {
    let mut out = String::from("[");
    for (index, item) in items.iter().enumerate() {
        out.push_str(if index == 0 { "" } else { "," });
        out.push_str(&json_object(&fields(item)));
    }
    out.push(']');
    out
}

fn json_joined<T>(items: &[T], render: impl Fn(&T) -> String) -> String {
    let mut out = String::from("[");
    for (index, item) in items.iter().enumerate() {
        out.push_str(if index == 0 { "" } else { "," });
        out.push_str(&render(item));
    }
    out.push(']');
    out
}

fn sim_sequence(sim: &HashSim) -> Vec<String> {
    let mut seq = sim.keys.clone();
    seq.extend(sim.trailing.iter().map(|&i| sim.keys[i].clone()));
    seq
}

fn strings_json(items: &[String]) -> String {
    json_joined(items, |item| {
        let mut text = String::new();
        push_escaped(&mut text, item);
        text
    })
}

fn flame_json(node: &FlameNode) -> String {
    json_object(&[
        ("method", JsonField::Str(&node.method)),
        ("className", JsonField::Str(&node.class_name)),
        ("package", JsonField::Str(&node.package)),
        ("samples", JsonField::Num(node.samples)),
        (
            "children",
            JsonField::Raw(json_joined(&node.children, flame_json)),
        ),
    ])
}

fn tree_json(node: &TreeNode) -> String {
    json_object(&[
        ("method", JsonField::Str(&node.method)),
        ("className", JsonField::Str(&node.class_name)),
        ("package", JsonField::Str(&node.package)),
        ("total", JsonField::Num(i64::from(node.total))),
        ("self", JsonField::Num(i64::from(node.self_samples))),
        (
            "children",
            JsonField::Raw(json_joined(&node.children, tree_json)),
        ),
        (
            "seq",
            JsonField::Raw(strings_json(&sim_sequence(&node.sim))),
        ),
    ])
}

fn pairs_json(pairs: &[(String, i32)]) -> String {
    json_joined(pairs, |pair| {
        let mut text = String::from("[");
        push_escaped(&mut text, &pair.0);
        text.push(',');
        text.push_str(&pair.1.to_string());
        text.push(']');
        text
    })
}

fn rows_json(rows: &[(String, i64, i64)]) -> String {
    json_joined(rows, |row| {
        let mut text = String::from("[");
        push_escaped(&mut text, &row.0);
        text.push(',');
        text.push_str(&row.1.to_string());
        text.push(',');
        text.push_str(&row.2.to_string());
        text.push(']');
        text
    })
}

/// The one JSON document `analyzeAll` answers: the seam's results shape and
/// field order, so Java rebuilds the views in the order the port emits them.
fn results_json(results: &Results) -> String {
    let methods = json_objects(&results.methods, |method| {
        [
            ("key", JsonField::Str(&method.0)),
            ("self", JsonField::Num(i64::from(method.1))),
            ("total", JsonField::Num(i64::from(method.2))),
        ]
    });
    let native_methods = json_objects(&results.native_methods, |method| {
        [
            ("key", JsonField::Str(&method.0)),
            ("self", JsonField::Num(i64::from(method.1))),
            ("total", JsonField::Num(i64::from(method.2))),
        ]
    });
    let method_nodes = json_objects(&results.method_nodes, |node| {
        [
            ("key", JsonField::Str(&node.key)),
            ("className", JsonField::Str(&node.class_name)),
            ("methodName", JsonField::Str(&node.method_name)),
            ("packageName", JsonField::Str(&node.package_name)),
            ("self", JsonField::Num(i64::from(node.self_samples))),
            ("total", JsonField::Num(i64::from(node.total_samples))),
            ("callers", JsonField::Raw(pairs_json(&node.callers))),
            ("callees", JsonField::Raw(pairs_json(&node.callees))),
            (
                "callersSeq",
                JsonField::Raw(strings_json(&sim_sequence(&node.callers_sim))),
            ),
            (
                "calleesSeq",
                JsonField::Raw(strings_json(&sim_sequence(&node.callees_sim))),
            ),
        ]
    });
    let allocations = match &results.allocations {
        None => "null".to_string(),
        Some(allocations) => json_object(&[
            ("totalBytes", JsonField::Num(allocations.total_bytes)),
            ("byClass", JsonField::Raw(rows_json(&allocations.by_class))),
            ("bySite", JsonField::Raw(rows_json(&allocations.by_site))),
            (
                "byClassSeq",
                JsonField::Raw(strings_json(&results.alloc_class_seq)),
            ),
            (
                "bySiteSeq",
                JsonField::Raw(strings_json(&results.alloc_site_seq)),
            ),
        ]),
    };
    let lock_waits = match &results.lock_waits {
        None => "null".to_string(),
        Some(waits) => json_object(&[
            (
                "waits",
                JsonField::Raw(json_joined(&waits.waits, |row| {
                    let mut text = String::from("[");
                    push_escaped(&mut text, &row.0);
                    text.push(',');
                    text.push_str(&row.1.to_string());
                    text.push(',');
                    text.push_str(&row.2.to_string());
                    text.push(',');
                    text.push_str(&row.3.to_string());
                    text.push(']');
                    text
                })),
            ),
            ("seq", JsonField::Raw(strings_json(&results.lock_seq))),
        ]),
    };
    json_object(&[
        (
            "totalSamples",
            JsonField::Num(i64::from(results.total_samples)),
        ),
        (
            "truncatedSamples",
            JsonField::Num(i64::from(results.truncated_samples)),
        ),
        (
            "nativeSamples",
            JsonField::Num(i64::from(results.native_samples)),
        ),
        ("samplePeriodMs", JsonField::Num(results.sample_period_ms)),
        ("start", JsonField::Num(results.start_ms)),
        ("end", JsonField::Num(results.end_ms)),
        ("methods", JsonField::Raw(methods)),
        ("nativeMethods", JsonField::Raw(native_methods)),
        ("flame", JsonField::Raw(flame_json(&results.flame))),
        ("callTree", JsonField::Raw(tree_json(&results.call_tree))),
        (
            "callersTree",
            JsonField::Raw(tree_json(&results.callers_tree)),
        ),
        ("methodNodes", JsonField::Raw(method_nodes)),
        ("allocations", JsonField::Raw(allocations)),
        ("lockWaits", JsonField::Raw(lock_waits)),
        ("statsSeq", JsonField::Raw(strings_json(&results.stats_seq))),
        (
            "nativeSeq",
            JsonField::Raw(strings_json(&results.native_seq)),
        ),
        ("nodesSeq", JsonField::Raw(strings_json(&results.nodes_seq))),
    ])
}

extern "system" fn native_analyze_all<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    event_kinds: JIntArray<'local>,
    event_truncated: JBooleanArray<'local>,
    event_object_classes: JObjectArray<'local, JString<'local>>,
    event_values: JLongArray<'local>,
    event_threads: JObjectArray<'local, JString<'local>>,
    event_locks: JObjectArray<'local, JString<'local>>,
    frame_starts: JIntArray<'local>,
    frame_classes: JObjectArray<'local, JString<'local>>,
    frame_methods: JObjectArray<'local, JString<'local>>,
    filter_mode: jint,
    filter: JString<'local>,
    sample_period_ms: jint,
    start_ms: jlong,
    end_ms: jlong,
    allocations_recorded: jboolean,
    locks_recorded: jboolean,
) -> jstring {
    unowned_env
        .with_env(|env| -> Result<jstring, jni::errors::Error> {
            if event_kinds.is_null()
                || event_truncated.is_null()
                || event_object_classes.is_null()
                || event_values.is_null()
                || event_threads.is_null()
                || event_locks.is_null()
                || frame_starts.is_null()
                || frame_classes.is_null()
                || frame_methods.is_null()
                || filter.is_null()
            {
                null_argument().throw(env);
                return Ok(std::ptr::null_mut());
            }
            let filter_text = filter.try_to_string(env)?;
            let kinds = read_int_array(env, &event_kinds)?;
            let truncated = read_boolean_array(env, &event_truncated)?;
            let values = read_long_array(env, &event_values)?;
            let starts = read_int_array(env, &frame_starts)?;
            let count = kinds.len();
            let Some(object_classes) = read_optional_strings(env, &event_object_classes)? else {
                return Ok(std::ptr::null_mut());
            };
            let Some(threads) = read_optional_strings(env, &event_threads)? else {
                return Ok(std::ptr::null_mut());
            };
            let Some(locks) = read_optional_strings(env, &event_locks)? else {
                return Ok(std::ptr::null_mut());
            };
            let (Some(frame_classes), Some(frame_methods)) = (
                read_strings(env, &frame_classes)?,
                read_strings(env, &frame_methods)?,
            ) else {
                return Ok(std::ptr::null_mut());
            };
            if truncated.len() != count
                || values.len() != count
                || object_classes.len() != count
                || threads.len() != count
                || locks.len() != count
                || starts.len() != count + 1
                || frame_methods.len() != frame_classes.len()
            {
                illegal_argument("event arrays have different lengths").throw(env);
                return Ok(std::ptr::null_mut());
            }
            let mut events = Vec::with_capacity(count);
            for index in 0..count {
                let (begin, end) = (starts[index], starts[index + 1]);
                if begin < 0 || end < begin || end as usize > frame_classes.len() {
                    illegal_argument("frameStarts is out of range").throw(env);
                    return Ok(std::ptr::null_mut());
                }
                let frames: Vec<Frame> = (begin as usize..end as usize)
                    .map(|frame| Frame {
                        class_name: frame_classes[frame].clone(),
                        method_name: frame_methods[frame].clone(),
                    })
                    .collect();
                let kind = match kinds[index] {
                    0 => EventKind::Cpu {
                        truncated: truncated[index],
                    },
                    1 => EventKind::Native,
                    2 => {
                        let Some(object_class) = &object_classes[index] else {
                            null_argument().throw(env);
                            return Ok(std::ptr::null_mut());
                        };
                        EventKind::Alloc {
                            object_class: object_class.clone(),
                            bytes: values[index],
                        }
                    }
                    3 => {
                        let (Some(thread), Some(lock)) = (&threads[index], &locks[index]) else {
                            null_argument().throw(env);
                            return Ok(std::ptr::null_mut());
                        };
                        EventKind::LockWait {
                            thread: thread.clone(),
                            lock: lock.clone(),
                            nanos: values[index],
                        }
                    }
                    other => {
                        illegal_argument(format!("unknown event kind {other}")).throw(env);
                        return Ok(std::ptr::null_mut());
                    }
                };
                events.push(Event { kind, frames });
            }
            let results = stack_analyzer_rs::port::analyze(
                filter_mode,
                &filter_text,
                &events,
                i64::from(sample_period_ms),
                start_ms,
                end_ms,
                allocations_recorded,
                locks_recorded,
            );
            Ok(env.new_string(results_json(&results))?.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_render_methods_json<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    keys: JObjectArray<'local, JString<'local>>,
    classes: JObjectArray<'local, JString<'local>>,
    methods: JObjectArray<'local, JString<'local>>,
    selfs: JLongArray<'local>,
    totals: JLongArray<'local>,
    total_samples: jlong,
    period_ms: jlong,
    native_mode: jboolean,
    recording_duration_ms: jlong,
    truncated_samples: jint,
    native_samples: jint,
    method_count: jint,
    rows_key: JString<'local>,
) -> jstring {
    unowned_env
        .with_env(|env| -> Result<jstring, jni::errors::Error> {
            if keys.is_null()
                || classes.is_null()
                || methods.is_null()
                || selfs.is_null()
                || totals.is_null()
                || rows_key.is_null()
            {
                null_argument().throw(env);
                return Ok(std::ptr::null_mut());
            }
            let rows_key = rows_key.try_to_string(env)?;
            let (Some(keys), Some(classes), Some(methods)) = (
                read_strings(env, &keys)?,
                read_strings(env, &classes)?,
                read_strings(env, &methods)?,
            ) else {
                return Ok(std::ptr::null_mut());
            };
            let selfs = read_long_array(env, &selfs)?;
            let totals = read_long_array(env, &totals)?;
            if selfs.len() != keys.len()
                || totals.len() != keys.len()
                || (!native_mode && (classes.len() != keys.len() || methods.len() != keys.len()))
            {
                illegal_argument("method rows have different lengths").throw(env);
                return Ok(std::ptr::null_mut());
            }
            let text = profiler_json_rs::port::render_methods_json(
                &keys,
                &classes,
                &methods,
                &selfs,
                &totals,
                total_samples,
                period_ms,
                native_mode,
                recording_duration_ms,
                i64::from(truncated_samples),
                i64::from(native_samples),
                i64::from(method_count),
                &rows_key,
            );
            Ok(env.new_string(text)?.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_render_alloc_rows_json<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    names: JObjectArray<'local, JString<'local>>,
    bytes: JLongArray<'local>,
    events: JLongArray<'local>,
    total_bytes: jlong,
    top: jlong,
    use_readable: jboolean,
    name_key: JString<'local>,
) -> jstring {
    unowned_env
        .with_env(|env| -> Result<jstring, jni::errors::Error> {
            if names.is_null() || bytes.is_null() || events.is_null() || name_key.is_null() {
                null_argument().throw(env);
                return Ok(std::ptr::null_mut());
            }
            let name_key = name_key.try_to_string(env)?;
            let Some(names) = read_strings(env, &names)? else {
                return Ok(std::ptr::null_mut());
            };
            let bytes = read_long_array(env, &bytes)?;
            let events = read_long_array(env, &events)?;
            if bytes.len() != names.len() || events.len() != names.len() {
                illegal_argument("allocation rows have different lengths").throw(env);
                return Ok(std::ptr::null_mut());
            }
            let text = profiler_json_rs::port::render_alloc_rows_json(
                &names,
                &bytes,
                &events,
                total_bytes,
                top,
                use_readable,
                &name_key,
            );
            Ok(env.new_string(text)?.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_render_lock_rows_json<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    keys: JObjectArray<'local, JString<'local>>,
    totals: JLongArray<'local>,
    top: jint,
    thread_filter: JString<'local>,
) -> jstring {
    unowned_env
        .with_env(|env| -> Result<jstring, jni::errors::Error> {
            if keys.is_null() || totals.is_null() || thread_filter.is_null() {
                null_argument().throw(env);
                return Ok(std::ptr::null_mut());
            }
            let thread_filter = thread_filter.try_to_string(env)?;
            let Some(keys) = read_strings(env, &keys)? else {
                return Ok(std::ptr::null_mut());
            };
            let totals = read_long_array(env, &totals)?;
            if totals.len() != keys.len() * 3 {
                illegal_argument("lock totals are not one triple per key").throw(env);
                return Ok(std::ptr::null_mut());
            }
            let triples: Vec<(i64, i64, i64)> = (0..keys.len())
                .map(|index| {
                    (
                        totals[index * 3],
                        totals[index * 3 + 1],
                        totals[index * 3 + 2],
                    )
                })
                .collect();
            let text = profiler_json_rs::port::render_lock_rows_json(
                &keys,
                &triples,
                i64::from(top),
                &thread_filter,
            );
            Ok(env.new_string(text)?.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_render_exact_json<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    labels: JObjectArray<'local, JString<'local>>,
    calls: JLongArray<'local>,
    total_ms: JDoubleArray<'local>,
    avg_ms: JDoubleArray<'local>,
    min_ms: JDoubleArray<'local>,
    max_ms: JDoubleArray<'local>,
    timestamp_ms: jlong,
    enabled: jboolean,
) -> jstring {
    unowned_env
        .with_env(|env| -> Result<jstring, jni::errors::Error> {
            if labels.is_null()
                || calls.is_null()
                || total_ms.is_null()
                || avg_ms.is_null()
                || min_ms.is_null()
                || max_ms.is_null()
            {
                null_argument().throw(env);
                return Ok(std::ptr::null_mut());
            }
            let Some(labels) = read_strings(env, &labels)? else {
                return Ok(std::ptr::null_mut());
            };
            let calls = read_long_array(env, &calls)?;
            let total_ms = read_double_array(env, &total_ms)?;
            let avg_ms = read_double_array(env, &avg_ms)?;
            let min_ms = read_double_array(env, &min_ms)?;
            let max_ms = read_double_array(env, &max_ms)?;
            if calls.len() != labels.len()
                || total_ms.len() != labels.len()
                || avg_ms.len() != labels.len()
                || min_ms.len() != labels.len()
                || max_ms.len() != labels.len()
            {
                illegal_argument("exact rows have different lengths").throw(env);
                return Ok(std::ptr::null_mut());
            }
            let text = profiler_json_rs::port::render_exact_json(
                &labels,
                &calls,
                &total_ms,
                &avg_ms,
                &min_ms,
                &max_ms,
                timestamp_ms,
                enabled,
            );
            Ok(env.new_string(text)?.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_render_method_json<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    method_key: JString<'local>,
    class_name: JString<'local>,
    method_name: JString<'local>,
    self_samples: jint,
    node_total_samples: jint,
    total_samples: jint,
    caller_keys: JObjectArray<'local, JString<'local>>,
    caller_counts: JIntArray<'local>,
    callee_keys: JObjectArray<'local, JString<'local>>,
    callee_counts: JIntArray<'local>,
) -> jstring {
    unowned_env
        .with_env(|env| -> Result<jstring, jni::errors::Error> {
            if method_key.is_null()
                || class_name.is_null()
                || method_name.is_null()
                || caller_keys.is_null()
                || caller_counts.is_null()
                || callee_keys.is_null()
                || callee_counts.is_null()
            {
                null_argument().throw(env);
                return Ok(std::ptr::null_mut());
            }
            let method_key = method_key.try_to_string(env)?;
            let class_name = class_name.try_to_string(env)?;
            let method_name = method_name.try_to_string(env)?;
            let (Some(caller_keys), Some(callee_keys)) = (
                read_strings(env, &caller_keys)?,
                read_strings(env, &callee_keys)?,
            ) else {
                return Ok(std::ptr::null_mut());
            };
            let caller_counts = read_int_array(env, &caller_counts)?;
            let callee_counts = read_int_array(env, &callee_counts)?;
            if caller_counts.len() != caller_keys.len() || callee_counts.len() != callee_keys.len()
            {
                illegal_argument("caller and callee rows have different lengths").throw(env);
                return Ok(std::ptr::null_mut());
            }
            let widen = |counts: &[i32]| {
                counts
                    .iter()
                    .map(|count| i64::from(*count))
                    .collect::<Vec<i64>>()
            };
            let text = profiler_json_rs::port::render_method_json(
                &method_key,
                &class_name,
                &method_name,
                i64::from(self_samples),
                i64::from(node_total_samples),
                i64::from(total_samples),
                &caller_keys,
                &widen(&caller_counts),
                &callee_keys,
                &widen(&callee_counts),
            );
            Ok(env.new_string(text)?.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

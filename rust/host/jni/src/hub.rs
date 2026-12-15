//! `com.tonic.nativebridge.NativeHub` (unit `hub`): the plugin hub's fetch, download, hash,
//! signature, version, repository and state-file logic over `hub-rs`, behind the unchanged
//! APIs of `HubFetcher`, `HubSignature`, `HubVersions`, `HubRepo` and `HubState` (the callers
//! `HubService`, `HubLoader` and `HubIcons` do not change).
//!
//! One crossing per fetch, download, hash, check or state read/write (ADR-023: per request or
//! user action, never per tick). Text the port keeps as UTF-16 units crosses as `char[]` so lone
//! surrogates survive; the state mirror crosses as one flattened snapshot `Object[]`, never as
//! the seam's JSON documents. A failure the original throws crosses in-band as its class and
//! message for the facade to rebuild (`HubFetcher`'s download, hash and escaped fetch
//! exceptions, whose classes include the two-argument `java.nio.file` constructors JNI cannot
//! throw directly); the version, repository and signature checks throw theirs here, as the
//! originals do (`NumberFormatException`, `IllegalArgumentException`, and the null-key
//! `NullPointerException`, all `String`- or no-argument-constructed).
//!
//! The port's HTTP client connects directly and makes no proxy decision, so the binding makes
//! the JDK-default-selector decision from the facade's five raw properties: when a proxy would
//! be selected for the address, fetch and download answer `"proxy"` and the facade keeps its
//! Java path for that call. `file:` addresses never select one. A redirect that changes scheme
//! or host after a direct first hop is the documented residue of that decision.

use crate::shared_map::JavaException;
use crate::transfer::{
    copy_primitive_array, new_boolean_array, new_int_array, new_long_array, new_object_array,
    new_primitive_array, read_byte_array,
};
use crate::{RegistrationError, format_jni_error};
use hub_rs::port::{
    HubState, Installed, JavaError, Manifest, Plugin, Repo, compare_versions, download_to_file_secs,
    fetch_manifest, repo_label, resolve_repo, runs_on_version, sha256_file, verify_signature,
};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JBooleanArray, JByteArray, JCharArray, JClass, JIntArray, JLongArray, JObject, JObjectArray, JString};
use jni::sys::{jboolean, jcharArray, jint, jlong, jobjectArray};
use jni::{Env, EnvUnowned, NativeMethod, jni_str};
use std::ffi::c_void;
use std::path::Path;

const CLASS_NAME: &str = "com/tonic/nativebridge/NativeHub";

pub fn register(env: &mut Env<'_>) -> Result<(), RegistrationError> {
    let class = env
        .find_class(jni_str!("com/tonic/nativebridge/NativeHub"))
        .map_err(|e| RegistrationError {
            class: CLASS_NAME.to_string(),
            detail: format_jni_error(env, e),
        })?;

    // SAFETY: Every function pointer has the exact JNI signature of its method:
    // `fetchManifest` `([CZLjava/lang/String;Ljava/lang/String;J[Ljava/lang/Object;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)[Ljava/lang/Object;`,
    // `downloadToFile` `([CLjava/lang/String;JLjava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)[Ljava/lang/Object;`,
    // `sha256File` and `readState` `(Ljava/lang/String;)[Ljava/lang/Object;`,
    // `verifySignature` `([B[C[C)Z`, `compareVersions` `([C[C)I`, `runsOnVersion` `([C[C)Z`,
    // `resolveRepo` and `repoLabel` `([C)[C`, and `saveState`
    // `(Ljava/lang/String;[Ljava/lang/Object;)[[C`.
    let methods = [
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("fetchManifest"),
                jni_str!("([CZLjava/lang/String;Ljava/lang/String;J[Ljava/lang/Object;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)[Ljava/lang/Object;"),
                native_fetch_manifest as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("downloadToFile"),
                jni_str!("([CLjava/lang/String;JLjava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)[Ljava/lang/Object;"),
                native_download_to_file as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("sha256File"),
                jni_str!("(Ljava/lang/String;)[Ljava/lang/Object;"),
                native_sha256_file as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("verifySignature"),
                jni_str!("([B[C[C)Z"),
                native_verify_signature as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("compareVersions"),
                jni_str!("([C[C)I"),
                native_compare_versions as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("runsOnVersion"),
                jni_str!("([C[C)Z"),
                native_runs_on_version as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("resolveRepo"),
                jni_str!("([C)[C"),
                native_resolve_repo as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("repoLabel"),
                jni_str!("([C)[C"),
                native_repo_label as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("readState"),
                jni_str!("(Ljava/lang/String;)[Ljava/lang/Object;"),
                native_read_state as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("saveState"),
                jni_str!("(Ljava/lang/String;[Ljava/lang/Object;)[[C"),
                native_save_state as *mut c_void,
            )
        },
    ];

    // SAFETY: Every entry in `methods` matches `NativeHub`'s declared static native signature.
    unsafe { env.register_native_methods(&class, &methods) }.map_err(|e| RegistrationError {
        class: CLASS_NAME.to_string(),
        detail: format_jni_error(env, e),
    })?;

    Ok(())
}

fn throw_null() -> JavaException {
    JavaException::new("java.lang.NullPointerException", None)
}

/// A port failure the original throws directly, as the exception it throws.
fn port_throw(error: &JavaError) -> JavaException {
    JavaException::new(error.class.clone(), error.message.clone())
}

fn opt_string(env: &Env<'_>, value: &JString<'_>) -> Result<Option<String>, jni::errors::Error> {
    if value.is_null() {
        Ok(None)
    } else {
        Ok(Some(value.try_to_string(env)?))
    }
}

/// The text of a `char[]` as UTF-16 units (`None` for a null array).
fn opt_chars(
    env: &Env<'_>,
    array: &JCharArray<'_>,
) -> Result<Option<Vec<u16>>, jni::errors::Error> {
    if array.is_null() {
        return Ok(None);
    }
    let mut units = Vec::new();
    copy_primitive_array(env, array, &mut units)?;
    Ok(Some(units))
}

/// The port's `&str` form of a `char[]`: unpaired surrogates become U+FFFD, as they do in the
/// port's own scenario ingestion.
fn opt_text(env: &Env<'_>, array: &JCharArray<'_>) -> Result<Option<String>, jni::errors::Error> {
    Ok(opt_chars(env, array)?.map(|units| String::from_utf16_lossy(&units)))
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

/// Element `index` of an `Object[]`, or `None` when it is null.
fn element<'local>(
    env: &mut Env<'local>,
    array: &JObjectArray<'local>,
    index: usize,
) -> jni::errors::Result<Option<JObject<'local>>> {
    let object = array.get_element(env, index)?;
    if object.is_null() {
        env.delete_local_ref(object);
        Ok(None)
    } else {
        Ok(Some(object))
    }
}

/// A `char[]` element of the snapshot: its units, or `None` for a null element or array slot.
fn chars_element<'local>(
    env: &mut Env<'local>,
    array: &JObjectArray<'local>,
    index: usize,
) -> jni::errors::Result<Option<Vec<u16>>> {
    match element(env, array, index)? {
        None => Ok(None),
        Some(object) => {
            let chars = env.cast_local::<JCharArray<'_>>(object)?;
            let mut units = Vec::new();
            copy_primitive_array(env, &chars, &mut units)?;
            Ok(Some(units))
        }
    }
}

/// A `char[][]` element: one entry per element, `None` for a null element, or `None` for the
/// slot itself.
fn chars2_element<'local>(
    env: &mut Env<'local>,
    array: &JObjectArray<'local>,
    index: usize,
) -> jni::errors::Result<Option<Vec<Option<Vec<u16>>>>> {
    match element(env, array, index)? {
        None => Ok(None),
        Some(object) => {
            let rows = env.cast_local::<JObjectArray<'_>>(object)?;
            let len = rows.len(env)?;
            let mut out = Vec::with_capacity(len);
            for row in 0..len {
                out.push(chars_element(env, &rows, row)?);
            }
            Ok(Some(out))
        }
    }
}

fn bool_element<'local>(
    env: &mut Env<'local>,
    array: &JObjectArray<'local>,
    index: usize,
) -> jni::errors::Result<Option<Vec<bool>>> {
    match element(env, array, index)? {
        None => Ok(None),
        Some(object) => {
            let booleans = env.cast_local::<JBooleanArray<'_>>(object)?;
            let mut values = Vec::new();
            copy_primitive_array(env, &booleans, &mut values)?;
            Ok(Some(values))
        }
    }
}

fn int_element<'local>(
    env: &mut Env<'local>,
    array: &JObjectArray<'local>,
    index: usize,
) -> jni::errors::Result<Option<Vec<i32>>> {
    match element(env, array, index)? {
        None => Ok(None),
        Some(object) => {
            let ints = env.cast_local::<JIntArray<'_>>(object)?;
            let mut values = Vec::new();
            copy_primitive_array(env, &ints, &mut values)?;
            Ok(Some(values))
        }
    }
}

fn long_element<'local>(
    env: &mut Env<'local>,
    array: &JObjectArray<'local>,
    index: usize,
) -> jni::errors::Result<Option<Vec<i64>>> {
    match element(env, array, index)? {
        None => Ok(None),
        Some(object) => {
            let longs = env.cast_local::<JLongArray<'_>>(object)?;
            let mut values = Vec::new();
            copy_primitive_array(env, &longs, &mut values)?;
            Ok(Some(values))
        }
    }
}

/// A `char[]` of `units`, or the null object when `units` is `None`.
fn chars_object<'local>(
    env: &mut Env<'local>,
    units: Option<&[u16]>,
) -> jni::errors::Result<JObject<'local>> {
    match units {
        None => Ok(JObject::null()),
        Some(units) => Ok(new_primitive_array(env, units)?.into()),
    }
}

/// A `char[][]` of `rows` (`None` answers the null array).
fn chars2_array<'local>(
    env: &mut Env<'local>,
    rows: Option<&[Option<Vec<u16>>]>,
) -> jni::errors::Result<JObject<'local>> {
    match rows {
        None => Ok(JObject::null()),
        Some(rows) => {
            let out = new_object_array(env, jni_str!("[C"), rows.len())?;
            for (index, row) in rows.iter().enumerate() {
                let value = chars_object(env, row.as_deref())?;
                put(env, &out, index, value)?;
            }
            Ok(out.into())
        }
    }
}

/// One element of a state snapshot as the port's `HubState` in `dir`, a null list reading as
/// empty (the facades snapshot only normalized states, whose lists are never null).
fn snapshot_state<'local>(
    env: &mut Env<'local>,
    snap: &JObjectArray<'local>,
    dir: &str,
) -> jni::errors::Result<HubState> {
    let repos = match (
        chars2_element(env, snap, 0)?,
        bool_element(env, snap, 1)?,
        bool_element(env, snap, 2)?,
    ) {
        (Some(urls), Some(official), Some(enabled)) => urls
            .into_iter()
            .enumerate()
            .map(|(index, url)| Repo {
                url,
                official: official.get(index).copied().unwrap_or_default(),
                enabled: enabled.get(index).copied().unwrap_or_default(),
            })
            .collect(),
        _ => Vec::new(),
    };
    let installed = match (
        chars2_element(env, snap, 3)?,
        bool_element(env, snap, 4)?,
        chars2_element(env, snap, 5)?,
        chars2_element(env, snap, 6)?,
        chars2_element(env, snap, 7)?,
        chars2_element(env, snap, 8)?,
        chars2_element(env, snap, 9)?,
        chars2_element(env, snap, 10)?,
        int_element(env, snap, 11)?,
        int_element(env, snap, 12)?,
    ) {
        (
            Some(keys),
            Some(value_null),
            Some(ids),
            Some(repos_of),
            Some(versions),
            Some(sha256s),
            Some(files),
            Some(flat),
            Some(offsets),
            Some(lengths),
        ) => keys
            .into_iter()
            .enumerate()
            .map(|(index, key)| {
                let installed = if value_null.get(index).copied().unwrap_or_default() {
                    None
                } else {
                    let length = lengths.get(index).copied().unwrap_or(-1);
                    let requires = if length < 0 {
                        None
                    } else {
                        let offset = offsets.get(index).copied().unwrap_or(0) as usize;
                        Some(
                            flat.iter()
                                .skip(offset)
                                .take(length as usize)
                                .cloned()
                                .collect(),
                        )
                    };
                    Some(Installed {
                        id: ids.get(index).cloned().unwrap_or_default(),
                        repo: repos_of.get(index).cloned().unwrap_or_default(),
                        version: versions.get(index).cloned().unwrap_or_default(),
                        sha256: sha256s.get(index).cloned().unwrap_or_default(),
                        file: files.get(index).cloned().unwrap_or_default(),
                        requires,
                    })
                };
                (key.unwrap_or_default(), installed)
            })
            .collect(),
        _ => Vec::new(),
    };
    let sequences = match (
        chars2_element(env, snap, 13)?,
        long_element(env, snap, 14)?,
        bool_element(env, snap, 15)?,
    ) {
        (Some(keys), Some(values), Some(value_null)) => keys
            .into_iter()
            .enumerate()
            .map(|(index, key)| {
                let value = if value_null.get(index).copied().unwrap_or_default() {
                    None
                } else {
                    values.get(index).copied()
                };
                (key.unwrap_or_default(), value)
            })
            .collect(),
        _ => Vec::new(),
    };
    let pending = chars2_element(env, snap, 16)?.unwrap_or_default();
    let warned = bool_element(env, snap, 17)?
        .and_then(|flags| flags.first().copied())
        .unwrap_or_default();
    Ok(HubState {
        repos,
        installed,
        sequences,
        pending,
        warned,
        dir: Path::new(dir).to_path_buf(),
    })
}

/// The snapshot `Object[]` of a state, in the layout `NativeHub` documents.
fn snapshot_object<'local>(
    env: &mut Env<'local>,
    state: &HubState,
) -> jni::errors::Result<JObjectArray<'local>> {
    let out = new_object_array(env, jni_str!("java/lang/Object"), 18)?;
    let urls: Vec<Option<Vec<u16>>> = state.repos.iter().map(|repo| repo.url.clone()).collect();
    let value = chars2_array(env, Some(&urls))?;
    put(env, &out, 0, value)?;
    let official: Vec<bool> = state.repos.iter().map(|repo| repo.official).collect();
    let value = new_boolean_array(env, &official)?;
    put(env, &out, 1, value)?;
    let enabled: Vec<bool> = state.repos.iter().map(|repo| repo.enabled).collect();
    let value = new_boolean_array(env, &enabled)?;
    put(env, &out, 2, value)?;
    let keys: Vec<Option<Vec<u16>>> = state
        .installed
        .iter()
        .map(|(key, _)| Some(key.clone()))
        .collect();
    let value = chars2_array(env, Some(&keys))?;
    put(env, &out, 3, value)?;
    let value_null: Vec<bool> = state.installed.iter().map(|(_, value)| value.is_none()).collect();
    let value = new_boolean_array(env, &value_null)?;
    put(env, &out, 4, value)?;
    let column = |pick: &dyn Fn(&Installed) -> &Option<Vec<u16>>| {
        state
            .installed
            .iter()
            .map(|(_, installed)| match installed {
                Some(installed) => pick(installed).clone(),
                None => None,
            })
            .collect::<Vec<Option<Vec<u16>>>>()
    };
    let ids = column(&|i| &i.id);
    let value = chars2_array(env, Some(&ids))?;
    put(env, &out, 5, value)?;
    let repos_of = column(&|i| &i.repo);
    let value = chars2_array(env, Some(&repos_of))?;
    put(env, &out, 6, value)?;
    let versions = column(&|i| &i.version);
    let value = chars2_array(env, Some(&versions))?;
    put(env, &out, 7, value)?;
    let sha256s = column(&|i| &i.sha256);
    let value = chars2_array(env, Some(&sha256s))?;
    put(env, &out, 8, value)?;
    let files = column(&|i| &i.file);
    let value = chars2_array(env, Some(&files))?;
    put(env, &out, 9, value)?;
    let mut flat: Vec<Option<Vec<u16>>> = Vec::new();
    let mut offsets: Vec<i32> = Vec::new();
    let mut lengths: Vec<i32> = Vec::new();
    for (_, installed) in &state.installed {
        match installed.as_ref().and_then(|installed| installed.requires.as_ref()) {
            None => {
                offsets.push(flat.len() as i32);
                lengths.push(-1);
            }
            Some(requires) => {
                offsets.push(flat.len() as i32);
                lengths.push(requires.len() as i32);
                flat.extend(requires.iter().cloned());
            }
        }
    }
    let value = chars2_array(env, Some(&flat))?;
    put(env, &out, 10, value)?;
    let value = new_int_array(env, &offsets)?;
    put(env, &out, 11, value)?;
    let value = new_int_array(env, &lengths)?;
    put(env, &out, 12, value)?;
    let seq_keys: Vec<Option<Vec<u16>>> = state
        .sequences
        .iter()
        .map(|(key, _)| Some(key.clone()))
        .collect();
    let value = chars2_array(env, Some(&seq_keys))?;
    put(env, &out, 13, value)?;
    let seq_values: Vec<i64> = state
        .sequences
        .iter()
        .map(|(_, value)| value.unwrap_or_default())
        .collect();
    let value = new_long_array(env, &seq_values)?;
    put(env, &out, 14, value)?;
    let seq_null: Vec<bool> = state.sequences.iter().map(|(_, value)| value.is_none()).collect();
    let value = new_boolean_array(env, &seq_null)?;
    put(env, &out, 15, value)?;
    let value = chars2_array(env, Some(&state.pending))?;
    put(env, &out, 16, value)?;
    let value = new_boolean_array(env, &[state.warned])?;
    put(env, &out, 17, value)?;
    Ok(out)
}

/// `nonProxyHosts` matching as JDK 11's default selector does it (probed): `|`-separated,
/// case-insensitive; only a leading `*.` (suffix match) or a trailing `*` (prefix match) is a
/// wildcard, and a pattern of only `*`s matches everything.
fn non_proxy_matches(host: &str, patterns: &str) -> bool {
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    patterns.split('|').any(|pattern| {
        let pattern = pattern
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        if pattern.is_empty() {
            return false;
        }
        if pattern.bytes().all(|b| b == b'*') {
            return true;
        }
        if let Some(suffix) = pattern.strip_prefix('*') {
            return host.ends_with(suffix);
        }
        if let Some(prefix) = pattern.strip_suffix('*') {
            return host.starts_with(prefix);
        }
        host == pattern
    })
}

/// Whether the JVM's default proxy selection would pick a proxy for `url` under the facade's
/// raw properties (the port never proxies; the facade then keeps its Java path). Any numeric
/// proxy port, valid or out of range, selects the fallback: a valid port proxies and an
/// out-of-range one makes the Java selector throw, both of which only the Java path reproduces.
fn proxy_selected(
    url: &str,
    http_host: Option<&str>,
    https_host: Option<&str>,
    non_proxy: Option<&str>,
) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    let host_property = match scheme.to_ascii_lowercase().as_str() {
        "http" => http_host,
        "https" => https_host,
        _ => return false,
    };
    let Some(host_property) = host_property.filter(|host| !host.is_empty()) else {
        return false;
    };
    let _ = host_property;
    let authority = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let hostport = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(end) = hostport.strip_prefix('[').and_then(|h| h.find(']')) {
        &hostport[1..=end]
    } else {
        hostport.split(':').next().unwrap_or_default()
    };
    let patterns = non_proxy.unwrap_or("localhost|127.*|[::1]");
    !non_proxy_matches(host, patterns)
}

/// The manifest snapshot of `NativeHub`'s layout, or the null object for no manifest.
fn manifest_object<'local>(
    env: &mut Env<'local>,
    manifest: Option<&Manifest>,
) -> jni::errors::Result<JObject<'local>> {
    let Some(manifest) = manifest else {
        return Ok(JObject::null());
    };
    let empty: &[Option<Plugin>] = &[];
    let plugins: &[Option<Plugin>] = manifest.plugins.as_deref().unwrap_or(empty);
    let count = plugins.len();
    let slots = 4 + count * 15;
    let out = new_object_array(env, jni_str!("java/lang/Object"), slots)?;
    let value = chars_object(env, manifest.name.as_deref())?;
    put(env, &out, 0, value)?;
    let value = new_long_array(env, &[manifest.sequence])?;
    put(env, &out, 1, value)?;
    let value = new_boolean_array(env, &[manifest.plugins.is_none()])?;
    put(env, &out, 2, value)?;
    let value = new_int_array(env, &[count as i32])?;
    put(env, &out, 3, value)?;
    for (index, plugin) in plugins.iter().enumerate() {
        let base = 4 + index * 15;
        let Some(plugin) = plugin else {
            continue;
        };
        let value = chars_object(env, plugin.id.as_deref())?;
        put(env, &out, base, value)?;
        let value = chars_object(env, plugin.name.as_deref())?;
        put(env, &out, base + 1, value)?;
        let value = chars_object(env, plugin.author.as_deref())?;
        put(env, &out, base + 2, value)?;
        let value = chars_object(env, plugin.description.as_deref())?;
        put(env, &out, base + 3, value)?;
        let value = chars2_array(env, plugin.tags.as_deref())?;
        put(env, &out, base + 4, value)?;
        let value = chars_object(env, plugin.version.as_deref())?;
        put(env, &out, base + 5, value)?;
        let value = chars_object(env, plugin.min_vita.as_deref())?;
        put(env, &out, base + 6, value)?;
        let value = chars2_array(env, plugin.requires.as_deref())?;
        put(env, &out, base + 7, value)?;
        let value = chars_object(env, plugin.url.as_deref())?;
        put(env, &out, base + 8, value)?;
        let value = chars_object(env, plugin.sha256.as_deref())?;
        put(env, &out, base + 9, value)?;
        let value = new_long_array(env, &[plugin.size])?;
        put(env, &out, base + 10, value)?;
        let value = chars_object(env, plugin.source.as_deref())?;
        put(env, &out, base + 11, value)?;
        let value = chars_object(env, plugin.readme.as_deref())?;
        put(env, &out, base + 12, value)?;
        let value = chars_object(env, plugin.icon.as_deref())?;
        put(env, &out, base + 13, value)?;
        let value = chars_object(env, plugin.icon_sha256.as_deref())?;
        put(env, &out, base + 14, value)?;
    }
    Ok(out.into())
}



/// The sequence entry for `url` in a snapshot-built state: absent, present-null, or a value.
fn sequence_entry(state: &HubState, url: &[u16]) -> Option<Option<i64>> {
    state
        .sequences
        .iter()
        .find(|(key, _)| key.as_slice() == url)
        .map(|(_, value)| *value)
}

extern "system" fn native_fetch_manifest<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    url: JCharArray<'local>,
    official: jboolean,
    cache_dir: JString<'local>,
    state_dir: JString<'local>,
    timeout_seconds: jlong,
    state_snapshot: JObjectArray<'local>,
    http_host: JString<'local>,
    _http_port: JString<'local>,
    https_host: JString<'local>,
    _https_port: JString<'local>,
    non_proxy: JString<'local>,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            let Some(url_units) = opt_chars(env, &url)? else {
                throw_null().throw(env);
                return Ok(std::ptr::null_mut());
            };
            let url = String::from_utf16_lossy(&url_units);
            let Some(cache_dir) = opt_string(env, &cache_dir)? else {
                throw_null().throw(env);
                return Ok(std::ptr::null_mut());
            };
            let Some(state_dir) = opt_string(env, &state_dir)? else {
                throw_null().throw(env);
                return Ok(std::ptr::null_mut());
            };
            let out = new_object_array(env, jni_str!("java/lang/Object"), 8)?;
            let http_host = opt_string(env, &http_host)?;
            let https_host = opt_string(env, &https_host)?;
            let non_proxy = opt_string(env, &non_proxy)?;
            if proxy_selected(
                &url,
                http_host.as_deref(),
                https_host.as_deref(),
                non_proxy.as_deref(),
            ) {
                let status = env.new_string("proxy")?;
                put(env, &out, 0, status)?;
                return Ok(out.into_raw());
            }
            if state_snapshot.is_null() {
                throw_null().throw(env);
                return Ok(std::ptr::null_mut());
            }
            let mut state = snapshot_state(env, &state_snapshot, &state_dir)?;
            let before = sequence_entry(&state, &url_units);
            let mut log: Vec<Vec<u16>> = Vec::new();
            let outcome = fetch_manifest(
                &url,
                official,
                Path::new(&cache_dir),
                &mut state,
                &mut log,
                timeout_seconds,
            );
            let after = sequence_entry(&state, &url_units);
            let updated = before != after;
            let status = env.new_string("ok")?;
            put(env, &out, 0, status)?;
            let value = manifest_object(env, outcome.manifest.as_ref())?;
            put(env, &out, 1, value)?;
            let value = chars_object(env, outcome.error.as_deref())?;
            put(env, &out, 2, value)?;
            let value = new_boolean_array(env, &[outcome.cached, updated])?;
            put(env, &out, 3, value)?;
            let value = new_long_array(env, &[after.flatten().unwrap_or(-1)])?;
            put(env, &out, 4, value)?;
            let log_lines: Vec<Option<Vec<u16>>> = log.into_iter().map(Some).collect();
            let value = chars2_array(env, Some(&log_lines))?;
            put(env, &out, 5, value)?;
            match &outcome.threw {
                None => {}
                Some(error) => {
                    let class = env.new_string(error.class.clone())?;
                    put(env, &out, 6, class)?;
                    if let Some(message) = &error.message {
                        let message = env.new_string(message.clone())?;
                        put(env, &out, 7, message)?;
                    }
                }
            }
            Ok(out.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_download_to_file<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    url: JCharArray<'local>,
    file: JString<'local>,
    timeout_seconds: jlong,
    http_host: JString<'local>,
    _http_port: JString<'local>,
    https_host: JString<'local>,
    _https_port: JString<'local>,
    non_proxy: JString<'local>,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            let Some(url) = opt_text(env, &url)? else {
                throw_null().throw(env);
                return Ok(std::ptr::null_mut());
            };
            let Some(file) = opt_string(env, &file)? else {
                throw_null().throw(env);
                return Ok(std::ptr::null_mut());
            };
            let out = new_object_array(env, jni_str!("java/lang/Object"), 3)?;
            let http_host = opt_string(env, &http_host)?;
            let https_host = opt_string(env, &https_host)?;
            let non_proxy = opt_string(env, &non_proxy)?;
            if proxy_selected(
                &url,
                http_host.as_deref(),
                https_host.as_deref(),
                non_proxy.as_deref(),
            ) {
                let status = env.new_string("proxy")?;
                put(env, &out, 0, status)?;
                return Ok(out.into_raw());
            }
            match download_to_file_secs(&url, Path::new(&file), timeout_seconds) {
                Ok(()) => {
                    let status = env.new_string("ok")?;
                    put(env, &out, 0, status)?;
                }
                Err(error) => {
                    let status = env.new_string("error")?;
                    put(env, &out, 0, status)?;
                    let class = env.new_string(error.class)?;
                    put(env, &out, 1, class)?;
                    if let Some(message) = error.message {
                        let message = env.new_string(message)?;
                        put(env, &out, 2, message)?;
                    }
                }
            }
            Ok(out.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_sha256_file<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    path: JString<'local>,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            let out = new_object_array(env, jni_str!("java/lang/Object"), 3)?;
            let Some(path) = opt_string(env, &path)? else {
                let class = env.new_string("java.lang.NullPointerException")?;
                put(env, &out, 1, class)?;
                return Ok(out.into_raw());
            };
            match sha256_file(Path::new(&path)) {
                Ok(hex) => {
                    let value = env.new_string(hex)?;
                    put(env, &out, 0, value)?;
                }
                Err(error) => {
                    let class = env.new_string(error.class)?;
                    put(env, &out, 1, class)?;
                    if let Some(message) = error.message {
                        let message = env.new_string(message)?;
                        put(env, &out, 2, message)?;
                    }
                }
            }
            Ok(out.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_verify_signature<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    data: JByteArray<'local>,
    signature: JCharArray<'local>,
    public_key: JCharArray<'local>,
) -> jboolean {
    unowned_env
        .with_env(|env| -> Result<jboolean, jni::errors::Error> {
            let data = if data.is_null() {
                None
            } else {
                Some(read_byte_array(env, &data)?.to_vec())
            };
            let signature = opt_chars(env, &signature)?;
            let public_key = opt_chars(env, &public_key)?;
            match verify_signature(data.as_deref(), signature.as_deref(), public_key.as_deref()) {
                Ok(valid) => Ok(valid),
                Err(error) => {
                    port_throw(&error).throw(env);
                    Ok(false)
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_compare_versions<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    first: JCharArray<'local>,
    second: JCharArray<'local>,
) -> jint {
    unowned_env
        .with_env(|env| -> Result<jint, jni::errors::Error> {
            let first = opt_chars(env, &first)?;
            let second = opt_chars(env, &second)?;
            match compare_versions(first.as_deref(), second.as_deref()) {
                Ok(value) => Ok(value as jint),
                Err(error) => {
                    port_throw(&error).throw(env);
                    Ok(0)
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_runs_on_version<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    minimum: JCharArray<'local>,
    version: JCharArray<'local>,
) -> jboolean {
    unowned_env
        .with_env(|env| -> Result<jboolean, jni::errors::Error> {
            let minimum = opt_chars(env, &minimum)?;
            let version = opt_chars(env, &version)?;
            match runs_on_version(minimum.as_deref(), version.as_deref()) {
                Ok(runs) => Ok(runs),
                Err(error) => {
                    port_throw(&error).throw(env);
                    Ok(false)
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_resolve_repo<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    input: JCharArray<'local>,
) -> jcharArray {
    unowned_env
        .with_env(|env| -> Result<jcharArray, jni::errors::Error> {
            let input = opt_chars(env, &input)?;
            match resolve_repo(input.as_deref()) {
                Ok(units) => Ok(new_primitive_array(env, &units)?.into_raw()),
                Err(error) => {
                    port_throw(&error).throw(env);
                    Ok(std::ptr::null_mut())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_repo_label<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    url: JCharArray<'local>,
) -> jcharArray {
    unowned_env
        .with_env(|env| -> Result<jcharArray, jni::errors::Error> {
            let url = opt_chars(env, &url)?;
            match repo_label(url.as_deref()) {
                None => Ok(std::ptr::null_mut()),
                Some(units) => Ok(new_primitive_array(env, &units)?.into_raw()),
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_read_state<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    dir: JString<'local>,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            let Some(dir) = opt_string(env, &dir)? else {
                throw_null().throw(env);
                return Ok(std::ptr::null_mut());
            };
            let mut log: Vec<Vec<u16>> = Vec::new();
            let state = HubState::read_hub_state(Path::new(&dir), &mut log);
            let out = new_object_array(env, jni_str!("java/lang/Object"), 2)?;
            let value = snapshot_object(env, &state)?;
            put(env, &out, 0, value)?;
            let log_lines: Vec<Option<Vec<u16>>> = log.into_iter().map(Some).collect();
            let value = chars2_array(env, Some(&log_lines))?;
            put(env, &out, 1, value)?;
            Ok(out.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_save_state<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    dir: JString<'local>,
    state_snapshot: JObjectArray<'local>,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            let Some(dir) = opt_string(env, &dir)? else {
                throw_null().throw(env);
                return Ok(std::ptr::null_mut());
            };
            if state_snapshot.is_null() {
                throw_null().throw(env);
                return Ok(std::ptr::null_mut());
            }
            let state = snapshot_state(env, &state_snapshot, &dir)?;
            let mut log: Vec<Vec<u16>> = Vec::new();
            state.save_hub_state(&mut log);
            let log_lines: Vec<Option<Vec<u16>>> = log.into_iter().map(Some).collect();
            Ok(chars2_jobject_array(env, &log_lines)?.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

fn chars2_jobject_array<'local>(
    env: &mut Env<'local>,
    rows: &[Option<Vec<u16>>],
) -> jni::errors::Result<JObjectArray<'local>> {
    let out = new_object_array(env, jni_str!("[C"), rows.len())?;
    for (index, row) in rows.iter().enumerate() {
        let value = chars_object(env, row.as_deref())?;
        put(env, &out, index, value)?;
    }
    Ok(out)
}

//! `com.tonic.nativebridge.NativePathfinder` (unit `pathfinder`): the walker's route search over registered state.
//!
//! A transport graph is registered once and named by a handle; a search or a bounded-reach question is then one call
//! that reads its arrays into scratch buffers, runs the port and returns its answer in arrays.
//!
//! Two registries live here, the transport graphs and the collision tables. The collision a search reads for the
//! tiles the live scene does not cover is named by one `jlong`: a positive handle is an open map of the
//! registry of `collision_map.rs` (the shared collision file, whose view is cut out of the mapping per call), a table
//! handle carries the sign bit, which no registry handle ever has. Both are a `CollisionView` of the port.
//!
//! A handle that is not open makes a search throw `IllegalStateException` and answer the type's default (`null`, or
//! `false`); freeing one is ignored. A map view that no longer opens (the mapped file was corrupted in place after
//! the open validated it) answers the default without an exception, as the collision natives do.

use crate::collision_map::{UnknownHandle, with_map};
use crate::registry::HandleRegistry;
use crate::shared_map::JavaException;
use crate::transfer::{
    new_int_array, new_object_array, read_boolean_array, read_byte_array, read_int_array,
};
use crate::{RegistrationError, format_jni_error};
use collision_map_rs::port::CollisionMap;
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JBooleanArray, JByteArray, JClass, JIntArray, JObject};
use jni::sys::{jboolean, jbyte, jint, jlong, jobjectArray};
use jni::{Env, EnvUnowned, NativeMethod, jni_str};
use pathfinder_rs::port::{
    CollisionView, LiveSnapshot, TransportGraph, bounded_reachable, find_path, register_transports,
};
use std::collections::HashMap;
use std::ffi::c_void;

const CLASS_NAME: &str = "com/tonic/nativebridge/NativePathfinder";

/// The planes of a scene.
const PLANES: usize = 4;

/// The bit that makes a handle a collision table's: registry handles are never negative.
const TABLE_TAG: jlong = jlong::MIN;

/// The registered transport graphs.
static TRANSPORTS: HandleRegistry<TransportGraph> = HandleRegistry::new();

/// The registered collision tables.
static TABLES: HandleRegistry<Table> = HandleRegistry::new();

pub fn register(env: &mut Env<'_>) -> Result<(), RegistrationError> {
    let class = env
        .find_class(jni_str!("com/tonic/nativebridge/NativePathfinder"))
        .map_err(|e| RegistrationError {
            class: CLASS_NAME.to_string(),
            detail: format_jni_error(env, e),
        })?;

    // SAFETY: Each function pointer matches the exact JNI signature of the corresponding
    // static native method in `com.tonic.nativebridge.NativePathfinder`.
    let methods = [
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("registerTransports"),
                jni_str!("([I[I[I)J"),
                native_register_transports as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("freeTransports"),
                jni_str!("(J)V"),
                native_free_transports as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("registerCollisionTable"),
                jni_str!("([I[B[ZBZ)J"),
                native_register_collision_table as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("freeCollisionTable"),
                jni_str!("(J)V"),
                native_free_collision_table as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("findPath"),
                jni_str!("(JJI[I[Z[IIIIIIIIIII[B[BZII[I[I)[Ljava/lang/Object;"),
                native_find_path as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("boundedReach"),
                jni_str!("(JJ[ZIIII[I)Z"),
                native_bounded_reach as *mut c_void,
            )
        },
    ];

    // SAFETY: Every entry in `methods` matches `NativePathfinder`'s declared static native signatures.
    unsafe { env.register_native_methods(&class, &methods) }.map_err(|e| RegistrationError {
        class: CLASS_NAME.to_string(),
        detail: format_jni_error(env, e),
    })?;

    Ok(())
}

/// A collision source that answers from a table: what it lists for the tiles it lists, a default for every other.
#[derive(Debug)]
struct Table {
    entries: HashMap<i32, (u8, bool)>,
    default_all: u8,
    default_walkable: bool,
}

impl CollisionView for Table {
    fn all(&self, packed: i32) -> u8 {
        self.entries
            .get(&packed)
            .map_or(self.default_all, |entry| entry.0)
    }

    fn walkable(&self, packed: i32) -> bool {
        self.entries
            .get(&packed)
            .map_or(self.default_walkable, |entry| entry.1)
    }
}

/// The table of the arrays `registerCollisionTable` takes; a tile listed twice answers with its last entry.
fn table_of(
    packed: &[i32],
    all_flags: &[u8],
    walkable: &[bool],
    default_all: u8,
    default_walkable: bool,
) -> Result<Table, String> {
    if packed.len() != all_flags.len() || packed.len() != walkable.len() {
        return Err(format!(
            "collision table arrays differ in length: {} packed, {} allFlags, {} walkable",
            packed.len(),
            all_flags.len(),
            walkable.len()
        ));
    }
    let entries = packed
        .iter()
        .zip(all_flags)
        .zip(walkable)
        .map(|((&tile, &all), &stand)| (tile, (all, stand)))
        .collect();
    Ok(Table {
        entries,
        default_all,
        default_walkable,
    })
}

/// The handle of a registered table as Java sees it.
fn tagged(handle: jlong) -> jlong {
    handle | TABLE_TAG
}

/// The registry handle of a collision handle that names a table, `None` for one that names a map.
fn table_handle(collision: jlong) -> Option<jlong> {
    (collision < 0).then_some(collision & jlong::MAX)
}

/// The map of the shared collision file as the port reads a collision source: `all` and `walkable` of a packed tile,
/// unpacked as `WorldPointUtil` does (x in 14 bits, y in the next 15, the plane in the top three).
struct MapView<'a, 'm>(&'a CollisionMap<'m>);

impl CollisionView for MapView<'_, '_> {
    fn all(&self, packed: i32) -> u8 {
        let bits = packed as u32;
        self.0.all(
            (bits & 0x3FFF) as i16,
            ((bits >> 14) & 0x7FFF) as i16,
            ((bits >> 29) & 7) as i8,
        ) as u8
    }

    fn walkable(&self, packed: i32) -> bool {
        self.0.walkable_packed(packed)
    }
}

/// Runs `run` over the collision source `collision` names. `Err` when no such source is open, `Ok(None)` when it is a
/// map that no longer opens.
fn over_collision<T>(
    collision: jlong,
    run: impl FnOnce(&dyn CollisionView) -> T,
) -> Result<Option<T>, UnknownHandle> {
    match table_handle(collision) {
        Some(handle) => {
            let table = TABLES.get(handle).ok_or(UnknownHandle)?;
            Ok(Some(run(&*table)))
        }
        None => with_map(collision, |map| run(&MapView(map))),
    }
}

/// `{columns, rows}` of each plane, from the pairs Java sends: they must be whole and account for every chunk handed
/// over.
fn chunk_planes(dims: &[i32], chunks: usize) -> Result<Vec<(i32, i32)>, String> {
    if !dims.len().is_multiple_of(2) {
        return Err(format!(
            "chunk dimensions come in pairs, not {} numbers",
            dims.len()
        ));
    }
    let mut planes = Vec::with_capacity(dims.len() / 2);
    let mut total = 0i64;
    for &[columns, rows] in dims.as_chunks::<2>().0 {
        if columns < 0 || rows < 0 {
            return Err(format!("negative chunk dimensions {columns} by {rows}"));
        }
        total = total.saturating_add(i64::from(columns) * i64::from(rows));
        planes.push((columns, rows));
    }
    if i64::try_from(chunks).ok() != Some(total) {
        return Err(format!(
            "{chunks} chunks do not fit the chunk dimensions, which hold {total}"
        ));
    }
    Ok(planes)
}

/// The scene arrays must be the four planes of `size_x * size_y` bytes the sizes say; no scene has none.
fn check_scene(size_x: i32, size_y: i32, flags: usize, solid: usize) -> Result<(), String> {
    let cells = usize::try_from(size_x)
        .ok()
        .zip(usize::try_from(size_y).ok())
        .and_then(|(x, y)| x.checked_mul(y))
        .and_then(|plane| plane.checked_mul(PLANES));
    match cells {
        Some(cells) if flags == cells && solid == cells => Ok(()),
        _ => Err(format!(
            "{flags} flags and {solid} solids do not fit a scene of {size_x} by {size_y} tiles"
        )),
    }
}

fn throw(env: &mut Env<'_>, class: &str, message: impl Into<String>) {
    JavaException::new(class, Some(message.into())).throw(env);
}

fn throw_unknown(env: &mut Env<'_>, what: &str) {
    throw(
        env,
        "java.lang.IllegalStateException",
        format!("Unknown {what} handle"),
    );
}

fn throw_null(env: &mut Env<'_>, what: &str) {
    throw(
        env,
        "java.lang.NullPointerException",
        format!("{what} is null"),
    );
}

extern "system" fn native_register_transports<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    from_packed: JIntArray<'local>,
    dest_packed: JIntArray<'local>,
    duration_ticks: JIntArray<'local>,
) -> jlong {
    unowned_env
        .with_env(|env| -> Result<jlong, jni::errors::Error> {
            if from_packed.is_null() || dest_packed.is_null() || duration_ticks.is_null() {
                throw_null(env, "a transport array");
                return Ok(0);
            }
            let from = read_int_array(env, &from_packed)?;
            let to = read_int_array(env, &dest_packed)?;
            let duration = read_int_array(env, &duration_ticks)?;
            match register_transports(&from, &to, &duration) {
                Ok(graph) => Ok(TRANSPORTS.insert(graph)),
                Err(message) => {
                    throw(env, "java.lang.IllegalArgumentException", message);
                    Ok(0)
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_free_transports<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    unowned_env
        .with_env(|_env| -> Result<(), jni::errors::Error> {
            TRANSPORTS.remove(handle);
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_register_collision_table<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    packed: JIntArray<'local>,
    all_flags: JByteArray<'local>,
    walkable: JBooleanArray<'local>,
    default_all: jbyte,
    default_walkable: jboolean,
) -> jlong {
    unowned_env
        .with_env(|env| -> Result<jlong, jni::errors::Error> {
            if packed.is_null() || all_flags.is_null() || walkable.is_null() {
                throw_null(env, "a table array");
                return Ok(0);
            }
            let tiles = read_int_array(env, &packed)?;
            let all = read_byte_array(env, &all_flags)?;
            let stand = read_boolean_array(env, &walkable)?;
            match table_of(&tiles, &all, &stand, default_all as u8, default_walkable) {
                Ok(table) => Ok(tagged(TABLES.insert(table))),
                Err(message) => {
                    throw(env, "java.lang.IllegalArgumentException", message);
                    Ok(0)
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_free_collision_table<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    unowned_env
        .with_env(|_env| -> Result<(), jni::errors::Error> {
            if let Some(handle) = table_handle(handle) {
                TABLES.remove(handle);
            }
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[allow(clippy::too_many_arguments)]
extern "system" fn native_find_path<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    collision: jlong,
    transports: jlong,
    start_packed: jint,
    goals_packed: JIntArray<'local>,
    availability: JBooleanArray<'local>,
    teleport_dests_packed: JIntArray<'local>,
    teleport_penalty: jint,
    most_tiles: jint,
    live_base_x: jint,
    live_base_y: jint,
    live_size_x: jint,
    live_size_y: jint,
    margin_w: jint,
    margin_s: jint,
    margin_e: jint,
    margin_n: jint,
    live_flags: JByteArray<'local>,
    live_solid: JByteArray<'local>,
    instanced: jboolean,
    inst_base_x: jint,
    inst_base_y: jint,
    chunk_dims: JIntArray<'local>,
    chunk_flat: JIntArray<'local>,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            let Some(graph) = TRANSPORTS.get(transports) else {
                throw_unknown(env, "transport graph");
                return Ok(std::ptr::null_mut());
            };
            if goals_packed.is_null()
                || availability.is_null()
                || teleport_dests_packed.is_null()
                || live_flags.is_null()
                || live_solid.is_null()
                || chunk_dims.is_null()
                || chunk_flat.is_null()
            {
                throw_null(env, "an array");
                return Ok(std::ptr::null_mut());
            }
            let goals = read_int_array(env, &goals_packed)?;
            let allowed = read_boolean_array(env, &availability)?;
            let landings = read_int_array(env, &teleport_dests_packed)?;
            let mut flags = read_byte_array(env, &live_flags)?;
            let mut solid = read_byte_array(env, &live_solid)?;
            let dims = read_int_array(env, &chunk_dims)?;
            let mut chunks = read_int_array(env, &chunk_flat)?;
            let planes = match chunk_planes(&dims, chunks.len()) {
                Ok(planes) => planes,
                Err(message) => {
                    throw(env, "java.lang.IllegalArgumentException", message);
                    return Ok(std::ptr::null_mut());
                }
            };
            if let Err(message) = check_scene(live_size_x, live_size_y, flags.len(), solid.len()) {
                throw(env, "java.lang.IllegalArgumentException", message);
                return Ok(std::ptr::null_mut());
            }

            // The scene's arrays move into the snapshot and back, so the scratch buffers keep their capacity.
            let mut live = LiveSnapshot {
                base_x: live_base_x,
                base_y: live_base_y,
                size_x: live_size_x,
                size_y: live_size_y,
                margins: [margin_w, margin_s, margin_e, margin_n],
                flags: std::mem::take(flags.as_mut_vec()),
                solid: std::mem::take(solid.as_mut_vec()),
                instanced,
                inst_base_x,
                inst_base_y,
                chunk_dims: planes,
                chunks: std::mem::take(chunks.as_mut_vec()),
            };
            let found = over_collision(collision, |view| {
                find_path(
                    view,
                    &graph,
                    start_packed,
                    &goals,
                    &allowed,
                    &landings,
                    teleport_penalty,
                    most_tiles,
                    Some(&live),
                )
            });
            *flags.as_mut_vec() = std::mem::take(&mut live.flags);
            *solid.as_mut_vec() = std::mem::take(&mut live.solid);
            *chunks.as_mut_vec() = std::mem::take(&mut live.chunks);

            let found = match found {
                Ok(Some(found)) => found,
                Ok(None) => return Ok(std::ptr::null_mut()),
                Err(UnknownHandle) => {
                    throw_unknown(env, "collision");
                    return Ok(std::ptr::null_mut());
                }
            };

            let out = new_object_array(env, jni_str!("java/lang/Object"), 3)?;
            let tiles: JObject<'_> = new_int_array(env, &found.packed)?.into();
            out.set_element(env, 0, &tiles)?;
            let taken: JObject<'_> = new_int_array(env, &found.transport_idx)?.into();
            out.set_element(env, 1, &taken)?;
            let meta: JObject<'_> = new_int_array(env, &[found.tiles_reached])?.into();
            out.set_element(env, 2, &meta)?;
            Ok(out.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[allow(clippy::too_many_arguments)]
extern "system" fn native_bounded_reach<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    collision: jlong,
    transports: jlong,
    availability: JBooleanArray<'local>,
    west_x: jint,
    south_y: jint,
    size: jint,
    start_packed: jint,
    goals_packed: JIntArray<'local>,
) -> jboolean {
    unowned_env
        .with_env(|env| -> Result<jboolean, jni::errors::Error> {
            let Some(graph) = TRANSPORTS.get(transports) else {
                throw_unknown(env, "transport graph");
                return Ok(false);
            };
            if availability.is_null() || goals_packed.is_null() {
                throw_null(env, "an array");
                return Ok(false);
            }
            let allowed = read_boolean_array(env, &availability)?;
            let goals = read_int_array(env, &goals_packed)?;
            let reached = over_collision(collision, |view| {
                bounded_reachable(
                    view,
                    &graph,
                    &allowed,
                    west_x,
                    south_y,
                    size,
                    start_packed,
                    &goals,
                )
            });
            match reached {
                Ok(reached) => Ok(reached.unwrap_or_default()),
                Err(UnknownHandle) => {
                    throw_unknown(env, "collision");
                    Ok(false)
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(x: i32, y: i32, plane: i32) -> i32 {
        x | (y << 14) | (plane << 29)
    }

    #[test]
    fn a_table_answers_what_it_lists_and_its_default_for_the_rest() {
        let listed = tile(3200, 3200, 0);
        let table = table_of(
            &[listed, listed + 1],
            &[0x12, 0],
            &[true, false],
            0xFF,
            true,
        )
        .unwrap();
        assert_eq!(table.all(listed), 0x12);
        assert!(table.walkable(listed));
        assert_eq!(table.all(listed + 1), 0);
        assert!(!table.walkable(listed + 1));
        assert_eq!(table.all(listed + 2), 0xFF);
        assert!(table.walkable(listed + 2));
    }

    #[test]
    fn a_tile_listed_twice_answers_with_its_last_entry() {
        let table = table_of(&[7, 7], &[1, 2], &[true, false], 0, false).unwrap();
        assert_eq!(table.all(7), 2);
        assert!(!table.walkable(7));
    }

    #[test]
    fn table_arrays_of_different_lengths_are_refused() {
        let message = table_of(&[1, 2], &[0], &[true, true], 0, false).unwrap_err();
        assert_eq!(
            message,
            "collision table arrays differ in length: 2 packed, 1 allFlags, 2 walkable"
        );
    }

    #[test]
    fn a_table_handle_carries_the_sign_bit_and_a_map_handle_never_does() {
        let table = tagged(0x0000_0003_0000_0001);
        assert!(table < 0);
        assert_eq!(table_handle(table), Some(0x0000_0003_0000_0001));
        assert_eq!(table_handle(0x0000_0003_0000_0001), None);
        assert_eq!(table_handle(0), None);
    }

    #[test]
    fn the_chunk_dimensions_must_account_for_every_chunk() {
        assert_eq!(chunk_planes(&[], 0), Ok(Vec::new()));
        assert_eq!(chunk_planes(&[2, 3, 1, 1], 7), Ok(vec![(2, 3), (1, 1)]));
        assert!(chunk_planes(&[2, 3, 1], 6).is_err());
        assert!(chunk_planes(&[2, 3], 5).is_err());
        assert!(chunk_planes(&[-1, 3], 3).is_err());
        assert!(chunk_planes(&[i32::MAX, i32::MAX, i32::MAX, i32::MAX], 1).is_err());
    }

    #[test]
    fn the_scene_arrays_must_fit_four_planes_of_the_sizes() {
        assert_eq!(check_scene(0, 0, 0, 0), Ok(()));
        assert_eq!(check_scene(3, 5, 60, 60), Ok(()));
        assert!(check_scene(3, 5, 15, 15).is_err());
        assert!(check_scene(3, 5, 60, 0).is_err());
        assert!(check_scene(-3, -5, 60, 60).is_err());
        assert!(check_scene(i32::MAX, i32::MAX, 0, 0).is_err());
    }

    #[test]
    fn a_search_over_a_table_takes_the_transport_that_lands_first() {
        // every tile open and walkable: ten tiles east is ten steps, the transport (duration 0, one step) is one
        let table = table_of(&[], &[], &[], 0xFF, true).unwrap();
        let start = tile(3200, 3200, 0);
        let landing = tile(3209, 3200, 0);
        let goal = tile(3210, 3200, 0);
        let graph = register_transports(&[start], &[landing], &[0]).unwrap();
        let found = find_path(
            &table,
            &graph,
            start,
            &[goal],
            &[true],
            &[],
            25,
            10_000,
            Some(&LiveSnapshot::default()),
        );
        assert_eq!(found.packed, vec![start, landing, goal]);
        assert_eq!(found.transport_idx, vec![0, -1, -1]);
        assert!(found.tiles_reached > 3);

        let blocked = find_path(
            &table,
            &graph,
            start,
            &[goal],
            &[false],
            &[],
            25,
            10_000,
            None,
        );
        assert_eq!(blocked.packed.len(), 11);
        assert_eq!(blocked.transport_idx, vec![-1; 11]);
    }

    #[test]
    fn a_search_with_no_goal_still_counts_the_tiles_it_seeded() {
        let table = table_of(&[], &[], &[], 0, false).unwrap();
        let graph = register_transports(&[], &[], &[]).unwrap();
        let found = find_path(&table, &graph, 5, &[], &[], &[9], 25, 100, None);
        assert!(found.packed.is_empty());
        // the start, and the landing of the teleport when it can be stood on (it cannot: nothing is walkable)
        assert_eq!(found.tiles_reached, 1);
    }
}

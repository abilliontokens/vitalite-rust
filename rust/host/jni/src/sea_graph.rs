//! `com.tonic.nativebridge.NativeSeaGraph` (unit `sea-graph`): the sea's navigation web read from the bytes of its GWEB
//! version 2 file once per load, and queried through a handle.
//!
//! The registry owns each loaded web. `loadSeaGraph` fails with the exception `SeaGraph.load` ends in, its class and
//! message as the port reports them, and a null array with `NullPointerException`. The queries declare no exception in
//! the original, so a handle that is not open answers the type's default (0, `false`, -1 for a nearest node, an empty
//! array for each of the arrays) and `freeSeaGraph` ignores it. `graphHasNode` and `graphNearestNode` throw
//! `IndexOutOfBoundsException` with `i=<key>` where the original's bit set does: the handle is checked first, so a
//! handle that is not open never throws.
//!
//! Every array comes back whole from one call (`NewIntArray` and one `SetIntArrayRegion`): the overlay that draws the
//! web asks for all nodes and all edges with one call each, and the planner asks for one path. Nothing is called in
//! Java and no `String` is made on the success path.

use crate::registry::HandleRegistry;
use crate::shared_map::JavaException;
use crate::transfer::{new_int_array, read_byte_array, scratch_i32};
use crate::{RegistrationError, format_jni_error};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JByteArray, JClass};
use jni::sys::{jboolean, jint, jintArray, jlong};
use jni::{Env, EnvUnowned, NativeMethod, jni_str};
use sea_graph_rs::port::{JavaError, SeaGraph};
use std::ffi::c_void;
use std::sync::Arc;

const CLASS_NAME: &str = "com/tonic/nativebridge/NativeSeaGraph";

/// What `graphNearestNode` answers where no node is in reach, and for a handle that is not open: `SeaGraph.NONE`.
const NO_NODE: jint = -1;

/// The loaded webs.
static GRAPHS: HandleRegistry<SeaGraph> = HandleRegistry::new();

/// The open web of a handle, for a planner that plans over it; `None` for a handle that is not open. The `Arc` keeps the
/// web alive for as long as the planner holds it, whatever becomes of the handle.
pub(crate) fn get_graph(handle: jlong) -> Option<Arc<SeaGraph>> {
    GRAPHS.get(handle)
}

pub fn register(env: &mut Env<'_>) -> Result<(), RegistrationError> {
    let class = env
        .find_class(jni_str!("com/tonic/nativebridge/NativeSeaGraph"))
        .map_err(|e| RegistrationError {
            class: CLASS_NAME.to_string(),
            detail: format_jni_error(env, e),
        })?;

    // SAFETY: Each function pointer matches the exact JNI signature of the corresponding
    // static native method in `com.tonic.nativebridge.NativeSeaGraph`.
    let methods = [
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("loadSeaGraph"),
                jni_str!("([B)J"),
                native_load_sea_graph as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("freeSeaGraph"),
                jni_str!("(J)V"),
                native_free_sea_graph as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("graphNodeCount"),
                jni_str!("(J)I"),
                native_graph_node_count as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("graphEdgeCount"),
                jni_str!("(J)I"),
                native_graph_edge_count as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("graphHasNode"),
                jni_str!("(JI)Z"),
                native_graph_has_node as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("graphNeighbours"),
                jni_str!("(JI)[I"),
                native_graph_neighbours as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("graphNodes"),
                jni_str!("(J)[I"),
                native_graph_nodes as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("graphEdges"),
                jni_str!("(J)[I"),
                native_graph_edges as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("graphEdgeMask"),
                jni_str!("(JII)I"),
                native_graph_edge_mask as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("graphNearestNode"),
                jni_str!("(JIIII)I"),
                native_graph_nearest_node as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("graphPath"),
                jni_str!("(JIII)[I"),
                native_graph_path as *mut c_void,
            )
        },
    ];

    // SAFETY: Every entry in `methods` matches `NativeSeaGraph`'s declared static native signatures.
    unsafe { env.register_native_methods(&class, &methods) }.map_err(|e| RegistrationError {
        class: CLASS_NAME.to_string(),
        detail: format_jni_error(env, e),
    })?;

    Ok(())
}

/// The Java exception the port reports as the one `SeaGraph.load` or the original's bit set ends in.
fn exception_of(error: &JavaError) -> JavaException {
    JavaException::new(error.class, error.message.clone())
}

/// The web of a GWEB version 2 file's bytes, or the exception Java throws reading it.
fn load(bytes: &[u8]) -> Result<SeaGraph, JavaException> {
    SeaGraph::load_v2(bytes).map_err(|error| exception_of(&error))
}

/// A count as the `int` Java returns it as; a web's counts come from `int`s and never reach the bound.
fn count(n: usize) -> jint {
    jint::try_from(n).unwrap_or(jint::MAX)
}

/// `hasNode`: whether the key is a node, `false` for a handle that is not open, `IndexOutOfBoundsException` for a key
/// the original's bit set cannot hold.
fn has_node(handle: jlong, packed: jint) -> Result<bool, JavaException> {
    match GRAPHS.get(handle) {
        Some(graph) => graph.has_node(packed).map_err(|error| exception_of(&error)),
        None => Ok(false),
    }
}

/// `nearestNode`: the key of the nearest node, -1 for none in reach and for a handle that is not open; the exception
/// of the first key of the scan that the original's bit set cannot hold.
fn nearest_node(
    handle: jlong,
    x: jint,
    y: jint,
    plane: jint,
    max_radius: jint,
) -> Result<jint, JavaException> {
    match GRAPHS.get(handle) {
        Some(graph) => graph
            .nearest_node(x, y, plane, max_radius)
            .map_err(|error| exception_of(&error)),
        None => Ok(NO_NODE),
    }
}

/// `graphPath`: the keys of the cheapest way, empty for none and for a handle that is not open. The families to avoid
/// are the bits of the `int` Java computed (bit `number - 1`, 0 to 15).
fn path(handle: jlong, from: jint, to: jint, avoided_mask: jint) -> Vec<i32> {
    GRAPHS.get(handle).map_or_else(Vec::new, |graph| {
        graph.path(from, to, avoided_mask.cast_unsigned())
    })
}

/// The edges as `graphEdges` returns them, appended to `flat`: the two keys of each edge, the lower first, the edges
/// ascending by the key the original keeps them under.
fn flatten_edges(graph: &SeaGraph, flat: &mut Vec<i32>) {
    let edges = graph.edges();
    flat.reserve(edges.len() * 2);
    for (from, to) in edges {
        flat.extend([from, to]);
    }
}

extern "system" fn native_load_sea_graph<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    gweb_v2: JByteArray<'local>,
) -> jlong {
    unowned_env
        .with_env(|env| -> Result<jlong, jni::errors::Error> {
            if gweb_v2.is_null() {
                JavaException::new(
                    "java.lang.NullPointerException",
                    Some("gwebV2 is null".to_string()),
                )
                .throw(env);
                return Ok(0);
            }
            let bytes = read_byte_array(env, &gweb_v2)?;
            match load(&bytes) {
                Ok(graph) => Ok(GRAPHS.insert(graph)),
                Err(exception) => {
                    exception.throw(env);
                    Ok(0)
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_free_sea_graph<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    unowned_env
        .with_env(|_env| -> Result<(), jni::errors::Error> {
            GRAPHS.remove(handle);
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_graph_node_count<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jint {
    unowned_env
        .with_env(|_env| -> Result<jint, jni::errors::Error> {
            Ok(GRAPHS
                .get(handle)
                .map_or(0, |graph| count(graph.node_count())))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_graph_edge_count<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jint {
    unowned_env
        .with_env(|_env| -> Result<jint, jni::errors::Error> {
            Ok(GRAPHS
                .get(handle)
                .map_or(0, |graph| count(graph.edge_count())))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_graph_has_node<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    packed: jint,
) -> jboolean {
    unowned_env
        .with_env(|env| -> Result<jboolean, jni::errors::Error> {
            match has_node(handle, packed) {
                Ok(node) => Ok(node),
                Err(exception) => {
                    exception.throw(env);
                    Ok(false)
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_graph_neighbours<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    packed: jint,
) -> jintArray {
    unowned_env
        .with_env(|env| -> Result<jintArray, jni::errors::Error> {
            let Some(graph) = GRAPHS.get(handle) else {
                return Ok(new_int_array(env, &[])?.into_raw());
            };
            Ok(new_int_array(env, graph.neighbours(packed))?.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_graph_nodes<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jintArray {
    unowned_env
        .with_env(|env| -> Result<jintArray, jni::errors::Error> {
            let Some(graph) = GRAPHS.get(handle) else {
                return Ok(new_int_array(env, &[])?.into_raw());
            };
            Ok(new_int_array(env, graph.nodes())?.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_graph_edges<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jintArray {
    unowned_env
        .with_env(|env| -> Result<jintArray, jni::errors::Error> {
            let Some(graph) = GRAPHS.get(handle) else {
                return Ok(new_int_array(env, &[])?.into_raw());
            };
            let mut flat = scratch_i32(graph.edge_count() * 2);
            flatten_edges(&graph, flat.as_mut_vec());
            Ok(new_int_array(env, &flat)?.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_graph_edge_mask<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    from: jint,
    to: jint,
) -> jint {
    unowned_env
        .with_env(|_env| -> Result<jint, jni::errors::Error> {
            Ok(GRAPHS
                .get(handle)
                .map_or(0, |graph| graph.edge_mask(from, to)))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_graph_nearest_node<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    x: jint,
    y: jint,
    plane: jint,
    max_radius: jint,
) -> jint {
    unowned_env
        .with_env(|env| -> Result<jint, jni::errors::Error> {
            match nearest_node(handle, x, y, plane, max_radius) {
                Ok(node) => Ok(node),
                Err(exception) => {
                    exception.throw(env);
                    Ok(NO_NODE)
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_graph_path<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    from: jint,
    to: jint,
    avoided_mask: jint,
) -> jintArray {
    unowned_env
        .with_env(|env| -> Result<jintArray, jni::errors::Error> {
            let keys = path(handle, from, to, avoided_mask);
            Ok(new_int_array(env, &keys)?.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `graph-v2.dat`, the web the repository bundles for the native path: `GraphV2Converter`'s version 2 form of the
    /// version 1 `graph.dat`.
    const BUNDLED: &[u8] = include_bytes!(
        "../../../../api/src/main/resources/com/tonic/services/pathfinder/graph-v2.dat"
    );

    fn key(x: i32, y: i32) -> i32 {
        SeaGraph::pack(x, y, 0)
    }

    /// The bytes of a GWEB version 2 file: the nodes, then the edges as two keys and a mask each, in file order.
    fn web_bytes(nodes: &[i32], edges: &[(i32, i32, u16)]) -> Vec<u8> {
        let mut out = b"GWEB".to_vec();
        out.push(2);
        out.extend(i32::try_from(nodes.len()).unwrap().to_be_bytes());
        for node in nodes {
            out.extend(node.to_be_bytes());
        }
        out.extend(i32::try_from(edges.len()).unwrap().to_be_bytes());
        for &(from, to, mask) in edges {
            out.extend(from.to_be_bytes());
            out.extend(to.to_be_bytes());
            out.extend(mask.to_be_bytes());
        }
        out
    }

    /// Opens a web as `loadSeaGraph` does.
    fn open(bytes: &[u8]) -> jlong {
        GRAPHS.insert(load(bytes).unwrap())
    }

    fn bounds(key: i32) -> JavaException {
        JavaException::new(
            "java.lang.IndexOutOfBoundsException",
            Some(format!("i={key}")),
        )
    }

    #[test]
    fn the_bundled_web_loads_with_its_nodes_and_edges_and_flattens_to_two_keys_an_edge() {
        let graph = load(BUNDLED).unwrap();
        assert_eq!(graph.node_count(), 1209);
        assert_eq!(graph.edge_count(), 6716);
        let mut flat = Vec::new();
        flatten_edges(&graph, &mut flat);
        assert_eq!(flat.len(), 6716 * 2);
    }

    #[test]
    fn a_file_java_refuses_throws_the_class_and_message_java_throws() {
        let refused = |bytes: &[u8]| load(bytes).err().unwrap();
        assert_eq!(
            refused(&[]),
            JavaException::new("java.io.EOFException", None)
        );
        assert_eq!(
            refused(b"GWEB"),
            JavaException::new("java.io.EOFException", None)
        );
        assert_eq!(
            refused(b"GWEC\x02"),
            JavaException::io("not a sea graph (bad magic)")
        );
        let mut v1 = web_bytes(&[], &[]);
        v1[4] = 1;
        assert_eq!(
            refused(&v1),
            JavaException::io("unsupported sea graph version 1")
        );
        let mut truncated = web_bytes(&[key(1, 1)], &[(key(1, 1), key(2, 2), 0)]);
        truncated.pop();
        assert_eq!(
            refused(&truncated),
            JavaException::new("java.io.EOFException", None)
        );
        let mut negative = web_bytes(&[], &[]);
        negative[5..9].copy_from_slice(&(-1i32).to_be_bytes());
        assert_eq!(
            refused(&negative),
            JavaException::io("sea graph node count is negative")
        );
        assert_eq!(
            refused(&web_bytes(&[key(2, 2), key(1, 1)], &[])),
            JavaException::io("sea graph nodes are not ascending keys from 0")
        );
    }

    #[test]
    fn a_key_the_bit_set_cannot_hold_is_the_exception_java_throws() {
        let handle = open(&web_bytes(&[key(1, 1)], &[]));
        assert_eq!(has_node(handle, key(1, 1)), Ok(true));
        assert_eq!(has_node(handle, key(2, 1)), Ok(false));
        assert_eq!(has_node(handle, -1), Err(bounds(-1)));
        assert_eq!(has_node(handle, i32::MAX), Err(bounds(i32::MAX)));
        // plane 8 packs to a negative key, which the scan meets at its first probe
        let negative = SeaGraph::pack(1, 1, 8);
        assert!(negative < 0);
        assert_eq!(nearest_node(handle, 1, 1, 8, 3), Err(bounds(negative)));
        GRAPHS.remove(handle);
    }

    #[test]
    fn the_nearest_node_is_the_first_of_the_ring_scan_and_minus_one_for_none() {
        let near = key(10, 12);
        let handle = open(&web_bytes(&[near, key(20, 20)], &[]));
        assert_eq!(nearest_node(handle, 10, 12, 0, 0), Ok(near));
        assert_eq!(nearest_node(handle, 11, 12, 0, 1), Ok(near));
        assert_eq!(nearest_node(handle, 13, 12, 0, 2), Ok(NO_NODE));
        assert_eq!(nearest_node(handle, 13, 12, 0, 3), Ok(near));
        GRAPHS.remove(handle);
    }

    #[test]
    fn a_handle_that_is_not_open_answers_the_default_and_a_freed_one_stops_answering() {
        let node = key(1, 1);
        let handle = open(&web_bytes(&[node], &[]));
        assert_eq!(has_node(handle, node), Ok(true));
        GRAPHS.remove(handle);
        for stale in [handle, 0, -1, i64::MAX] {
            // the handle decides before the key does, so even a key the bit set refuses is no exception
            assert_eq!(has_node(stale, node), Ok(false));
            assert_eq!(has_node(stale, -1), Ok(false));
            assert_eq!(nearest_node(stale, 1, 1, 0, 5), Ok(NO_NODE));
            assert_eq!(nearest_node(stale, 1, 1, 8, 5), Ok(NO_NODE));
            assert!(path(stale, node, key(2, 2), 0).is_empty());
        }
    }

    #[test]
    fn the_edges_come_flat_the_lower_key_first_whichever_way_the_file_names_them() {
        let (a, b, c) = (key(1, 1), key(2, 2), key(3, 3));
        assert!(a < b && b < c);
        let graph = load(&web_bytes(&[a, b, c], &[(c, a, 0), (b, c, 0), (a, b, 0)])).unwrap();
        let mut flat = vec![99];
        flatten_edges(&graph, &mut flat);
        // appended to what is there, ascending by (lower key, higher key)
        assert_eq!(flat, [99, a, b, a, c, b, c]);
    }

    #[test]
    fn the_avoided_mask_is_the_bits_of_the_int_and_the_path_is_the_keys_in_travel_order() {
        let (a, b, c) = (key(0, 0), key(10, 0), key(5, 8));
        let direct = 0x8000; // the 16th family: bit 15, a negative short in the file
        let handle = open(&web_bytes(
            &[a, b, c],
            &[(a, b, direct), (a, c, 0), (c, b, 0)],
        ));
        assert_eq!(path(handle, a, b, 0), [a, b]);
        assert_eq!(path(handle, a, b, 0x7FFF), [a, b]);
        assert_eq!(path(handle, a, b, 0x8000), [a, c, b]);
        assert_eq!(path(handle, a, b, 0xFFFF), [a, c, b]);
        assert_eq!(path(handle, b, a, 0x8000), [b, c, a]);
        assert_eq!(path(handle, a, a, 0x8000), [a]);
        assert!(path(handle, a, key(99, 99), 0).is_empty());
        GRAPHS.remove(handle);
    }
}

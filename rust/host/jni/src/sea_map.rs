//! `com.tonic.nativebridge.NativeSea` (unit `sea-map`): the sea map read from the bytes of its VSEA file once per load,
//! and queried through a handle.
//!
//! The registry owns each loaded map. `loadSeaMap` fails with the exception Java's `SeaCodec.read` ends in, its class
//! and message as the port reports them, and a null array with `NullPointerException`. The queries declare no
//! exception in the original, so a handle that is not open answers the type's default (0, or null for the arrays) and
//! `freeSeaMap` ignores it. `seaQueryBlock` also answers null for a block of more tiles than the port makes.

use crate::registry::HandleRegistry;
use crate::shared_map::JavaException;
use crate::transfer::{ScratchVec, new_int_array, new_object_array, read_byte_array, scratch_i32};
use crate::{RegistrationError, format_jni_error};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JByteArray, JClass, JObject};
use jni::sys::{jint, jlong, jobjectArray};
use jni::{Env, EnvUnowned, NativeMethod, jni_str};
use sea_map_rs::port::{Dock, JavaError, SeaMap, Tile};
use std::ffi::c_void;
use std::sync::Arc;

const CLASS_NAME: &str = "com/tonic/nativebridge/NativeSea";

/// A dock's tile that the file leaves out, as `seaDocks` writes it. The Java side reads a tile back as missing when its
/// x is -1 (`SeaCodec.readTile`), and no tile the file holds has that x, so the other two numbers never decide.
const NO_TILE: [i32; 3] = [-1, -1, 0];

/// The loaded sea maps.
static MAPS: HandleRegistry<SeaMap> = HandleRegistry::new();

/// The open map of a handle, for a planner that plans over it; `None` for a handle that is not open. The `Arc` keeps the
/// map alive for as long as the planner holds it, whatever becomes of the handle.
pub(crate) fn get_map(handle: jlong) -> Option<Arc<SeaMap>> {
    MAPS.get(handle)
}

pub fn register(env: &mut Env<'_>) -> Result<(), RegistrationError> {
    let class = env
        .find_class(jni_str!("com/tonic/nativebridge/NativeSea"))
        .map_err(|e| RegistrationError {
            class: CLASS_NAME.to_string(),
            detail: format_jni_error(env, e),
        })?;

    // SAFETY: Each function pointer matches the exact JNI signature of the corresponding
    // static native method in `com.tonic.nativebridge.NativeSea`.
    let methods = [
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("loadSeaMap"),
                jni_str!("([B)J"),
                native_load_sea_map as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("freeSeaMap"),
                jni_str!("(J)V"),
                native_free_sea_map as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("seaRegionCount"),
                jni_str!("(J)I"),
                native_sea_region_count as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("seaDocks"),
                jni_str!("(J)[Ljava/lang/Object;"),
                native_sea_docks as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("seaInfo"),
                jni_str!("(JII)I"),
                native_sea_info as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("seaCells"),
                jni_str!("(JII)I"),
                native_sea_cells as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("seaQueryBlock"),
                jni_str!("(JIIII)[Ljava/lang/Object;"),
                native_sea_query_block as *mut c_void,
            )
        },
    ];

    // SAFETY: Every entry in `methods` matches `NativeSea`'s declared static native signatures.
    unsafe { env.register_native_methods(&class, &methods) }.map_err(|e| RegistrationError {
        class: CLASS_NAME.to_string(),
        detail: format_jni_error(env, e),
    })?;

    Ok(())
}

/// The Java exception the port reports as the one `SeaCodec.read` ends in.
fn exception_of(error: &JavaError) -> JavaException {
    JavaException::new(error.java_class(), error.message().map(str::to_string))
}

/// The map of a VSEA file's bytes, or the exception Java throws reading it.
fn load(bytes: &[u8]) -> Result<SeaMap, JavaException> {
    SeaMap::load_bytes(bytes).map_err(|error| exception_of(&error))
}

fn tile_xyz(tile: Option<Tile>) -> [i32; 3] {
    tile.map_or(NO_TILE, |tile| [tile.x, tile.y, tile.plane])
}

/// The docks as `seaDocks` returns them: the dock ids, the loc ids, then the land tiles and the approach tiles, three
/// ints each.
fn dock_columns(docks: &[Dock]) -> [Vec<i32>; 4] {
    let mut ids = Vec::with_capacity(docks.len());
    let mut locs = Vec::with_capacity(docks.len());
    let mut land = Vec::with_capacity(docks.len() * 3);
    let mut approach = Vec::with_capacity(docks.len() * 3);
    for dock in docks {
        ids.push(dock.dock_id);
        locs.push(dock.loc_id);
        land.extend(tile_xyz(dock.land));
        approach.extend(tile_xyz(dock.approach));
    }
    [ids, locs, land, approach]
}

/// The info bytes and the cell masks of a block of tiles, in scratch buffers that keep their room for the next call;
/// `None` when the block holds more tiles than the port makes.
fn block(
    map: &SeaMap,
    (min_x, min_y, max_x, max_y): (jint, jint, jint, jint),
) -> Option<(ScratchVec<i32>, ScratchVec<i32>)> {
    let mut info = scratch_i32(0);
    let mut cells = scratch_i32(0);
    map.query_block_into(
        (min_x, min_y, max_x, max_y),
        info.as_mut_vec(),
        cells.as_mut_vec(),
    )
    .then_some((info, cells))
}

extern "system" fn native_load_sea_map<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    vsea_gzip: JByteArray<'local>,
) -> jlong {
    unowned_env
        .with_env(|env| -> Result<jlong, jni::errors::Error> {
            if vsea_gzip.is_null() {
                JavaException::new(
                    "java.lang.NullPointerException",
                    Some("vseaGzip is null".to_string()),
                )
                .throw(env);
                return Ok(0);
            }
            let bytes = read_byte_array(env, &vsea_gzip)?;
            match load(&bytes) {
                Ok(map) => Ok(MAPS.insert(map)),
                Err(exception) => {
                    exception.throw(env);
                    Ok(0)
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_free_sea_map<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    unowned_env
        .with_env(|_env| -> Result<(), jni::errors::Error> {
            MAPS.remove(handle);
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_sea_region_count<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jint {
    unowned_env
        .with_env(|_env| -> Result<jint, jni::errors::Error> {
            Ok(MAPS.get(handle).map_or(0, |map| map.region_count()))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_sea_docks<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            let Some(map) = MAPS.get(handle) else {
                return Ok(std::ptr::null_mut());
            };
            let columns = dock_columns(map.docks());
            let out = new_object_array(env, jni_str!("java/lang/Object"), columns.len())?;
            for (at, column) in columns.iter().enumerate() {
                let array: JObject<'_> = new_int_array(env, column)?.into();
                out.set_element(env, at, &array)?;
            }
            Ok(out.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_sea_info<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    x: jint,
    y: jint,
) -> jint {
    unowned_env
        .with_env(|_env| -> Result<jint, jni::errors::Error> {
            Ok(MAPS.get(handle).map_or(0, |map| jint::from(map.info(x, y))))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_sea_cells<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    x: jint,
    y: jint,
) -> jint {
    unowned_env
        .with_env(|_env| -> Result<jint, jni::errors::Error> {
            Ok(MAPS
                .get(handle)
                .map_or(0, |map| jint::from(map.cells(x, y))))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_sea_query_block<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    min_x: jint,
    min_y: jint,
    max_x: jint,
    max_y: jint,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            let Some(map) = MAPS.get(handle) else {
                return Ok(std::ptr::null_mut());
            };
            let Some((info, cells)) = block(&map, (min_x, min_y, max_x, max_y)) else {
                return Ok(std::ptr::null_mut());
            };
            let out = new_object_array(env, jni_str!("java/lang/Object"), 2)?;
            let info: JObject<'_> = new_int_array(env, &info)?.into();
            out.set_element(env, 0, &info)?;
            let cells: JObject<'_> = new_int_array(env, &cells)?.into();
            out.set_element(env, 1, &cells)?;
            Ok(out.into_raw())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `sea-242.dat`, the one map the repository bundles.
    const BUNDLED: &[u8] = include_bytes!(
        "../../../../api/src/main/resources/com/tonic/services/pathfinder/sea-242.dat"
    );

    /// A tile as a VSEA file writes it: x, y, plane; `None` is the x of -1 the file uses for a tile it leaves out.
    type FileTile = Option<(i16, i16, u8)>;
    /// A region of a VSEA file: its id, its info bytes by tile index and its cell masks by tile index.
    type FileRegion = (i32, [u8; 4096], Vec<(i16, u16)>);
    /// A dock of a VSEA file: its id, its loc id, its land tile and its approach tile.
    type FileDock = (u8, i32, FileTile, FileTile);

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    /// One gzip member that holds `payload` in a single stored deflate block.
    fn gzip(payload: &[u8]) -> Vec<u8> {
        let length = u16::try_from(payload.len()).unwrap();
        let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff, 1];
        out.extend(length.to_le_bytes());
        out.extend((!length).to_le_bytes());
        out.extend(payload);
        out.extend(crc32(payload).to_le_bytes());
        out.extend(u32::try_from(payload.len()).unwrap().to_le_bytes());
        out
    }

    fn push_tile(out: &mut Vec<u8>, tile: FileTile) {
        let (x, y, plane) = tile.unwrap_or((-1, -1, 0));
        out.extend(x.to_be_bytes());
        out.extend(y.to_be_bytes());
        out.push(plane);
    }

    /// The bytes of a VSEA file.
    fn vsea(magic: i32, version: u8, regions: &[FileRegion], docks: &[FileDock]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(magic.to_be_bytes());
        out.push(version);
        out.extend(i32::try_from(regions.len()).unwrap().to_be_bytes());
        for (id, info, masks) in regions {
            out.extend(id.to_be_bytes());
            out.extend(info);
            out.extend(i32::try_from(masks.len()).unwrap().to_be_bytes());
            for (index, mask) in masks {
                out.extend(index.to_be_bytes());
                out.extend(mask.to_be_bytes());
            }
        }
        out.extend(i32::try_from(docks.len()).unwrap().to_be_bytes());
        for &(id, loc, land, approach) in docks {
            out.push(id);
            out.extend(loc.to_be_bytes());
            push_tile(&mut out, land);
            push_tile(&mut out, approach);
        }
        gzip(&out)
    }

    const MAGIC: i32 = 0x5653_4541;

    /// The map of one region, 0x0102 (tiles x 64..=127, y 128..=191), whose first tiles are water of family 1 at
    /// (64, 128), water of family 1 that blocks walking with clearance 1 at (64, 129) where only some cells are water,
    /// water at (65, 128) and land that blocks walking at (65, 129).
    fn one_region_map() -> SeaMap {
        let mut info = [0u8; 4096];
        info[0] = 1;
        info[1] = 0x31;
        info[64] = 1;
        info[65] = 0x10;
        let region = (0x0102, info, vec![(1, 0x00F0)]);
        load(&vsea(MAGIC, 1, &[region], &[])).unwrap()
    }

    #[test]
    fn a_missing_dock_tile_is_written_as_x_minus_one_and_only_its_x_says_so() {
        let file = vsea(
            MAGIC,
            1,
            &[],
            &[
                (7, 100, Some((3000, -1, 0)), None),
                (9, 5, None, Some((-2, 5, 1))),
            ],
        );
        let map = load(&file).unwrap();
        let [ids, locs, land, approach] = dock_columns(map.docks());
        assert_eq!(ids, [7, 9]);
        assert_eq!(locs, [100, 5]);
        // a y of -1 is a tile; the missing one is (-1, -1, 0)
        assert_eq!(land, [3000, -1, 0, -1, -1, 0]);
        // an x of -2 is a tile too
        assert_eq!(approach, [-1, -1, 0, -2, 5, 1]);
    }

    #[test]
    fn a_block_runs_row_by_row_from_its_first_row_with_x_across() {
        let map = one_region_map();
        let (info, cells) = block(&map, (64, 128, 65, 129)).unwrap();
        // (64,128) (65,128) then (64,129) (65,129)
        assert_eq!(&*info, [1, 1, 0x31, 0x10]);
        // water without a mask is every cell, the mask of (64,129) is the file's, land has none
        assert_eq!(&*cells, [0xFFFF, 0xFFFF, 0x00F0, 0]);
    }

    #[test]
    fn a_block_holds_at_most_16384_tiles_and_a_backwards_side_makes_none() {
        let map = one_region_map();
        assert!(block(&map, (0, 0, 127, 127)).is_some());
        assert!(block(&map, (0, 0, 128, 127)).is_none());
        assert!(block(&map, (0, 0, 127, 128)).is_none());
        let (info, cells) = block(&map, (10, 10, 9, 20)).unwrap();
        assert!(info.is_empty() && cells.is_empty());
    }

    #[test]
    fn a_file_java_refuses_throws_the_class_and_message_java_throws() {
        let refused = |bytes: &[u8]| load(bytes).err().unwrap();
        assert_eq!(
            refused(&[]),
            JavaException::new("java.io.EOFException", None)
        );
        assert_eq!(
            refused(&[1; 10]),
            JavaException::new(
                "java.util.zip.ZipException",
                Some("Not in GZIP format".into())
            )
        );
        assert_eq!(
            refused(&vsea(0x6E6F_7065, 1, &[], &[])),
            JavaException::new(
                "java.io.IOException",
                Some("not a sea map (bad magic 0x6e6f7065)".into())
            )
        );
        assert_eq!(
            refused(&vsea(MAGIC, 2, &[], &[])),
            JavaException::new(
                "java.io.IOException",
                Some("unsupported sea map version 2".into())
            )
        );
    }

    #[test]
    fn the_bundled_map_loads_with_its_regions_and_docks() {
        let map = load(BUNDLED).unwrap();
        assert_eq!(map.region_count(), 1652);
        let [ids, locs, land, approach] = dock_columns(map.docks());
        assert_eq!(ids.len(), 59);
        assert_eq!(locs.len(), 59);
        assert_eq!(land.len(), 59 * 3);
        assert_eq!(approach.len(), 59 * 3);
    }
}

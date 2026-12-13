//! `com.tonic.nativebridge.NativeRapids` (unit `rapids`): the bundled rapids file read from its bytes once per load.
//!
//! `loadRapidsTsv` answers the patches as one flat `int[]` of five ints each (x, y, size x, size y, tier), so no
//! `String` is made on the way back and nothing is called in Java. A file `SeaRapids.parse` refuses is refused with the
//! exception it ends in, its class and message as the port reports them (`NumberFormatException` with
//! `For input string: "<field>"`, `ArrayIndexOutOfBoundsException` with a null message); a null array throws
//! `NullPointerException`. The call keeps no state, so there is no handle.

use crate::shared_map::JavaException;
use crate::transfer::{new_int_array, read_byte_array, scratch_i32};
use crate::{RegistrationError, format_jni_error};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JByteArray, JClass};
use jni::sys::jintArray;
use jni::{Env, EnvUnowned, NativeMethod, jni_str};
use rapids_rs::port::{JavaError, Placed, parse_tsv_bytes};
use std::ffi::c_void;

const CLASS_NAME: &str = "com/tonic/nativebridge/NativeRapids";

/// The ints a patch takes in the array `loadRapidsTsv` returns: x, y, size x, size y and tier.
const PATCH_INTS: usize = 5;

pub fn register(env: &mut Env<'_>) -> Result<(), RegistrationError> {
    let class = env
        .find_class(jni_str!("com/tonic/nativebridge/NativeRapids"))
        .map_err(|e| RegistrationError {
            class: CLASS_NAME.to_string(),
            detail: format_jni_error(env, e),
        })?;

    // SAFETY: `native_load_rapids_tsv` has the exact JNI signature `([B)[I`.
    let methods = [unsafe {
        NativeMethod::from_raw_parts(
            jni_str!("loadRapidsTsv"),
            jni_str!("([B)[I"),
            native_load_rapids_tsv as *mut c_void,
        )
    }];

    // SAFETY: Every entry in `methods` matches `NativeRapids`'s declared static native signature.
    unsafe { env.register_native_methods(&class, &methods) }.map_err(|e| RegistrationError {
        class: CLASS_NAME.to_string(),
        detail: format_jni_error(env, e),
    })?;

    Ok(())
}

/// The Java exception the port reports as the one `SeaRapids.parse` ends in.
fn exception_of(error: &JavaError) -> JavaException {
    JavaException::new(error.class, error.message.clone())
}

/// The patches of a rapids file's bytes, or the exception Java throws reading it.
fn parse(bytes: &[u8]) -> Result<Vec<Placed>, JavaException> {
    parse_tsv_bytes(bytes).map_err(|error| exception_of(&error))
}

/// The patches as `loadRapidsTsv` returns them, appended to `flat`: x, y, size x, size y and tier of each, in the
/// file's order.
fn flatten(placed: &[Placed], flat: &mut Vec<i32>) {
    flat.reserve(placed.len() * PATCH_INTS);
    for patch in placed {
        flat.extend([patch.x, patch.y, patch.size_x, patch.size_y, patch.tier]);
    }
}

extern "system" fn native_load_rapids_tsv<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    tsv_utf8: JByteArray<'local>,
) -> jintArray {
    unowned_env
        .with_env(|env| -> Result<jintArray, jni::errors::Error> {
            if tsv_utf8.is_null() {
                JavaException::new(
                    "java.lang.NullPointerException",
                    Some("tsvUtf8 is null".to_string()),
                )
                .throw(env);
                return Ok(std::ptr::null_mut());
            }
            let bytes = read_byte_array(env, &tsv_utf8)?;
            match parse(&bytes) {
                Ok(placed) => {
                    let mut flat = scratch_i32(placed.len() * PATCH_INTS);
                    flatten(&placed, flat.as_mut_vec());
                    Ok(new_int_array(env, &flat)?.into_raw())
                }
                Err(exception) => {
                    exception.throw(env);
                    Ok(std::ptr::null_mut())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `rapids-242.tsv`, the one rapids file the repository bundles.
    const BUNDLED: &[u8] = include_bytes!(
        "../../../../api/src/main/resources/com/tonic/services/pathfinder/rapids-242.tsv"
    );

    /// What `loadRapidsTsv` answers for the bytes, or the exception it throws.
    fn flat_of(bytes: &[u8]) -> Result<Vec<i32>, JavaException> {
        let mut flat = Vec::new();
        flatten(&parse(bytes)?, &mut flat);
        Ok(flat)
    }

    fn number_format(field: &str) -> JavaException {
        JavaException::new(
            "java.lang.NumberFormatException",
            Some(format!("For input string: \"{field}\"")),
        )
    }

    fn array_bounds() -> JavaException {
        JavaException::new("java.lang.ArrayIndexOutOfBoundsException", None)
    }

    #[test]
    fn a_patch_is_five_ints_in_the_files_order() {
        let flat = flat_of(b"1\t2\t3\t4\t1\n-5\t6\t7\t8\t3\n9\t10\t11\t12\t2\n").unwrap();
        assert_eq!(flat, [1, 2, 3, 4, 1, -5, 6, 7, 8, 3, 9, 10, 11, 12, 2]);
    }

    #[test]
    fn a_file_without_a_patch_is_an_empty_array() {
        assert!(flat_of(b"").unwrap().is_empty());
        assert!(flat_of(b"# a comment\n\n   \t \r\n").unwrap().is_empty());
    }

    #[test]
    fn comments_blank_lines_extra_fields_and_every_line_ending_read_as_java_reads_them() {
        let file = b"# comment\r\n\r\n1\t2\t3\t4\t1\t99\t100\r2\t3\t4\t5\t2\t\t\n \t\n#3\t3\t3\t3\t3\n3\t4\t5\t6\t3";
        assert_eq!(
            flat_of(file).unwrap(),
            [1, 2, 3, 4, 1, 2, 3, 4, 5, 2, 3, 4, 5, 6, 3]
        );
    }

    #[test]
    fn the_bundled_file_is_96_patches_of_tiers_1_to_4() {
        let flat = flat_of(BUNDLED).unwrap();
        let (patches, rest) = flat.as_chunks::<PATCH_INTS>();
        assert!(rest.is_empty());
        assert_eq!(patches.len(), 96);
        assert_eq!(patches[0], [2240, 3016, 5, 5, 2]);
        assert_eq!(patches[95], [3119, 2862, 5, 5, 1]);
        assert!(patches.iter().all(|patch| (1..=4).contains(&patch[4])));
    }

    #[test]
    fn a_field_that_is_no_int_throws_number_format_exception_with_the_whole_field() {
        assert_eq!(
            flat_of(b"1\tabc\t3\t4\t1\n").unwrap_err(),
            number_format("abc")
        );
        assert_eq!(
            flat_of(b"1\t 2\t3\t4\t1\n").unwrap_err(),
            number_format(" 2")
        );
        assert_eq!(flat_of(b"1\t\t3\t4\t1\n").unwrap_err(), number_format(""));
        assert_eq!(
            flat_of(b"1\t2\t3\t4\t2147483648\n").unwrap_err(),
            number_format("2147483648")
        );
    }

    #[test]
    fn a_line_of_fewer_than_five_fields_throws_array_index_out_of_bounds_with_no_message() {
        assert_eq!(flat_of(b"1\t2\t3\t4\n").unwrap_err(), array_bounds());
        // String.split drops the empty fields at the end, so a tab after four fields is still four
        assert_eq!(flat_of(b"1\t2\t3\t4\t\n").unwrap_err(), array_bounds());
        assert_eq!(flat_of(b"1\n").unwrap_err(), array_bounds());
    }

    #[test]
    fn the_first_bad_field_of_the_first_bad_line_is_the_one_reported() {
        // fields are read in order, so a bad first field beats a line that is too short
        assert_eq!(flat_of(b"x\t2\n").unwrap_err(), number_format("x"));
        // and an earlier good line does not hide a later bad one
        assert_eq!(
            flat_of(b"1\t2\t3\t4\t1\n1\t2\t3\n5\tq\n").unwrap_err(),
            array_bounds()
        );
    }
}

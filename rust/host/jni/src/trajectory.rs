//! `com.tonic.nativebridge.NativeTrajectory` (unit `trajectory`): the recorded-trajectory database, the dynamic time
//! warping and the mouse movement generator over `trajectory-rs`.
//!
//! Rust owns the data. A database is a handle to the records and the time it last changed; a generator is a handle to
//! its random source, its adaptive profile and the two clocks the original kept in fields, together with a share of the
//! database it reads, so a database that Java frees while a generator still holds it lives on until the generator is
//! freed too. A call that needs both locks the generator first and the database second, and no call locks the other way
//! round, so there is no order in which two threads can wait on each other.
//!
//! Every call is one batch and follows ADR-023. A path crosses as three parallel arrays (`xs`, `ys`, `ts`), the records
//! of a database as counts and three flat arrays: each array is read with one `Get<Type>ArrayRegion` into a thread-local
//! scratch buffer and each result is a `New<Type>Array` filled by one `Set<Type>ArrayRegion`, with no critical region
//! and no thread. Nothing is called in Java and no field is read. Text crosses only where the call is a user action: the
//! path of a file to load or save, the noise type of a config, and the lines a movement prints and the exception it
//! ends in. The generator's own log lines come back to Java to print, since Rust does not print for it.
//!
//! Failures follow the originals. A handle that is not open is the caller's bug and throws `IllegalStateException`
//! (`closeDatabase` and `closeGenerator` ignore one); a null array is `NullPointerException`; what the original throws
//! (`IllegalArgumentException` for a negative limit, `IndexOutOfBoundsException` for a path with no points) the port
//! reports and the binding throws as it is. Two things that Java handles as values come back in-band: a file that
//! cannot be loaded or saved is a status and a message, and the exception a movement ends in comes back with the lines
//! it printed before it, for the façade to print them and then throw it.
//!
//! The `.vt2` entries of the port, `save_vt2` and `load_vt2`, are production entries that no seam export reaches (the
//! original wrote Java serialization, which the seam does not touch), so the recorded cases cannot cover them: this is
//! the one deviation from ADR-018 rule 8, and it is persistence only. `tests/port.rs` of the crate holds them to the
//! file layout, and the tests below to the file system: the file is written beside itself and renamed over the old one,
//! its folder is made, and a database that fails to load keeps what loaded.
//!
//! A mutex that a panic poisoned is used as it stands. A database is changed by whole calls of the port and a generator
//! by `generate`, which a panic can leave half way (the random source advanced); the next call goes on from there, as
//! the encoder of `mouse_packet` does.

use crate::registry::HandleRegistry;
use crate::shared_map::JavaException;
use crate::transfer::{
    ScratchVec, new_double_array, new_int_array, new_long_array, new_object_array,
    read_double_array, read_int_array, read_long_array, scratch_i32, scratch_i64,
};
use crate::{RegistrationError, format_jni_error};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JClass, JDoubleArray, JIntArray, JLongArray, JObject, JObjectArray, JString};
use jni::sys::{jboolean, jdouble, jdoubleArray, jint, jintArray, jlong, jobjectArray};
use jni::{Env, EnvUnowned, NativeMethod, jni_str};
use std::ffi::c_void;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use trajectory_rs::port::{
    Config, Database, GenOutcome, GeneratorState, JavaError, JavaRandom, Point, blend, generate,
    load_vt2, metadata_create, save_vt2, warp,
};

const CLASS_NAME: &str = "com/tonic/nativebridge/NativeTrajectory";

/// How many ints and doubles a config is, in the order `TrajectoryGeneratorConfig`'s getters are read by the façade.
const CONFIG_INTS: usize = 11;
const CONFIG_DOUBLES: usize = 7;

/// The elements of the `Object[]` `databaseSnapshot` returns: the point counts, then x, y, time and recording time of
/// every point of every record, one record after the other.
const SNAPSHOT_ELEMENTS: usize = 5;
/// The elements of the `Object[]` `generatorGenerate` returns: x, y and time of every point, the lines printed, then
/// the class and the message of the exception the movement ended in.
const GENERATION_ELEMENTS: usize = 6;

/// The databases, each behind the lock one call holds.
static DATABASES: HandleRegistry<Mutex<Database>> = HandleRegistry::new();
/// The generators, each behind the lock one `generate` holds.
static GENERATORS: HandleRegistry<Mutex<HostGenerator>> = HandleRegistry::new();

/// A generator and the database it reads, which it shares with the handle of that database.
struct HostGenerator {
    state: GeneratorState,
    db: Arc<Mutex<Database>>,
}

pub fn register(env: &mut Env<'_>) -> Result<(), RegistrationError> {
    let class = env
        .find_class(jni_str!("com/tonic/nativebridge/NativeTrajectory"))
        .map_err(|e| RegistrationError {
            class: CLASS_NAME.to_string(),
            detail: format_jni_error(env, e),
        })?;

    // SAFETY: Each function pointer matches the exact JNI signature of the corresponding
    // static native method in `com.tonic.nativebridge.NativeTrajectory`.
    let methods = [
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("createDatabase"),
                jni_str!("(J)J"),
                native_create_database as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("closeDatabase"),
                jni_str!("(J)V"),
                native_close_database as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("databaseCount"),
                jni_str!("(J)I"),
                native_database_count as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("databaseLastUpdate"),
                jni_str!("(J)J"),
                native_database_last_update as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("databaseAdd"),
                jni_str!("(J[I[I[JJ)V"),
                native_database_add as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("databaseClear"),
                jni_str!("(JJ)V"),
                native_database_clear as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("databaseStatistics"),
                jni_str!("(J)[D"),
                native_database_statistics as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("databaseSnapshot"),
                jni_str!("(J)[Ljava/lang/Object;"),
                native_database_snapshot as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("databaseFindSimilar"),
                jni_str!("(JIIIIJI)[I"),
                native_database_find_similar as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("databaseLoad"),
                jni_str!("(JLjava/lang/String;J)[Ljava/lang/Object;"),
                native_database_load as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("databaseSave"),
                jni_str!("(JLjava/lang/String;)[Ljava/lang/Object;"),
                native_database_save as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("dtwWarp"),
                jni_str!("([I[I[JIIIIJ)[Ljava/lang/Object;"),
                native_dtw_warp as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("dtwBlend"),
                jni_str!("([I[I[I[J[D)[Ljava/lang/Object;"),
                native_dtw_blend as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("createGenerator"),
                jni_str!("(JJZD[I[DLjava/lang/String;)J"),
                native_create_generator as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("closeGenerator"),
                jni_str!("(J)V"),
                native_close_generator as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("generatorSetSeed"),
                jni_str!("(JJ)V"),
                native_generator_set_seed as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("generatorHasAdaptiveData"),
                jni_str!("(J)Z"),
                native_generator_has_adaptive_data as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("generatorGenerate"),
                jni_str!("(JIIIIJ[I[DLjava/lang/String;)[Ljava/lang/Object;"),
                native_generator_generate as *mut c_void,
            )
        },
    ];

    // SAFETY: Every entry in `methods` matches `NativeTrajectory`'s declared static native signatures.
    unsafe { env.register_native_methods(&class, &methods) }.map_err(|e| RegistrationError {
        class: CLASS_NAME.to_string(),
        detail: format_jni_error(env, e),
    })?;

    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// what the natives do, in plain Rust

/// A lock taken whether or not a panic poisoned it.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn illegal_argument(message: String) -> JavaException {
    JavaException::new("java.lang.IllegalArgumentException", Some(message))
}

fn null_argument(name: &str) -> JavaException {
    JavaException::new(
        "java.lang.NullPointerException",
        Some(format!("{name} is null")),
    )
}

fn not_open(what: &str, handle: jlong) -> JavaException {
    JavaException::new(
        "java.lang.IllegalStateException",
        Some(format!("{what} {handle} is not open")),
    )
}

/// The exception the port reports, as the one to throw.
fn exception_of(error: &JavaError) -> JavaException {
    JavaException::new(error.class, error.message.clone())
}

/// Throws the first of `args` that is null as a `NullPointerException`; whether there was one.
fn any_null(env: &mut Env<'_>, args: &[(&str, bool)]) -> bool {
    match args.iter().find(|(_, null)| *null) {
        Some((name, _)) => {
            null_argument(name).throw(env);
            true
        }
        None => false,
    }
}

/// What a native answers for a result that may be an exception to throw: the value, or `default` once it is thrown.
fn answer<T>(env: &mut Env<'_>, result: Result<T, JavaException>, default: T) -> T {
    result.unwrap_or_else(|exception| {
        exception.throw(env);
        default
    })
}

/// The shared database of a handle.
fn database(handle: jlong) -> Result<Arc<Mutex<Database>>, JavaException> {
    DATABASES
        .get(handle)
        .ok_or_else(|| not_open("trajectory database", handle))
}

/// `f` over the database of `handle` with its lock held.
fn on_database<T>(handle: jlong, f: impl FnOnce(&mut Database) -> T) -> Result<T, JavaException> {
    let db = database(handle)?;
    let mut guard = locked(&db);
    Ok(f(&mut guard))
}

fn generator(handle: jlong) -> Result<Arc<Mutex<HostGenerator>>, JavaException> {
    GENERATORS
        .get(handle)
        .ok_or_else(|| not_open("trajectory generator", handle))
}

fn create_database(now_ms: i64) -> jlong {
    DATABASES.insert(Mutex::new(Database::new(now_ms)))
}

fn count(handle: jlong) -> Result<jint, JavaException> {
    on_database(handle, |db| {
        jint::try_from(db.records.len()).unwrap_or(jint::MAX)
    })
}

fn last_update(handle: jlong) -> Result<jlong, JavaException> {
    on_database(handle, |db| db.last_update_time)
}

/// The points `(xs[i], ys[i], ts[i])`; the shortest of the three arrays sets how many there are.
fn points_of(xs: &[i32], ys: &[i32], ts: &[i64]) -> Vec<Point> {
    (xs.iter().zip(ys).zip(ts))
        .map(|((&x, &y), &t)| Point { x, y, t })
        .collect()
}

/// `addTrajectory(points, nowMillis)`: a path of fewer than two points is dropped.
fn add(handle: jlong, points: Vec<Point>, now_ms: i64) -> Result<(), JavaException> {
    on_database(handle, |db| db.add_owned(points, now_ms))
}

/// `clear(nowMillis)`.
fn clear(handle: jlong, now_ms: i64) -> Result<(), JavaException> {
    on_database(handle, |db| {
        db.records.clear();
        db.last_update_time = now_ms;
    })
}

/// `TrajectoryStatistics`: how many records, and the mean distance, duration and number of points. The sums run in the
/// original's order and its types (`long` durations and `int` counts widened to `double`), so every bit is Java's.
fn statistics(db: &Database) -> [f64; 4] {
    if db.records.is_empty() {
        return [0.0; 4];
    }
    let (mut distance, mut duration, mut points) = (0.0_f64, 0.0_f64, 0.0_f64);
    for record in &db.records {
        distance += record.metadata.distance;
        duration += record.metadata.duration as f64;
        points += record.points.len() as f64;
    }
    let total = db.records.len() as f64;
    [total, distance / total, duration / total, points / total]
}

/// The records of a database as columns: how many points each has, then every point's x, y and time, and every
/// record's recording time.
struct Snapshot {
    counts: ScratchVec<i32>,
    columns: Columns,
    recorded: ScratchVec<i64>,
}

impl Snapshot {
    fn of(db: &Database) -> Self {
        let points: usize = db.records.iter().map(|r| r.points.len()).sum();
        let mut snapshot = Self {
            counts: scratch_i32(db.records.len()),
            columns: Columns::with_capacity(points),
            recorded: scratch_i64(db.records.len()),
        };
        for record in &db.records {
            snapshot
                .counts
                .as_mut_vec()
                .push(i32::try_from(record.points.len()).unwrap_or(i32::MAX));
            snapshot.columns.extend(&record.points);
            snapshot.recorded.as_mut_vec().push(record.recorded_time);
        }
        snapshot
    }
}

/// `findSimilar` for the query `metadata_create(sx, sy, ex, ey, duration)`: the indices of the records, best first.
fn similar(
    handle: jlong,
    (sx, sy, ex, ey): (i32, i32, i32, i32),
    duration: i64,
    limit: i32,
) -> Result<Vec<i32>, JavaException> {
    let query = metadata_create(sx, sy, ex, ey, duration);
    on_database(handle, |db| db.find_similar(&query, limit))?
        .map(|indices| {
            indices
                .into_iter()
                .map(|i| i32::try_from(i).unwrap_or(i32::MAX))
                .collect()
        })
        .map_err(|error| exception_of(&error))
}

/// What a load or a save came to: how many records, or the message of what went wrong.
type Persisted = Result<u32, String>;

/// `databaseLoad`: the file's records in place of the database's, as `load_vt2` reads them.
fn load(handle: jlong, path: &str, now_ms: i64) -> Result<Persisted, JavaException> {
    let db = database(handle)?;
    Ok(match std::fs::read(path) {
        Ok(bytes) => load_vt2(&mut locked(&db), &bytes, now_ms),
        Err(error) => Err(format!("cannot read {path}: {error}")),
    })
}

/// `databaseSave`: the database written beside `path` and renamed over it. The answer is how many records were written.
fn save(handle: jlong, path: &str) -> Result<Persisted, JavaException> {
    let db = database(handle)?;
    let (bytes, records) = {
        let db = locked(&db);
        (save_vt2(&db), db.records.len())
    };
    Ok(write_replacing(Path::new(path), &bytes)
        .map(|()| u32::try_from(records).unwrap_or(u32::MAX))
        .map_err(|error| format!("cannot write {path}: {error}")))
}

/// Writes `bytes` to `path` so that a reader sees the old file or the new one: into `path.tmp`, flushed to disk, then
/// renamed over `path`. The folder is made if it is not there. A failed write leaves no `path.tmp` behind.
fn write_replacing(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(folder) = path
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
    {
        std::fs::create_dir_all(folder)?;
    }
    let mut name = path.as_os_str().to_owned();
    name.push(".tmp");
    let temp = PathBuf::from(name);
    let written = File::create(&temp).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()
    });
    match written.and_then(|()| std::fs::rename(&temp, path)) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(&temp);
            Err(error)
        }
    }
}

/// `DynamicTimeWarping.warp`.
fn warp_path(
    (xs, ys, ts): (&[i32], &[i32], &[i64]),
    (sx, sy, ex, ey): (i32, i32, i32, i32),
    start: i64,
) -> Vec<Point> {
    warp(&points_of(xs, ys, ts), sx, sy, ex, ey, start)
}

/// The paths a `counts` array cuts three flat arrays into, or `None` when the arrays do not add up.
fn paths_of(counts: &[i32], xs: &[i32], ys: &[i32], ts: &[i64]) -> Option<Vec<Vec<Point>>> {
    if xs.len() != ys.len() || xs.len() != ts.len() {
        return None;
    }
    let mut at = 0usize;
    let mut paths = Vec::with_capacity(counts.len());
    for &count in counts {
        let end = at.checked_add(usize::try_from(count).ok()?)?;
        paths.push(points_of(xs.get(at..end)?, &ys[at..end], &ts[at..end]));
        at = end;
    }
    (at == xs.len()).then_some(paths)
}

/// `DynamicTimeWarping.blend` of the paths the arrays hold.
fn blend_paths(
    counts: &[i32],
    (xs, ys, ts): (&[i32], &[i32], &[i64]),
    weights: &[f64],
) -> Result<Vec<Point>, JavaException> {
    let paths = paths_of(counts, xs, ys, ts).ok_or_else(|| {
        illegal_argument("the paths and their point counts do not add up".to_string())
    })?;
    blend(&paths, weights).map_err(|error| exception_of(&error))
}

/// The config of the arrays and the noise type, or the `IllegalArgumentException` for arrays of the wrong length.
fn config_of(ints: &[i32], doubles: &[f64], noise: &str) -> Result<Config, JavaException> {
    if ints.len() != CONFIG_INTS || doubles.len() != CONFIG_DOUBLES {
        return Err(illegal_argument(format!(
            "a config is {CONFIG_INTS} ints and {CONFIG_DOUBLES} doubles, not {} and {}",
            ints.len(),
            doubles.len()
        )));
    }
    Ok(Config::from_arrays(ints, doubles, noise))
}

/// A generator over the database of `db_handle`, with the random source in the state the façade read off its `Random`
/// and the profile the constructor of the original makes.
fn new_generator(
    db_handle: jlong,
    (seed48, has_gaussian, cached_gaussian): (i64, bool, f64),
    config: &Config,
) -> Result<jlong, JavaException> {
    let db = database(db_handle)?;
    let state = GeneratorState::new(
        &locked(&db),
        config,
        JavaRandom::from_state(seed48 as u64, has_gaussian, cached_gaussian),
    );
    Ok(GENERATORS.insert(Mutex::new(HostGenerator { state, db })))
}

fn set_seed(handle: jlong, seed: i64) -> Result<(), JavaException> {
    let generator = generator(handle)?;
    locked(&generator).state.rng.set_seed(seed);
    Ok(())
}

/// `adaptiveProfile != null && adaptiveProfile.hasData()`.
fn has_adaptive_data(handle: jlong) -> Result<bool, JavaException> {
    let generator = generator(handle)?;
    let guard = locked(&generator);
    Ok(guard
        .state
        .profile
        .as_ref()
        .is_some_and(|profile| profile.has_data()))
}

/// One movement: `generate` over the generator's state and its database, the generator's lock taken before the
/// database's.
fn generation(
    handle: jlong,
    (sx, sy, ex, ey): (i32, i32, i32, i32),
    start_ms: i64,
    config: &Config,
) -> Result<GenOutcome, JavaException> {
    let generator = generator(handle)?;
    let mut guard = locked(&generator);
    let HostGenerator { state, db } = &mut *guard;
    let db = locked(db);
    Ok(generate(&db, state, config, sx, sy, ex, ey, start_ms))
}

// ---------------------------------------------------------------------------------------------------------------
// the JNI side

/// The columns of a path, in scratch buffers that keep their capacity between calls.
struct Columns {
    xs: ScratchVec<i32>,
    ys: ScratchVec<i32>,
    ts: ScratchVec<i64>,
}

impl Columns {
    fn with_capacity(n: usize) -> Self {
        Self {
            xs: scratch_i32(n),
            ys: scratch_i32(n),
            ts: scratch_i64(n),
        }
    }

    fn extend(&mut self, points: &[Point]) {
        self.xs.as_mut_vec().extend(points.iter().map(|p| p.x));
        self.ys.as_mut_vec().extend(points.iter().map(|p| p.y));
        self.ts.as_mut_vec().extend(points.iter().map(|p| p.t));
    }

    fn of(points: &[Point]) -> Self {
        let mut columns = Self::with_capacity(points.len());
        columns.extend(points);
        columns
    }
}

/// Stores an object just made in an element of the result, and lets go of its local reference.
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

/// The text of a `String` argument; null is the empty text (`"WHITE".equalsIgnoreCase(null)` is false, as it is for the
/// empty one).
fn text_of(env: &mut Env<'_>, string: &JString<'_>) -> jni::errors::Result<String> {
    if string.is_null() {
        Ok(String::new())
    } else {
        string.try_to_string(env)
    }
}

/// The `Object[]` of a path: its x, y and time columns.
fn path_result<'local>(
    env: &mut Env<'local>,
    points: &[Point],
) -> jni::errors::Result<jobjectArray> {
    let columns = Columns::of(points);
    let out = new_object_array(env, jni_str!("java/lang/Object"), 3)?;
    let xs = new_int_array(env, &columns.xs)?;
    put(env, &out, 0, xs)?;
    let ys = new_int_array(env, &columns.ys)?;
    put(env, &out, 1, ys)?;
    let ts = new_long_array(env, &columns.ts)?;
    put(env, &out, 2, ts)?;
    Ok(out.into_raw())
}

/// The `Object[]` `databaseLoad` and `databaseSave` answer: `{int[] {status, count}, String error}`, status 0 for a
/// file read or written and 1 for one that was not, in which case the count is 0.
fn persisted_result<'local>(
    env: &mut Env<'local>,
    persisted: &Persisted,
) -> jni::errors::Result<jobjectArray> {
    let (meta, error) = match persisted {
        Ok(records) => ([0, i32::try_from(*records).unwrap_or(i32::MAX)], None),
        Err(message) => ([1, 0], Some(message)),
    };
    let out = new_object_array(env, jni_str!("java/lang/Object"), 2)?;
    let meta = new_int_array(env, &meta)?;
    put(env, &out, 0, meta)?;
    if let Some(message) = error {
        let message = env.new_string(message)?;
        put(env, &out, 1, message)?;
    }
    Ok(out.into_raw())
}

/// The `Object[]` `databaseSnapshot` answers.
fn snapshot_result<'local>(
    env: &mut Env<'local>,
    snapshot: &Snapshot,
) -> jni::errors::Result<jobjectArray> {
    let out = new_object_array(env, jni_str!("java/lang/Object"), SNAPSHOT_ELEMENTS)?;
    let counts = new_int_array(env, &snapshot.counts)?;
    put(env, &out, 0, counts)?;
    let xs = new_int_array(env, &snapshot.columns.xs)?;
    put(env, &out, 1, xs)?;
    let ys = new_int_array(env, &snapshot.columns.ys)?;
    put(env, &out, 2, ys)?;
    let ts = new_long_array(env, &snapshot.columns.ts)?;
    put(env, &out, 3, ts)?;
    let recorded = new_long_array(env, &snapshot.recorded)?;
    put(env, &out, 4, recorded)?;
    Ok(out.into_raw())
}

/// The `Object[]` `generatorGenerate` answers: the path (empty when the movement ended in an exception), the lines it
/// printed, and the class and message of that exception, null where there is none.
fn generation_result<'local>(
    env: &mut Env<'local>,
    outcome: &GenOutcome,
) -> jni::errors::Result<jobjectArray> {
    let (points, error): (&[Point], Option<&JavaError>) = match &outcome.points {
        Ok(points) => (points, None),
        Err(error) => (&[], Some(error)),
    };
    let columns = Columns::of(points);
    let out = new_object_array(env, jni_str!("java/lang/Object"), GENERATION_ELEMENTS)?;
    let xs = new_int_array(env, &columns.xs)?;
    put(env, &out, 0, xs)?;
    let ys = new_int_array(env, &columns.ys)?;
    put(env, &out, 1, ys)?;
    let ts = new_long_array(env, &columns.ts)?;
    put(env, &out, 2, ts)?;
    let lines = new_object_array(env, jni_str!("java/lang/String"), outcome.log_lines.len())?;
    for (index, line) in outcome.log_lines.iter().enumerate() {
        let line = env.new_string(line)?;
        put(env, &lines, index, line)?;
    }
    put(env, &out, 3, lines)?;
    if let Some(error) = error {
        let class = env.new_string(error.class)?;
        put(env, &out, 4, class)?;
        if let Some(message) = &error.message {
            let message = env.new_string(message)?;
            put(env, &out, 5, message)?;
        }
    }
    Ok(out.into_raw())
}

extern "system" fn native_create_database<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    now_millis: jlong,
) -> jlong {
    unowned_env
        .with_env(|_env| -> Result<jlong, jni::errors::Error> { Ok(create_database(now_millis)) })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_close_database<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    unowned_env
        .with_env(|_env| -> Result<(), jni::errors::Error> {
            DATABASES.remove(handle);
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_database_count<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jint {
    unowned_env
        .with_env(|env| -> Result<jint, jni::errors::Error> { Ok(answer(env, count(handle), 0)) })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_database_last_update<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jlong {
    unowned_env
        .with_env(|env| -> Result<jlong, jni::errors::Error> {
            Ok(answer(env, last_update(handle), 0))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_database_add<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    xs: JIntArray<'local>,
    ys: JIntArray<'local>,
    ts: JLongArray<'local>,
    now_millis: jlong,
) {
    unowned_env
        .with_env(|env| -> Result<(), jni::errors::Error> {
            if any_null(
                env,
                &[
                    ("xs", xs.is_null()),
                    ("ys", ys.is_null()),
                    ("ts", ts.is_null()),
                ],
            ) {
                return Ok(());
            }
            let xs = read_int_array(env, &xs)?;
            let ys = read_int_array(env, &ys)?;
            let ts = read_long_array(env, &ts)?;
            let added = add(handle, points_of(&xs, &ys, &ts), now_millis);
            answer(env, added, ());
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_database_clear<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    now_millis: jlong,
) {
    unowned_env
        .with_env(|env| -> Result<(), jni::errors::Error> {
            answer(env, clear(handle, now_millis), ());
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_database_statistics<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jdoubleArray {
    unowned_env
        .with_env(|env| -> Result<jdoubleArray, jni::errors::Error> {
            match on_database(handle, |db| statistics(db)) {
                Ok(statistics) => Ok(new_double_array(env, &statistics)?.into_raw()),
                Err(exception) => {
                    exception.throw(env);
                    Ok(std::ptr::null_mut())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_database_snapshot<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            match on_database(handle, |db| Snapshot::of(db)) {
                Ok(snapshot) => snapshot_result(env, &snapshot),
                Err(exception) => {
                    exception.throw(env);
                    Ok(std::ptr::null_mut())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[allow(clippy::too_many_arguments)]
extern "system" fn native_database_find_similar<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    start_x: jint,
    start_y: jint,
    end_x: jint,
    end_y: jint,
    duration: jlong,
    limit: jint,
) -> jintArray {
    unowned_env
        .with_env(|env| -> Result<jintArray, jni::errors::Error> {
            match similar(handle, (start_x, start_y, end_x, end_y), duration, limit) {
                Ok(indices) => Ok(new_int_array(env, &indices)?.into_raw()),
                Err(exception) => {
                    exception.throw(env);
                    Ok(std::ptr::null_mut())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_database_load<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    path: JString<'local>,
    now_millis: jlong,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            if any_null(env, &[("path", path.is_null())]) {
                return Ok(std::ptr::null_mut());
            }
            let path = path.try_to_string(env)?;
            match load(handle, &path, now_millis) {
                Ok(persisted) => persisted_result(env, &persisted),
                Err(exception) => {
                    exception.throw(env);
                    Ok(std::ptr::null_mut())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_database_save<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    path: JString<'local>,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            if any_null(env, &[("path", path.is_null())]) {
                return Ok(std::ptr::null_mut());
            }
            let path = path.try_to_string(env)?;
            match save(handle, &path) {
                Ok(persisted) => persisted_result(env, &persisted),
                Err(exception) => {
                    exception.throw(env);
                    Ok(std::ptr::null_mut())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[allow(clippy::too_many_arguments)]
extern "system" fn native_dtw_warp<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    xs: JIntArray<'local>,
    ys: JIntArray<'local>,
    ts: JLongArray<'local>,
    start_x: jint,
    start_y: jint,
    end_x: jint,
    end_y: jint,
    start_time: jlong,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            if any_null(
                env,
                &[
                    ("xs", xs.is_null()),
                    ("ys", ys.is_null()),
                    ("ts", ts.is_null()),
                ],
            ) {
                return Ok(std::ptr::null_mut());
            }
            let xs = read_int_array(env, &xs)?;
            let ys = read_int_array(env, &ys)?;
            let ts = read_long_array(env, &ts)?;
            let warped = warp_path(
                (&xs, &ys, &ts),
                (start_x, start_y, end_x, end_y),
                start_time,
            );
            path_result(env, &warped)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_dtw_blend<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    counts: JIntArray<'local>,
    xs: JIntArray<'local>,
    ys: JIntArray<'local>,
    ts: JLongArray<'local>,
    weights: JDoubleArray<'local>,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            if any_null(
                env,
                &[
                    ("counts", counts.is_null()),
                    ("xs", xs.is_null()),
                    ("ys", ys.is_null()),
                    ("ts", ts.is_null()),
                ],
            ) {
                return Ok(std::ptr::null_mut());
            }
            if weights.is_null() {
                // what JDK 11 throws for `weights[j]` of null: no message
                JavaException::new("java.lang.NullPointerException", None).throw(env);
                return Ok(std::ptr::null_mut());
            }
            let counts = read_int_array(env, &counts)?;
            let xs = read_int_array(env, &xs)?;
            let ys = read_int_array(env, &ys)?;
            let ts = read_long_array(env, &ts)?;
            let weights = read_double_array(env, &weights)?;
            match blend_paths(&counts, (&xs, &ys, &ts), &weights) {
                Ok(blended) => path_result(env, &blended),
                Err(exception) => {
                    exception.throw(env);
                    Ok(std::ptr::null_mut())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[allow(clippy::too_many_arguments)]
extern "system" fn native_create_generator<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    db_handle: jlong,
    seed48: jlong,
    has_gaussian: jboolean,
    cached_gaussian: jdouble,
    config_ints: JIntArray<'local>,
    config_doubles: JDoubleArray<'local>,
    noise_type: JString<'local>,
) -> jlong {
    unowned_env
        .with_env(|env| -> Result<jlong, jni::errors::Error> {
            if any_null(
                env,
                &[
                    ("configInts", config_ints.is_null()),
                    ("configDoubles", config_doubles.is_null()),
                ],
            ) {
                return Ok(0);
            }
            let ints = read_int_array(env, &config_ints)?;
            let doubles = read_double_array(env, &config_doubles)?;
            let noise = text_of(env, &noise_type)?;
            let created = config_of(&ints, &doubles, &noise).and_then(|config| {
                new_generator(db_handle, (seed48, has_gaussian, cached_gaussian), &config)
            });
            Ok(answer(env, created, 0))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_close_generator<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    unowned_env
        .with_env(|_env| -> Result<(), jni::errors::Error> {
            GENERATORS.remove(handle);
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_generator_set_seed<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    seed: jlong,
) {
    unowned_env
        .with_env(|env| -> Result<(), jni::errors::Error> {
            answer(env, set_seed(handle, seed), ());
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_generator_has_adaptive_data<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jboolean {
    unowned_env
        .with_env(|env| -> Result<jboolean, jni::errors::Error> {
            Ok(answer(env, has_adaptive_data(handle), false))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[allow(clippy::too_many_arguments)]
extern "system" fn native_generator_generate<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
    start_x: jint,
    start_y: jint,
    end_x: jint,
    end_y: jint,
    start_time_ms: jlong,
    config_ints: JIntArray<'local>,
    config_doubles: JDoubleArray<'local>,
    noise_type: JString<'local>,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            if any_null(
                env,
                &[
                    ("configInts", config_ints.is_null()),
                    ("configDoubles", config_doubles.is_null()),
                ],
            ) {
                return Ok(std::ptr::null_mut());
            }
            let ints = read_int_array(env, &config_ints)?;
            let doubles = read_double_array(env, &config_doubles)?;
            let noise = text_of(env, &noise_type)?;
            let outcome = config_of(&ints, &doubles, &noise).and_then(|config| {
                generation(
                    handle,
                    (start_x, start_y, end_x, end_y),
                    start_time_ms,
                    &config,
                )
            });
            match outcome {
                Ok(outcome) => generation_result(env, &outcome),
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    const INTS: [i32; CONFIG_INTS] = [3, 5, 5, 250, 50, 120, 1800, 100, 200, 1, 1];
    const DOUBLES: [f64; CONFIG_DOUBLES] = [1.5, 2.0, 0.7, 0.3, 0.15, 0.6, 0.0];

    fn p(x: i32, y: i32, t: i64) -> Point {
        Point { x, y, t }
    }

    /// Five points east, `length` pixels over `millis`.
    fn east(length: i32, millis: i64) -> Vec<Point> {
        (0..5)
            .map(|i| p(length / 4 * i, 0, millis / 4 * i64::from(i)))
            .collect()
    }

    fn flat(paths: &[Vec<Point>]) -> (Vec<i32>, Vec<i32>, Vec<i32>, Vec<i64>) {
        let counts = paths.iter().map(|path| path.len() as i32).collect();
        let all: Vec<Point> = paths.iter().flatten().copied().collect();
        (
            counts,
            all.iter().map(|p| p.x).collect(),
            all.iter().map(|p| p.y).collect(),
            all.iter().map(|p| p.t).collect(),
        )
    }

    /// A database of the paths, every one added at `now`.
    fn open(paths: &[Vec<Point>], now: i64) -> jlong {
        let handle = create_database(now);
        for path in paths {
            let (xs, ys, ts): (Vec<i32>, Vec<i32>, Vec<i64>) = (
                path.iter().map(|p| p.x).collect(),
                path.iter().map(|p| p.y).collect(),
                path.iter().map(|p| p.t).collect(),
            );
            add(handle, points_of(&xs, &ys, &ts), now).unwrap();
        }
        handle
    }

    fn rows(handle: jlong) -> Vec<(Vec<Point>, i64)> {
        on_database(handle, |db| {
            (db.records.iter())
                .map(|r| (r.points.clone(), r.recorded_time))
                .collect()
        })
        .unwrap()
    }

    /// The exception a call threw, which a test compares whole.
    fn raised<T: std::fmt::Debug>(result: Result<T, JavaException>) -> JavaException {
        result.unwrap_err()
    }

    fn exception(class: &str, message: Option<&str>) -> JavaException {
        JavaException::new(class, message.map(str::to_string))
    }

    fn not_open_database(handle: jlong) -> JavaException {
        exception(
            "java.lang.IllegalStateException",
            Some(&format!("trajectory database {handle} is not open")),
        )
    }

    /// A folder of its own under the temp dir that is removed when the test is over.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let folder = std::env::temp_dir().join(format!(
                "vitalite-trajectory-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }

        fn file(&self, name: &str) -> String {
            self.0.join(name).to_string_lossy().into_owned()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Records for a profile: 25 of 200 px over 300 ms, which is more than 20 records and more than 3 to a bucket.
    fn profile_paths() -> Vec<Vec<Point>> {
        (0..25).map(|i| east(200 + i % 3, 300)).collect()
    }

    #[test]
    fn a_database_counts_what_it_keeps_and_stamps_the_clock_it_is_given() {
        let handle = create_database(100);
        assert_eq!(
            (count(handle).unwrap(), last_update(handle).unwrap()),
            (0, 100)
        );
        // a path of fewer than two points is dropped and leaves the stamp
        add(handle, vec![p(1, 1, 1)], 150).unwrap();
        add(handle, vec![], 160).unwrap();
        assert_eq!(
            (count(handle).unwrap(), last_update(handle).unwrap()),
            (0, 100)
        );
        add(handle, east(40, 100), 200).unwrap();
        add(handle, east(80, 100), 300).unwrap();
        assert_eq!(
            (count(handle).unwrap(), last_update(handle).unwrap()),
            (2, 300)
        );
        clear(handle, 400).unwrap();
        assert_eq!(
            (count(handle).unwrap(), last_update(handle).unwrap()),
            (0, 400)
        );
        DATABASES.remove(handle);
    }

    #[test]
    fn the_shortest_array_sets_how_many_points_a_path_has() {
        assert_eq!(
            points_of(&[1, 2, 3], &[4, 5], &[6, 7, 8, 9]),
            vec![p(1, 4, 6), p(2, 5, 7)]
        );
        assert!(points_of(&[], &[1], &[1]).is_empty());
    }

    #[test]
    fn a_handle_that_is_not_open_throws_and_closing_one_is_harmless() {
        for handle in [0, -1, jlong::MAX, 1 << 40] {
            let expected = not_open_database(handle);
            assert_eq!(raised(count(handle)), expected);
            assert_eq!(raised(last_update(handle)), expected);
            assert_eq!(raised(add(handle, east(40, 10), 1)), expected);
            assert_eq!(raised(clear(handle, 1)), expected);
            assert_eq!(raised(on_database(handle, |db| statistics(db))), expected);
            assert_eq!(raised(similar(handle, (0, 0, 1, 1), 1, 1)), expected);
            assert_eq!(raised(load(handle, "nowhere", 1)), expected);
            assert_eq!(raised(save(handle, "nowhere")), expected);
            DATABASES.remove(handle);
        }
        let handle = create_database(1);
        DATABASES.remove(handle);
        // a closed handle is as good as none, and the next handle is not the closed one
        assert_eq!(raised(count(handle)), not_open_database(handle));
        let next = create_database(1);
        assert_ne!(next, handle);
        assert_eq!(raised(count(handle)), not_open_database(handle));
        assert_eq!(count(next).unwrap(), 0);
        DATABASES.remove(next);

        let no_generator = exception(
            "java.lang.IllegalStateException",
            Some("trajectory generator 0 is not open"),
        );
        assert_eq!(raised(set_seed(0, 1)), no_generator);
        assert_eq!(raised(has_adaptive_data(0)), no_generator);
        let config = config_of(&INTS, &DOUBLES, "NONE").unwrap();
        let outcome = generation(0, (0, 0, 1, 1), 1, &config);
        assert_eq!(raised(outcome), no_generator);
        GENERATORS.remove(0);
    }

    #[test]
    fn a_snapshot_is_the_records_in_order_as_flat_columns() {
        let paths = vec![east(40, 100), vec![p(5, 6, 7), p(8, 9, 10)], east(80, 200)];
        let handle = create_database(1);
        for (i, path) in paths.iter().enumerate() {
            let (_, xs, ys, ts) = flat(std::slice::from_ref(path));
            add(handle, points_of(&xs, &ys, &ts), 1000 + i as i64).unwrap();
        }
        let snapshot = on_database(handle, |db| Snapshot::of(db)).unwrap();
        let (counts, xs, ys, ts) = flat(&paths);
        assert_eq!(&*snapshot.counts, &counts[..]);
        assert_eq!(&*snapshot.columns.xs, &xs[..]);
        assert_eq!(&*snapshot.columns.ys, &ys[..]);
        assert_eq!(&*snapshot.columns.ts, &ts[..]);
        assert_eq!(&*snapshot.recorded, &[1000, 1001, 1002]);
        // an empty database is empty columns
        clear(handle, 2000).unwrap();
        let empty = on_database(handle, |db| Snapshot::of(db)).unwrap();
        assert!(
            empty.counts.is_empty() && empty.columns.xs.is_empty() && empty.recorded.is_empty()
        );
        DATABASES.remove(handle);
    }

    #[test]
    fn the_statistics_are_the_means_the_original_sums() {
        let handle = create_database(1);
        let stats = |handle| on_database(handle, |db| statistics(db)).unwrap();
        assert_eq!(stats(handle), [0.0; 4]);
        // 5 px in 100 ms with 2 points, 10 px in 300 ms with 4, and 7.5 px is what neither is
        add(handle, vec![p(0, 0, 0), p(3, 4, 100)], 1).unwrap();
        add(
            handle,
            vec![p(0, 0, 10), p(6, 0, 20), p(6, 4, 30), p(6, 8, 310)],
            2,
        )
        .unwrap();
        let [total, distance, duration, points] = stats(handle);
        assert_eq!(total, 2.0);
        assert_eq!(distance, 7.5);
        assert_eq!(duration, 200.0);
        assert_eq!(points, 3.0);
        DATABASES.remove(handle);
    }

    #[test]
    fn the_means_add_in_record_order_so_every_bit_is_the_originals() {
        // distances that are not whole numbers, so that the order of the sum shows in the last bits
        let steps = [(1, 1), (30_000, 17_000), (3, 7), (12_345, 6_789)];
        let handle = create_database(1);
        for (dx, dy) in steps {
            add(handle, vec![p(0, 0, 0), p(dx, dy, i64::from(dx))], 1).unwrap();
        }
        let [_, distance, duration, _] = on_database(handle, |db| statistics(db)).unwrap();
        let lengths = steps.map(|(dx, dy)| f64::from(dx * dx + dy * dy).sqrt());
        let forward = lengths.iter().fold(0.0, |sum, d| sum + d) / 4.0;
        let backward = lengths.iter().rev().fold(0.0, |sum, d| sum + d) / 4.0;
        assert_ne!(
            forward.to_bits(),
            backward.to_bits(),
            "the data must tell the orders apart"
        );
        assert_eq!(distance.to_bits(), forward.to_bits());
        assert_eq!(duration, (1.0 + 30_000.0 + 3.0 + 12_345.0) / 4.0);
        DATABASES.remove(handle);
    }

    #[test]
    fn find_similar_ranks_the_records_best_first_for_the_query_it_is_given() {
        let handle = open(
            &[
                east(200, 300),
                vec![p(0, 0, 0), p(90, 20, 75), p(180, 40, 300)],
                east(200, 300),
                east(40, 300),
            ],
            5,
        );
        // the three that reach half the distance, the two east ones first and in file order
        assert_eq!(
            similar(handle, (0, 0, 200, 0), 300, 10).unwrap(),
            vec![0, 2, 1]
        );
        assert_eq!(similar(handle, (0, 0, 200, 0), 300, 2).unwrap(), vec![0, 2]);
        assert_eq!(
            similar(handle, (0, 0, 200, 0), 300, 0).unwrap(),
            Vec::<i32>::new()
        );
        // the query is where the path starts as well as where it ends: pointing the other way scores worse
        assert_eq!(similar(handle, (300, 0, 100, 0), 300, 10).unwrap().len(), 3);
        // a negative limit is the IllegalArgumentException of Stream.limit, but not for an empty database
        assert_eq!(
            raised(similar(handle, (0, 0, 200, 0), 300, -1)),
            exception("java.lang.IllegalArgumentException", Some("-1"))
        );
        clear(handle, 6).unwrap();
        assert_eq!(
            similar(handle, (0, 0, 200, 0), 300, -1).unwrap(),
            Vec::<i32>::new()
        );
        DATABASES.remove(handle);
    }

    #[test]
    fn a_saved_database_is_a_vt2_file_written_whole_and_loads_back_into_another() {
        let scratch = Scratch::new();
        let path = scratch.file("data/deeper/trajectories.vt2");
        let paths = vec![
            east(40, 100),
            vec![p(-5, i32::MAX, i64::MIN), p(i32::MIN, 3, i64::MAX)],
            east(80, 200),
        ];
        let saved = open(&paths, 10);
        assert_eq!(save(saved, &path).unwrap(), Ok(3));
        // the folders were made, the bytes are the port's and nothing is left beside the file
        let expected = on_database(saved, |db| save_vt2(db)).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), expected);
        assert!(!Path::new(&format!("{path}.tmp")).exists());

        let loaded = open(&[east(10, 10)], 1);
        assert_eq!(load(loaded, &path, 5000).unwrap(), Ok(3));
        let recorded: Vec<i64> = rows(loaded).iter().map(|(_, t)| *t).collect();
        assert_eq!(recorded, vec![5000; 3]);
        assert_eq!(
            rows(loaded)
                .into_iter()
                .map(|(points, _)| points)
                .collect::<Vec<_>>(),
            paths
        );
        assert_eq!(last_update(loaded).unwrap(), 5000);
        DATABASES.remove(saved);
        DATABASES.remove(loaded);
    }

    #[test]
    fn saving_over_a_file_replaces_it_and_a_second_save_after_a_clear_writes_the_empty_database() {
        let scratch = Scratch::new();
        let path = scratch.file("t.vt2");
        std::fs::write(&path, b"old contents that are longer than the header").unwrap();
        let handle = open(&[east(40, 100)], 1);
        assert_eq!(save(handle, &path).unwrap(), Ok(1));
        assert_eq!(&std::fs::read(&path).unwrap()[..4], b"VT2\0");
        clear(handle, 2).unwrap();
        // the quirk the façade keeps: clearing the memory does not touch the file, saving writes what is there
        assert_eq!(std::fs::read(&path).unwrap().len(), 12 + 4 + 5 * 16);
        assert_eq!(save(handle, &path).unwrap(), Ok(0));
        assert_eq!(std::fs::read(&path).unwrap(), save_vt2(&Database::new(0)));
        DATABASES.remove(handle);
    }

    #[test]
    fn a_file_that_cannot_be_read_or_written_is_a_message_and_not_an_exception() {
        let scratch = Scratch::new();
        let handle = open(&[east(40, 100), east(80, 100)], 1);
        // missing file: status in-band, nothing changed
        let missing = scratch.file("absent.vt2");
        let error = load(handle, &missing, 9).unwrap().unwrap_err();
        assert!(
            error.starts_with(&format!("cannot read {missing}: ")),
            "{error}"
        );
        assert_eq!(
            (count(handle).unwrap(), last_update(handle).unwrap()),
            (2, 1)
        );
        // not a trajectory file
        let junk = scratch.file("junk.vt2");
        std::fs::write(&junk, b"not at all").unwrap();
        assert_eq!(
            load(handle, &junk, 9).unwrap(),
            Err("not a trajectory file: bad magic".to_string())
        );
        assert_eq!(count(handle).unwrap(), 2);
        // a path whose folder is a file cannot be made or written
        let blocker = scratch.file("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let below = format!("{blocker}/inside.vt2");
        let error = save(handle, &below).unwrap().unwrap_err();
        assert!(
            error.starts_with(&format!("cannot write {below}: ")),
            "{error}"
        );
        // a folder where the file should be: the rename fails and no .tmp is left
        let folder = scratch.file("folder.vt2");
        std::fs::create_dir(&folder).unwrap();
        let error = save(handle, &folder).unwrap().unwrap_err();
        assert!(error.starts_with("cannot write "), "{error}");
        assert!(!Path::new(&format!("{folder}.tmp")).exists());
        DATABASES.remove(handle);
    }

    #[test]
    fn a_file_that_ends_in_a_record_loads_what_came_before_it_and_says_so() {
        let scratch = Scratch::new();
        let full = open(&[east(40, 100), east(80, 100), east(120, 100)], 1);
        let bytes = on_database(full, |db| save_vt2(db)).unwrap();
        let path = scratch.file("cut.vt2");
        std::fs::write(&path, &bytes[..bytes.len() - 5]).unwrap();
        let target = open(&[east(10, 10)], 1);
        let error = load(target, &path, 77).unwrap().unwrap_err();
        assert!(error.contains("ends inside record 2 of 3"), "{error}");
        assert_eq!(rows(target).len(), 2);
        DATABASES.remove(full);
        DATABASES.remove(target);
    }

    #[test]
    fn a_warped_path_is_the_ports_and_ends_on_the_target() {
        let source = east(100, 200);
        let (_, xs, ys, ts) = flat(std::slice::from_ref(&source));
        let warped = warp_path((&xs, &ys, &ts), (10, 10, 10, 110), 5000);
        assert_eq!(warped, warp(&source, 10, 10, 10, 110, 5000));
        assert_eq!(warped.last(), Some(&p(10, 110, 5200)));
        // fewer than two points: a straight path of 100 ms
        assert_eq!(
            warp_path((&[1], &[2], &[3]), (10, 20, 30, 40), 7),
            vec![p(10, 20, 7), p(30, 40, 107)]
        );
    }

    #[test]
    fn blended_paths_are_the_ports_and_what_the_arrays_do_not_add_up_to_is_refused() {
        let paths = vec![east(100, 200), vec![p(0, 0, 0), p(100, 0, 200)]];
        let (counts, xs, ys, ts) = flat(&paths);
        let blended = blend_paths(&counts, (&xs, &ys, &ts), &[0.25, 0.75]).unwrap();
        assert_eq!(blended, blend(&paths, &[0.25, 0.75]).unwrap());
        // no paths and one path are not blended
        assert_eq!(blend_paths(&[], (&[], &[], &[]), &[]).unwrap(), vec![]);
        assert_eq!(
            blend_paths(&[2], (&[1, 2], &[3, 4], &[5, 6]), &[]).unwrap(),
            vec![p(1, 3, 5), p(2, 4, 6)]
        );
        // what the original throws
        assert_eq!(
            raised(blend_paths(&counts, (&xs, &ys, &ts), &[0.5])),
            exception("java.lang.ArrayIndexOutOfBoundsException", None)
        );
        assert_eq!(
            raised(blend_paths(
                &[0, 2],
                (&[1, 2], &[3, 4], &[5, 6]),
                &[0.5, 0.5]
            )),
            exception("java.lang.IndexOutOfBoundsException", None)
        );
        // and what only a façade that is wrong can send
        let refused = exception(
            "java.lang.IllegalArgumentException",
            Some("the paths and their point counts do not add up"),
        );
        for (counts, xs, ys, ts) in [
            (vec![3], vec![1, 2], vec![1, 2], vec![1i64, 2]),
            (vec![1], vec![1, 2], vec![1, 2], vec![1, 2]),
            (vec![-1, 3], vec![1, 2], vec![1, 2], vec![1, 2]),
            (vec![2], vec![1, 2], vec![1], vec![1, 2]),
            (vec![i32::MAX, i32::MAX], vec![1], vec![1], vec![1]),
        ] {
            assert_eq!(
                raised(blend_paths(&counts, (&xs, &ys, &ts), &[0.5, 0.5])),
                refused
            );
        }
    }

    #[test]
    fn a_config_is_eleven_ints_and_seven_doubles() {
        let refused = |ints: &[i32], doubles: &[f64]| raised(config_of(ints, doubles, "NONE"));
        let message = |ints: usize, doubles: usize| {
            exception(
                "java.lang.IllegalArgumentException",
                Some(&format!(
                    "a config is 11 ints and 7 doubles, not {ints} and {doubles}"
                )),
            )
        };
        assert_eq!(refused(&INTS[..10], &DOUBLES), message(10, 7));
        assert_eq!(refused(&INTS, &DOUBLES[..6]), message(11, 6));
        assert_eq!(refused(&[], &[]), message(0, 0));
        let config = config_of(&INTS, &DOUBLES, "WHITE").unwrap();
        assert_eq!(
            (
                config.ints.len(),
                config.doubles.len(),
                config.noise_type.as_str()
            ),
            (11, 7, "WHITE")
        );
    }

    fn generator_over(db: jlong, seed: i64, ints: &[i32]) -> jlong {
        let seed48 = (seed as u64 ^ 0x5DEECE66D) & ((1 << 48) - 1);
        let config = config_of(ints, &DOUBLES, "NONE").unwrap();
        new_generator(db, (seed48 as i64, false, 0.0), &config).unwrap()
    }

    fn movement(handle: jlong, to: (i32, i32), start_ms: i64, ints: &[i32]) -> GenOutcome {
        let config = config_of(ints, &DOUBLES, "NONE").unwrap();
        generation(handle, (0, 0, to.0, to.1), start_ms, &config).unwrap()
    }

    #[test]
    fn a_generator_moves_along_what_the_database_holds_and_prints_its_lines_for_java() {
        let db = open(&profile_paths(), 1000);
        let generator = generator_over(db, 7, &INTS);
        assert!(has_adaptive_data(generator).unwrap());
        let outcome = movement(generator, (200, 0), 5_000_000, &INTS);
        let points = outcome.points.unwrap();
        assert!(points.len() >= 2, "{points:?}");
        assert_eq!((points[0].x, points[0].y), (0, 0));
        assert_eq!(points.last().map(|p| (p.x, p.y)), Some((200, 0)));
        assert!(points.windows(2).all(|w| w[0].t <= w[1].t), "{points:?}");
        assert_eq!(
            outcome.log_lines.first().map(String::as_str),
            Some(
                "RAPID MODE: distance=200.0, timeDelta=-1ms, adjustedMaxSamples=-1, adjustedJumpChance=0.15"
            )
        );
        assert!(
            outcome
                .log_lines
                .last()
                .is_some_and(|line| line.starts_with("  \u{2192} Final samples="))
        );
        GENERATORS.remove(generator);
        DATABASES.remove(db);
    }

    #[test]
    fn two_generators_of_one_seed_move_alike_and_a_reseeded_one_starts_again() {
        let db = open(&profile_paths(), 1000);
        let norapid = {
            let mut ints = INTS;
            ints[10] = 0; // rapid mode off: a call does not depend on the one before
            ints
        };
        let (a, b) = (
            generator_over(db, 7, &norapid),
            generator_over(db, 7, &norapid),
        );
        let first = movement(a, (230, 5), 1_000_000, &norapid).points.unwrap();
        assert_eq!(
            movement(b, (230, 5), 1_000_000, &norapid).points.unwrap(),
            first
        );
        // draws move a generator on, and setSeed puts it back where a new one of that seed starts
        let second = movement(a, (230, 5), 1_000_000, &norapid).points.unwrap();
        assert_ne!(second, first, "the second movement draws other numbers");
        set_seed(a, 7).unwrap();
        assert_eq!(
            movement(a, (230, 5), 1_000_000, &norapid).points.unwrap(),
            first
        );
        for handle in [a, b] {
            GENERATORS.remove(handle);
        }
        DATABASES.remove(db);
    }

    #[test]
    fn a_generator_reads_the_database_as_it_is_at_each_call_and_outlives_its_handle() {
        let db = create_database(1000);
        let generator = generator_over(db, 3, &INTS);
        assert!(!has_adaptive_data(generator).unwrap());
        let empty = movement(generator, (300, 0), 1_000_000, &INTS);
        assert!(empty.points.is_ok());
        assert!(
            empty
                .log_lines
                .iter()
                .any(|line| line == "FALLBACK: Empty database - no trajectories available")
        );
        // records added after the generator was made are seen by it
        for path in profile_paths() {
            let (_, xs, ys, ts) = flat(std::slice::from_ref(&path));
            add(db, points_of(&xs, &ys, &ts), 2000).unwrap();
        }
        let filled = movement(generator, (200, 0), 9_000_000, &INTS);
        assert!(filled.points.is_ok());
        assert!(
            !filled
                .log_lines
                .iter()
                .any(|line| line.starts_with("FALLBACK: Empty"))
        );
        // the database's handle can be closed while the generator is open
        DATABASES.remove(db);
        assert_eq!(raised(count(db)), not_open_database(db));
        assert!(
            movement(generator, (200, 0), 19_000_000, &INTS)
                .points
                .is_ok()
        );
        GENERATORS.remove(generator);
    }

    #[test]
    fn a_movement_that_ends_in_an_exception_still_returns_the_lines_it_printed() {
        // a database stamped 0: the profile is never made, and the first use of it is a NullPointerException
        let db = create_database(0);
        add(db, east(200, 300), 0).unwrap();
        let generator = generator_over(db, 1, &INTS);
        assert!(!has_adaptive_data(generator).unwrap());
        let outcome = movement(generator, (200, 0), 1_000_000, &INTS);
        let error = outcome.points.unwrap_err();
        assert_eq!(
            (error.class, error.message),
            ("java.lang.NullPointerException", None)
        );
        assert_eq!(outcome.log_lines.len(), 1);
        assert!(outcome.log_lines[0].starts_with("RAPID MODE: distance=200.0,"));
        GENERATORS.remove(generator);
        DATABASES.remove(db);
    }

    #[test]
    fn a_generator_needs_a_database_that_is_open_and_a_config_that_is_whole() {
        let config = config_of(&INTS, &DOUBLES, "NONE").unwrap();
        let gone = create_database(1);
        DATABASES.remove(gone);
        assert_eq!(
            raised(new_generator(gone, (1, false, 0.0), &config)),
            not_open_database(gone)
        );
        // the state of the random source is carried over, the cached Gaussian included
        let db = create_database(1);
        let handle =
            new_generator(db, (0x1234_5678_9ABC_DEF0_u64 as i64, true, 0.25), &config).unwrap();
        let shared = generator(handle).unwrap();
        let mut rng = locked(&shared).state.rng.clone();
        assert_eq!(rng.next_gaussian(), 0.25);
        GENERATORS.remove(handle);
        // and a closed generator is not open
        assert_eq!(
            raised(set_seed(handle, 1)),
            exception(
                "java.lang.IllegalStateException",
                Some(&format!("trajectory generator {handle} is not open"))
            )
        );
        DATABASES.remove(db);
    }

    #[test]
    fn databases_and_generators_can_be_used_from_several_threads_without_waiting_on_each_other() {
        let db = open(&profile_paths(), 1000);
        let generators: Vec<jlong> = (0..3).map(|seed| generator_over(db, seed, &INTS)).collect();
        std::thread::scope(|scope| {
            for (n, &generator) in generators.iter().enumerate() {
                scope.spawn(move || {
                    for i in 0..40 {
                        let outcome = movement(
                            generator,
                            (200 + i, 10),
                            1_000_000 + 10_000 * i64::from(i),
                            &INTS,
                        );
                        assert!(outcome.points.is_ok(), "generator {n}, call {i}");
                    }
                });
            }
            scope.spawn(|| {
                for i in 0..120 {
                    add(db, east(200, 300), 3000 + i).unwrap();
                    let _ = on_database(db, |db| (Snapshot::of(db).counts.len(), statistics(db)));
                    let _ = similar(db, (0, 0, 200, 0), 300, 5).unwrap();
                }
            });
        });
        assert_eq!(count(db).unwrap(), 25 + 120);
        for handle in generators {
            GENERATORS.remove(handle);
        }
        DATABASES.remove(db);
    }
}

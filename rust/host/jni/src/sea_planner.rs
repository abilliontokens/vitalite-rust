//! `com.tonic.nativebridge.NativeSeaPlanner` (unit `sea-planner`): the boat's route planner and the hull geometry it stands
//! on, over `sea-planner-rs`.
//!
//! A planner is a [`HostPlanner`] in the registry: the port's [`PlannerState`] (the rule and the profile, what a trial
//! adds to them, the line it keeps between plans) with the sea map and the web it plans over. A planner derived from
//! another (`derivePlanner`) shares its kept line and its count of lines searched, as the Java derivations share their
//! atomic references, and holds the map and the web through its own `Arc`s, so freeing the handle of either, or of the
//! parent, never takes anything from it. `planAhead` may run on the planning thread and on a caller's at once over one
//! planner: the state is `Send + Sync` (the kept line behind a mutex, the count atomic) and the map and the web are
//! immutable.
//!
//! Every call is one batch and follows ADR-023: the arrays come in through `GetIntArrayRegion` into thread-local scratch
//! buffers, and a route comes back as four primitive arrays inside one `Object[]`, each made by `NewIntArray` and one
//! `SetIntArrayRegion`. The `String`-free arguments carry everything a plan reads, so the success path calls nothing in
//! Java, reads no field, takes no critical region and starts no thread. What the port itself makes (the route's `Vec`s,
//! the search's tables) is not scratch: it is the work of the plan.
//!
//! Failures are the originals': the port's `JavaError` is thrown as it stands (a plan that ends in `ArithmeticException`,
//! `NegativeArraySizeException` or `OutOfMemoryError` in Java ends in it here), a handle that is not open is
//! `IllegalStateException`, and an array whose layout is not the one documented is `IllegalArgumentException` (the façade
//! never makes one). `freePlanner` ignores a handle that is not open and `seaLinesSearched` answers 0 for one. A null
//! array is `NullPointerException` where the call needs it, and means none where the call allows it.

use crate::registry::HandleRegistry;
use crate::shared_map::JavaException;
use crate::transfer::{ScratchVec, new_int_array, new_object_array, read_int_array, scratch_i32};
use crate::{RegistrationError, format_jni_error, sea_graph, sea_map};
use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JClass, JIntArray, JObject};
use jni::sys::{jboolean, jint, jintArray, jlong, jobjectArray};
use jni::{Env, EnvUnowned, NativeMethod, jni_str};
use sea_graph_rs::port::SeaGraph;
use sea_map_rs::port::SeaMap;
use sea_planner_rs::port::{
    BoatProfile, Fouling, GraphLookup, Gust, HullRule, JavaError, Objective, Obstacles, PlanInput,
    PlanOutput, PlannerState, RapidsBoost, RapidsPatch, SeaArea, SeaLookup, clear_of_poses,
    hull_clearance_to_fit, hull_fits, hull_offending, hull_swept_fits, hull_tiles, plan_ahead,
};
use std::ffi::c_void;
use std::sync::Arc;

const CLASS_NAME: &str = "com/tonic/nativebridge/NativeSeaPlanner";

const ILLEGAL_ARGUMENT: &str = "java.lang.IllegalArgumentException";
const ILLEGAL_STATE: &str = "java.lang.IllegalStateException";
const NULL_POINTER: &str = "java.lang.NullPointerException";

/// `SeaGraph.NONE`: what the nearest node is where no node lies in reach.
const NO_NODE: i32 = -1;
/// `Compass.ANGLE_MASK`: an angle is taken modulo a turn of 2048.
const ANGLE_MASK: i32 = 2047;
/// The ints of a patch of rapids: x, y, size x, size y, stacks.
const PATCH_INTS: usize = 5;
/// The ints of an objective: x, y, plane, reach, by hull, swept.
const OBJECTIVE_INTS: usize = 6;
/// The ints of a tile (x, y, plane) and of a pose (fine x, fine y, angle).
const TRIPLE_INTS: usize = 3;
/// A tile (x, y, plane) or a pose (fine x, fine y, angle).
type Triple = (i32, i32, i32);
/// The ints of a tile of a lane or of the pools: x, y.
const PAIR_INTS: usize = 2;

/// The planners.
static PLANNERS: HandleRegistry<HostPlanner> = HandleRegistry::new();

/// A `SeaPlanner`: the port's state of it, and the sea and the web it plans over.
struct HostPlanner {
    state: PlannerState,
    sea: Arc<SeaMap>,
    graph: Arc<SeaGraph>,
}

/// The loaded sea map as what the planner reads of the sea.
struct HostSea<'a>(&'a SeaMap);

impl SeaLookup for HostSea<'_> {
    fn info(&self, x: i32, y: i32) -> u8 {
        self.0.info(x, y)
    }

    fn cells(&self, x: i32, y: i32) -> u16 {
        self.0.cells(x, y)
    }
}

/// The loaded web as what the planner reads of the web.
struct HostGraph<'a>(&'a SeaGraph);

impl GraphLookup for HostGraph<'_> {
    fn nearest_node(&self, x: i32, y: i32, plane: i32, max_radius: i32) -> i32 {
        // The web's bit set refuses the keys below 0 and `Integer.MAX_VALUE`, and a scan over them ends in an exception.
        // The planner asks about plane 0 only, whose keys (13 bits of x, 15 of y) all lie below 2^28, so the scan has no
        // exception to end in.
        self.0
            .nearest_node(x, y, plane, max_radius)
            .unwrap_or(NO_NODE)
    }

    fn path(&self, from: i32, to: i32, avoided_mask: u32) -> Vec<i32> {
        self.0.path(from, to, avoided_mask)
    }
}

pub fn register(env: &mut Env<'_>) -> Result<(), RegistrationError> {
    let class = env
        .find_class(jni_str!("com/tonic/nativebridge/NativeSeaPlanner"))
        .map_err(|e| RegistrationError {
            class: CLASS_NAME.to_string(),
            detail: format_jni_error(env, e),
        })?;

    // SAFETY: Each function pointer matches the exact JNI signature of the corresponding
    // static native method in `com.tonic.nativebridge.NativeSeaPlanner`.
    let methods = [
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("createPlanner"),
                jni_str!("(JJIIIIII)J"),
                native_create_planner as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("derivePlanner"),
                jni_str!("(JZIIIIZIIII[I[I)J"),
                native_derive_planner as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("freePlanner"),
                jni_str!("(J)V"),
                native_free_planner as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("seaLinesSearched"),
                jni_str!("(J)I"),
                native_sea_lines_searched as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("planAhead"),
                jni_str!("(JIIIIIIIII[IIIIII[IZIII[I[I[IZ)[Ljava/lang/Object;"),
                native_plan_ahead as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("clearOf"),
                jni_str!("(II[II[I[I)Z"),
                native_clear_of as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("hullFits"),
                jni_str!("(JIIIIIII)Z"),
                native_hull_fits as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("hullOffending"),
                jni_str!("(JIIIIIII)[I"),
                native_hull_offending as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("hullTiles"),
                jni_str!("(IIIII)[I"),
                native_hull_tiles as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("hullSweptFits"),
                jni_str!("(JIIIIIIIIII)Z"),
                native_hull_swept_fits as *mut c_void,
            )
        },
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("hullClearanceToFit"),
                jni_str!("(II)I"),
                native_hull_clearance_to_fit as *mut c_void,
            )
        },
    ];

    // SAFETY: Every entry in `methods` matches `NativeSeaPlanner`'s declared static native signatures.
    unsafe { env.register_native_methods(&class, &methods) }.map_err(|e| RegistrationError {
        class: CLASS_NAME.to_string(),
        detail: format_jni_error(env, e),
    })?;

    Ok(())
}

// ───────────────────────────────── exceptions ─────────────────────────────────

/// The Java exception the port reports.
fn exception_of(error: &JavaError) -> JavaException {
    JavaException::new(error.class, error.message.clone())
}

fn illegal_argument(message: impl Into<String>) -> JavaException {
    JavaException::new(ILLEGAL_ARGUMENT, Some(message.into()))
}

fn null_argument(name: &str) -> JavaException {
    JavaException::new(NULL_POINTER, Some(format!("{name} is null")))
}

/// What a handle that names nothing open is thrown as.
fn not_open(what: &str) -> JavaException {
    JavaException::new(
        ILLEGAL_STATE,
        Some(format!("the native {what} is not open")),
    )
}

/// The value a native answers, or the exception it throws (and the default it answers then).
fn answer<T: Default>(env: &mut Env<'_>, result: Result<T, JavaException>) -> T {
    result.unwrap_or_else(|exception| {
        exception.throw(env);
        T::default()
    })
}

// ───────────────────────────────── the handles ─────────────────────────────────

fn open_sea(handle: jlong) -> Result<Arc<SeaMap>, JavaException> {
    sea_map::get_map(handle).ok_or_else(|| not_open("sea map"))
}

fn open_graph(handle: jlong) -> Result<Arc<SeaGraph>, JavaException> {
    sea_graph::get_graph(handle).ok_or_else(|| not_open("sea graph"))
}

fn open_planner(handle: jlong) -> Result<Arc<HostPlanner>, JavaException> {
    PLANNERS.get(handle).ok_or_else(|| not_open("sea planner"))
}

// ───────────────────────────────── the arguments ─────────────────────────────────

/// A hull rule of its flags (1 walk-blocked blocks, 2 sub-cells, 4 whole rectangle) and its inset.
fn rule_of(flags: jint, inset: jint) -> Result<HullRule, JavaException> {
    HullRule::new(flags & 1 != 0, flags & 2 != 0, flags & 4 != 0, inset)
        .map_err(|error| exception_of(&error))
}

/// A boat profile of its full speed, slow speed, ramp and speed cap.
fn profile_of([full, slow, ramp, cap]: [jint; 4]) -> Result<BoatProfile, JavaException> {
    BoatProfile::new(full, slow, ramp, cap).map_err(|error| exception_of(&error))
}

fn malformed(name: &str, length: usize, width: usize) -> JavaException {
    illegal_argument(format!(
        "{name} must hold whole groups of {width} ints, but holds {length}"
    ))
}

/// The tiles of a lane or of the pools, `[x, y, x, y, ...]`.
fn pairs(flat: &[jint], name: &str) -> Result<Vec<(i32, i32)>, JavaException> {
    let (pairs, rest) = flat.as_chunks::<PAIR_INTS>();
    if !rest.is_empty() {
        return Err(malformed(name, flat.len(), PAIR_INTS));
    }
    Ok(pairs.iter().map(|pair| (pair[0], pair[1])).collect())
}

/// Tiles or poses, `[a, b, c, a, b, c, ...]`.
fn triples(flat: &[jint], name: &str) -> Result<Vec<Triple>, JavaException> {
    let (triples, rest) = flat.as_chunks::<TRIPLE_INTS>();
    if !rest.is_empty() {
        return Err(malformed(name, flat.len(), TRIPLE_INTS));
    }
    Ok(triples
        .iter()
        .map(|triple| (triple[0], triple[1], triple[2]))
        .collect())
}

/// The tiles of each tick, `[count, tile, tile, ..., count, tile, ...]` with three ints a tile.
fn ticks(flat: &[jint]) -> Result<Vec<Vec<Triple>>, JavaException> {
    let mut ticks = Vec::new();
    let mut rest = flat;
    while let Some((&count, tail)) = rest.split_first() {
        let ints = usize::try_from(count)
            .ok()
            .and_then(|tiles| tiles.checked_mul(TRIPLE_INTS))
            .filter(|&ints| ints <= tail.len())
            .ok_or_else(|| {
                illegal_argument(format!(
                    "obstacleByTick names a tick of {count} tiles that the array does not hold"
                ))
            })?;
        let (tiles, after) = tail.split_at(ints);
        ticks.push(triples(tiles, "obstacleByTick")?);
        rest = after;
    }
    Ok(ticks)
}

/// What a hull must not touch.
fn obstacles_of(always: &[jint], by_tick: &[jint]) -> Result<Obstacles, JavaException> {
    Ok(Obstacles::new(
        triples(always, "obstacleAlways")?,
        ticks(by_tick)?,
    ))
}

/// The rapids, `[x, y, size x, size y, stacks]` a patch, in order.
fn patches_of(flat: &[jint]) -> Result<Vec<RapidsPatch>, JavaException> {
    let (patches, rest) = flat.as_chunks::<PATCH_INTS>();
    if !rest.is_empty() {
        return Err(malformed("rapidsPatches", flat.len(), PATCH_INTS));
    }
    patches
        .iter()
        .map(|patch| {
            RapidsPatch::new(patch[0], patch[1], patch[2], patch[3], patch[4])
                .map_err(|error| exception_of(&error))
        })
        .collect()
}

/// The objectives, `[x, y, plane, reach, by hull, swept]` each.
fn objectives_of(flat: &[jint]) -> Result<Vec<Objective>, JavaException> {
    let (objectives, rest) = flat.as_chunks::<OBJECTIVE_INTS>();
    if !rest.is_empty() {
        return Err(malformed("objectives", flat.len(), OBJECTIVE_INTS));
    }
    objectives
        .iter()
        .map(|o| {
            Objective::new((o[0], o[1], o[2]), o[3], o[4] != 0, o[5] != 0)
                .map_err(|error| exception_of(&error))
        })
        .collect()
}

// ───────────────────────────────── the planners ─────────────────────────────────

/// Makes a planner over a sea map and a web.
fn create(
    sea: Arc<SeaMap>,
    graph: Arc<SeaGraph>,
    profile: [jint; 4],
    rule_flags: jint,
    inset: jint,
) -> Result<jlong, JavaException> {
    let rule = rule_of(rule_flags, inset)?;
    let profile = profile_of(profile)?;
    Ok(PLANNERS.insert(HostPlanner {
        state: PlannerState::new(rule, profile),
        sea,
        graph,
    }))
}

/// `createPlanner`: a planner over the open sea map and web of two handles.
fn create_planner(
    sea_handle: jlong,
    graph_handle: jlong,
    profile: [jint; 4],
    rule_flags: jint,
    inset: jint,
) -> Result<jlong, JavaException> {
    let sea = open_sea(sea_handle)?;
    let graph = open_graph(graph_handle)?;
    create(sea, graph, profile, rule_flags, inset)
}

/// What a derived planner changes of its parent: a part that is `None` is the parent's.
struct Derivation<'a> {
    profile: Option<[jint; 4]>,
    bounds: Option<[jint; 4]>,
    lane: Option<&'a [jint]>,
    fetid: Option<&'a [jint]>,
}

/// `derivePlanner`: a planner that shares the kept line and the count of lines searched of another.
fn derive_planner(parent: jlong, change: &Derivation<'_>) -> Result<jlong, JavaException> {
    let parent = open_planner(parent)?;
    let profile = change.profile.map(profile_of).transpose()?;
    let bounds = change
        .bounds
        .map(|[min_x, min_y, max_x, max_y]| SeaArea::new(min_x, min_y, max_x, max_y))
        .transpose()
        .map_err(|error| exception_of(&error))?;
    let lane = change.lane.map(|flat| pairs(flat, "laneXY")).transpose()?;
    let fetid = change
        .fetid
        .map(|flat| pairs(flat, "fetidXY"))
        .transpose()?;
    let state = parent
        .state
        .derive(profile, bounds, lane.as_deref(), fetid.as_deref());
    Ok(PLANNERS.insert(HostPlanner {
        state,
        sea: Arc::clone(&parent.sea),
        graph: Arc::clone(&parent.graph),
    }))
}

/// `seaLinesSearched`: 0 for a planner that is not open.
fn sea_lines_searched(handle: jlong) -> jint {
    PLANNERS
        .get(handle)
        .map_or(0, |planner| planner.state.sea_lines_searched())
}

// ───────────────────────────────── a plan ─────────────────────────────────

/// What a plan is asked, as the arguments of `planAhead` give it.
struct PlanRequest<'a> {
    start: (jint, jint, jint),
    speed: jint,
    mode: jint,
    hold_ticks: jint,
    gust: (jint, jint, jint),
    rapids: &'a [jint],
    rapids_boost: (jint, jint),
    entering: jint,
    fouling: (jint, bool),
    objectives: &'a [jint],
    stop: bool,
    hull: (jint, jint),
    avoided_mask: jint,
    avoided_tiles: &'a [jint],
    obstacle_always: &'a [jint],
    obstacle_by_tick: &'a [jint],
    anytime: bool,
}

/// The port's input for a request.
fn plan_input(request: &PlanRequest<'_>) -> Result<PlanInput, JavaException> {
    let (gust_from, gust_moves, gust_immune) = request.gust;
    let (stacks, clock) = request.rapids_boost;
    let (fouling_moves, contact) = request.fouling;
    Ok(PlanInput {
        start: (
            request.start.0,
            request.start.1,
            request.start.2 & ANGLE_MASK,
        ),
        speed: request.speed,
        mode: request.mode,
        hold_ticks: request.hold_ticks,
        gust: Gust::new(gust_from, gust_moves, gust_immune)
            .map_err(|error| exception_of(&error))?,
        rapids: patches_of(request.rapids)?,
        rapids_boost: RapidsBoost::new(stacks, clock).map_err(|error| exception_of(&error))?,
        entering: request.entering,
        fouling: Fouling::new(fouling_moves, contact).map_err(|error| exception_of(&error))?,
        objectives: objectives_of(request.objectives)?,
        stop: request.stop,
        hull: request.hull,
        avoided: request.avoided_mask.cast_unsigned(),
        avoided_tiles: triples(request.avoided_tiles, "avoidedTiles")?,
        obstacles: obstacles_of(request.obstacle_always, request.obstacle_by_tick)?,
    })
}

/// `planAhead`: the route a planner makes of a request.
fn plan(handle: jlong, request: &PlanRequest<'_>) -> Result<PlanOutput, JavaException> {
    let planner = open_planner(handle)?;
    let input = plan_input(request)?;
    plan_ahead(
        &planner.state,
        &HostSea(&planner.sea),
        &HostGraph(&planner.graph),
        &input,
        request.anytime,
    )
    .map_err(|error| exception_of(&error))
}

/// `clearOf`: whether a hull sailing the poses keeps off the obstacles from the pose at `from` on.
fn clear_of(
    hull: (jint, jint),
    poses: &[jint],
    from: jint,
    always: &[jint],
    by_tick: &[jint],
) -> Result<bool, JavaException> {
    clear_of_poses(
        hull,
        &triples(poses, "poseTriples")?,
        from,
        &obstacles_of(always, by_tick)?,
    )
    .map_err(|error| exception_of(&error))
}

// ───────────────────────────────── the hull ─────────────────────────────────

/// `hullFits`: whether the hull fits at a pose on the sea map.
fn fits(
    sea: &SeaMap,
    hull: (jint, jint),
    rule: (jint, jint),
    pose: (jint, jint, jint),
) -> Result<bool, JavaException> {
    let rule = rule_of(rule.0, rule.1)?;
    hull_fits(&HostSea(sea), hull, rule, pose.0, pose.1, pose.2)
        .map_err(|error| exception_of(&error))
}

/// `hullOffending`: the cells the rule tests that are not water it allows, as `[cell x, cell y, ...]`.
fn offending(
    sea: &SeaMap,
    hull: (jint, jint),
    rule: (jint, jint),
    pose: (jint, jint, jint),
) -> Result<Vec<(i32, i32)>, JavaException> {
    let rule = rule_of(rule.0, rule.1)?;
    hull_offending(&HostSea(sea), hull, rule, pose.0, pose.1, pose.2)
        .map_err(|error| exception_of(&error))
}

/// `hullTiles`: the ground tiles under the hull.
fn tiles(hull: (jint, jint), pose: (jint, jint, jint)) -> Result<Vec<(i32, i32)>, JavaException> {
    hull_tiles(hull, pose.0, pose.1, pose.2).map_err(|error| exception_of(&error))
}

/// `hullSweptFits`: whether the hull fits all along a move.
fn swept_fits(
    sea: &SeaMap,
    hull: (jint, jint),
    rule: (jint, jint),
    from: (jint, jint, jint),
    to: (jint, jint, jint),
) -> Result<bool, JavaException> {
    let rule = rule_of(rule.0, rule.1)?;
    hull_swept_fits(&HostSea(sea), hull, rule, from, to).map_err(|error| exception_of(&error))
}

/// `hullClearanceToFit`.
fn clearance_to_fit(hull: (jint, jint)) -> Result<jint, JavaException> {
    hull_clearance_to_fit(hull).map_err(|error| exception_of(&error))
}

// ───────────────────────────────── the natives ─────────────────────────────────

/// A `int[]` that may be null, copied into a scratch buffer; a null array is an empty one.
fn read_optional(env: &Env<'_>, array: &JIntArray<'_>) -> jni::errors::Result<ScratchVec<i32>> {
    if array.is_null() {
        Ok(scratch_i32(0))
    } else {
        read_int_array(env, array)
    }
}

/// An `int[]` from a pair list: a flat array of `[a, b]` cells.
fn flat_pairs(items: &[(i32, i32)]) -> ScratchVec<i32> {
    let mut flat = scratch_i32(items.len() * PAIR_INTS);
    flat.as_mut_vec()
        .extend(items.iter().flat_map(|&(a, b)| [a, b]));
    flat
}

/// The `Object[]` a plan answers: the poses (three ints each), the throttle and the speed at each pose, and the stats.
fn route_result<'local>(
    env: &mut Env<'local>,
    route: &PlanOutput,
) -> jni::errors::Result<jobjectArray> {
    let mut poses = scratch_i32(route.poses.len() * TRIPLE_INTS);
    poses
        .as_mut_vec()
        .extend(route.poses.iter().flat_map(|&(x, y, angle)| [x, y, angle]));
    let stats = &route.stats;
    let rest = [
        stats.polls,
        stats.expansions,
        stats.hull_fits,
        stats.pushes,
        stats.peak_open,
        stats.tiles,
        stats.cost,
        stats.heuristic,
    ];
    let out = new_object_array(env, jni_str!("java/lang/Object"), 4)?;
    let poses: JObject<'_> = new_int_array(env, &poses)?.into();
    out.set_element(env, 0, &poses)?;
    let throttles: JObject<'_> = new_int_array(env, &route.throttles)?.into();
    out.set_element(env, 1, &throttles)?;
    let speeds: JObject<'_> = new_int_array(env, &route.speeds)?.into();
    out.set_element(env, 2, &speeds)?;
    let rest: JObject<'_> = new_int_array(env, &rest)?.into();
    out.set_element(env, 3, &rest)?;
    Ok(out.into_raw())
}

#[allow(clippy::too_many_arguments)]
extern "system" fn native_create_planner<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    sea_handle: jlong,
    graph_handle: jlong,
    full_speed: jint,
    slow_speed: jint,
    ramp: jint,
    speed_cap: jint,
    rule_flags: jint,
    rule_inset: jint,
) -> jlong {
    unowned_env
        .with_env(|env| -> Result<jlong, jni::errors::Error> {
            let created = create_planner(
                sea_handle,
                graph_handle,
                [full_speed, slow_speed, ramp, speed_cap],
                rule_flags,
                rule_inset,
            );
            Ok(answer(env, created))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[allow(clippy::too_many_arguments)]
extern "system" fn native_derive_planner<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    parent: jlong,
    has_profile: jboolean,
    full_speed: jint,
    slow_speed: jint,
    ramp: jint,
    speed_cap: jint,
    has_bounds: jboolean,
    min_x: jint,
    min_y: jint,
    max_x: jint,
    max_y: jint,
    lane_xy: JIntArray<'local>,
    fetid_xy: JIntArray<'local>,
) -> jlong {
    unowned_env
        .with_env(|env| -> Result<jlong, jni::errors::Error> {
            let lane = if lane_xy.is_null() {
                None
            } else {
                Some(read_int_array(env, &lane_xy)?)
            };
            let fetid = if fetid_xy.is_null() {
                None
            } else {
                Some(read_int_array(env, &fetid_xy)?)
            };
            let change = Derivation {
                profile: has_profile.then_some([full_speed, slow_speed, ramp, speed_cap]),
                bounds: has_bounds.then_some([min_x, min_y, max_x, max_y]),
                lane: lane.as_deref(),
                fetid: fetid.as_deref(),
            };
            let derived = derive_planner(parent, &change);
            Ok(answer(env, derived))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_free_planner<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    unowned_env
        .with_env(|_env| -> Result<(), jni::errors::Error> {
            PLANNERS.remove(handle);
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_sea_lines_searched<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jint {
    unowned_env
        .with_env(|_env| -> Result<jint, jni::errors::Error> { Ok(sea_lines_searched(handle)) })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[allow(clippy::too_many_arguments)]
extern "system" fn native_plan_ahead<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    planner: jlong,
    start_fine_x: jint,
    start_fine_y: jint,
    start_angle: jint,
    speed: jint,
    mode: jint,
    hold_ticks: jint,
    gust_from: jint,
    gust_moves: jint,
    gust_immune: jint,
    rapids_patches: JIntArray<'local>,
    rapids_stacks: jint,
    rapids_clock: jint,
    rapids_entering: jint,
    fouling_moves: jint,
    fouling_contact: jint,
    objectives: JIntArray<'local>,
    stop: jboolean,
    hull_half_across: jint,
    hull_half_along: jint,
    avoided_mask: jint,
    avoided_tiles: JIntArray<'local>,
    obstacle_always: JIntArray<'local>,
    obstacle_by_tick: JIntArray<'local>,
    anytime: jboolean,
) -> jobjectArray {
    unowned_env
        .with_env(|env| -> Result<jobjectArray, jni::errors::Error> {
            if objectives.is_null() {
                null_argument("objectives").throw(env);
                return Ok(std::ptr::null_mut());
            }
            let patches = read_optional(env, &rapids_patches)?;
            let goals = read_int_array(env, &objectives)?;
            let avoided = read_optional(env, &avoided_tiles)?;
            let always = read_optional(env, &obstacle_always)?;
            let by_tick = read_optional(env, &obstacle_by_tick)?;
            let request = PlanRequest {
                start: (start_fine_x, start_fine_y, start_angle),
                speed,
                mode,
                hold_ticks,
                gust: (gust_from, gust_moves, gust_immune),
                rapids: &patches,
                rapids_boost: (rapids_stacks, rapids_clock),
                entering: rapids_entering,
                fouling: (fouling_moves, fouling_contact != 0),
                objectives: &goals,
                stop,
                hull: (hull_half_across, hull_half_along),
                avoided_mask,
                avoided_tiles: &avoided,
                obstacle_always: &always,
                obstacle_by_tick: &by_tick,
                anytime,
            };
            match plan(planner, &request) {
                Ok(route) => route_result(env, &route),
                Err(exception) => {
                    exception.throw(env);
                    Ok(std::ptr::null_mut())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[allow(clippy::too_many_arguments)]
extern "system" fn native_clear_of<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    half_across: jint,
    half_along: jint,
    pose_triples: JIntArray<'local>,
    from: jint,
    obstacle_always: JIntArray<'local>,
    obstacle_by_tick: JIntArray<'local>,
) -> jboolean {
    unowned_env
        .with_env(|env| -> Result<jboolean, jni::errors::Error> {
            if pose_triples.is_null() {
                null_argument("poseTriples").throw(env);
                return Ok(false);
            }
            let poses = read_int_array(env, &pose_triples)?;
            let always = read_optional(env, &obstacle_always)?;
            let by_tick = read_optional(env, &obstacle_by_tick)?;
            let clear = clear_of((half_across, half_along), &poses, from, &always, &by_tick);
            Ok(answer(env, clear))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[allow(clippy::too_many_arguments)]
extern "system" fn native_hull_fits<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    sea_handle: jlong,
    half_across: jint,
    half_along: jint,
    rule_flags: jint,
    rule_inset: jint,
    fine_x: jint,
    fine_y: jint,
    angle: jint,
) -> jboolean {
    unowned_env
        .with_env(|env| -> Result<jboolean, jni::errors::Error> {
            let result = open_sea(sea_handle).and_then(|sea| {
                fits(
                    &sea,
                    (half_across, half_along),
                    (rule_flags, rule_inset),
                    (fine_x, fine_y, angle),
                )
            });
            Ok(answer(env, result))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[allow(clippy::too_many_arguments)]
extern "system" fn native_hull_offending<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    sea_handle: jlong,
    half_across: jint,
    half_along: jint,
    rule_flags: jint,
    rule_inset: jint,
    fine_x: jint,
    fine_y: jint,
    angle: jint,
) -> jintArray {
    unowned_env
        .with_env(|env| -> Result<jintArray, jni::errors::Error> {
            let result = open_sea(sea_handle).and_then(|sea| {
                offending(
                    &sea,
                    (half_across, half_along),
                    (rule_flags, rule_inset),
                    (fine_x, fine_y, angle),
                )
            });
            match result {
                Ok(cells) => Ok(new_int_array(env, &flat_pairs(&cells))?.into_raw()),
                Err(exception) => {
                    exception.throw(env);
                    Ok(std::ptr::null_mut())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_hull_tiles<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    half_across: jint,
    half_along: jint,
    fine_x: jint,
    fine_y: jint,
    angle: jint,
) -> jintArray {
    unowned_env
        .with_env(|env| -> Result<jintArray, jni::errors::Error> {
            match tiles((half_across, half_along), (fine_x, fine_y, angle)) {
                Ok(found) => Ok(new_int_array(env, &flat_pairs(&found))?.into_raw()),
                Err(exception) => {
                    exception.throw(env);
                    Ok(std::ptr::null_mut())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[allow(clippy::too_many_arguments)]
extern "system" fn native_hull_swept_fits<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    sea_handle: jlong,
    half_across: jint,
    half_along: jint,
    rule_flags: jint,
    rule_inset: jint,
    from_x: jint,
    from_y: jint,
    from_angle: jint,
    to_x: jint,
    to_y: jint,
    to_angle: jint,
) -> jboolean {
    unowned_env
        .with_env(|env| -> Result<jboolean, jni::errors::Error> {
            let result = open_sea(sea_handle).and_then(|sea| {
                swept_fits(
                    &sea,
                    (half_across, half_along),
                    (rule_flags, rule_inset),
                    (from_x, from_y, from_angle),
                    (to_x, to_y, to_angle),
                )
            });
            Ok(answer(env, result))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

extern "system" fn native_hull_clearance_to_fit<'local>(
    mut unowned_env: EnvUnowned<'local>,
    _class: JClass<'local>,
    half_across: jint,
    half_along: jint,
) -> jint {
    unowned_env
        .with_env(|env| -> Result<jint, jni::errors::Error> {
            Ok(answer(env, clearance_to_fit((half_across, half_along))))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::LazyLock;

    /// `sea-242.dat` and `graph-v2.dat`, the sea and the web the repository bundles.
    const SEA: &[u8] = include_bytes!(
        "../../../../api/src/main/resources/com/tonic/services/pathfinder/sea-242.dat"
    );
    const WEB: &[u8] = include_bytes!(
        "../../../../api/src/main/resources/com/tonic/services/pathfinder/graph-v2.dat"
    );

    /// `BoatProfile.RAFT`, as the four numbers a planner is made of.
    const RAFT: [jint; 4] = [192, 64, 64, 192];
    /// A profile the raft cannot move as: it sails at 320, which the raft has no speed for.
    const UPGRADED: [jint; 4] = [256, 64, 64, 384];
    /// `HullRule.CALIBRATED` and `HullRule.STRICT` as flags and an inset.
    const CALIBRATED: (jint, jint) = (2 | 4, 32);
    const STRICT: (jint, jint) = (1 | 2 | 4, 0);
    /// The raft's hull: half across and half along, in fine units.
    const RAFT_HULL: (jint, jint) = (192, 320);
    /// The families a boat always avoids (`WaterFamily.avoided`): the numbers 13, 2, 7, 6, 10, 11 and 12.
    const BASE_AVOIDED: jint =
        (1 << 12) | (1 << 1) | (1 << 6) | (1 << 5) | (1 << 9) | (1 << 10) | (1 << 11);

    /// The sea and the web the repository bundles, read once.
    static WORLD: LazyLock<(Arc<SeaMap>, Arc<SeaGraph>)> = LazyLock::new(|| {
        (
            Arc::new(SeaMap::load_bytes(SEA).unwrap()),
            Arc::new(SeaGraph::load_v2(WEB).unwrap()),
        )
    });

    fn world() -> &'static (Arc<SeaMap>, Arc<SeaGraph>) {
        &WORLD
    }

    fn sea() -> &'static SeaMap {
        &world().0
    }

    fn planner_of(profile: [jint; 4], rule: (jint, jint)) -> jlong {
        let (sea, graph) = world();
        create(Arc::clone(sea), Arc::clone(graph), profile, rule.0, rule.1).unwrap()
    }

    fn raft_planner() -> jlong {
        planner_of(RAFT, CALIBRATED)
    }

    /// The pose at the middle of a tile facing a compass point (0 south, 4 west, 8 north, 12 east).
    fn fine(tile: (i32, i32), heading: i32) -> (i32, i32, i32) {
        (tile.0 * 128 + 64, tile.1 * 128 + 64, heading * 128)
    }

    /// The tile nearest to `near`, ring by ring, that is open water: plain water, every sub-cell water, clearance 3 or more.
    fn open_water(near: (i32, i32)) -> (i32, i32) {
        let sea = sea();
        for ring in 0..200i32 {
            for dx in -ring..=ring {
                for dy in -ring..=ring {
                    if dx.abs().max(dy.abs()) != ring {
                        continue;
                    }
                    let (x, y) = (near.0 + dx, near.1 + dy);
                    let info = sea.info(x, y);
                    if info & 15 == 1 && sea.cells(x, y) == 0xFFFF && info >> 5 >= 3 {
                        return (x, y);
                    }
                }
            }
        }
        panic!("no open water near {near:?}");
    }

    /// The tile nearest to `near` that is land.
    fn land(near: (i32, i32)) -> (i32, i32) {
        let sea = sea();
        for ring in 0..400i32 {
            for dx in -ring..=ring {
                for dy in -ring..=ring {
                    if dx.abs().max(dy.abs()) == ring
                        && sea.info(near.0 + dx, near.1 + dy) & 15 == 0
                    {
                        return (near.0 + dx, near.1 + dy);
                    }
                }
            }
        }
        panic!("no land near {near:?}");
    }

    /// The tile a dock's approach names.
    fn approach(dock_id: i32) -> (i32, i32) {
        let tile = sea()
            .docks()
            .iter()
            .find(|dock| dock.dock_id == dock_id)
            .and_then(|dock| dock.approach)
            .unwrap();
        (tile.x, tile.y)
    }

    /// The compass point (0 south, 4 west, 8 north, 12 east) a boat at `a` faces to go to `b`.
    fn heading_between(a: (i32, i32), b: (i32, i32)) -> i32 {
        let angle = (f64::from(-(b.0 - a.0)).atan2(f64::from(-(b.1 - a.1))) * 2048.0
            / (2.0 * std::f64::consts::PI))
            .round() as i32
            & 2047;
        ((angle + 64) & 2047) / 128
    }

    /// An objective as `planAhead` takes it: the tile in plane 0, a reach, not by hull, not swept.
    fn goal_of(tile: (i32, i32), reach: jint) -> [jint; OBJECTIVE_INTS] {
        [tile.0, tile.1, 0, reach, 0, 0]
    }

    /// A plan from a pose to the objectives, standing still at first, to stop, for the raft's hull and the families a boat
    /// avoids, with nothing in the way: the request the tests change one part of at a time.
    fn request<'a>(start: (i32, i32, i32), objectives: &'a [jint]) -> PlanRequest<'a> {
        PlanRequest {
            start,
            speed: 0,
            mode: 0,
            hold_ticks: 0,
            gust: (0, 0, 0),
            rapids: &[],
            rapids_boost: (0, 0),
            entering: 0,
            fouling: (0, false),
            objectives,
            stop: true,
            hull: RAFT_HULL,
            avoided_mask: BASE_AVOIDED,
            avoided_tiles: &[],
            obstacle_always: &[],
            obstacle_by_tick: &[],
            anytime: true,
        }
    }

    /// The port's input for the same plan, made with the typed constructors instead of the arrays.
    fn typed(start: (i32, i32, i32), goals: &[(i32, i32)]) -> PlanInput {
        PlanInput {
            start,
            speed: 0,
            mode: 0,
            hold_ticks: 0,
            gust: Gust::NONE,
            rapids: Vec::new(),
            rapids_boost: RapidsBoost::NONE,
            entering: 0,
            fouling: Fouling::NONE,
            objectives: goals
                .iter()
                .map(|&(x, y)| Objective::new((x, y, 0), 1, false, false).unwrap())
                .collect(),
            stop: true,
            hull: RAFT_HULL,
            avoided: BASE_AVOIDED.cast_unsigned(),
            avoided_tiles: Vec::new(),
            obstacles: Obstacles::default(),
        }
    }

    /// What the port answers on its own, over the same sea and web, for a planner state of the same kind.
    fn direct(state: &PlannerState, input: &PlanInput) -> PlanOutput {
        let (sea, graph) = world();
        plan_ahead(state, &HostSea(sea), &HostGraph(graph), input, true).unwrap()
    }

    fn raft_state() -> PlannerState {
        PlannerState::new(
            HullRule::CALIBRATED,
            BoatProfile::new(RAFT[0], RAFT[1], RAFT[2], RAFT[3]).unwrap(),
        )
    }

    fn same_route(a: &PlanOutput, b: &PlanOutput) {
        assert_eq!(a.poses, b.poses);
        assert_eq!(a.throttles, b.throttles);
        assert_eq!(a.speeds, b.speeds);
        assert_eq!(a.stats, b.stats);
    }

    /// An exception, to be compared with the class and the message it should have.
    #[derive(Debug)]
    struct Thrown(JavaException);

    impl PartialEq<(&str, &str)> for Thrown {
        fn eq(&self, (class, message): &(&str, &str)) -> bool {
            self.0 == JavaException::new(*class, Some((*message).to_owned()))
        }
    }

    fn message(exception: &JavaException) -> Thrown {
        Thrown(exception.clone())
    }

    fn refused<T: std::fmt::Debug>(result: Result<T, JavaException>) -> JavaException {
        result.unwrap_err()
    }

    // ── the exceptions and the arguments ──

    #[test]
    fn a_rule_is_its_three_flags_and_its_inset() {
        assert_eq!(rule_of(7, 0).unwrap(), HullRule::STRICT);
        assert_eq!(rule_of(6, 32).unwrap(), HullRule::CALIBRATED);
        assert_eq!(
            rule_of(0, 5).unwrap(),
            HullRule::new(false, false, false, 5).unwrap()
        );
        assert_eq!(
            rule_of(1, 0).unwrap(),
            HullRule::new(true, false, false, 0).unwrap()
        );
        let negative = refused(rule_of(7, -1));
        assert_eq!(
            message(&negative),
            (ILLEGAL_ARGUMENT, "inset cannot be negative")
        );
    }

    #[test]
    fn a_planner_is_refused_with_the_message_the_profile_or_the_rule_gives() {
        let (sea, graph) = world();
        let make = |profile, rule: (jint, jint)| {
            create(Arc::clone(sea), Arc::clone(graph), profile, rule.0, rule.1)
        };
        assert_eq!(
            message(&refused(make([0, 64, 64, 192], CALIBRATED))),
            (ILLEGAL_ARGUMENT, "speeds must be positive, were 0, 64, 64")
        );
        assert_eq!(
            message(&refused(make([192, 100, 64, 192], CALIBRATED))),
            (
                ILLEGAL_ARGUMENT,
                "speeds must be whole ramps with slow at most full, were 192, 100, 64"
            )
        );
        assert_eq!(
            message(&refused(make([192, 64, 64, 100], CALIBRATED))),
            (
                ILLEGAL_ARGUMENT,
                "speedCap cannot be below full speed 192, was 100"
            )
        );
        assert_eq!(
            message(&refused(make(RAFT, (7, -4)))),
            (ILLEGAL_ARGUMENT, "inset cannot be negative")
        );
    }

    #[test]
    fn a_handle_that_is_not_open_is_an_illegal_state() {
        let sea_closed = refused(create_planner(0, 0, RAFT, 6, 32));
        assert_eq!(
            message(&sea_closed),
            (ILLEGAL_STATE, "the native sea map is not open")
        );
        let goals = goal_of((1, 1), 1);
        let plan_closed = refused(plan(0, &request((0, 0, 0), &goals)));
        assert_eq!(
            message(&plan_closed),
            (ILLEGAL_STATE, "the native sea planner is not open")
        );
        let derive_closed = refused(derive_planner(
            -3,
            &Derivation {
                profile: None,
                bounds: None,
                lane: None,
                fetid: None,
            },
        ));
        assert_eq!(
            message(&derive_closed),
            (ILLEGAL_STATE, "the native sea planner is not open")
        );
        // a sea map that is not open is refused where the hull natives look it up, before any geometry
        assert_eq!(
            message(&open_sea(0).err().unwrap()),
            (ILLEGAL_STATE, "the native sea map is not open")
        );
    }

    #[test]
    fn the_hull_natives_refuse_a_sea_that_is_not_open() {
        let closed = open_sea(7).err().unwrap();
        assert_eq!(
            message(&closed),
            (ILLEGAL_STATE, "the native sea map is not open")
        );
        let graph = open_graph(-1).err().unwrap();
        assert_eq!(
            message(&graph),
            (ILLEGAL_STATE, "the native sea graph is not open")
        );
    }

    #[test]
    fn the_lists_of_a_call_are_read_as_the_layouts_say() {
        assert_eq!(pairs(&[1, 2, 3, 4], "p").unwrap(), [(1, 2), (3, 4)]);
        assert!(pairs(&[], "p").unwrap().is_empty());
        assert_eq!(
            message(&pairs(&[1, 2, 3], "laneXY").unwrap_err()),
            (
                ILLEGAL_ARGUMENT,
                "laneXY must hold whole groups of 2 ints, but holds 3"
            )
        );
        assert_eq!(
            triples(&[1, 2, 3, 4, 5, 6], "t").unwrap(),
            [(1, 2, 3), (4, 5, 6)]
        );
        assert!(triples(&[1, 2, 3, 4], "avoidedTiles").is_err());
        // two tiles at the first tick, none at the second, one at the third
        assert_eq!(
            ticks(&[2, 1, 2, 0, 3, 4, 0, 0, 1, 5, 6, 0]).unwrap(),
            [vec![(1, 2, 0), (3, 4, 0)], vec![], vec![(5, 6, 0)]]
        );
        assert_eq!(ticks(&[]).unwrap(), Vec::<Vec<(i32, i32, i32)>>::new());
        for (broken, count) in [
            (&[2, 1, 2, 0][..], 2),
            (&[-1][..], -1),
            (&[1, 1, 2][..], 1),
            (&[1, 1, 2, 3, 9][..], 9),
        ] {
            assert_eq!(
                message(&ticks(broken).unwrap_err()),
                (
                    ILLEGAL_ARGUMENT,
                    format!(
                        "obstacleByTick names a tick of {count} tiles that the array does not hold"
                    )
                    .as_str()
                ),
                "{broken:?}"
            );
        }
        assert_eq!(
            message(&ticks(&[2, 1, 2, 0]).unwrap_err()),
            (
                ILLEGAL_ARGUMENT,
                "obstacleByTick names a tick of 2 tiles that the array does not hold"
            )
        );
        assert_eq!(
            message(&patches_of(&[1, 2, 3, 4]).unwrap_err()),
            (
                ILLEGAL_ARGUMENT,
                "rapidsPatches must hold whole groups of 5 ints, but holds 4"
            )
        );
        assert_eq!(
            message(&objectives_of(&[1, 2, 0, 1, 0]).unwrap_err()),
            (
                ILLEGAL_ARGUMENT,
                "objectives must hold whole groups of 6 ints, but holds 5"
            )
        );
        assert_eq!(
            message(&patches_of(&[1, 2, 0, 3, 1]).unwrap_err()),
            (
                ILLEGAL_ARGUMENT,
                "sizes must be positive and stacks 1 to 3, were 0x3 and 1"
            )
        );
        assert_eq!(
            message(&objectives_of(&[1, 2, 0, 0, 0, 0]).unwrap_err()),
            (ILLEGAL_ARGUMENT, "reach must be at least 1, was 0")
        );
        assert_eq!(
            message(&objectives_of(&[1, 2, 0, 1, 1, 1]).unwrap_err()),
            (
                ILLEGAL_ARGUMENT,
                "a swept objective is reckoned from the pivot"
            )
        );
    }

    #[test]
    fn pairs_come_back_flat() {
        assert_eq!(&*flat_pairs(&[(1, 2), (-3, 4)]), [1, 2, -3, 4]);
        assert!(flat_pairs(&[]).is_empty());
    }

    // ── what the planner reads ──

    #[test]
    fn the_web_answers_no_node_where_the_scan_would_throw() {
        let graph = &world().1;
        let host = HostGraph(graph);
        // plane 8 sets bit 31 of the key: a key the web's bit set cannot hold, which the port ends the scan on
        assert!(graph.nearest_node(5, 5, 8, 1).is_err());
        assert_eq!(host.nearest_node(5, 5, 8, 1), NO_NODE);
        // plane 0, the only plane the planner asks about, finds what the port finds
        for (x, y, radius) in [(1748, 2142, 3), (1949, 2149, 3), (3051, 3193, 1)] {
            assert_eq!(
                host.nearest_node(x, y, 0, radius),
                graph.nearest_node(x, y, 0, radius).unwrap()
            );
        }
        assert_eq!(host.nearest_node(1748, 2142, 0, 3), 17_549_012);
    }

    #[test]
    fn the_sea_is_the_map_tile_for_tile() {
        let host = HostSea(sea());
        for (x, y) in [(2000, 3000), (0, 0), (-5, 7), (2600, 3420), (40000, 40000)] {
            assert_eq!(host.info(x, y), sea().info(x, y));
            assert_eq!(host.cells(x, y), sea().cells(x, y));
        }
    }

    // ── plans ──

    #[test]
    fn a_plan_over_open_water_sails_to_the_goal() {
        let handle = raft_planner();
        let start = open_water((2000, 3000));
        let goal = open_water((start.0 + 20, start.1));
        let objectives = goal_of(goal, 1);
        let pose = fine(start, 12);
        let route = plan(handle, &request(pose, &objectives)).unwrap();

        assert!(!route.is_empty());
        assert_eq!(route.poses[0], pose);
        assert_eq!(route.throttles.len(), route.poses.len());
        assert_eq!(route.speeds.len(), route.poses.len());
        let end = route.poses[route.poses.len() - 1];
        assert!(
            ((end.0 >> 7) - goal.0)
                .abs()
                .max(((end.1 >> 7) - goal.1).abs())
                <= 1
        );
        assert_eq!(route.goal, (goal.0, goal.1, 0));
        assert!(
            route.stats.polls > 0 && route.stats.pushes > 0,
            "{:?}",
            route.stats
        );
        // standing still at the start, and stopped at the end as the plan asks
        assert_eq!(route.speeds[0], 0);
        assert_eq!(route.speeds[route.speeds.len() - 1], 0);

        // the port's own answer, made of typed arguments, is the same one
        let direct = direct(&raft_state(), &typed(pose, &[goal]));
        same_route(&route, &direct);
        PLANNERS.remove(handle);
    }

    #[test]
    fn a_goal_on_land_is_an_empty_route_that_cost_nothing() {
        let handle = raft_planner();
        let start = open_water((2000, 3000));
        let shore = land((start.0 + 30, start.1));
        let objectives = goal_of(shore, 1);
        let route = plan(handle, &request(fine(start, 8), &objectives)).unwrap();
        assert!(route.is_empty());
        assert!(route.throttles.is_empty() && route.speeds.is_empty());
        assert_eq!(route.stats, Default::default());
        assert_eq!(route.goal, (shore.0, shore.1, 0));
        PLANNERS.remove(handle);
    }

    #[test]
    fn every_array_of_a_request_reaches_the_port_as_the_typed_arguments_do() {
        let handle = raft_planner();
        let start = open_water((2000, 3000));
        let goal = open_water((start.0 + 60, start.1 + 10));
        let middle = ((start.0 + goal.0) / 2, (start.1 + goal.1) / 2);
        let pose = fine(start, 12);
        let objectives = goal_of(goal, 1);

        // the plain plan
        let plain = plan(handle, &request(pose, &objectives)).unwrap();
        same_route(&plain, &direct(&raft_state(), &typed(pose, &[goal])));

        // a wall of obstacles across the way: the route has to go round it
        let wall: Vec<jint> = (-6..=6).flat_map(|k| [middle.0, middle.1 + k, 0]).collect();
        let walled = plan(
            handle,
            &PlanRequest {
                obstacle_always: &wall,
                ..request(pose, &objectives)
            },
        )
        .unwrap();
        let mut walled_input = typed(pose, &[goal]);
        walled_input.obstacles = Obstacles::new(
            (-6..=6).map(|k| (middle.0, middle.1 + k, 0)).collect(),
            Vec::new(),
        );
        same_route(&walled, &direct(&raft_state(), &walled_input));
        assert_ne!(walled.poses, plain.poses);

        // the same wall in plane 1 is no wall
        let upstairs: Vec<jint> = (-6..=6).flat_map(|k| [middle.0, middle.1 + k, 1]).collect();
        let other_plane = plan(
            handle,
            &PlanRequest {
                obstacle_always: &upstairs,
                avoided_tiles: &upstairs,
                ..request(pose, &objectives)
            },
        )
        .unwrap();
        same_route(&other_plane, &plain);

        // boats that cross at a tick, by tick
        let mut by_tick: Vec<jint> = vec![0, 0, 0];
        let crossing: Vec<jint> = (-2..=2).flat_map(|k| [middle.0, middle.1 + k, 0]).collect();
        by_tick.push(5);
        by_tick.extend(&crossing);
        let at_tick = plan(
            handle,
            &PlanRequest {
                obstacle_by_tick: &by_tick,
                ..request(pose, &objectives)
            },
        )
        .unwrap();
        let mut tick_input = typed(pose, &[goal]);
        tick_input.obstacles = Obstacles::new(
            Vec::new(),
            vec![
                Vec::new(),
                Vec::new(),
                Vec::new(),
                (-2..=2).map(|k| (middle.0, middle.1 + k, 0)).collect(),
            ],
        );
        same_route(&at_tick, &direct(&raft_state(), &tick_input));

        // tiles that cost extra, a gust, rapids, fouling and a boost that has run for some time
        let costly: Vec<jint> = (-4..=4).flat_map(|k| [middle.0 + k, middle.1, 0]).collect();
        let patch = [middle.0 - 3, middle.1 - 3, 6, 6, 2];
        let rich = PlanRequest {
            speed: 192,
            mode: 2,
            gust: (0, 40, 5),
            rapids: &patch,
            rapids_boost: (3, 4),
            entering: 1,
            fouling: (2, true),
            avoided_tiles: &costly,
            ..request(pose, &objectives)
        };
        let rich_route = plan(handle, &rich).unwrap();
        let mut rich_input = typed(pose, &[goal]);
        rich_input.speed = 192;
        rich_input.mode = 2;
        rich_input.gust = Gust::new(0, 40, 5).unwrap();
        rich_input.rapids = vec![RapidsPatch::new(middle.0 - 3, middle.1 - 3, 6, 6, 2).unwrap()];
        rich_input.rapids_boost = RapidsBoost::new(3, 4).unwrap();
        rich_input.entering = 1;
        rich_input.fouling = Fouling::new(2, true).unwrap();
        rich_input.avoided_tiles = (-4..=4).map(|k| (middle.0 + k, middle.1, 0)).collect();
        same_route(&rich_route, &direct(&raft_state(), &rich_input));
        assert_ne!(rich_route.speeds, plain.speeds);
        PLANNERS.remove(handle);
    }

    #[test]
    fn objectives_are_passed_in_turn_and_the_flags_choose_how() {
        let handle = raft_planner();
        let start = open_water((2000, 3000));
        let first = open_water((start.0 + 15, start.1 + 10));
        let last = open_water((start.0 + 40, start.1));
        let pose = fine(start, 12);
        let both: Vec<jint> = [goal_of(first, 2), goal_of(last, 1)].concat();
        let route = plan(handle, &request(pose, &both)).unwrap();
        let direct_route = direct(&raft_state(), &{
            let mut input = typed(pose, &[first, last]);
            input.objectives = vec![
                Objective::new((first.0, first.1, 0), 2, false, false).unwrap(),
                Objective::new((last.0, last.1, 0), 1, false, false).unwrap(),
            ];
            input
        });
        same_route(&route, &direct_route);
        assert!(!route.is_empty());
        // the route passes within 2 tiles of the first objective on its way to the last
        assert!(
            route.poses.iter().any(|&(x, y, _)| {
                ((x >> 7) - first.0).abs().max(((y >> 7) - first.1).abs()) <= 2
            })
        );

        // by hull and swept objectives read their flags
        let swept = [first.0, first.1, 0, 3, 0, 1];
        let by_hull = [last.0, last.1, 0, 2, 1, 0];
        let flagged: Vec<jint> = [swept, by_hull].concat();
        let flagged_route = plan(
            handle,
            &PlanRequest {
                stop: false,
                ..request(pose, &flagged)
            },
        )
        .unwrap();
        let mut flagged_input = typed(pose, &[first, last]);
        flagged_input.stop = false;
        flagged_input.objectives = vec![
            Objective::new((first.0, first.1, 0), 3, false, true).unwrap(),
            Objective::new((last.0, last.1, 0), 2, true, false).unwrap(),
        ];
        same_route(&flagged_route, &direct(&raft_state(), &flagged_input));
        PLANNERS.remove(handle);
    }

    #[test]
    fn what_a_plan_is_refused_for_is_thrown_with_the_ports_message() {
        let handle = raft_planner();
        let start = open_water((2000, 3000));
        let goal = open_water((start.0 + 10, start.1));
        let pose = fine(start, 12);
        let objectives = goal_of(goal, 1);
        let attempt = |changed: PlanRequest<'_>| refused(plan(handle, &changed));

        assert_eq!(
            message(&attempt(PlanRequest {
                speed: 100,
                ..request(pose, &objectives)
            })),
            (ILLEGAL_ARGUMENT, "speed 100 is not one the boat moves at")
        );
        assert_eq!(
            message(&attempt(PlanRequest {
                mode: 5,
                ..request(pose, &objectives)
            })),
            (ILLEGAL_ARGUMENT, "mode 5 is not a throttle mode")
        );
        assert_eq!(
            message(&attempt(PlanRequest {
                hold_ticks: -1,
                ..request(pose, &objectives)
            })),
            (
                ILLEGAL_ARGUMENT,
                "holdTicks and entering cannot be negative, were -1 and 0"
            )
        );
        assert_eq!(
            message(&attempt(PlanRequest {
                entering: -3,
                ..request(pose, &objectives)
            })),
            (
                ILLEGAL_ARGUMENT,
                "holdTicks and entering cannot be negative, were 0 and -3"
            )
        );
        assert_eq!(
            message(&attempt(request(pose, &[]))),
            (
                ILLEGAL_ARGUMENT,
                "there must be one to 4 objectives, were 0"
            )
        );
        let five: Vec<jint> = std::iter::repeat_n(goal_of(goal, 1), 5).flatten().collect();
        assert_eq!(
            message(&attempt(request(pose, &five))),
            (
                ILLEGAL_ARGUMENT,
                "there must be one to 4 objectives, were 5"
            )
        );
        assert_eq!(
            message(&attempt(PlanRequest {
                hull: (0, 320),
                ..request(pose, &objectives)
            })),
            (ILLEGAL_ARGUMENT, "halfAcross must be positive")
        );
        assert_eq!(
            message(&attempt(PlanRequest {
                rapids: &[1, 2, 3],
                ..request(pose, &objectives)
            })),
            (
                ILLEGAL_ARGUMENT,
                "rapidsPatches must hold whole groups of 5 ints, but holds 3"
            )
        );
    }

    // ── derived planners ──

    fn no_change() -> Derivation<'static> {
        Derivation {
            profile: None,
            bounds: None,
            lane: None,
            fetid: None,
        }
    }

    fn pairs_of(flat: &[jint]) -> Vec<(i32, i32)> {
        flat.chunks(2).map(|pair| (pair[0], pair[1])).collect()
    }

    #[test]
    fn a_derived_planner_plans_as_the_port_does_for_the_same_derivation() {
        let parent = raft_planner();
        let start = open_water((2000, 3000));
        let goal = open_water((start.0 + 40, start.1 + 25));
        let pose = fine(start, 12);
        let objectives = goal_of(goal, 1);
        let lane: Vec<jint> = (0..=40)
            .flat_map(|k| [start.0 + k, start.1 + k * 25 / 40])
            .collect();
        let pools = [start.0 + 5, start.1 + 3, start.0 + 6, start.1 + 3];
        let bounds = [start.0 - 10, start.1 - 10, goal.0 + 10, goal.1 + 10];

        let child = derive_planner(
            parent,
            &Derivation {
                profile: Some(UPGRADED),
                bounds: Some(bounds),
                lane: Some(&lane),
                fetid: Some(&pools),
            },
        )
        .unwrap();
        let route = plan(child, &request(pose, &objectives)).unwrap();
        assert!(!route.is_empty());

        let state = raft_state().derive(
            Some(BoatProfile::new(UPGRADED[0], UPGRADED[1], UPGRADED[2], UPGRADED[3]).unwrap()),
            Some(SeaArea::new(bounds[0], bounds[1], bounds[2], bounds[3]).unwrap()),
            Some(&pairs_of(&lane)),
            Some(&pairs_of(&pools)),
        );
        same_route(&route, &direct(&state, &typed(pose, &[goal])));
        // the trial, the lane and the pools change the plan: the parent's plain plan is another
        let plain = plan(parent, &request(pose, &objectives)).unwrap();
        assert_ne!(route.poses, plain.poses);
        PLANNERS.remove(parent);
        PLANNERS.remove(child);
    }

    #[test]
    fn a_derived_planner_changes_only_what_it_is_given() {
        let parent = raft_planner();
        let start = open_water((2000, 3000));
        let goal = open_water((start.0 + 10, start.1));
        let objectives = goal_of(goal, 1);
        // 320 is a speed of the upgraded profile only
        let fast = PlanRequest {
            speed: 320,
            mode: 2,
            ..request(fine(start, 12), &objectives)
        };
        assert_eq!(
            message(&refused(plan(parent, &fast))),
            (ILLEGAL_ARGUMENT, "speed 320 is not one the boat moves at")
        );

        let lane = [start.0, start.1];
        let laned = derive_planner(
            parent,
            &Derivation {
                lane: Some(&lane),
                ..no_change()
            },
        )
        .unwrap();
        assert!(
            plan(laned, &fast).is_err(),
            "a lane keeps the parent's profile"
        );

        let upgraded = derive_planner(
            laned,
            &Derivation {
                profile: Some(UPGRADED),
                ..no_change()
            },
        )
        .unwrap();
        assert!(plan(upgraded, &fast).is_ok());
        // an empty lane and empty pools are given, not left out
        let emptied = derive_planner(
            upgraded,
            &Derivation {
                lane: Some(&[]),
                fetid: Some(&[]),
                ..no_change()
            },
        )
        .unwrap();
        assert!(
            plan(emptied, &fast).is_ok(),
            "the profile of the parent is kept"
        );
        for handle in [parent, laned, upgraded, emptied] {
            PLANNERS.remove(handle);
        }
    }

    #[test]
    fn a_derivation_the_port_refuses_is_thrown_with_its_message() {
        let parent = raft_planner();
        let odd = [1, 2, 3];
        assert_eq!(
            message(&refused(derive_planner(
                parent,
                &Derivation {
                    lane: Some(&odd),
                    ..no_change()
                }
            ))),
            (
                ILLEGAL_ARGUMENT,
                "laneXY must hold whole groups of 2 ints, but holds 3"
            )
        );
        assert_eq!(
            message(&refused(derive_planner(
                parent,
                &Derivation {
                    fetid: Some(&odd),
                    ..no_change()
                }
            ))),
            (
                ILLEGAL_ARGUMENT,
                "fetidXY must hold whole groups of 2 ints, but holds 3"
            )
        );
        assert_eq!(
            message(&refused(derive_planner(
                parent,
                &Derivation {
                    bounds: Some([10, 10, 5, 20]),
                    ..no_change()
                }
            ))),
            (
                ILLEGAL_ARGUMENT,
                "the edges must not cross, were x 10 to 5 and y 10 to 20"
            )
        );
        assert_eq!(
            message(&refused(derive_planner(
                parent,
                &Derivation {
                    profile: Some([192, 64, 64, 100]),
                    ..no_change()
                }
            ))),
            (
                ILLEGAL_ARGUMENT,
                "speedCap cannot be below full speed 192, was 100"
            )
        );
        PLANNERS.remove(parent);
    }

    #[test]
    fn derived_planners_share_the_kept_line_and_the_count_of_lines_searched() {
        // The raft's hull has no way through the web's corridor between these two docks, so a plan between them searches
        // the whole sea for a line, counts it, and keeps it for the plans made on the way to the same objectives.
        let (from, to) = (approach(7), approach(4));
        let heading = heading_between(from, to);
        let objectives = goal_of(to, 1);
        let first_pose = fine(from, heading);
        let near = fine(
            (
                from.0 + (to.0 - from.0).div_euclid(40),
                from.1 + (to.1 - from.1).div_euclid(40),
            ),
            heading,
        );

        let parent = raft_planner();
        let child = derive_planner(parent, &no_change()).unwrap();
        let sibling = derive_planner(
            parent,
            &Derivation {
                profile: Some(UPGRADED),
                ..no_change()
            },
        )
        .unwrap();
        assert_eq!(sea_lines_searched(parent), 0);

        // the child's plan is the one that searches; what it counted, the parent and the sibling count
        let first = plan(child, &request(first_pose, &objectives)).unwrap();
        assert!(!first.is_empty());
        assert_eq!(sea_lines_searched(child), 1);
        assert_eq!(sea_lines_searched(parent), 1);
        assert_eq!(sea_lines_searched(sibling), 1);

        // the parent's plan from near the start takes the line the child kept: it searches no line of its own
        let second = plan(parent, &request(near, &objectives)).unwrap();
        assert!(!second.is_empty());
        assert_eq!(sea_lines_searched(parent), 1);
        assert_eq!(sea_lines_searched(child), 1);

        // a planner that shares nothing has to search for its own line for the same second plan
        let stranger = raft_planner();
        let alone = plan(stranger, &request(near, &objectives)).unwrap();
        assert!(!alone.is_empty());
        assert_eq!(sea_lines_searched(stranger), 1);
        assert_eq!(sea_lines_searched(parent), 1);
        for handle in [parent, child, sibling, stranger] {
            PLANNERS.remove(handle);
        }
    }

    #[test]
    fn freeing_a_planner_closes_it_and_leaves_the_ones_derived_from_it() {
        let parent = raft_planner();
        let child = derive_planner(parent, &no_change()).unwrap();
        let start = open_water((2000, 3000));
        let goal = open_water((start.0 + 10, start.1));
        let objectives = goal_of(goal, 1);
        let pose = fine(start, 12);

        PLANNERS.remove(parent);
        // the child holds its own share of the sea, the web and the kept line
        assert!(!plan(child, &request(pose, &objectives)).unwrap().is_empty());
        assert_eq!(
            message(&refused(plan(parent, &request(pose, &objectives)))),
            (ILLEGAL_STATE, "the native sea planner is not open")
        );
        assert_eq!(sea_lines_searched(parent), 0);
        assert!(derive_planner(parent, &no_change()).is_err());

        // freeing it again, or what was never open, does nothing
        for handle in [parent, 0, -1, i64::MAX, i64::MIN] {
            assert!(PLANNERS.remove(handle).is_none());
        }
        assert!(PLANNERS.remove(child).is_some());
        assert!(plan(child, &request(pose, &objectives)).is_err());
    }

    #[test]
    fn one_planner_plans_on_many_threads_at_once() {
        let handle = raft_planner();
        let start = open_water((2000, 3000));
        let goal = open_water((start.0 + 30, start.1 + 5));
        let objectives = goal_of(goal, 1);
        let pose = fine(start, 12);
        let alone = plan(handle, &request(pose, &objectives)).unwrap();
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..4)
                .map(|_| scope.spawn(|| plan(handle, &request(pose, &objectives)).unwrap()))
                .collect();
            for worker in workers {
                same_route(&worker.join().unwrap(), &alone);
            }
        });
        PLANNERS.remove(handle);
    }

    // ── clearOf ──

    /// `count` poses a tick apart sailing east, 192 fine units a tick, the first at the middle of a tile.
    fn poses_east(start: (i32, i32), count: i32) -> Vec<jint> {
        (0..count)
            .flat_map(|i| [start.0 * 128 + 64 + i * 192, start.1 * 128 + 64, 1536])
            .collect()
    }

    #[test]
    fn a_hull_clears_what_is_not_in_its_way_tick_by_tick() {
        let start = (3000, 3000);
        let poses = poses_east(start, 8);
        let last = (poses[3 * 7] >> 7, start.1);
        let ahead = [last.0, last.1, 0];
        let typed_poses: Vec<(i32, i32, i32)> =
            poses.chunks(3).map(|p| (p[0], p[1], p[2])).collect();

        assert!(clear_of(RAFT_HULL, &poses, 0, &[], &[]).unwrap());
        // a tile the last pose lies on is struck from the start, and the same tile in another plane is no obstacle
        assert!(!clear_of(RAFT_HULL, &poses, 0, &ahead, &[]).unwrap());
        assert!(clear_of(RAFT_HULL, &poses, 0, &[last.0, last.1, 1], &[]).unwrap());
        // one far from the way
        assert!(clear_of(RAFT_HULL, &poses, 0, &[last.0, last.1 + 50, 0], &[]).unwrap());
        // the poses before `from` are not checked: from the last pose there is nothing left to strike
        assert!(clear_of(RAFT_HULL, &poses, 7, &ahead, &[]).unwrap());

        // a tile that is there at tick 7 only: the pose at index 7 is tick 7 from the start, and tick 6 from the second pose
        let at_seven: Vec<jint> = [vec![0; 7], vec![1, last.0, last.1, 0]].concat();
        assert!(!clear_of(RAFT_HULL, &poses, 0, &[], &at_seven).unwrap());
        assert!(clear_of(RAFT_HULL, &poses, 1, &[], &at_seven).unwrap());
        // and one at tick 1 on a tile no pose is near is struck by none
        let early: Vec<jint> = vec![0, 1, last.0, last.1, 0];
        assert!(clear_of(RAFT_HULL, &poses, 0, &[], &early).unwrap());

        // the port's own answer for the same arguments, made of typed ones, is the same
        for (always, by_tick) in [
            (vec![ahead], Vec::new()),
            (
                Vec::new(),
                vec![Vec::new(); 7]
                    .into_iter()
                    .chain([vec![(last.0, last.1, 0)]])
                    .collect(),
            ),
        ] {
            let obstacles =
                Obstacles::new(always.iter().map(|t| (t[0], t[1], t[2])).collect(), by_tick);
            assert!(!clear_of_poses(RAFT_HULL, &typed_poses, 0, &obstacles).unwrap());
        }
    }

    #[test]
    fn clear_of_is_refused_for_a_pose_that_is_not_one_and_for_arrays_that_are_not_whole() {
        let poses = poses_east((3000, 3000), 3);
        let always = [3000, 3000, 0];
        let from = |index| refused(clear_of(RAFT_HULL, &poses, index, &always, &[]));
        assert_eq!(
            message(&from(3)),
            (
                ILLEGAL_ARGUMENT,
                "from must be the index of a pose, was 3 of 3"
            )
        );
        assert_eq!(
            message(&from(-1)),
            (
                ILLEGAL_ARGUMENT,
                "from must be the index of a pose, was -1 of 3"
            )
        );
        assert_eq!(
            message(&refused(clear_of(RAFT_HULL, &[], 0, &[], &[]))),
            (
                ILLEGAL_ARGUMENT,
                "from must be the index of a pose, was 0 of 0"
            )
        );
        assert_eq!(
            message(&refused(clear_of((0, 5), &poses, 0, &always, &[]))),
            (ILLEGAL_ARGUMENT, "halfAcross must be positive")
        );
        assert_eq!(
            message(&refused(clear_of(RAFT_HULL, &poses[..4], 0, &[], &[]))),
            (
                ILLEGAL_ARGUMENT,
                "poseTriples must hold whole groups of 3 ints, but holds 4"
            )
        );
        assert_eq!(
            message(&refused(clear_of(RAFT_HULL, &poses, 0, &[1, 2], &[]))),
            (
                ILLEGAL_ARGUMENT,
                "obstacleAlways must hold whole groups of 3 ints, but holds 2"
            )
        );
    }

    // ── the hull ──

    /// Water tiles of the south-west of the map with land beside them, spread along its coast.
    static COAST: LazyLock<Vec<(i32, i32)>> = LazyLock::new(|| {
        let sea = sea();
        let mut tiles = Vec::new();
        let mut seen = 0;
        for x in (1800..2800).step_by(3) {
            for y in (2600..3600).step_by(3) {
                let beside_land = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                    .iter()
                    .any(|&(dx, dy)| sea.info(x + dx, y + dy) & 15 == 0);
                if sea.info(x, y) & 15 != 0 && beside_land {
                    seen += 1;
                    if seen % 40 == 0 {
                        tiles.push((x, y));
                    }
                }
            }
        }
        tiles
    });

    /// The poses the hull tests run over: round a dozen coastal tiles at offsets of half a tile out to two tiles, on a
    /// cell's corner and off it, at four headings: where the two rules part.
    fn coast_poses() -> Vec<(i32, i32, i32)> {
        let mut poses = Vec::new();
        for &(x, y) in COAST.iter().take(12) {
            for dx in (-256..=256).step_by(64) {
                for dy in (-256..=256).step_by(64) {
                    for (nudge_x, nudge_y) in [(0, 0), (17, 5)] {
                        for angle in (0..2048).step_by(512) {
                            poses.push((
                                x * 128 + 64 + dx + nudge_x,
                                y * 128 + 64 + dy + nudge_y,
                                angle,
                            ));
                        }
                    }
                }
            }
        }
        poses
    }

    #[test]
    fn a_hull_fits_on_open_water_and_not_on_land() {
        let start = open_water((2000, 3000));
        let shore = land((start.0 + 30, start.1));
        for rule in [STRICT, CALIBRATED] {
            for angle in [0, 300, 1024, 2047] {
                let water = (start.0 * 128 + 64, start.1 * 128 + 64, angle);
                let ground = (shore.0 * 128 + 64, shore.1 * 128 + 64, angle);
                assert!(fits(sea(), RAFT_HULL, rule, water).unwrap());
                assert!(!fits(sea(), RAFT_HULL, rule, ground).unwrap());
            }
        }
        let water = fine(start, 0);
        let ground = fine(shore, 0);
        assert!(
            offending(sea(), RAFT_HULL, CALIBRATED, water)
                .unwrap()
                .is_empty()
        );
        let cells = offending(sea(), RAFT_HULL, CALIBRATED, ground).unwrap();
        // the cell a quarter tile in from the pivot's corner is land, and every hull's reach holds it
        assert!(cells.contains(&(shore.0 * 4 + 2, shore.1 * 4 + 2)));
        // the cells come nearest the stern first: row by row, each row from the west
        assert!(
            cells
                .windows(2)
                .all(|w| (w[0].1, w[0].0) < (w[1].1, w[1].0))
        );
    }

    #[test]
    fn the_tiles_under_a_hull_come_nearest_the_stern_first_each_once() {
        let start = open_water((2000, 3000));
        // a hull of 192 across and 320 along facing south covers a block three tiles wide and five long
        let under = tiles(RAFT_HULL, fine(start, 0)).unwrap();
        let expected: Vec<(i32, i32)> = (start.1 - 2..=start.1 + 2)
            .flat_map(|y| (start.0 - 1..=start.0 + 1).map(move |x| (x, y)))
            .collect();
        assert_eq!(under, expected);
        // turned east it covers five tiles by three
        let east = tiles(RAFT_HULL, fine(start, 12)).unwrap();
        let expected: Vec<(i32, i32)> = (start.1 - 1..=start.1 + 1)
            .flat_map(|y| (start.0 - 2..=start.0 + 2).map(move |x| (x, y)))
            .collect();
        assert_eq!(east, expected);
        // at any angle, each tile once
        for angle in (0..2048).step_by(97) {
            let found = tiles(RAFT_HULL, (start.0 * 128 + 31, start.1 * 128 + 99, angle)).unwrap();
            let unique: std::collections::HashSet<_> = found.iter().collect();
            assert_eq!(unique.len(), found.len());
            assert!(found.contains(&start));
        }
    }

    #[test]
    fn a_hull_sweeps_across_open_water_and_not_into_land() {
        let start = open_water((2000, 3000));
        let shore = land((start.0 + 30, start.1));
        let from = fine(start, 12);
        let along = open_water((start.0 + 4, start.1));
        for rule in [STRICT, CALIBRATED] {
            assert!(swept_fits(sea(), RAFT_HULL, rule, from, fine(along, 12)).unwrap());
            // turning on the spot is a move too
            assert!(swept_fits(sea(), RAFT_HULL, rule, from, (from.0, from.1, 300)).unwrap());
            assert!(!swept_fits(sea(), RAFT_HULL, rule, from, fine(shore, 12)).unwrap());
        }
    }

    #[test]
    fn the_flags_of_a_rule_choose_the_rule_the_port_runs() {
        // one bit at a time
        assert_eq!(
            rule_of(2, 0).unwrap(),
            HullRule::new(false, true, false, 0).unwrap()
        );
        assert_eq!(
            rule_of(4, 9).unwrap(),
            HullRule::new(false, false, true, 9).unwrap()
        );

        let poses = coast_poses();
        assert!(poses.len() >= 300, "{} poses", poses.len());
        let host = HostSea(sea());
        let (mut differing, mut offences) = (0, 0);
        for &pose in &poses {
            let strict = fits(sea(), RAFT_HULL, STRICT, pose).unwrap();
            let calibrated = fits(sea(), RAFT_HULL, CALIBRATED, pose).unwrap();
            assert_eq!(
                strict,
                hull_fits(&host, RAFT_HULL, HullRule::STRICT, pose.0, pose.1, pose.2).unwrap()
            );
            assert_eq!(
                calibrated,
                hull_fits(
                    &host,
                    RAFT_HULL,
                    HullRule::CALIBRATED,
                    pose.0,
                    pose.1,
                    pose.2
                )
                .unwrap()
            );
            differing += usize::from(strict != calibrated);

            let cells = offending(sea(), RAFT_HULL, STRICT, pose).unwrap();
            assert_eq!(
                cells,
                hull_offending(&host, RAFT_HULL, HullRule::STRICT, pose.0, pose.1, pose.2).unwrap()
            );
            offences += usize::from(!cells.is_empty());
            assert_eq!(
                tiles(RAFT_HULL, pose).unwrap(),
                hull_tiles(RAFT_HULL, pose.0, pose.1, pose.2).unwrap()
            );
        }
        // the two rules tell each other apart on the coast, so the test sees a rule that was read the wrong way
        assert!(differing > 0, "no pose tells the two rules apart");
        assert!(offences > 0, "no pose offends");
    }

    #[test]
    fn a_hull_of_any_size_has_the_clearance_the_original_works_out() {
        assert_eq!(clearance_to_fit((192, 320)).unwrap(), 4);
        assert_eq!(clearance_to_fit((64, 64)).unwrap(), 2);
        // the hypotenuse of a Pythagorean hull is exact
        assert_eq!(clearance_to_fit((192, 256)).unwrap(), 4);
        assert_eq!(clearance_to_fit((1, 1)).unwrap(), 1);
        for (hull, field) in [
            ((0, 5), "halfAcross"),
            ((5, 0), "halfAlong"),
            ((-1, -1), "halfAcross"),
            ((i32::MIN, 3), "halfAcross"),
            ((5, -2), "halfAlong"),
        ] {
            assert_eq!(
                message(&refused(clearance_to_fit(hull))),
                (
                    ILLEGAL_ARGUMENT,
                    format!("{field} must be positive").as_str()
                ),
                "{hull:?}"
            );
        }
    }

    #[test]
    fn a_hull_that_is_not_a_hull_is_refused_wherever_it_is_asked_about() {
        let pose = (0, 0, 0);
        for (hull, field) in [
            ((0, 320), "halfAcross"),
            ((192, 0), "halfAlong"),
            ((-1, 5), "halfAcross"),
        ] {
            let refusal = (ILLEGAL_ARGUMENT, format!("{field} must be positive"));
            let refusal = (refusal.0, refusal.1.as_str());
            assert_eq!(
                message(&refused(fits(sea(), hull, CALIBRATED, pose))),
                refusal
            );
            assert_eq!(
                message(&refused(offending(sea(), hull, CALIBRATED, pose))),
                refusal
            );
            assert_eq!(message(&refused(tiles(hull, pose))), refusal);
            assert_eq!(
                message(&refused(swept_fits(sea(), hull, CALIBRATED, pose, pose))),
                refusal
            );
        }
        // a rule that is not a rule is refused before the geometry
        assert_eq!(
            message(&refused(fits(sea(), RAFT_HULL, (7, -1), pose))),
            (ILLEGAL_ARGUMENT, "inset cannot be negative")
        );
    }
}

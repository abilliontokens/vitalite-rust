//! The seam's side of the port: a scenario read as `SeaPlannerSeam` reads it (the first field it refuses ends the call as
//! `{"invalidInput":"<field>"}`), the arguments built in the order the Java builds them (the first constructor that
//! refuses ends the call, or the whole answer when it is the planner's own), and the answer written byte for byte.

use serde_json::Value;

use super::{
    BoatProfile, Fouling, GraphLookup, Gust, HullRule, JavaError, Objective, Obstacles, PlanInput,
    PlanOutput, PlannerState, RapidsBoost, RapidsPatch, SeaArea, SeaLookup, clear_of_poses,
    hull_clearance_to_fit, hull_fits, hull_offending, hull_swept_fits, hull_tiles, plan_ahead,
};

/// The families a mask can name: the numbers 1 to 13 that `WaterFamily` has, bits 0 to 12.
const FAMILIES: u32 = 13;

/// The field of a scenario the seam refuses.
struct Bad(&'static str);

type Tile = (i32, i32, i32);
/// A plan scenario read: the rule, the profile, the calls.
type PlanScenario = (RuleSpec, Option<Vec<i32>>, Vec<Call>);
/// A clearOf scenario read: the hull, the poses, the index to check from, the obstacles.
type ClearScenario = (Vec<i32>, Vec<Vec<i32>>, i32, ObstacleSpec);

// ───────────────────────────────── reading the scenario ─────────────────────────────────

fn root(json: &str) -> Result<serde_json::Map<String, Value>, Bad> {
    match serde_json::from_str::<Value>(json) {
        Ok(Value::Object(object)) => Ok(object),
        _ => Err(Bad("json")),
    }
}

fn nullable(value: Option<&Value>) -> bool {
    value.is_none_or(Value::is_null)
}

/// `intOf`: a JSON number that is a whole number of an `int` (`-0` is refused).
fn int_of(value: Option<&Value>, field: &'static str) -> Result<i32, Bad> {
    match value {
        Some(Value::Number(number)) => number
            .as_i64()
            .and_then(|number| i32::try_from(number).ok())
            .ok_or(Bad(field)),
        _ => Err(Bad(field)),
    }
}

fn opt_int(object: &serde_json::Map<String, Value>, field: &'static str) -> Result<i32, Bad> {
    if object.contains_key(field) {
        int_of(object.get(field), field)
    } else {
        Ok(0)
    }
}

/// `ints`: an array of exactly `length` whole numbers.
fn ints(value: Option<&Value>, field: &'static str, length: usize) -> Result<Vec<i32>, Bad> {
    match value {
        Some(Value::Array(array)) if array.len() == length => array
            .iter()
            .map(|element| int_of(Some(element), field))
            .collect(),
        _ => Err(Bad(field)),
    }
}

/// `rows`: an array of arrays of `width` to `widest` whole numbers, each padded with zeros to `widest`.
fn rows(
    value: Option<&Value>,
    field: &'static str,
    width: usize,
    widest: usize,
) -> Result<Vec<Vec<i32>>, Bad> {
    let Some(Value::Array(array)) = value else {
        return Err(Bad(field));
    };
    array
        .iter()
        .map(|row| {
            let Value::Array(cells) = row else {
                return Err(Bad(field));
            };
            if cells.len() < width || cells.len() > widest {
                return Err(Bad(field));
            }
            let mut padded = vec![0; widest];
            for (slot, cell) in padded.iter_mut().zip(cells) {
                *slot = int_of(Some(cell), field)?;
            }
            Ok(padded)
        })
        .collect()
}

fn fixed_rows(
    value: Option<&Value>,
    field: &'static str,
    width: usize,
) -> Result<Vec<Vec<i32>>, Bad> {
    rows(value, field, width, width)
}

/// A tile as `[x, y, plane]`; the plane is 0 when only `[x, y]` is given.
fn tile(value: Option<&Value>, field: &'static str) -> Result<Tile, Bad> {
    let Some(Value::Array(cells)) = value else {
        return Err(Bad(field));
    };
    if !(2..=3).contains(&cells.len()) {
        return Err(Bad(field));
    }
    let mut out = [0; 3];
    for (slot, cell) in out.iter_mut().zip(cells) {
        *slot = int_of(Some(cell), field)?;
    }
    Ok((out[0], out[1], out[2]))
}

fn tiles(value: Option<&Value>, field: &'static str) -> Result<Vec<Tile>, Bad> {
    let Some(Value::Array(array)) = value else {
        return Err(Bad(field));
    };
    array
        .iter()
        .map(|element| tile(Some(element), field))
        .collect()
}

enum RuleSpec {
    Strict,
    Calibrated,
    Fields([i32; 4]),
}

fn rule(value: Option<&Value>) -> Result<RuleSpec, Bad> {
    if nullable(value) {
        return Ok(RuleSpec::Calibrated);
    }
    if let Some(Value::String(name)) = value {
        return match name.as_str() {
            "STRICT" => Ok(RuleSpec::Strict),
            "CALIBRATED" => Ok(RuleSpec::Calibrated),
            _ => Err(Bad("rule")),
        };
    }
    let fields = ints(value, "rule", 4)?;
    if fields[..3].iter().any(|&flag| flag != 0 && flag != 1) {
        return Err(Bad("rule"));
    }
    Ok(RuleSpec::Fields([
        fields[0], fields[1], fields[2], fields[3],
    ]))
}

fn new_rule(spec: &RuleSpec) -> Result<HullRule, JavaError> {
    match spec {
        RuleSpec::Strict => Ok(HullRule::STRICT),
        RuleSpec::Calibrated => Ok(HullRule::CALIBRATED),
        RuleSpec::Fields(fields) => {
            HullRule::new(fields[0] != 0, fields[1] != 0, fields[2] != 0, fields[3])
        }
    }
}

#[derive(Default)]
struct Derive {
    profile: Option<Vec<i32>>,
    bounds: Option<Vec<i32>>,
    lane: Option<Vec<Tile>>,
    fetid: Option<Vec<Tile>>,
}

fn derive(value: &Value) -> Result<Derive, Bad> {
    let Value::Object(object) = value else {
        return Err(Bad("derive"));
    };
    let mut derive = Derive::default();
    if !nullable(object.get("profile")) {
        derive.profile = Some(ints(object.get("profile"), "derive", 4)?);
    }
    if !nullable(object.get("bounds")) {
        derive.bounds = Some(ints(object.get("bounds"), "derive", 4)?);
    }
    if !nullable(object.get("lane")) {
        derive.lane = Some(tiles(object.get("lane"), "derive")?);
    }
    if !nullable(object.get("fetid")) {
        derive.fetid = Some(tiles(object.get("fetid"), "derive")?);
    }
    Ok(derive)
}

#[derive(Default)]
struct ObstacleSpec {
    always: Vec<Tile>,
    by_tick: Vec<Vec<Tile>>,
}

fn obstacles(value: Option<&Value>) -> Result<ObstacleSpec, Bad> {
    let Some(Value::Object(object)) = value else {
        return Err(Bad("obstacles"));
    };
    let always = tiles(object.get("always"), "obstacles")?;
    let Some(Value::Array(ticks)) = object.get("byTick") else {
        return Err(Bad("obstacles"));
    };
    let by_tick = ticks
        .iter()
        .map(|tick| tiles(Some(tick), "obstacles"))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ObstacleSpec { always, by_tick })
}

fn new_obstacles(spec: ObstacleSpec) -> Obstacles {
    Obstacles::new(spec.always, spec.by_tick)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Plan,
    PlanSimple,
    PlanThrough,
    PlanWithin,
    PlanThroughAll,
    PlanAhead,
}

struct Call {
    op: Op,
    derive: Option<Derive>,
    start: Vec<i32>,
    speed: i32,
    mode: i32,
    hold_ticks: i32,
    boost: i32,
    gust: Vec<i32>,
    rapids: Vec<Vec<i32>>,
    rapids_boost: Vec<i32>,
    entering: i32,
    fouling: Vec<i32>,
    goal: Tile,
    reach: i32,
    objectives: Vec<Vec<i32>>,
    stop: bool,
    hull: Vec<i32>,
    avoided: i32,
    avoided_tiles: Vec<Tile>,
    obstacles: ObstacleSpec,
}

fn call(element: &Value) -> Result<Call, Bad> {
    let Value::Object(object) = element else {
        return Err(Bad("calls"));
    };
    let op = match object.get("op") {
        Some(Value::String(name)) => match name.as_str() {
            "plan" => Op::Plan,
            "planSimple" => Op::PlanSimple,
            "planThrough" => Op::PlanThrough,
            "planWithin" => Op::PlanWithin,
            "planThroughAll" => Op::PlanThroughAll,
            "planAhead" => Op::PlanAhead,
            _ => return Err(Bad("op")),
        },
        _ => return Err(Bad("op")),
    };
    let mut c = Call {
        op,
        derive: None,
        start: Vec::new(),
        speed: 0,
        mode: 0,
        hold_ticks: 0,
        boost: 0,
        gust: vec![0, 0, 0],
        rapids: Vec::new(),
        rapids_boost: vec![0, 0],
        entering: 0,
        fouling: vec![0, 0],
        goal: (0, 0, 0),
        reach: 0,
        objectives: Vec::new(),
        stop: false,
        hull: Vec::new(),
        avoided: 0,
        avoided_tiles: Vec::new(),
        obstacles: ObstacleSpec::default(),
    };
    if let Some(value) = object.get("derive").filter(|value| !value.is_null()) {
        c.derive = Some(derive(value)?);
    }
    c.start = ints(object.get("start"), "start", 3)?;
    c.speed = opt_int(object, "speed")?;
    c.mode = opt_int(object, "mode")?;
    c.hold_ticks = opt_int(object, "holdTicks")?;
    c.boost = opt_int(object, "boost")?;
    if object.contains_key("gust") {
        c.gust = ints(object.get("gust"), "gust", 3)?;
    }
    if object.contains_key("rapids") {
        c.rapids = fixed_rows(object.get("rapids"), "rapids", 5)?;
    }
    if object.contains_key("rapidsBoost") {
        c.rapids_boost = ints(object.get("rapidsBoost"), "rapidsBoost", 2)?;
    }
    c.entering = opt_int(object, "entering")?;
    if object.contains_key("fouling") {
        c.fouling = ints(object.get("fouling"), "fouling", 2)?;
        if c.fouling[1] != 0 && c.fouling[1] != 1 {
            return Err(Bad("fouling"));
        }
    }
    let to_goal = op != Op::PlanThroughAll && op != Op::PlanAhead;
    if to_goal {
        c.goal = tile(object.get("goal"), "goal")?;
    }
    if op == Op::PlanThrough || op == Op::PlanWithin {
        c.reach = int_of(object.get("reach"), "reach")?;
    }
    if !to_goal {
        c.objectives = rows(object.get("objectives"), "objectives", 5, 6)?;
        if c.objectives
            .iter()
            .any(|objective| !matches!(objective[3], 0 | 1) || !matches!(objective[4], 0 | 1))
        {
            return Err(Bad("objectives"));
        }
    }
    if let Some(stop) = object.get("stop") {
        let Value::Bool(stop) = stop else {
            return Err(Bad("stop"));
        };
        c.stop = *stop;
    }
    c.hull = ints(object.get("hull"), "hull", 2)?;
    c.avoided = opt_int(object, "avoided")?;
    if (c.avoided as u32) >> FAMILIES != 0 {
        return Err(Bad("avoided"));
    }
    if object.contains_key("avoidedTiles") {
        c.avoided_tiles = tiles(object.get("avoidedTiles"), "avoidedTiles")?;
    }
    if object.contains_key("obstacles") {
        c.obstacles = obstacles(object.get("obstacles"))?;
    }
    Ok(c)
}

// ───────────────────────────────── writing the answer ─────────────────────────────────

/// `SeamJson.escapeString`: ASCII only, every other code unit as `\uxxxx`.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for unit in text.encode_utf16() {
        match unit {
            0x22 => out.push_str("\\\""),
            0x5C => out.push_str("\\\\"),
            0x20..=0x7E => out.push(char::from(unit as u8)),
            _ => out.push_str(&format!("\\u{unit:04x}")),
        }
    }
    out.push('"');
    out
}

/// `SeamJson.errorObject`.
fn error_object(error: &JavaError) -> String {
    format!(
        "{{\"class\":{},\"message\":{}}}",
        escape(error.class),
        error
            .message
            .as_deref()
            .map_or_else(|| "null".to_owned(), escape)
    )
}

fn invalid(bad: &Bad) -> String {
    format!("{{\"invalidInput\":{}}}", escape(bad.0))
}

fn failed(error: &JavaError) -> String {
    format!("{{\"error\":{}}}", error_object(error))
}

fn list<T>(items: impl IntoIterator<Item = T>, mut write: impl FnMut(&mut String, T)) -> String {
    let mut out = String::new();
    for (index, item) in items.into_iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        write(&mut out, item);
    }
    out
}

/// A route as `SeaPlannerSeam.render` writes it.
fn render(route: &PlanOutput) -> String {
    let poses = list(&route.poses, |out, pose| {
        out.push_str(&format!("{},{},{}", pose.0, pose.1, pose.2));
    });
    let throttles = list(&route.throttles, |out, value| {
        out.push_str(&value.to_string())
    });
    let speeds = list(&route.speeds, |out, value| out.push_str(&value.to_string()));
    let stats = &route.stats;
    format!(
        "{{\"error\":null,\"empty\":{},\"goal\":[{},{},{}],\"poses\":[{poses}],\"throttles\":[{throttles}],\"speeds\":[{speeds}],\"stats\":{{\"polls\":{},\"expansions\":{},\"hullFits\":{},\"pushes\":{},\"peakOpen\":{},\"tiles\":{},\"cost\":{},\"heuristic\":{}}}}}",
        route.is_empty(),
        route.goal.0,
        route.goal.1,
        route.goal.2,
        stats.polls,
        stats.expansions,
        stats.hull_fits,
        stats.pushes,
        stats.peak_open,
        stats.tiles,
        stats.cost,
        stats.heuristic,
    )
}

// ───────────────────────────────── plan ─────────────────────────────────

/// `SeaPlannerSeam.plan`: a scenario of calls on planners derived from one, over the given sea and web.
pub(super) fn plan<S: SeaLookup, G: GraphLookup>(json: &str, sea: &S, graph: &G) -> String {
    let scenario = (|| -> Result<PlanScenario, Bad> {
        let object = root(json)?;
        let rule_spec = rule(object.get("rule"))?;
        let profile = if nullable(object.get("profile")) {
            None
        } else {
            Some(ints(object.get("profile"), "profile", 4)?)
        };
        let Some(Value::Array(calls)) = object.get("calls") else {
            return Err(Bad("calls"));
        };
        let calls = calls.iter().map(call).collect::<Result<Vec<_>, _>>()?;
        Ok((rule_spec, profile, calls))
    })();
    match scenario {
        Err(bad) => invalid(&bad),
        Ok((rule_spec, profile, calls)) => {
            match run(&rule_spec, profile.as_deref(), &calls, sea, graph) {
                Ok(answer) => answer,
                Err(error) => failed(&error),
            }
        }
    }
}

fn run<S: SeaLookup, G: GraphLookup>(
    rule_spec: &RuleSpec,
    profile: Option<&[i32]>,
    calls: &[Call],
    sea: &S,
    graph: &G,
) -> Result<String, JavaError> {
    let rule = new_rule(rule_spec)?;
    let profile = match profile {
        None => BoatProfile::RAFT,
        Some(spec) => BoatProfile::new(spec[0], spec[1], spec[2], spec[3])?,
    };
    let base = PlannerState::new(rule, profile);
    let results = list(calls, |out, call| match route(call, &base, sea, graph) {
        Ok(rendered) => out.push_str(&rendered),
        Err(error) => out.push_str(&failed(&error)),
    });
    Ok(format!(
        "{{\"error\":null,\"results\":[{results}],\"seaLinesSearched\":{}}}",
        base.sea_lines_searched()
    ))
}

/// One call: the planner derived for it, the arguments built in the order the production caller builds them, the plan,
/// and what it made.
fn route<S: SeaLookup, G: GraphLookup>(
    c: &Call,
    base: &PlannerState,
    sea: &S,
    graph: &G,
) -> Result<String, JavaError> {
    let derived;
    let planner = match &c.derive {
        None => base,
        Some(spec) => {
            let profile = spec
                .profile
                .as_ref()
                .map(|p| BoatProfile::new(p[0], p[1], p[2], p[3]))
                .transpose()?;
            let bounds = spec
                .bounds
                .as_ref()
                .map(|b| SeaArea::new(b[0], b[1], b[2], b[3]))
                .transpose()?;
            let xy = |tiles: &Vec<Tile>| tiles.iter().map(|t| (t.0, t.1)).collect::<Vec<_>>();
            let lane = spec.lane.as_ref().map(xy);
            let fetid = spec.fetid.as_ref().map(xy);
            derived = base.derive(profile, bounds, lane.as_deref(), fetid.as_deref());
            &derived
        }
    };
    let start = (c.start[0], c.start[1], c.start[2] & 2047);
    let hull = (c.hull[0], c.hull[1]);
    super::boat::Hull::new(hull.0, hull.1)?;
    let patches = |c: &Call| -> Result<Vec<RapidsPatch>, JavaError> {
        c.rapids
            .iter()
            .map(|p| RapidsPatch::new(p[0], p[1], p[2], p[3], p[4]))
            .collect()
    };
    let objectives = |c: &Call| -> Result<Vec<Objective>, JavaError> {
        c.objectives
            .iter()
            .map(|o| Objective::new((o[0], o[1], o[5]), o[2], o[3] != 0, o[4] != 0))
            .collect()
    };
    let mut input = PlanInput {
        start,
        speed: c.speed,
        mode: c.mode,
        hold_ticks: c.hold_ticks,
        gust: Gust::NONE,
        rapids: Vec::new(),
        rapids_boost: RapidsBoost::NONE,
        entering: c.entering,
        fouling: Fouling::NONE,
        objectives: Vec::new(),
        stop: true,
        hull,
        avoided: c.avoided as u32,
        avoided_tiles: c.avoided_tiles.clone(),
        obstacles: Obstacles::default(),
    };
    let mut anytime = false;
    match c.op {
        Op::PlanSimple => {
            input.speed = 0;
            input.mode = 0;
            input.hold_ticks = 0;
            input.entering = 0;
            input.objectives = vec![Objective::new(c.goal, 1, false, false)?];
        }
        Op::Plan | Op::PlanThrough | Op::PlanWithin => {
            input.rapids = patches(c)?;
            input.rapids_boost = RapidsBoost::new(c.rapids_boost[0], c.rapids_boost[1])?;
            let reach = if c.op == Op::Plan { 1 } else { c.reach };
            input.objectives = vec![Objective::new(c.goal, reach, false, false)?];
            input.gust = Gust::new(0, c.boost, 0)?;
            input.stop = c.op != Op::PlanThrough;
        }
        Op::PlanThroughAll => {
            input.rapids = patches(c)?;
            input.rapids_boost = RapidsBoost::new(c.rapids_boost[0], c.rapids_boost[1])?;
            input.objectives = objectives(c)?;
            if input.objectives.is_empty() || input.objectives.len() > super::grid::MOST_OBJECTIVES
            {
                return Err(super::objective_count(input.objectives.len()));
            }
            input.gust = Gust::new(0, c.boost, 0)?;
            input.stop = false;
        }
        Op::PlanAhead => {
            input.gust = Gust::new(c.gust[0], c.gust[1], c.gust[2])?;
            input.rapids = patches(c)?;
            input.rapids_boost = RapidsBoost::new(c.rapids_boost[0], c.rapids_boost[1])?;
            input.fouling = Fouling::new(c.fouling[0], c.fouling[1] != 0)?;
            input.objectives = objectives(c)?;
            input.obstacles =
                Obstacles::new(c.obstacles.always.clone(), c.obstacles.by_tick.clone());
            input.stop = c.stop;
            input.hold_ticks = 0;
            anytime = true;
        }
    }
    let route = plan_ahead(planner, sea, graph, &input, anytime)?;
    Ok(render(&route))
}

// ───────────────────────────────── clearOf ─────────────────────────────────

/// `SeaPlannerSeam.clearOf`.
pub(super) fn clear_of(json: &str) -> String {
    let scenario = (|| -> Result<ClearScenario, Bad> {
        let object = root(json)?;
        let hull = ints(object.get("hull"), "hull", 2)?;
        let poses = fixed_rows(object.get("poses"), "poses", 3)?;
        let from = int_of(object.get("from"), "from")?;
        let spec = obstacles(object.get("obstacles"))?;
        Ok((hull, poses, from, spec))
    })();
    let (hull, poses, from, spec) = match scenario {
        Err(bad) => return invalid(&bad),
        Ok(parsed) => parsed,
    };
    let poses: Vec<Tile> = poses.iter().map(|p| (p[0], p[1], p[2])).collect();
    match clear_of_poses((hull[0], hull[1]), &poses, from, &new_obstacles(spec)) {
        Ok(clear) => format!("{{\"error\":null,\"clear\":{clear}}}"),
        Err(error) => failed(&error),
    }
}

// ───────────────────────────────── hull ─────────────────────────────────

/// `SeaPlannerSeam.hull`.
pub(super) fn hull<S: SeaLookup>(json: &str, sea: &S) -> String {
    let object = match root(json) {
        Ok(object) => object,
        Err(bad) => return invalid(&bad),
    };
    let op = match object.get("op") {
        Some(Value::String(op))
            if matches!(
                op.as_str(),
                "fits" | "offending" | "tiles" | "sweptFits" | "clearanceToFit"
            ) =>
        {
            op.as_str()
        }
        _ => return invalid(&Bad("op")),
    };
    let answer = if op == "clearanceToFit" {
        clearance_to_fit(&object)
    } else {
        hull_op(op, &object, sea)
    };
    match answer {
        Ok(Ok(answer)) => answer,
        Ok(Err(error)) => failed(&error),
        Err(bad) => invalid(&bad),
    }
}

fn clearance_to_fit(
    object: &serde_json::Map<String, Value>,
) -> Result<Result<String, JavaError>, Bad> {
    let hulls = fixed_rows(object.get("hulls"), "hulls", 2)?;
    let mut clearance = Vec::with_capacity(hulls.len());
    for hull in &hulls {
        match hull_clearance_to_fit((hull[0], hull[1])) {
            Ok(value) => clearance.push(value),
            Err(error) => return Ok(Err(error)),
        }
    }
    let values = list(&clearance, |out, value| out.push_str(&value.to_string()));
    Ok(Ok(format!("{{\"error\":null,\"clearance\":[{values}]}}")))
}

fn hull_op<S: SeaLookup>(
    op: &str,
    object: &serde_json::Map<String, Value>,
    sea: &S,
) -> Result<Result<String, JavaError>, Bad> {
    let hull = ints(object.get("hull"), "hull", 2)?;
    let rule_spec = rule(object.get("rule"))?;
    let poses = fixed_rows(object.get("poses"), "poses", 3)?;
    let tos = if op == "sweptFits" {
        let tos = fixed_rows(object.get("tos"), "tos", 3)?;
        if tos.len() != poses.len() {
            return Err(Bad("tos"));
        }
        Some(tos)
    } else {
        None
    };
    Ok(hull_answer(
        op,
        (hull[0], hull[1]),
        &rule_spec,
        &poses,
        tos.as_deref(),
        sea,
    ))
}

fn hull_answer<S: SeaLookup>(
    op: &str,
    hull: (i32, i32),
    rule_spec: &RuleSpec,
    poses: &[Vec<i32>],
    tos: Option<&[Vec<i32>]>,
    sea: &S,
) -> Result<String, JavaError> {
    super::boat::Hull::new(hull.0, hull.1)?;
    let rule = new_rule(rule_spec)?;
    let pose = |p: &Vec<i32>| (p[0], p[1], p[2]);
    match op {
        "fits" | "sweptFits" => {
            let mut fits = String::with_capacity(poses.len());
            for (index, from) in poses.iter().enumerate() {
                let ok = match tos {
                    None => hull_fits(sea, hull, rule, from[0], from[1], from[2])?,
                    Some(tos) => hull_swept_fits(sea, hull, rule, pose(from), pose(&tos[index]))?,
                };
                fits.push(if ok { '1' } else { '0' });
            }
            Ok(format!("{{\"error\":null,\"fits\":\"{fits}\"}}"))
        }
        "offending" => {
            let mut cells = Vec::with_capacity(poses.len());
            for p in poses {
                cells.push(hull_offending(sea, hull, rule, p[0], p[1], p[2])?);
            }
            let rendered = list(&cells, |out, pose_cells| {
                out.push('[');
                out.push_str(&list(pose_cells, |out, cell| {
                    out.push_str(&format!("{},{}", cell.0, cell.1));
                }));
                out.push(']');
            });
            Ok(format!("{{\"error\":null,\"cells\":[{rendered}]}}"))
        }
        _ => {
            let mut tiles = Vec::with_capacity(poses.len());
            for p in poses {
                tiles.push(hull_tiles(hull, p[0], p[1], p[2])?);
            }
            let rendered = list(&tiles, |out, pose_tiles| {
                out.push('[');
                out.push_str(&list(pose_tiles, |out, tile| {
                    out.push_str(&format!("{},{}", tile.0, tile.1));
                }));
                out.push(']');
            });
            Ok(format!("{{\"error\":null,\"tiles\":[{rendered}]}}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_string_is_written_as_seam_json_writes_it() {
        // quote and backslash escaped, ASCII as it is, every other code unit (a surrogate pair as two) as lowercase \u
        assert_eq!(
            escape("a\"b\\c\u{1}\n~\u{7f}é😀"),
            "\"a\\\"b\\\\c\\u0001\\u000a~\\u007f\\u00e9\\ud83d\\ude00\""
        );
        assert_eq!(escape(""), "\"\"");
    }

    #[test]
    fn an_error_is_an_object_of_its_class_and_message() {
        let thrown = JavaError {
            class: "java.lang.IllegalArgumentException",
            message: Some("reach must be at least 1, was 0".to_owned()),
        };
        assert_eq!(
            failed(&thrown),
            "{\"error\":{\"class\":\"java.lang.IllegalArgumentException\",\"message\":\"reach must be at least 1, was 0\"}}"
        );
        let bare = JavaError {
            class: "java.lang.OutOfMemoryError",
            message: None,
        };
        assert_eq!(
            failed(&bare),
            "{\"error\":{\"class\":\"java.lang.OutOfMemoryError\",\"message\":null}}"
        );
    }
}

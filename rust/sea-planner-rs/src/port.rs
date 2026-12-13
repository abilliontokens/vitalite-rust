//! The Rust port of `api/src/main/java/com/tonic/seams/SeaPlannerSeam.java`: the boat's route search over the sea
//! (`SeaPlanner`, with the grid, heap, corridor, barriers and line helpers it is built from, and the `SeaRoute` it makes)
//! and the hull geometry it stands on (`BoatHull`, `HullRule`, `BoatProfile`, `BoatKinematics`, `BoatPose`, `Compass`,
//! `SeaArea`, `FetidWaters`, `Rapids`, `RapidsBoost`).
//!
//! The planner reads the sea and the web through two small traits, [`SeaLookup`] and [`GraphLookup`], so that this crate
//! depends on no other unit: the host implements them over the map and the web it already holds, and with the `fixtures`
//! feature the crate embeds the repository's own `sea-242.dat` and `graph-v2.dat` and reads them itself (`fixtures.rs`),
//! which is what the three seam exports (`plan`, `clear_of`, `hull`) plan over.
//!
//! What is public is what a caller needs and no more: the traits, [`JavaError`], the argument types with the checks of
//! the Java constructors they stand for, [`PlannerState`] (a `SeaPlanner` with its derivations), [`plan_ahead`],
//! [`clear_of_poses`], the `hull_*` functions and the three seam exports. Every integer is a Java `int` with its wrapping,
//! every double is computed in Java's order, and the sine and cosine are the tables `Math.sin` and `Math.cos` filled
//! (`sin_table.rs`, written by `rust/tools/GenSinTable.java`).
//!
//! Known differences from the Java original, none of which a recorded case sees: `WaterFamily.of` throws for the
//! families 14 and 15 that no tile of the real map has, and here only the early check of an objective's tile does; a
//! `Search` whose table of best costs would pass 2^30 entries (Java's heap decides where it gives up, with an
//! `OutOfMemoryError`) ends in the same error here at that size; a profile whose ramp is 2^30 or more never finishes
//! listing its speeds in Java.

#![forbid(unsafe_code)]

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

#[path = "boat.rs"]
mod boat;
#[cfg(feature = "fixtures")]
#[path = "fixtures.rs"]
mod fixtures;
#[path = "grid.rs"]
mod grid;
#[path = "jmath.rs"]
mod jmath;
#[path = "seam.rs"]
mod seam;
#[path = "search.rs"]
mod search;
#[path = "sin_table.rs"]
mod sin_table;

use boat::{CELL, Direct, Hull, TILE_SHIFT};
use grid::{Keys, MOST_OBJECTIVES};
use search::{FetidWaters, KeptLine, Rapids};

const ILLEGAL_ARGUMENT: &str = "java.lang.IllegalArgumentException";
/// `BoatProfile.MOST_SPEEDS`.
const MOST_SPEEDS: usize = 16;
/// `RapidsBoost.GAIN`: how much a stack adds to the speed at full sail.
const GAIN: i32 = 64;
/// `BoatKinematics.POOL_FLOOR`: the speed fetid pools slow a boat at full sail to.
const POOL_FLOOR: i32 = 64;
/// `BoatKinematics.FOUL_SPEED`.
const FOUL_SPEED: i32 = 256;
/// `BoatKinematics.FOUL_MOVES`: the moves fetid pools keep fouling the boat for.
const FOUL_MOVES: i32 = 7;
/// `BoatKinematics.MOVE_GRID`: the grid a tick's move is rounded to.
const MOVE_GRID: i32 = 32;
/// `SeaPlanner.MOST_AXES_PER_TICK`.
const MOST_AXES_PER_TICK: i32 = 256;
/// `BoatKinematics.FULL_SPEED`.
const FULL_SPEED: i32 = 192;

// ───────────────────────────────── what the planner reads ─────────────────────────────────

/// What the planner reads of the sea map: `SeaMap.info` and `SeaMap.cells` of the Java original.
///
/// A tile's region is `(x >> 6) << 8 | (y >> 6)` and its index in the region `(x & 63) * 64 + (y & 63)`; both answer 0
/// for a tile whose region id is outside 0 to 65535 or holds no water.
pub trait SeaLookup: Sync {
    /// The info byte of a tile: the water family in the low four bits, bit 4 walking blocked, the clearance (0 to 7) in the
    /// top three.
    fn info(&self, x: i32, y: i32) -> u8;

    /// The tile's 4 x 4 sub-cell water mask (bit `row * 4 + column`): `0xFFFF` for water no mask narrows, 0 for land.
    fn cells(&self, x: i32, y: i32) -> u16;
}

/// What the planner reads of the sea web: `SeaGraph.nearestNode` and `SeaGraph.path` of the Java original.
pub trait GraphLookup: Sync {
    /// The key (13 bits of x, 15 of y, 4 of plane) of the node nearest to a tile by Chebyshev distance within
    /// `max_radius`, -1 for none.
    fn nearest_node(&self, x: i32, y: i32, plane: i32, max_radius: i32) -> i32;

    /// The keys of the cheapest way from one node to another, both included (the one key when they are the same), none
    /// when there is no way; no edge whose mask has a bit of `avoided_mask` (bit `family number - 1`) is taken.
    fn path(&self, from: i32, to: i32, avoided_mask: u32) -> Vec<i32>;
}

/// A Java exception as the original throws it: what the constructors and the plans refuse with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JavaError {
    /// The dotted class name, such as `java.lang.IllegalArgumentException`.
    pub class: &'static str,
    /// The exception's `getMessage()`; `None` for a null message.
    pub message: Option<String>,
}

impl JavaError {
    fn new(class: &'static str, message: impl Into<String>) -> Self {
        JavaError {
            class,
            message: Some(message.into()),
        }
    }

    fn illegal(message: impl Into<String>) -> Self {
        JavaError::new(ILLEGAL_ARGUMENT, message)
    }
}

impl fmt::Display for JavaError {
    /// The message, or the class name for an exception without one.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message.as_deref().unwrap_or(self.class))
    }
}

// ───────────────────────────────── the arguments of a plan ─────────────────────────────────

/// Which of the sea map's obstacles stop a hull (`HullRule`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HullRule {
    walk_blocked_blocks: bool,
    sub_cells: bool,
    whole_rectangle: bool,
    inset: i32,
}

impl HullRule {
    /// `HullRule.STRICT`: the strictest reading.
    pub const STRICT: HullRule = HullRule {
        walk_blocked_blocks: true,
        sub_cells: true,
        whole_rectangle: true,
        inset: 0,
    };
    /// `HullRule.CALIBRATED`: what the coast-hugging voyage west of Port Sarim showed the server does.
    pub const CALIBRATED: HullRule = HullRule {
        walk_blocked_blocks: false,
        sub_cells: true,
        whole_rectangle: true,
        inset: CELL,
    };

    /// `new HullRule(walkBlockedBlocks, subCells, wholeRectangle, inset)`: the inset cannot be negative.
    pub fn new(
        walk_blocked_blocks: bool,
        sub_cells: bool,
        whole_rectangle: bool,
        inset: i32,
    ) -> Result<HullRule, JavaError> {
        if inset < 0 {
            return Err(JavaError::illegal("inset cannot be negative"));
        }
        Ok(HullRule {
            walk_blocked_blocks,
            sub_cells,
            whole_rectangle,
            inset,
        })
    }
}

/// How a kind of boat moves, in fine units (1/128 tile) a tick (`BoatProfile`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoatProfile {
    full: i32,
    slow: i32,
    ramp: i32,
    cap: i32,
}

/// Every speed a boat of a kind moves at, ascending (`BoatProfile.speeds`).
fn profile_speeds(full: i32, slow: i32, ramp: i32, cap: i32) -> Vec<i32> {
    let mut targets = BTreeSet::from([slow.wrapping_neg(), 0, slow, full]);
    for gust in [0, ramp] {
        for stacks in 0..=15 {
            targets.insert(cap.min(full.wrapping_add(GAIN * stacks)).wrapping_add(gust));
        }
    }
    let mut speeds = BTreeSet::new();
    let mut open = VecDeque::from([0]);
    while let Some(speed) = open.pop_front() {
        if speeds.len() > MOST_SPEEDS {
            break;
        }
        if !speeds.insert(speed) {
            continue;
        }
        for &target in &targets {
            open.push_back(if speed < target {
                target.min(speed.wrapping_add(ramp))
            } else {
                target.max(speed.wrapping_sub(ramp))
            });
        }
    }
    speeds.into_iter().collect()
}

impl BoatProfile {
    /// `BoatProfile.RAFT`.
    pub const RAFT: BoatProfile = BoatProfile {
        full: FULL_SPEED,
        slow: 64,
        ramp: 64,
        cap: FULL_SPEED,
    };

    /// `new BoatProfile(fullSpeed, slowSpeed, ramp, speedCap)`: positive speeds in whole ramps, the cap not below full
    /// speed, and no more than 16 speeds to move at.
    pub fn new(full: i32, slow: i32, ramp: i32, cap: i32) -> Result<BoatProfile, JavaError> {
        if full <= 0 || slow <= 0 || ramp <= 0 {
            return Err(JavaError::illegal(format!(
                "speeds must be positive, were {full}, {slow}, {ramp}"
            )));
        }
        if full % ramp != 0 || slow % ramp != 0 || slow > full {
            return Err(JavaError::illegal(format!(
                "speeds must be whole ramps with slow at most full, were {full}, {slow}, {ramp}"
            )));
        }
        if cap < full {
            return Err(JavaError::illegal(format!(
                "speedCap cannot be below full speed {full}, was {cap}"
            )));
        }
        if profile_speeds(full, slow, ramp, cap).len() > MOST_SPEEDS {
            return Err(JavaError::illegal(format!(
                "a boat can move at most {MOST_SPEEDS} speeds, full {full} by {ramp} capped at {cap} is more"
            )));
        }
        Ok(BoatProfile {
            full,
            slow,
            ramp,
            cap,
        })
    }

    /// `BoatProfile.speeds`: every speed the boat moves at, ascending.
    pub fn speeds(&self) -> Vec<i32> {
        profile_speeds(self.full, self.slow, self.ramp, self.cap)
    }

    /// `BoatProfile.boostedSpeed`: the speed at full sail with a gust and rapids stacks.
    fn boosted_speed(&self, gust: bool, stacks: i32) -> i32 {
        self.cap
            .min(self.full.wrapping_add(GAIN.wrapping_mul(stacks)))
            .wrapping_add(if gust { self.ramp } else { 0 })
    }

    /// `BoatKinematics.targetSpeed`: the speed a throttle mode settles at.
    fn target_speed(&self, mode: i32) -> i32 {
        match mode {
            1 => self.slow,
            2 => self.full,
            3 => self.slow.wrapping_neg(),
            _ => 0,
        }
    }

    /// `BoatKinematics.rampedSpeed`: the speed a tick on, a ramp step nearer the mode's target.
    fn ramped_speed(&self, speed: i32, mode: i32, boosted: bool, stacks: i32) -> i32 {
        let target = if mode == 2 {
            self.boosted_speed(boosted, stacks)
        } else {
            self.target_speed(mode)
        };
        if speed < target {
            target.min(speed.wrapping_add(self.ramp))
        } else {
            target.max(speed.wrapping_sub(self.ramp))
        }
    }

    /// `BoatKinematics.pooledSpeed`: the speed a fetid pool lets a boat keep for the move out of a pose it holds.
    fn pooled_speed(&self, before: i32, after: i32, boosted: bool) -> i32 {
        if before < 0 || after < 0 {
            return after;
        }
        let floor = POOL_FLOOR + if boosted { self.ramp } else { 0 };
        after.min(floor.max(before.wrapping_sub(self.ramp)))
    }

    /// `BoatKinematics.fouledSpeed`: the speed the pools that touched the boat lately let it keep for a move off them.
    fn fouled_speed(&self, before: i32, after: i32) -> i32 {
        if before < 0 || after < 0 {
            return after;
        }
        let slowing = (before.wrapping_sub(FOUL_SPEED))
            .wrapping_div(self.ramp)
            .wrapping_mul(self.ramp);
        let held = before.wrapping_sub(0.max(self.ramp.min(slowing)));
        after.min(held)
    }
}

/// A box of the sea, in tiles, edges included (`SeaArea`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeaArea {
    min_x: i32,
    min_y: i32,
    max_x: i32,
    max_y: i32,
}

impl SeaArea {
    /// `new SeaArea(minX, minY, maxX, maxY)`: the edges must not cross.
    pub fn new(min_x: i32, min_y: i32, max_x: i32, max_y: i32) -> Result<SeaArea, JavaError> {
        if min_x > max_x || min_y > max_y {
            return Err(JavaError::illegal(format!(
                "the edges must not cross, were x {min_x} to {max_x} and y {min_y} to {max_y}"
            )));
        }
        Ok(SeaArea {
            min_x,
            min_y,
            max_x,
            max_y,
        })
    }

    fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.min_x && x <= self.max_x && y >= self.min_y && y <= self.max_y
    }
}

/// A tile a route passes within reach of on its way, as a trial's crate is (`SeaPlanner.Objective`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Objective {
    tile: (i32, i32, i32),
    reach: i32,
    by_hull: bool,
    swept: bool,
}

impl Objective {
    /// `new Objective(tile, reach, byHull, swept)`: a reach of at least 1, and a swept objective is not by hull. The tile
    /// is `(x, y, plane)`.
    pub fn new(
        tile: (i32, i32, i32),
        reach: i32,
        by_hull: bool,
        swept: bool,
    ) -> Result<Objective, JavaError> {
        if reach < 1 {
            return Err(JavaError::illegal(format!(
                "reach must be at least 1, was {reach}"
            )));
        }
        if swept && by_hull {
            return Err(JavaError::illegal(
                "a swept objective is reckoned from the pivot",
            ));
        }
        Ok(Objective {
            tile,
            reach,
            by_hull,
            swept,
        })
    }

    /// Whether the boat has passed within reach where it lies now (`Objective.passedBy`).
    fn passed_by(&self, fine_x: i32, fine_y: i32, angle: i32, hull: &Hull) -> bool {
        if !self.by_hull {
            return (fine_x >> TILE_SHIFT)
                .wrapping_sub(self.tile.0)
                .wrapping_abs()
                .max(
                    (fine_y >> TILE_SHIFT)
                        .wrapping_sub(self.tile.1)
                        .wrapping_abs(),
                )
                <= self.reach;
        }
        let (sin, cos) = (jmath::sin(angle), jmath::cos(angle));
        let reach = self.reach << TILE_SHIFT;
        let rx = f64::from(
            (self.tile.0 << TILE_SHIFT)
                .wrapping_add(64)
                .wrapping_sub(fine_x),
        );
        let ry = f64::from(
            (self.tile.1 << TILE_SHIFT)
                .wrapping_add(64)
                .wrapping_sub(fine_y),
        );
        let along = -rx * sin - ry * cos;
        let across = rx * cos - ry * sin;
        along.abs() <= f64::from(hull.along().wrapping_add(reach))
            && across.abs() <= f64::from(hull.across().wrapping_add(reach))
    }

    /// Whether the boat has passed within reach now, or the pivot's line from where it was crosses the tiles within reach
    /// of a swept objective (`Objective.passedBetween`).
    fn passed_between(
        &self,
        from_x: i32,
        from_y: i32,
        to_x: i32,
        to_y: i32,
        angle: i32,
        hull: &Hull,
    ) -> bool {
        self.passed_by(to_x, to_y, angle, hull)
            || self.swept && self.crosses(from_x, from_y, to_x, to_y)
    }

    /// Whether the pivot's line from one point to another crosses the tiles within reach.
    fn crosses(&self, from_x: i32, from_y: i32, to_x: i32, to_y: i32) -> bool {
        let min_x = self.tile.0.wrapping_sub(self.reach) << TILE_SHIFT;
        let max_x =
            (self.tile.0.wrapping_add(self.reach).wrapping_add(1) << TILE_SHIFT).wrapping_sub(1);
        let min_y = self.tile.1.wrapping_sub(self.reach) << TILE_SHIFT;
        let max_y =
            (self.tile.1.wrapping_add(self.reach).wrapping_add(1) << TILE_SHIFT).wrapping_sub(1);
        let enter = jmath::max(
            entered(from_x, to_x, min_x, max_x),
            entered(from_y, to_y, min_y, max_y),
        );
        let leave = jmath::min(
            left(from_x, to_x, min_x, max_x),
            left(from_y, to_y, min_y, max_y),
        );
        enter <= leave
    }

    /// How far the pivot may lie from the tile's middle along either axis and still pass, in fine units.
    fn pivot_reach(&self, hull: &Hull) -> i32 {
        let reach = self.reach << TILE_SHIFT;
        if !self.by_hull {
            return reach.wrapping_add(64);
        }
        jmath::hypot(
            f64::from(hull.along().wrapping_add(reach)),
            f64::from(hull.across().wrapping_add(reach)),
        )
        .ceil() as i32
    }

    /// How many tiles about the tile a pivot passes it from whichever way the boat faces.
    fn surely_within(&self, hull: &Hull) -> i32 {
        if self.by_hull {
            self.reach
                .wrapping_add(hull.along().min(hull.across()) >> TILE_SHIFT)
        } else {
            1
        }
    }
}

/// The share of the way along one axis at which the line comes within the range, past 1 if it never does.
fn entered(from: i32, to: i32, min: i32, max: i32) -> f64 {
    if from == to {
        return if from >= min && from <= max {
            0.0
        } else {
            f64::INFINITY
        };
    }
    let step = f64::from(to.wrapping_sub(from));
    jmath::max(
        0.0,
        jmath::min(
            f64::from(min.wrapping_sub(from)) / step,
            f64::from(max.wrapping_sub(from)) / step,
        ),
    )
}

/// The share of the way along one axis at which the line leaves the range, below 0 if it never was in it.
fn left(from: i32, to: i32, min: i32, max: i32) -> f64 {
    if from == to {
        return if from >= min && from <= max {
            1.0
        } else {
            f64::NEG_INFINITY
        };
    }
    let step = f64::from(to.wrapping_sub(from));
    jmath::min(
        1.0,
        jmath::max(
            f64::from(min.wrapping_sub(from)) / step,
            f64::from(max.wrapping_sub(from)) / step,
        ),
    )
}

/// The moves a trimmed gust boosts at full sail, counted from the start (`SeaPlanner.Gust`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gust {
    from: i32,
    moves: i32,
    immune: i32,
}

impl Gust {
    /// `Gust.NONE`.
    pub const NONE: Gust = Gust {
        from: 0,
        moves: 0,
        immune: 0,
    };

    /// `new Gust(from, moves, immune)`: none of them negative.
    pub fn new(from: i32, moves: i32, immune: i32) -> Result<Gust, JavaError> {
        if from < 0 || moves < 0 || immune < 0 {
            return Err(JavaError::illegal(format!(
                "from, moves and immune cannot be negative, were {from}, {moves} and {immune}"
            )));
        }
        Ok(Gust {
            from,
            moves,
            immune,
        })
    }

    /// Whether the move out of the pose some moves from the start is one the gust boosts.
    fn boosts(&self, depth: i32) -> bool {
        depth >= self.from && depth < self.from.wrapping_add(self.moves)
    }

    /// Whether the pools leave the boat be on the move out of the pose some moves from the start.
    fn shields(&self, depth: i32) -> bool {
        let first = 0.max(self.from.wrapping_sub(1));
        depth >= first && depth < first.wrapping_add(self.immune)
    }
}

/// A patch of rapids (`Rapids.Patch`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RapidsPatch {
    x: i32,
    y: i32,
    size_x: i32,
    size_y: i32,
    stacks: i32,
}

impl RapidsPatch {
    /// `new Rapids.Patch(x, y, sizeX, sizeY, stacks)`: positive sizes, and 1 to 3 stacks.
    pub fn new(
        x: i32,
        y: i32,
        size_x: i32,
        size_y: i32,
        stacks: i32,
    ) -> Result<RapidsPatch, JavaError> {
        if size_x <= 0 || size_y <= 0 || !(1..=3).contains(&stacks) {
            return Err(JavaError::illegal(format!(
                "sizes must be positive and stacks 1 to 3, were {size_x}x{size_y} and {stacks}"
            )));
        }
        Ok(RapidsPatch {
            x,
            y,
            size_x,
            size_y,
            stacks,
        })
    }
}

/// A boat's speed from rapids, as the server carries it (`RapidsBoost`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RapidsBoost {
    stacks: i32,
    clock: i32,
}

impl RapidsBoost {
    /// `RapidsBoost.NONE`.
    pub const NONE: RapidsBoost = RapidsBoost {
        stacks: 0,
        clock: 0,
    };

    /// `new RapidsBoost(stacks, clock)`: 0 to 15 stacks and a clock of 0 to 14.
    pub fn new(stacks: i32, clock: i32) -> Result<RapidsBoost, JavaError> {
        if !(0..=15).contains(&stacks) || !(0..15).contains(&clock) {
            return Err(JavaError::illegal(format!(
                "stacks must be 0 to 15 and clock 0 to 14, were {stacks} and {clock}"
            )));
        }
        Ok(RapidsBoost { stacks, clock })
    }
}

/// What fetid pools left on a boat as it came to a pose (`BoatKinematics.Fouling`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fouling {
    moves: i32,
    contact: bool,
}

impl Fouling {
    /// `Fouling.NONE`: clear of the pools.
    pub const NONE: Fouling = Fouling {
        moves: 0,
        contact: false,
    };

    /// `new Fouling(moves, contact)`: 0 to 6 moves of fouling left.
    pub fn new(moves: i32, contact: bool) -> Result<Fouling, JavaError> {
        if !(0..FOUL_MOVES).contains(&moves) {
            return Err(JavaError::illegal(format!(
                "moves must be 0 to {}, was {moves}",
                FOUL_MOVES - 1
            )));
        }
        Ok(Fouling { moves, contact })
    }

    /// `Fouling.movesAfter`: the moves they foul it for at the next pose.
    fn moves_after(moves: i32, contact: bool, pooled: bool) -> i32 {
        0.max(
            (if pooled && !contact {
                FOUL_MOVES
            } else {
                moves
            }) - 1,
        )
    }
}

/// What a hull must not touch: tiles always, and tiles at a tick from the start (`SeaPlanner.Obstacles`). A tile is
/// `(x, y, plane)`; only those of plane 0 count.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Obstacles {
    always: Vec<(i32, i32, i32)>,
    by_tick: Vec<Vec<(i32, i32, i32)>>,
}

impl Obstacles {
    /// `new Obstacles(always, byTick)`.
    pub fn new(always: Vec<(i32, i32, i32)>, by_tick: Vec<Vec<(i32, i32, i32)>>) -> Obstacles {
        Obstacles { always, by_tick }
    }

    /// Whether nothing is in the way.
    pub fn is_empty(&self) -> bool {
        self.always.is_empty() && self.by_tick.iter().all(Vec::is_empty)
    }
}

/// What a plan is asked. The fields are what the Java overloads take; the plain `plan` takes `speed` 0, mode 0 (stopped),
/// no hold, no gust, rapids or fouling, a reach of 1 and `stop`.
#[derive(Clone, Debug)]
pub struct PlanInput {
    /// The pose the boat starts from: fine x, fine y, angle (taken modulo 2048).
    pub start: (i32, i32, i32),
    /// The speed the boat is moving at: one of the profile's speeds.
    pub speed: i32,
    /// The throttle mode: 0 stopped, 1 slow, 2 full, 3 astern, 4 ready.
    pub mode: i32,
    /// Ticks the boat keeps its throttle and heading before the plan may change them.
    pub hold_ticks: i32,
    /// The trimmed gust boosting the boat.
    pub gust: Gust,
    /// The rapids on the sea.
    pub rapids: Vec<RapidsPatch>,
    /// The rapids boost the boat starts with.
    pub rapids_boost: RapidsBoost,
    /// Stacks the rapids the boat is entering at the start give.
    pub entering: i32,
    /// What the fetid pools have left on the boat.
    pub fouling: Fouling,
    /// The objectives to pass within reach of in turn, one to four.
    pub objectives: Vec<Objective>,
    /// Whether the boat must stop within the last objective.
    pub stop: bool,
    /// The hull: half across and half along, in fine units.
    pub hull: (i32, i32),
    /// The families to keep out of, as a mask: bit `number - 1` of the families 1 to 13.
    pub avoided: u32,
    /// Tiles that cost extra to cross, `(x, y, plane)`.
    pub avoided_tiles: Vec<(i32, i32, i32)>,
    /// What the hull must not touch.
    pub obstacles: Obstacles,
}

/// What a plan cost to make (`SeaRoute.Stats`, without the clock).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlanStats {
    pub polls: i32,
    pub expansions: i32,
    pub hull_fits: i32,
    pub pushes: i32,
    pub peak_open: i32,
    pub tiles: i32,
    pub cost: i32,
    pub heuristic: i32,
}

/// A planned way: its poses a tick apart (empty when none was found), with the throttle and the speed at each, and the
/// tile it was planned to (`SeaRoute`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanOutput {
    /// Fine x, fine y and angle of each pose, the start first.
    pub poses: Vec<(i32, i32, i32)>,
    /// The throttle mode the boat is in at each pose.
    pub throttles: Vec<i32>,
    /// The speed the boat moves at into each pose.
    pub speeds: Vec<i32>,
    /// The last objective's tile.
    pub goal: (i32, i32, i32),
    /// What the plan cost.
    pub stats: PlanStats,
}

impl PlanOutput {
    /// Whether no way was found.
    pub fn is_empty(&self) -> bool {
        self.poses.is_empty()
    }
}

// ───────────────────────────────── the planner ─────────────────────────────────

/// A `SeaPlanner`: the rule and the profile it plans under, the area, lane and pools of a trial, and the line it keeps
/// between plans. A derived planner shares the kept line and the count of lines searched with the one it comes from, as
/// the Java derivations share their atomic references.
pub struct PlannerState {
    profile: BoatProfile,
    rule: HullRule,
    racing: bool,
    bounds: Option<SeaArea>,
    lane: HashSet<i64, Keys>,
    fetid: FetidWaters,
    kept_line: Arc<Mutex<Option<KeptLine>>>,
    sea_lines: Arc<AtomicI32>,
    speeds: Vec<i32>,
    zero_speed: usize,
    advance_x: Vec<[i32; 16]>,
    advance_y: Vec<[i32; 16]>,
    slack_ticks: Vec<i32>,
    most_axes_per_tick: i32,
}

/// `BoatKinematics.advanceX` and `advanceY` at each of the 16 compass points: how far a tick moves the boat along an axis,
/// as the server rounds it.
fn advances(speeds: &[i32], along_x: bool) -> Vec<[i32; 16]> {
    speeds
        .iter()
        .map(|&speed| {
            let mut row = [0; 16];
            for (heading, slot) in row.iter_mut().enumerate() {
                let angle = (heading as i32 * 128) & jmath::ANGLE_MASK;
                let trig = if along_x {
                    jmath::sin(angle)
                } else {
                    jmath::cos(angle)
                };
                let delta = f64::from(speed.wrapping_neg()) * trig;
                *slot = (jmath::round(delta / f64::from(MOVE_GRID)) as i32).wrapping_mul(MOVE_GRID);
            }
            row
        })
        .collect()
}

/// `SeaPlanner.tileKey`: a tile as 16 bits of x and 16 of y.
fn lane_key(x: i32, y: i32) -> i64 {
    i64::from(x & 0xFFFF) | (i64::from(y & 0xFFFF) << 16)
}

impl PlannerState {
    /// `new SeaPlanner(sea, graph, rule, profile)`: the planner of the sea under a rule, for a kind of boat.
    pub fn new(rule: HullRule, profile: BoatProfile) -> PlannerState {
        PlannerState::build(
            rule,
            profile,
            false,
            None,
            HashSet::default(),
            FetidWaters::default(),
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicI32::new(0)),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        rule: HullRule,
        profile: BoatProfile,
        racing: bool,
        bounds: Option<SeaArea>,
        lane: HashSet<i64, Keys>,
        fetid: FetidWaters,
        kept_line: Arc<Mutex<Option<KeptLine>>>,
        sea_lines: Arc<AtomicI32>,
    ) -> PlannerState {
        let speeds = profile.speeds();
        let slack_ticks = speeds
            .iter()
            .map(|&speed| {
                if speed < 0 {
                    3
                } else if speed == 0 || speed >= profile.full {
                    0
                } else if speed == profile.slow {
                    2
                } else {
                    1
                }
            })
            .collect();
        PlannerState {
            rule,
            racing,
            bounds,
            lane,
            fetid,
            kept_line,
            sea_lines,
            zero_speed: speeds.iter().position(|&speed| speed == 0).unwrap_or(0),
            advance_x: advances(&speeds, true),
            advance_y: advances(&speeds, false),
            slack_ticks,
            most_axes_per_tick: MOST_AXES_PER_TICK.wrapping_mul(profile.full) / FULL_SPEED,
            speeds,
            profile,
        }
    }

    /// The planner a plan derives for its call, in the order production derives it: `forProfile`, `forTrial`, `withLane`,
    /// `withFetid`, each only when given. The result shares this planner's kept line and count of lines searched.
    pub fn derive(
        &self,
        profile: Option<BoatProfile>,
        bounds: Option<SeaArea>,
        lane: Option<&[(i32, i32)]>,
        fetid: Option<&[(i32, i32)]>,
    ) -> PlannerState {
        PlannerState::build(
            self.rule,
            profile.unwrap_or(self.profile),
            self.racing || bounds.is_some(),
            bounds.or(self.bounds),
            lane.map_or_else(
                || self.lane.clone(),
                |tiles| tiles.iter().map(|&(x, y)| lane_key(x, y)).collect(),
            ),
            fetid.map_or_else(|| self.fetid.clone(), FetidWaters::new),
            Arc::clone(&self.kept_line),
            Arc::clone(&self.sea_lines),
        )
    }

    /// `SeaPlanner.seaLinesSearched`: how many times a line over the whole sea was searched, as a route through the
    /// web's corridor was not found.
    pub fn sea_lines_searched(&self) -> i32 {
        self.sea_lines.load(Ordering::SeqCst)
    }

    /// `SeaPlanner.profile`.
    pub fn profile(&self) -> BoatProfile {
        self.profile
    }

    /// `SeaPlanner.rule`.
    pub fn rule(&self) -> HullRule {
        self.rule
    }
}

/// The refusal of a plan with no objective, or more than a search keeps a field for.
fn objective_count(count: usize) -> JavaError {
    JavaError::illegal(format!(
        "there must be one to {MOST_OBJECTIVES} objectives, were {count}"
    ))
}

/// `SeaPlanner.planAhead` and what every other plan funnels into: plans from a pose through one to four objectives, over
/// the sea and the web, the best partial way when `anytime` and no full way is found.
pub fn plan_ahead<S: SeaLookup, G: GraphLookup>(
    state: &PlannerState,
    sea: &S,
    graph: &G,
    input: &PlanInput,
    anytime: bool,
) -> Result<PlanOutput, JavaError> {
    let hull = Hull::new(input.hull.0, input.hull.1)?;
    if input.objectives.is_empty() || input.objectives.len() > MOST_OBJECTIVES {
        return Err(objective_count(input.objectives.len()));
    }
    let rapids = Rapids::new(&input.rapids);
    search::plan_route(state, sea, graph, input, &hull, &rapids, anytime)
}

/// `SeaPlanner.clearOf`: whether a hull sailing poses a tick apart keeps off what lies in the way, tick by tick from
/// one of them, as a plan's search keeps it. (`SeaPlanner.clearOf` is static and reads no map, so this takes none; it is
/// not named `clear_of`, which is the seam export.)
pub fn clear_of_poses(
    hull: (i32, i32),
    poses: &[(i32, i32, i32)],
    from: i32,
    obstacles: &Obstacles,
) -> Result<bool, JavaError> {
    let hull = Hull::new(hull.0, hull.1)?;
    let Some(first) = usize::try_from(from)
        .ok()
        .filter(|&from| from < poses.len())
    else {
        return Err(JavaError::illegal(format!(
            "from must be the index of a pose, was {from} of {}",
            poses.len()
        )));
    };
    if obstacles.is_empty() {
        return Ok(true);
    }
    let start = poses[first];
    let barriers = search::Barriers::new(obstacles, &hull, &hull.tiles(start.0, start.1, start.2));
    for (index, pose) in poses.iter().enumerate().skip(first + 1) {
        if barriers.struck(
            pose.0,
            pose.1,
            pose.2 & jmath::ANGLE_MASK,
            (index - first) as i32,
        ) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `BoatHull.fits`: whether every cell of the hull the rule tests is water the rule allows, for a pivot at a fine position
/// facing an angle.
pub fn hull_fits<S: SeaLookup>(
    sea: &S,
    hull: (i32, i32),
    rule: HullRule,
    fine_x: i32,
    fine_y: i32,
    angle: i32,
) -> Result<bool, JavaError> {
    let hull = Hull::new(hull.0, hull.1)?;
    Ok(hull.fits(&Direct(sea), fine_x, fine_y, angle, &rule))
}

/// `BoatHull.offendingCells`: the cells (in units of 32 fine) the rule tests that are not water it allows, nearest the
/// stern first.
pub fn hull_offending<S: SeaLookup>(
    sea: &S,
    hull: (i32, i32),
    rule: HullRule,
    fine_x: i32,
    fine_y: i32,
    angle: i32,
) -> Result<Vec<(i32, i32)>, JavaError> {
    let hull = Hull::new(hull.0, hull.1)?;
    Ok(hull.offending_cells(&Direct(sea), fine_x, fine_y, angle, &rule))
}

/// `BoatHull.tiles`: the ground tiles any cell of the hull lies on, nearest the stern first, each once.
pub fn hull_tiles(
    hull: (i32, i32),
    fine_x: i32,
    fine_y: i32,
    angle: i32,
) -> Result<Vec<(i32, i32)>, JavaError> {
    let hull = Hull::new(hull.0, hull.1)?;
    Ok(hull.tiles(fine_x, fine_y, angle))
}

/// `BoatHull.sweptFits`: whether the hull fits at every sample of a move, 64 fine units apart, turning along the shortest
/// arc; the poses are fine x, fine y and angle.
pub fn hull_swept_fits<S: SeaLookup>(
    sea: &S,
    hull: (i32, i32),
    rule: HullRule,
    from: (i32, i32, i32),
    to: (i32, i32, i32),
) -> Result<bool, JavaError> {
    let hull = Hull::new(hull.0, hull.1)?;
    let normal = |pose: (i32, i32, i32)| (pose.0, pose.1, pose.2 & jmath::ANGLE_MASK);
    Ok(hull.swept_fits(&Direct(sea), normal(from), normal(to), &rule))
}

/// `BoatHull.clearanceToFit`: the least clearance a pivot's tile can have for the hull to be sure to fit at any pose on
/// it.
pub fn hull_clearance_to_fit(hull: (i32, i32)) -> Result<i32, JavaError> {
    Ok(Hull::new(hull.0, hull.1)?.clearance_to_fit())
}

// ───────────────────────────────── seam exports ─────────────────────────────────

/// The bundled sea map and web, read once.
#[cfg(feature = "fixtures")]
fn bundled() -> Result<
    (
        &'static fixtures::BundledSea,
        &'static fixtures::BundledGraph,
    ),
    String,
> {
    fixtures::bundled()
}

#[cfg(not(feature = "fixtures"))]
fn bundled() -> Result<(&'static NoFixtures, &'static NoFixtures), String> {
    Err(
        "the seam exports need the `fixtures` feature, which embeds the bundled sea map and web"
            .to_owned(),
    )
}

/// Stands where the bundled sea would be when the crate is built without its fixtures.
#[cfg(not(feature = "fixtures"))]
struct NoFixtures;

#[cfg(not(feature = "fixtures"))]
impl SeaLookup for NoFixtures {
    fn info(&self, _: i32, _: i32) -> u8 {
        0
    }

    fn cells(&self, _: i32, _: i32) -> u16 {
        0
    }
}

#[cfg(not(feature = "fixtures"))]
impl GraphLookup for NoFixtures {
    fn nearest_node(&self, _: i32, _: i32, _: i32, _: i32) -> i32 {
        -1
    }

    fn path(&self, _: i32, _: i32, _: u32) -> Vec<i32> {
        Vec::new()
    }
}

/// Port of `plan` (`api/src/main/java/com/tonic/seams/SeaPlannerSeam.java:104`).
pub fn plan(scenario_json: String) -> Result<String, String> {
    let (sea, graph) = bundled()?;
    Ok(seam::plan(&scenario_json, sea, graph))
}

/// Port of `clearOf` (`api/src/main/java/com/tonic/seams/SeaPlannerSeam.java:121`).
pub fn clear_of(scenario_json: String) -> Result<String, String> {
    Ok(seam::clear_of(&scenario_json))
}

/// Port of `hull` (`api/src/main/java/com/tonic/seams/SeaPlannerSeam.java:144`).
pub fn hull(scenario_json: String) -> Result<String, String> {
    let (sea, _) = bundled()?;
    Ok(seam::hull(&scenario_json, sea))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Open sea (family 1, the clearance of deep water, every sub-cell water) on a square of tiles with land all round it:
    /// all a host's map has to answer for the planner to sail it.
    struct Lake {
        low: i32,
        high: i32,
    }

    impl Lake {
        fn holds(&self, x: i32, y: i32) -> bool {
            (self.low..=self.high).contains(&x) && (self.low..=self.high).contains(&y)
        }
    }

    impl SeaLookup for Lake {
        fn info(&self, x: i32, y: i32) -> u8 {
            if self.holds(x, y) { 7 << 5 | 1 } else { 0 }
        }

        fn cells(&self, x: i32, y: i32) -> u16 {
            if self.holds(x, y) { 0xFFFF } else { 0 }
        }
    }

    /// A web with no node in it: every line the planner asks of it comes back empty.
    struct Webless;

    impl GraphLookup for Webless {
        fn nearest_node(&self, _: i32, _: i32, _: i32, _: i32) -> i32 {
            -1
        }

        fn path(&self, _: i32, _: i32, _: u32) -> Vec<i32> {
            Vec::new()
        }
    }

    const LAKE: Lake = Lake {
        low: 1000,
        high: 1040,
    };

    fn sailing_to(goal: (i32, i32)) -> PlanInput {
        PlanInput {
            start: (1005 * 128 + 64, 1020 * 128 + 64, 12 * 128),
            speed: 0,
            mode: 2,
            hold_ticks: 0,
            gust: Gust::NONE,
            rapids: Vec::new(),
            rapids_boost: RapidsBoost::NONE,
            entering: 0,
            fouling: Fouling::NONE,
            objectives: vec![Objective::new((goal.0, goal.1, 0), 1, false, false).unwrap()],
            stop: true,
            hull: (192, 320),
            avoided: 0,
            avoided_tiles: Vec::new(),
            obstacles: Obstacles::default(),
        }
    }

    #[test]
    fn a_boat_plans_its_way_across_a_sea_the_host_describes() {
        let state = PlannerState::new(HullRule::CALIBRATED, BoatProfile::RAFT);
        let input = sailing_to((1030, 1020));
        let way = plan_ahead(&state, &LAKE, &Webless, &input, false).unwrap();
        assert!(!way.is_empty());
        assert_eq!(way.poses[0], input.start);
        assert_eq!(way.goal, (1030, 1020, 0));
        assert_eq!(way.throttles.len(), way.poses.len());
        assert_eq!(way.speeds.len(), way.poses.len());
        let speeds = BoatProfile::RAFT.speeds();
        assert!(way.speeds.iter().all(|speed| speeds.contains(speed)));
        for pose in &way.poses {
            assert!(
                LAKE.holds(pose.0 >> 7, pose.1 >> 7),
                "left the lake at {pose:?}"
            );
        }
        for pair in way.poses.windows(2) {
            let step = (pair[1].0 - pair[0].0)
                .abs()
                .max((pair[1].1 - pair[0].1).abs());
            assert!(
                step <= FULL_SPEED + MOVE_GRID,
                "a tick moved {step} fine units"
            );
        }
        let end = way.poses[way.poses.len() - 1];
        assert!((end.0 >> 7).abs_diff(1030).max((end.1 >> 7).abs_diff(1020)) <= 1);
        assert!(way.stats.polls > 0 && way.stats.cost > 0, "{:?}", way.stats);
    }

    #[test]
    fn a_goal_on_land_or_a_plan_with_no_objective_ends_without_searching() {
        let state = PlannerState::new(HullRule::CALIBRATED, BoatProfile::RAFT);
        let land = plan_ahead(&state, &LAKE, &Webless, &sailing_to((1060, 1020)), false).unwrap();
        assert!(land.is_empty());
        assert_eq!(land.stats, PlanStats::default());
        let mut none = sailing_to((1030, 1020));
        none.objectives.clear();
        let refused = plan_ahead(&state, &LAKE, &Webless, &none, false).unwrap_err();
        assert_eq!(refused.class, ILLEGAL_ARGUMENT);
        assert_eq!(
            refused.message.as_deref(),
            Some("there must be one to 4 objectives, were 0")
        );
    }

    #[test]
    fn the_constructors_refuse_as_the_java_ones_do() {
        fn message<T>(made: Result<T, JavaError>) -> String {
            let error = made.err().expect("refused");
            assert_eq!(error.class, ILLEGAL_ARGUMENT);
            error.message.expect("a message")
        }
        assert_eq!(
            message(BoatProfile::new(0, 64, 64, 192)),
            "speeds must be positive, were 0, 64, 64"
        );
        assert_eq!(
            message(BoatProfile::new(192, 100, 64, 192)),
            "speeds must be whole ramps with slow at most full, were 192, 100, 64"
        );
        assert_eq!(
            message(BoatProfile::new(192, 64, 64, 128)),
            "speedCap cannot be below full speed 192, was 128"
        );
        assert_eq!(
            message(BoatProfile::new(1024, 64, 64, 1024)),
            "a boat can move at most 16 speeds, full 1024 by 64 capped at 1024 is more"
        );
        assert_eq!(
            message(HullRule::new(true, true, true, -1)),
            "inset cannot be negative"
        );
        assert_eq!(
            message(SeaArea::new(5, 0, 4, 9)),
            "the edges must not cross, were x 5 to 4 and y 0 to 9"
        );
        assert_eq!(
            message(Objective::new((1, 2, 0), 0, false, false)),
            "reach must be at least 1, was 0"
        );
        assert_eq!(
            message(Objective::new((1, 2, 0), 2, true, true)),
            "a swept objective is reckoned from the pivot"
        );
        assert_eq!(
            message(Gust::new(0, -1, 0)),
            "from, moves and immune cannot be negative, were 0, -1 and 0"
        );
        assert_eq!(
            message(RapidsPatch::new(1, 2, 3, 0, 1)),
            "sizes must be positive and stacks 1 to 3, were 3x0 and 1"
        );
        assert_eq!(
            message(RapidsBoost::new(16, 0)),
            "stacks must be 0 to 15 and clock 0 to 14, were 16 and 0"
        );
        assert_eq!(
            message(Fouling::new(7, false)),
            "moves must be 0 to 6, was 7"
        );
        assert_eq!(
            message(hull_clearance_to_fit((0, 5))),
            "halfAcross must be positive"
        );
        assert_eq!(
            message(hull_tiles((5, 0), 0, 0, 0)),
            "halfAlong must be positive"
        );
        assert_eq!(
            message(clear_of_poses(
                (192, 320),
                &[(0, 0, 0)],
                1,
                &Obstacles::default()
            )),
            "from must be the index of a pose, was 1 of 1"
        );
    }

    #[test]
    fn an_error_reads_as_its_message_or_else_its_class() {
        let thrown = JavaError::illegal("inset cannot be negative");
        assert_eq!(thrown.to_string(), "inset cannot be negative");
        let bare = JavaError {
            class: "java.lang.ArithmeticException",
            message: None,
        };
        assert_eq!(bare.to_string(), "java.lang.ArithmeticException");
    }

    #[test]
    fn a_derived_planner_keeps_what_it_was_given_and_the_rest_of_its_parent() {
        let parent = PlannerState::new(HullRule::STRICT, BoatProfile::RAFT);
        let upgraded = BoatProfile::new(256, 64, 64, 384).unwrap();
        let area = SeaArea::new(1, 2, 3, 4).unwrap();
        let child = parent.derive(Some(upgraded), Some(area), Some(&[(5, 6)]), None);
        assert_eq!(child.profile(), upgraded);
        assert_eq!(child.rule(), HullRule::STRICT);
        assert!(child.racing && child.bounds == Some(area));
        assert!(child.lane.contains(&lane_key(5, 6)));
        let grandchild = child.derive(None, None, None, None);
        assert_eq!(grandchild.profile(), upgraded);
        assert!(grandchild.racing && grandchild.bounds == Some(area));
        assert_eq!(grandchild.lane, child.lane);
        assert!(!parent.racing && parent.lane.is_empty());
    }

    #[test]
    fn the_planner_and_what_it_takes_and_gives_cross_threads() {
        // A host calls from any thread, and derived planners share their parent's kept line and counter between threads.
        fn shared<T: Send + Sync>() {}
        shared::<PlannerState>();
        shared::<PlanInput>();
        shared::<PlanOutput>();
        shared::<JavaError>();
    }
}

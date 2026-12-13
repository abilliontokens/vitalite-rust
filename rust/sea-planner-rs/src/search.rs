//! The planner (`SeaPlanner`): one plan's A* over the states of a boat on the sea (`Search`), the line over the whole
//! sea it falls back on (`SeaLine`), what the hull may cross (`Passage`), what it must not touch (`Barriers`), and the
//! chain of attempts a plan makes (`plan_route`). Integers are Java's `int`s and `long`s with their wrapping; the search
//! is expression for expression the original, because its order of work is the answer.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;

use super::boat::{CELL, Hull, SeaView, TILE_SHIFT};
use super::grid::{Corridor, Heap, Keys, NO_SLOT, Nodes, SeaGrid, UNKNOWN_COST};
use super::jmath::{self, ANGLE_MASK, TURN};
use super::sin_table::STEP_HEADINGS;
use super::{
    GraphLookup, JavaError, Objective, Obstacles, PlanInput, PlanOutput, PlanStats, PlannerState,
    RapidsBoost, SeaLookup,
};

/// The nodes a search's tables start with.
pub(super) const FIRST_NODES: usize = 1 << 16;
const FIRST_TILES: usize = 1 << 12;
const MOST_ITERATIONS: i32 = 2_000_000;
const MOST_AHEAD_ITERATIONS: i32 = 200_000;
const FINISH_WITHIN: i32 = 8;
const TIGHT_CLEARANCE: i32 = 2;
const WEIGHT: f64 = 1.25;
const POOLED_WEIGHT: f64 = 1.0;
const TICK_COST: i32 = 10;
const CLICK_COST: i32 = 1;
const TURN_COST: i32 = 5;
const HELM_CLICK_COST: i32 = 40;
const MOST_GROUNDED_RUN: i32 = 4;
const GROUNDED_CELL_COST: i32 = 100;
const RACING_COST: i32 = 30;
const OUT_OF_BOUNDS_COST: i32 = 400;
const ASTERN_COST: i32 = 20;
const STOPPED_COST: i32 = 5;
const HAZARD_COST: i32 = 400;
const HAZARD_REACH: i32 = 4;
const AVOIDED_TILE_COST: i32 = 100;
const OFF_LANE_COST: i32 = 1;
const IMPASSABLE: i32 = -1;
const CLEARANCE_MULTIPLIER: [i32; 8] = [50, 25, 12, 6, 3, 1, 1, 1];
const FIELD_SCALE: i32 = 3;
const POOL_FIELD_COST: i32 = 30;
const POOL_CONTACT_COST: i32 = HELM_CLICK_COST;
/// `FIELD_MOVES`: the tile steps of the field a search is guided by, each with its length in ticks.
const FIELD_MOVES: [[i32; 3]; 16] = [
    [1, 0, 2],
    [0, 1, 2],
    [-1, 0, 2],
    [0, -1, 2],
    [1, 1, 3],
    [1, -1, 3],
    [-1, 1, 3],
    [-1, -1, 3],
    [1, 3, 6],
    [1, -3, 6],
    [-1, 3, 6],
    [-1, -3, 6],
    [3, 1, 6],
    [3, -1, 6],
    [-3, 1, 6],
    [-3, -1, 6],
];
const GRID_SHIFT: i32 = 5;
const HALF_TILE: i32 = 64;
const CELL_BITS: i32 = 17;
const CELL_MASK: i64 = (1 << CELL_BITS) - 1;
const POINTS: i32 = 16;
const STEP: i32 = TURN / POINTS;
const HEADING_BITS: i32 = 4;
const SPEED_BITS: i32 = 4;
const MODE_BITS: i32 = 3;
const STACK_BITS: i32 = 4;
const CLOCK_BITS: i32 = 5;
const MODE_SHIFT: i32 = 2 * CELL_BITS + HEADING_BITS + SPEED_BITS;
const STACK_SHIFT: i32 = MODE_SHIFT + MODE_BITS;
const CLOCK_SHIFT: i32 = STACK_SHIFT + STACK_BITS;
const OBJECTIVE_BITS: i32 = 2;
const OBJECTIVE_SHIFT: i32 = CLOCK_SHIFT + CLOCK_BITS;
const FOUL_BITS: i32 = 3;
const FOUL_SHIFT: i32 = OBJECTIVE_SHIFT + OBJECTIVE_BITS;
const CONTACT_SHIFT: i32 = FOUL_SHIFT + FOUL_BITS;
const WITHIN_LAST_SHIFT: i32 = CONTACT_SHIFT + 1;
const COORDINATE_BITS: i32 = 16;
const COORDINATE_MASK: i32 = (1 << COORDINATE_BITS) - 1;
const NO_NODE: i32 = -1;
/// `POSES_PER_TILE`: the cells of a tile times the headings.
const POSES_PER_TILE: i32 = 4 * 4 * POINTS;
const FIT_UNKNOWN: u8 = 0;
const FIT_YES: u8 = 1;
const FIT_NO: u8 = 2;
const TICK_REACH: i32 = 2;
const SURE_FLOOD_AFTER_POLLS: i32 = 1_000_000;
/// The entries a search's table of the best costs at its poses may have: Java gives it an `int[]` that doubles, and a JVM
/// at the heap a client runs with (a quarter of the machine's memory, a few gigabytes) cannot allocate one of 2^30
/// entries (4 GiB, the one it grows from still alive): `Arrays.copyOf` ends in an `OutOfMemoryError`. Nothing recorded sees
/// it, as the heap decides where Java gives up (above ten gigabytes it runs on to the `NegativeArraySizeException` that
/// the next doubling overflows to); here it is the point where the plan stops rather than takes the machine's memory.
const MOST_BESTS: i32 = 1 << 30;
const PLAIN_SLACK: i32 = 1;
const WIDER_SLACK: i32 = 3;
const LINE_STRAIGHT: i32 = 10;
const LINE_DIAGONAL: i32 = 14;
const LINE_SPACING: usize = 16;
const LINE_NODE_BITS: i32 = 22;
const LINE_HEURISTIC_BITS: i32 = 20;
const LINE_NODE_MASK: i64 = (1 << LINE_NODE_BITS) - 1;
const LINE_MOST_NODES: i32 = 1 << LINE_NODE_BITS;
const CELLS_PER_TILE: i32 = 1 << (TILE_SHIFT - GRID_SHIFT);
/// How far either side of the web's line the local search may stray, in tiles (`SeaPlanner.CORRIDOR`).
const CORRIDOR: i32 = 20;
/// How far either side of a line found over the sea the search may stray (`SeaPlanner.LINE_CORRIDOR`).
const LINE_CORRIDOR: i32 = 40;
/// How far from a tile the nearest web node may be (`SeaPlanner.NODE_RADIUS`).
const NODE_RADIUS: i32 = 100;

/// The throttle modes by index: `REVERSE`, `STOPPED`, `SLOW`, `FULL`, `READY` (the indices 0 to 4 of the tables below).
pub(super) const MODES: [i32; 5] = [3, 0, 1, 2, 4];
/// The modes one click from each mode, by index (`REACHABLE`).
const REACHABLE: [&[usize]; 5] = [&[0, 1], &[1, 2, 0], &[2, 3, 1], &[3, 2, 1], &[3, 0]];
/// The one mode a click nearer full sail from each mode (`TOWARD_FULL_ONLY`).
const TOWARD_FULL_ONLY: [&[usize]; 5] = [&[1], &[2], &[3], &[3], &[3]];

type Pt = (i32, i32);

/// `SeaPlanner.tileKey`: a tile as 16 bits of x and 16 of y, what does not fit wrapping.
fn tile_key(x: i32, y: i32) -> i64 {
    i64::from(x & COORDINATE_MASK) | (i64::from(y & COORDINATE_MASK) << COORDINATE_BITS)
}

/// `Compass.bearingOf`: the bearing at the centre of a compass point.
fn bearing_of(heading: i32) -> i32 {
    (heading * STEP) & ANGLE_MASK
}

/// `Compass.of`: the compass point nearest a bearing.
fn heading_of(bearing: i32) -> i32 {
    ((bearing + STEP / 2) & ANGLE_MASK) / STEP
}

fn pose_key(fine_x: i32, fine_y: i32, heading: i32) -> i64 {
    (i64::from(fine_x >> GRID_SHIFT) & CELL_MASK)
        | ((i64::from(fine_y >> GRID_SHIFT) & CELL_MASK) << CELL_BITS)
        | (i64::from(heading) << (2 * CELL_BITS))
}

/// A packed rapids boost: stacks in the high bits, the clock in the low byte.
fn boost_packed(stacks: i32, clock: i32) -> i32 {
    (stacks << 8) | clock
}

#[allow(clippy::too_many_arguments)]
fn state_key(
    fine_x: i32,
    fine_y: i32,
    heading: i32,
    speed_index: usize,
    mode_index: usize,
    boost: i32,
    objective: usize,
    fouling: i32,
    within_last: bool,
) -> i64 {
    pose_key(fine_x, fine_y, heading)
        | (speed_index as i64) << (2 * CELL_BITS + HEADING_BITS)
        | (mode_index as i64) << MODE_SHIFT
        | i64::from((boost as u32 >> 8) as i32) << STACK_SHIFT
        | i64::from(boost & 0xff) << CLOCK_SHIFT
        | (objective as i64) << OBJECTIVE_SHIFT
        | i64::from(fouling) << FOUL_SHIFT
        | if within_last {
            1 << WITHIN_LAST_SHIFT
        } else {
            0
        }
}

fn state_within_last(key: i64) -> bool {
    (key >> WITHIN_LAST_SHIFT) & 1 != 0
}

fn state_foul_moves(key: i64) -> i32 {
    ((key >> FOUL_SHIFT) as i32) & ((1 << FOUL_BITS) - 1)
}

fn state_contact(key: i64) -> bool {
    (key >> CONTACT_SHIFT) & 1 != 0
}

fn state_fine_x(key: i64) -> i32 {
    ((key & CELL_MASK) as i32) << GRID_SHIFT
}

fn state_fine_y(key: i64) -> i32 {
    (((key >> CELL_BITS) & CELL_MASK) as i32) << GRID_SHIFT
}

fn state_heading(key: i64) -> i32 {
    ((key >> (2 * CELL_BITS)) as i32) & ((1 << HEADING_BITS) - 1)
}

fn state_speed(key: i64) -> usize {
    (((key >> (2 * CELL_BITS + HEADING_BITS)) as i32) & ((1 << SPEED_BITS) - 1)) as usize
}

fn state_mode(key: i64) -> usize {
    (((key >> MODE_SHIFT) as i32) & ((1 << MODE_BITS) - 1)) as usize
}

fn state_clock(key: i64) -> i32 {
    ((key >> CLOCK_SHIFT) as i32) & ((1 << CLOCK_BITS) - 1)
}

fn state_stacks(key: i64) -> i32 {
    ((key >> STACK_SHIFT) as i32) & ((1 << STACK_BITS) - 1)
}

fn state_objective(key: i64) -> usize {
    (((key >> OBJECTIVE_SHIFT) as i32) & ((1 << OBJECTIVE_BITS) - 1)) as usize
}

/// `SeaPlanner.fouling`: a state's fouling as the key holds it.
fn fouling_packed(moves: i32, contact: bool) -> i32 {
    moves | if contact { 1 << FOUL_BITS } else { 0 }
}

/// `entry(f, node)`: a queue entry, the cost in the high half and the node (sign extended) in the low.
fn entry(f: i64, node: i32) -> i64 {
    (f << 32) | i64::from(node)
}

/// Whether a mode drives the boat ahead under sail.
fn sails_set(mode_index: usize) -> bool {
    MODES[mode_index] == 1 || MODES[mode_index] == 2
}

/// `WaterFamily` numbers in a hazard mask: bit `number - 1` for the numbers 1 to 12.
fn is_hazard(hazards: u16, family: u8) -> bool {
    (1..=13).contains(&family) && hazards & (1 << (family - 1)) != 0
}

/// `SeaPlanner.hazards`: the avoided families but NONE and INLAND, as a mask of numbers 1 to 12.
pub(super) fn hazards_of(avoided: u32) -> u16 {
    (avoided & 0x0FFF) as u16
}

// ───────────────────────────────── what the plan is given ─────────────────────────────────

/// The fetid pools' tiles (`FetidWaters`).
#[derive(Clone, Default)]
pub(super) struct FetidWaters {
    tiles: HashSet<(i32, i32), Keys>,
}

impl FetidWaters {
    pub(super) fn new(tiles: &[Pt]) -> FetidWaters {
        FetidWaters {
            tiles: tiles.iter().copied().collect(),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    pub(super) fn at(&self, x: i32, y: i32) -> bool {
        self.tiles.contains(&(x, y))
    }

    /// `FetidWaters.holds`: whether the boat's pivot or the point 128 fine ahead of it is on a pool.
    fn holds(&self, fine_x: i32, fine_y: i32, angle: i32) -> bool {
        if self.tiles.is_empty() {
            return false;
        }
        let turned = angle & ANGLE_MASK;
        let ahead_x = jmath::round(-jmath::sin(turned) * 128.0) as i32;
        let ahead_y = jmath::round(-jmath::cos(turned) * 128.0) as i32;
        self.at(fine_x >> 7, fine_y >> 7)
            || self.at(
                fine_x.wrapping_add(ahead_x) >> 7,
                fine_y.wrapping_add(ahead_y) >> 7,
            )
    }
}

/// The rapids by tile (`Rapids`): the patch on a tile, packed with the stacks it gives.
pub(super) struct Rapids {
    tiles: HashMap<(i32, i32), i32, Keys>,
}

const RAPIDS_STACK_BITS: i32 = 2;
const RAPIDS_STACK_MASK: i32 = (1 << RAPIDS_STACK_BITS) - 1;

impl Rapids {
    pub(super) fn new(patches: &[super::RapidsPatch]) -> Rapids {
        let mut tiles = HashMap::default();
        for (index, patch) in patches.iter().enumerate() {
            for dx in 0..patch.size_x {
                for dy in 0..patch.size_y {
                    tiles.insert(
                        (patch.x.wrapping_add(dx), patch.y.wrapping_add(dy)),
                        ((index as i32 + 1) << RAPIDS_STACK_BITS) | patch.stacks,
                    );
                }
            }
        }
        Rapids { tiles }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    /// The patch on the tile, packed with the stacks it gives, 0 when it has none.
    pub(super) fn at(&self, x: i32, y: i32) -> i32 {
        self.tiles.get(&(x, y)).copied().unwrap_or(0)
    }

    /// `Rapids.entered`: the stacks the patch entered gives, 0 when it entered none.
    pub(super) fn entered(here: i32, before: i32) -> i32 {
        let patch_of = |packed: i32| ((packed as u32) >> RAPIDS_STACK_BITS) as i32;
        if here != 0 && patch_of(here) != patch_of(before) {
            here & RAPIDS_STACK_MASK
        } else {
            0
        }
    }
}

/// `RapidsBoost.next`: the boost a tick on, packed.
fn boost_next(stacks: i32, clock: i32, entered: i32) -> i32 {
    const MOST_STACKS: i32 = 15;
    const HELD_TICKS: i32 = 15;
    const DECAY_TICKS: i32 = 4;
    const DECAY_STACKS: i32 = 2;
    if entered > 0 {
        return boost_packed(
            MOST_STACKS.min(stacks.wrapping_add(if stacks == 0 { entered } else { 1 })),
            0,
        );
    }
    if stacks == 0 {
        return 0;
    }
    if clock + 1 < HELD_TICKS {
        return boost_packed(stacks, clock + 1);
    }
    let left = 0.max(stacks - DECAY_STACKS);
    if left == 0 {
        0
    } else {
        boost_packed(left, HELD_TICKS - DECAY_TICKS)
    }
}

// ───────────────────────────────── what a plan may not touch ─────────────────────────────────

/// What a hull must not touch, keyed by tile, tested against the hull at a pose some ticks from the start.
pub(super) struct Barriers {
    across: i32,
    along: i32,
    always: HashSet<i64, Keys>,
    by_tick: Vec<HashSet<i64, Keys>>,
    start_covered: HashSet<i64, Keys>,
    obstacle_reach: i32,
}

impl Barriers {
    pub(super) fn new(obstacles: &Obstacles, hull: &Hull, start_covered: &[Pt]) -> Barriers {
        let keys_of = |tiles: &[(i32, i32, i32)]| -> HashSet<i64, Keys> {
            tiles
                .iter()
                .filter(|tile| tile.2 == 0)
                .map(|tile| tile_key(tile.0, tile.1))
                .collect()
        };
        Barriers {
            across: hull.across(),
            along: hull.along(),
            always: keys_of(&obstacles.always),
            by_tick: obstacles.by_tick.iter().map(|tick| keys_of(tick)).collect(),
            start_covered: start_covered
                .iter()
                .map(|tile| tile_key(tile.0, tile.1))
                .collect(),
            obstacle_reach: (hull.across().max(hull.along()))
                .wrapping_add(HALF_TILE)
                .wrapping_add(1 << TILE_SHIFT)
                .wrapping_sub(1)
                >> TILE_SHIFT,
        }
    }

    /// Whether the hull at a pose a number of ticks from the start would touch something in the way then.
    pub(super) fn struck(&self, fine_x: i32, fine_y: i32, angle: i32, tick: i32) -> bool {
        let then = usize::try_from(tick)
            .ok()
            .and_then(|tick| self.by_tick.get(tick))
            .filter(|keys| !keys.is_empty());
        if then.is_none() && self.always.is_empty() {
            return false;
        }
        let (sin, cos) = (jmath::sin(angle), jmath::cos(angle));
        let pivot_x = fine_x >> TILE_SHIFT;
        let pivot_y = fine_y >> TILE_SHIFT;
        for x in
            pivot_x.wrapping_sub(self.obstacle_reach)..=pivot_x.wrapping_add(self.obstacle_reach)
        {
            for y in pivot_y.wrapping_sub(self.obstacle_reach)
                ..=pivot_y.wrapping_add(self.obstacle_reach)
            {
                let key = tile_key(x, y);
                let barred =
                    self.always.contains(&key) || then.is_some_and(|keys| keys.contains(&key));
                if self.start_covered.contains(&key) || !barred {
                    continue;
                }
                if self.covers_tile(x, y, fine_x, fine_y, sin, cos) {
                    return true;
                }
            }
        }
        false
    }

    /// Whether any cell of the hull at a pose lies on a tile, cell by cell as the hull's own tiles are reckoned.
    fn covers_tile(
        &self,
        tile_x: i32,
        tile_y: i32,
        fine_x: i32,
        fine_y: i32,
        sin: f64,
        cos: f64,
    ) -> bool {
        for cell_x in 0..CELLS_PER_TILE {
            for cell_y in 0..CELLS_PER_TILE {
                let rx = f64::from(
                    (tile_x << TILE_SHIFT)
                        .wrapping_add(cell_x * CELL)
                        .wrapping_add(CELL / 2)
                        .wrapping_sub(fine_x),
                );
                let ry = f64::from(
                    (tile_y << TILE_SHIFT)
                        .wrapping_add(cell_y * CELL)
                        .wrapping_add(CELL / 2)
                        .wrapping_sub(fine_y),
                );
                if (-rx * sin - ry * cos).abs() <= f64::from(self.along)
                    && (rx * cos - ry * sin).abs() <= f64::from(self.across)
                {
                    return true;
                }
            }
        }
        false
    }
}

// ───────────────────────────────── what the hull may cross ─────────────────────────────────

/// What the hull may cross apart from any corridor (`SeaPlanner.Passage`).
struct Passage {
    hazards: u16,
    avoided_keys: HashSet<i64, Keys>,
    fits_by_heading: HashMap<i64, i32, Keys>,
    sure_clearance: i32,
    inscribed: i32,
}

impl Passage {
    fn new(
        state: &PlannerState,
        hull: &Hull,
        hazards: u16,
        avoided_tiles: &[(i32, i32, i32)],
    ) -> Passage {
        Passage {
            hazards,
            avoided_keys: avoided_tiles
                .iter()
                .filter(|tile| tile.2 == 0)
                .map(|tile| tile_key(tile.0, tile.1))
                .collect(),
            fits_by_heading: HashMap::with_capacity_and_hasher(FIRST_TILES, Keys::default()),
            sure_clearance: hull.clearance_to_fit(),
            inscribed: hull
                .across()
                .min(hull.along())
                .wrapping_sub(state.rule.inset)
                .wrapping_sub(CELL),
        }
    }

    /// What a water tile costs to cross apart from its clearance, impassable next to a hazard.
    fn water_cost<S: SeaLookup>(
        &self,
        state: &PlannerState,
        grid: &SeaGrid<S>,
        x: i32,
        y: i32,
    ) -> i32 {
        let in_bounds = state
            .bounds
            .as_ref()
            .is_none_or(|bounds| bounds.contains(x, y));
        let key = tile_key(x, y);
        let cost = (if self.avoided_keys.contains(&key) {
            AVOIDED_TILE_COST
        } else {
            0
        }) + (if in_bounds { 0 } else { OUT_OF_BOUNDS_COST })
            + (if in_bounds && !state.lane.is_empty() && !state.lane.contains(&key) {
                OFF_LANE_COST
            } else {
                0
            });
        if self.hazards == 0 {
            return cost;
        }
        let distance = self.hazard_distance(grid, x, y);
        if distance == 0 {
            return IMPASSABLE;
        }
        if distance > HAZARD_REACH {
            cost
        } else {
            cost + (HAZARD_COST >> distance)
        }
    }

    fn hazard_distance<S: SeaLookup>(&self, grid: &SeaGrid<S>, x: i32, y: i32) -> i32 {
        for ring in 0..=HAZARD_REACH {
            for dx in -ring..=ring {
                for dy in -ring..=ring {
                    if (dx.abs() == ring || dy.abs() == ring)
                        && is_hazard(
                            self.hazards,
                            grid.family(x.wrapping_add(dx), y.wrapping_add(dy)),
                        )
                    {
                        return ring;
                    }
                }
            }
        }
        HAZARD_REACH + 1
    }

    /// Whether the hull fits at a tile's centre facing a compass point.
    fn fits_facing<S: SeaLookup>(
        &mut self,
        state: &PlannerState,
        grid: &SeaGrid<S>,
        hull: &Hull,
        tile_x: i32,
        tile_y: i32,
        heading: i32,
    ) -> bool {
        if grid.clearance(tile_x, tile_y) >= self.sure_clearance {
            return true;
        }
        let key = tile_key(tile_x, tile_y);
        let mut known = self.fits_by_heading.get(&key).copied().unwrap_or(0);
        let asked = 1 << heading;
        if known & asked == 0 {
            let fits = hull.fits(
                grid,
                (tile_x << TILE_SHIFT).wrapping_add(HALF_TILE),
                (tile_y << TILE_SHIFT).wrapping_add(HALF_TILE),
                bearing_of(heading),
                &state.rule,
            );
            known |= asked | if fits { asked << POINTS } else { 0 };
            self.fits_by_heading.insert(key, known);
        }
        known & (asked << POINTS) != 0
    }

    /// Whether a pivot cell has water at itself and a cell short of the hull's disc out along both axes.
    fn might_fit<S: SeaLookup>(&self, grid: &SeaGrid<S>, fine_x: i32, fine_y: i32) -> bool {
        let inscribed = self.inscribed;
        inscribed <= 0
            || grid.water_at(fine_x, fine_y)
                && grid.water_at(fine_x.wrapping_sub(inscribed), fine_y)
                && grid.water_at(fine_x.wrapping_add(inscribed), fine_y)
                && grid.water_at(fine_x, fine_y.wrapping_sub(inscribed))
                && grid.water_at(fine_x, fine_y.wrapping_add(inscribed))
    }
}

// ───────────────────────────────── the line over the whole sea ─────────────────────────────────

/// A line for the corridor found over the whole sea when the web's leads through water the hull cannot pass.
struct SeaLine<'a, S: SeaLookup> {
    state: &'a PlannerState,
    hull: &'a Hull,
    grid: SeaGrid<'a, S>,
    passage: Passage,
    nodes: Nodes,
    open: Heap,
    goal: Pt,
}

impl<'a, S: SeaLookup> SeaLine<'a, S> {
    fn new(
        state: &'a PlannerState,
        sea: &'a S,
        hull: &'a Hull,
        hazards: u16,
        avoided_tiles: &[(i32, i32, i32)],
        goal: Pt,
    ) -> Self {
        SeaLine {
            state,
            hull,
            grid: SeaGrid::new(sea),
            passage: Passage::new(state, hull, hazards, avoided_tiles),
            nodes: Nodes::new(FIRST_NODES),
            open: Heap::whole(),
            goal,
        }
    }

    /// Finds the line from a tile to within a tile of the goal, empty when the sea holds none or is too wide to search.
    fn find(&mut self, from: Pt) -> Vec<Pt> {
        let first = self.node(from.0, from.1);
        self.nodes.costs[first as usize] = 0;
        let remaining = self.remaining(from.0, from.1);
        self.open
            .enqueue(line_entry(i64::from(remaining), remaining, first));
        while !self.open.is_empty() && self.nodes.count() < LINE_MOST_NODES {
            let node = (self.open.dequeue() & LINE_NODE_MASK) as i32;
            if self.nodes.closed[node as usize] {
                continue;
            }
            self.nodes.closed[node as usize] = true;
            let key = self.nodes.keys[node as usize];
            let x = (key & i64::from(COORDINATE_MASK)) as i32;
            let y = ((key >> COORDINATE_BITS) & i64::from(COORDINATE_MASK)) as i32;
            if x.wrapping_sub(self.goal.0)
                .wrapping_abs()
                .max(y.wrapping_sub(self.goal.1).wrapping_abs())
                <= 1
            {
                return self.unwind(from, node);
            }
            let cost = self.nodes.costs[node as usize];
            for dx in -1..=1 {
                for dy in -1..=1 {
                    let next_x = x + dx;
                    let next_y = y + dy;
                    let tile_cost = if (dx | dy) == 0 {
                        IMPASSABLE
                    } else {
                        self.tile_cost(next_x, next_y)
                    };
                    if tile_cost == IMPASSABLE
                        || !self.passage.fits_facing(
                            self.state,
                            &self.grid,
                            self.hull,
                            next_x,
                            next_y,
                            STEP_HEADINGS[(dx + TICK_REACH) as usize][(dy + TICK_REACH) as usize],
                        )
                    {
                        continue;
                    }
                    let next = self.node(next_x, next_y);
                    if self.nodes.closed[next as usize] {
                        continue;
                    }
                    let tentative = cost
                        .wrapping_add(
                            (if dx != 0 && dy != 0 {
                                LINE_DIAGONAL
                            } else {
                                LINE_STRAIGHT
                            }) * CLEARANCE_MULTIPLIER[self.grid.clearance(next_x, next_y) as usize],
                        )
                        .wrapping_add(tile_cost);
                    if tentative >= self.nodes.costs[next as usize] {
                        continue;
                    }
                    self.nodes.costs[next as usize] = tentative;
                    self.nodes.parents[next as usize] = node;
                    let remaining = self.remaining(next_x, next_y);
                    self.open.enqueue(line_entry(
                        i64::from(tentative.wrapping_add(remaining)),
                        remaining,
                        next,
                    ));
                }
            }
        }
        Vec::new()
    }

    fn tile_cost(&mut self, x: i32, y: i32) -> i32 {
        let mut cost = self.grid.tile_cost(x, y);
        if cost == UNKNOWN_COST {
            cost = if self.grid.is_water(x, y) {
                self.passage.water_cost(self.state, &self.grid, x, y)
            } else {
                IMPASSABLE
            };
            self.grid.set_tile_cost(x, y, cost);
        }
        cost
    }

    /// The least a way to the goal can still cost.
    fn remaining(&self, x: i32, y: i32) -> i32 {
        let dx = x.wrapping_sub(self.goal.0).wrapping_abs();
        let dy = y.wrapping_sub(self.goal.1).wrapping_abs();
        LINE_STRAIGHT
            .wrapping_mul(dx.max(dy))
            .wrapping_add((LINE_DIAGONAL - LINE_STRAIGHT).wrapping_mul(dx.min(dy)))
    }

    fn node(&mut self, x: i32, y: i32) -> i32 {
        let mut node = self.grid.slot(x, y);
        if node == NO_SLOT {
            node = self.nodes.add(tile_key(x, y));
            self.grid.set_slot(x, y, node);
        }
        node
    }

    /// The way's tiles from the start, every few along, the goal last, as the search's corridor is drawn.
    fn unwind(&self, from: Pt, last: i32) -> Vec<Pt> {
        let mut tiles = Vec::new();
        let mut node = last;
        while node != NO_NODE {
            let key = self.nodes.keys[node as usize];
            tiles.push((
                (key & i64::from(COORDINATE_MASK)) as i32,
                ((key >> COORDINATE_BITS) & i64::from(COORDINATE_MASK)) as i32,
            ));
            node = self.nodes.parents[node as usize];
        }
        tiles.reverse();
        let mut line = Vec::with_capacity(tiles.len() / LINE_SPACING + 2);
        line.push(from);
        let mut at = LINE_SPACING;
        while at < tiles.len() {
            line.push(tiles[at]);
            at += LINE_SPACING;
        }
        line.push(self.goal);
        line
    }
}

fn line_entry(f: i64, remaining: i32, node: i32) -> i64 {
    (((f << LINE_HEURISTIC_BITS) | i64::from(remaining)) << LINE_NODE_BITS) | i64::from(node)
}

// ───────────────────────────────── the line a plan keeps ─────────────────────────────────

/// The last line searched over the whole sea, kept for the plans made again on the way to the same objectives.
pub(super) struct KeptLine {
    goals: Vec<(i32, i32, i32)>,
    half_across: i32,
    half_along: i32,
    hazards: u16,
    line: Vec<Pt>,
}

impl KeptLine {
    /// The rest of the line from its tile nearest a start within its corridor, the start first, for the same objectives,
    /// hull and waters; empty when it does not fit the plan.
    fn from(&self, start: Pt, objectives: &[Objective], hull: &Hull, hazards: u16) -> Vec<Pt> {
        if self.half_across != hull.across()
            || self.half_along != hull.along()
            || self.hazards != hazards
            || self.goals.len() != objectives.len()
            || !self
                .goals
                .iter()
                .zip(objectives)
                .all(|(goal, objective)| *goal == objective.tile)
        {
            return Vec::new();
        }
        let mut nearest = 0;
        let mut nearest_distance = i32::MAX;
        for (index, tile) in self.line.iter().enumerate() {
            let distance = tile
                .0
                .wrapping_sub(start.0)
                .wrapping_abs()
                .max(tile.1.wrapping_sub(start.1).wrapping_abs());
            if distance < nearest_distance {
                nearest = index;
                nearest_distance = distance;
            }
        }
        if nearest_distance > LINE_CORRIDOR {
            return Vec::new();
        }
        let mut rest = Vec::with_capacity(self.line.len() - nearest + 1);
        rest.push(start);
        rest.extend_from_slice(&self.line[(self.line.len() - 1).min(nearest + 1)..]);
        rest
    }
}

// ───────────────────────────────── one plan's A* ─────────────────────────────────

/// A way found: its poses a tick apart.
pub(super) struct Way {
    poses: Vec<(i32, i32, i32)>,
    throttles: Vec<i32>,
    speeds: Vec<i32>,
}

/// One plan's A*, with its tile costs and hull fits memoised.
struct Search<'a, S: SeaLookup> {
    state: &'a PlannerState,
    hull: &'a Hull,
    grid: SeaGrid<'a, S>,
    passage: Passage,
    corridor: Corridor,
    objectives: &'a [Objective],
    last: usize,
    objective_fine_x: Vec<i32>,
    objective_fine_y: Vec<i32>,
    objective_slack: Vec<i32>,
    legs_after: Vec<i64>,
    bests_per_tile: i32,
    index: HashMap<i64, i32, Keys>,
    grounded: HashMap<i32, i32, Keys>,
    grounded_run: HashMap<i32, i32, Keys>,
    bests: Vec<i32>,
    bests_cap: i32,
    fits_known: Vec<u8>,
    fits_cap: i32,
    flooded: Vec<bool>,
    flooded_cap: i32,
    slots: i32,
    nodes: Nodes,
    open: Heap,
    hold_ticks: i32,
    gust: super::Gust,
    rapids: &'a Rapids,
    entering: i32,
    stop: bool,
    slack_scale: i32,
    anytime: bool,
    obstacles: &'a Obstacles,
    barriers: Option<Barriers>,
    first_node: i32,
    best_node: i32,
    best_left: i64,
    exhausted: bool,
    unreachable: bool,
    pinned: bool,
    start_x: i32,
    start_y: i32,
    polls: i32,
    expansions: i32,
    hull_fits: i32,
    pushes: i32,
    peak_open: i32,
    tiles: i32,
    cost: i32,
    start_heuristic: i32,
    weight: f64,
    /// A Java exception the search has met where it goes on to the end of what it is doing.
    fault: Option<JavaError>,
    /// A division by zero the heuristic met (a profile whose speed bound wraps to zero).
    zero_divide: Cell<bool>,
}

/// What a plan is asked, as the searches of it take it.
struct Plan<'a> {
    objectives: &'a [Objective],
    stop: bool,
    hold_ticks: i32,
    gust: super::Gust,
    rapids: &'a Rapids,
    entering: i32,
    obstacles: &'a Obstacles,
    anytime: bool,
    hazards: u16,
    avoided_tiles: &'a [(i32, i32, i32)],
}

impl<'a, S: SeaLookup> Search<'a, S> {
    fn new(
        state: &'a PlannerState,
        sea: &'a S,
        hull: &'a Hull,
        plan: &Plan<'a>,
        line: &[Pt],
        corridor: i32,
        slack_scale: i32,
    ) -> Result<Search<'a, S>, JavaError> {
        let objectives = plan.objectives;
        let last = objectives.len() - 1;
        let bests_per_tile = POINTS * state.speeds.len() as i32 * objectives.len() as i32;
        let bests_cap = (FIRST_TILES as i32).wrapping_mul(bests_per_tile);
        let mut search = Search {
            state,
            hull,
            grid: SeaGrid::new(sea),
            passage: Passage::new(state, hull, plan.hazards, plan.avoided_tiles),
            corridor: Corridor::new(line, corridor)?,
            objectives,
            last,
            objective_fine_x: Vec::with_capacity(objectives.len()),
            objective_fine_y: Vec::with_capacity(objectives.len()),
            objective_slack: Vec::with_capacity(objectives.len()),
            legs_after: vec![0; objectives.len()],
            bests_per_tile,
            index: HashMap::with_capacity_and_hasher(FIRST_NODES, Keys::default()),
            grounded: HashMap::default(),
            grounded_run: HashMap::default(),
            bests: vec![i32::MAX; bests_cap.max(0) as usize],
            bests_cap,
            fits_known: vec![0; FIRST_TILES * POSES_PER_TILE as usize],
            fits_cap: (FIRST_TILES as i32).wrapping_mul(POSES_PER_TILE),
            flooded: vec![false; FIRST_TILES],
            flooded_cap: FIRST_TILES as i32,
            slots: 0,
            nodes: Nodes::new(FIRST_NODES),
            open: Heap::by_high_half(FIRST_NODES),
            hold_ticks: plan.hold_ticks,
            gust: plan.gust,
            rapids: plan.rapids,
            entering: plan.entering,
            stop: plan.stop,
            slack_scale,
            anytime: plan.anytime,
            obstacles: plan.obstacles,
            barriers: None,
            first_node: NO_NODE,
            best_node: NO_NODE,
            best_left: i64::MAX,
            exhausted: false,
            unreachable: false,
            pinned: false,
            start_x: 0,
            start_y: 0,
            polls: 0,
            expansions: 0,
            hull_fits: 0,
            pushes: 0,
            peak_open: 0,
            tiles: 0,
            cost: 0,
            start_heuristic: 0,
            weight: if state.fetid.is_empty() {
                WEIGHT
            } else {
                POOLED_WEIGHT
            },
            fault: None,
            zero_divide: Cell::new(false),
        };
        for target in objectives {
            search
                .objective_fine_x
                .push((target.tile.0 << TILE_SHIFT).wrapping_add(HALF_TILE));
            search
                .objective_fine_y
                .push((target.tile.1 << TILE_SHIFT).wrapping_add(HALF_TILE));
            search.objective_slack.push(if target.by_hull {
                target.pivot_reach(hull)
            } else {
                0
            });
        }
        for objective in 0..=last {
            search.build_field(objective);
        }
        for objective in (0..last).rev() {
            let leg = search.to_objective(
                search.objective_fine_x[objective],
                search.objective_fine_y[objective],
                objective + 1,
            );
            search.legs_after[objective] = search.legs_after[objective + 1].wrapping_add(leg);
        }
        Ok(search)
    }

    /// The way to the state the search found nearest the objectives, none when it found no state.
    fn partial(&self, start: (i32, i32, i32)) -> Option<Way> {
        if self.best_node == NO_NODE {
            None
        } else {
            Some(self.unwind(self.first_node, self.best_node, start))
        }
    }

    fn stats(&self) -> PlanStats {
        PlanStats {
            polls: self.polls,
            expansions: self.expansions,
            hull_fits: self.hull_fits,
            pushes: self.pushes,
            peak_open: self.peak_open,
            tiles: self.tiles,
            cost: self.cost,
            heuristic: self.start_heuristic,
        }
    }

    /// What the search has met that Java would have thrown.
    fn pending(&mut self) -> Result<(), JavaError> {
        if let Some(error) = self.fault.take() {
            return Err(error);
        }
        if self.zero_divide.get() {
            return Err(JavaError::new("java.lang.ArithmeticException", "/ by zero"));
        }
        Ok(())
    }

    /// Reckons back from the tiles the route may end on what every corridor tile pays to reach them, in thirds of the
    /// tick cost.
    fn build_field(&mut self, objective: usize) {
        let target = self.objectives[objective].tile;
        let seeded = self.objectives[objective].surely_within(self.hull);
        let mut queue = Heap::by_high_half(FIRST_NODES);
        for dx in seeded.wrapping_neg()..=seeded {
            for dy in seeded.wrapping_neg()..=seeded {
                let x = target.0.wrapping_add(dx);
                let y = target.1.wrapping_add(dy);
                if self.tile_cost(x, y) != IMPASSABLE {
                    self.grid.set_field(objective, x, y, 0);
                    queue.enqueue(entry(0, tile_key(x, y) as i32));
                }
            }
        }
        while !queue.is_empty() {
            let head = queue.dequeue();
            let cost = ((head as u64) >> 32) as i32;
            let key = head as i32;
            let x = key & COORDINATE_MASK;
            let y = ((key as u32) >> COORDINATE_BITS) as i32 & COORDINATE_MASK;
            if cost > self.grid.field(objective, x, y) {
                continue;
            }
            for movement in &FIELD_MOVES {
                let next_x = x.wrapping_add(movement[0]);
                let next_y = y.wrapping_add(movement[1]);
                let tile_cost = self.tile_cost(next_x, next_y);
                if tile_cost == IMPASSABLE {
                    continue;
                }
                let next = cost
                    .wrapping_add(
                        movement[2]
                            * TICK_COST
                            * CLEARANCE_MULTIPLIER[self.grid.clearance(next_x, next_y) as usize],
                    )
                    .wrapping_add(
                        FIELD_SCALE
                            * (tile_cost
                                + if self.state.fetid.at(next_x, next_y) {
                                    POOL_FIELD_COST
                                } else {
                                    0
                                }),
                    );
                let known = self.grid.field(objective, next_x, next_y);
                if known == UNKNOWN_COST || next < known {
                    self.grid.set_field(objective, next_x, next_y, next);
                    queue.enqueue(entry(i64::from(next), tile_key(next_x, next_y) as i32));
                }
            }
        }
    }

    fn run(
        &mut self,
        start: (i32, i32, i32),
        speed_index: usize,
        mode_index: usize,
        rapids_boost: &RapidsBoost,
        start_fouling: &super::Fouling,
    ) -> Result<Option<Way>, JavaError> {
        self.pending()?;
        self.start_x = start.0 >> TILE_SHIFT;
        self.start_y = start.1 >> TILE_SHIFT;
        let first_objective = self.passing(0, start.0, start.1, start.0, start.1, start.2);
        let starts_within_last = first_objective == self.last
            && self.objectives[self.last].passed_by(start.0, start.1, start.2, self.hull);
        let first_key = state_key(
            start.0,
            start.1,
            heading_of(start.2),
            speed_index,
            mode_index,
            boost_packed(rapids_boost.stacks, rapids_boost.clock),
            first_objective,
            fouling_packed(start_fouling.moves, start_fouling.contact),
            starts_within_last,
        );
        if self.at_goal(first_key) {
            return Ok(Some(Way {
                poses: vec![start],
                throttles: vec![MODES[mode_index]],
                speeds: vec![self.state.speeds[speed_index]],
            }));
        }
        let covered = self.hull.tiles(start.0, start.1, start.2);
        self.barriers = Some(Barriers::new(self.obstacles, self.hull, &covered));
        let start_offences =
            self.hull
                .offences(&self.grid, start.0, start.1, start.2, &self.state.rule);
        self.pinned = start_offences > 0;
        let reachable = self.goal_reachable(false);
        self.pending()?;
        if !reachable {
            self.unreachable = true;
            if !self.anytime {
                return Ok(None);
            }
        }
        let first = self.node(first_key);
        self.first_node = first;
        self.nodes.costs[first as usize] = 0;
        if start_offences > 0 {
            self.grounded.insert(first, start_offences);
        }
        self.start_heuristic = self.heuristic(start.0, start.1, first_objective) as i32;
        self.pending()?;
        let heuristic = i64::from(self.start_heuristic);
        self.open.enqueue(entry(heuristic, first));
        self.pushes += 1;
        self.peak_open = 1;
        let mut iterations: i32 = 0;
        let most = if self.anytime && self.state.speeds[speed_index] != 0 {
            MOST_AHEAD_ITERATIONS
        } else {
            MOST_ITERATIONS
        };
        loop {
            if self.open.is_empty() {
                break;
            }
            let counting = iterations;
            iterations += 1;
            if counting >= most {
                break;
            }
            let node = self.open.dequeue() as i32;
            self.polls += 1;
            if self.polls == SURE_FLOOD_AFTER_POLLS && !self.anytime && !self.goal_reachable(true) {
                self.pending()?;
                return Ok(None);
            }
            if self.nodes.closed[node as usize] {
                continue;
            }
            self.nodes.closed[node as usize] = true;
            let current = self.nodes.keys[node as usize];
            if self.at_goal(current) {
                self.cost = self.nodes.costs[node as usize];
                self.pending()?;
                return Ok(Some(self.unwind(first, node, start)));
            }
            if self.anytime && node != first {
                let left = self.heuristic(
                    state_fine_x(current),
                    state_fine_y(current),
                    state_objective(current),
                );
                if left < self.best_left {
                    self.best_left = left;
                    self.best_node = node;
                }
            }
            let cost = self.nodes.costs[node as usize];
            let heading = state_heading(current);
            let speed = state_speed(current);
            let mode = state_mode(current);
            let full = MODES[mode] == 2;
            let depth = self.nodes.depths[node as usize];
            let boosted = self.gust.boosts(depth);
            let pooled = self.state.fetid.holds(
                state_fine_x(current),
                state_fine_y(current),
                heading * STEP,
            ) && !self.gust.shields(depth);
            let foul_moves = state_foul_moves(current);
            let fouled = !pooled && foul_moves > 0;
            let fouling = fouling_packed(
                super::Fouling::moves_after(foul_moves, state_contact(current), pooled),
                pooled,
            );
            let contact_cost = if pooled { POOL_CONTACT_COST } else { 0 };
            let stacks = state_stacks(current);
            let boost = self.boost_after(node, current, stacks);
            let held = depth < self.hold_ticks && MODES[mode] != 4;
            let manoeuvring = !held
                && (node == first
                    || self.near_start(current)
                    || self.near_goal(current)
                    || self.tight(current));
            let mut boxed_in = false;
            if full || held || manoeuvring && MODES[mode] != 4 {
                let held_speed = self.state.speed_index(self.moved(
                    self.state.speeds[speed],
                    MODES[mode],
                    boosted,
                    stacks,
                    pooled,
                    fouled,
                ))?;
                let turns = if self.state.speeds[held_speed] > 0 && !held {
                    1
                } else {
                    0
                };
                for turn in -turns..=turns {
                    let turn_cost = self.turn_cost(node, current, turn);
                    boxed_in |= !self.expand(
                        node,
                        current,
                        cost,
                        (heading + turn) & (POINTS - 1),
                        held_speed,
                        mode,
                        boost,
                        fouling,
                        turn_cost + contact_cost,
                    );
                }
            }
            if self.grounded.get(&node).copied().unwrap_or(0) > 0 {
                self.hold_on_the_ground(node, current, cost, heading, mode, boost, fouling);
            }
            let next_modes: &[usize] = if held || full && !boxed_in && !manoeuvring {
                &[]
            } else if manoeuvring || boxed_in {
                REACHABLE[mode]
            } else {
                TOWARD_FULL_ONLY[mode]
            };
            for &next_mode in next_modes {
                if next_mode == mode {
                    continue;
                }
                let next_speed = self.state.speed_index(self.moved(
                    self.state.speeds[speed],
                    MODES[next_mode],
                    boosted,
                    stacks,
                    pooled,
                    fouled,
                ))?;
                let turns = if self.state.speeds[next_speed] > 0 {
                    1
                } else {
                    0
                };
                for turn in -turns..=turns {
                    let turn_cost = self.turn_cost(node, current, turn);
                    self.expand(
                        node,
                        current,
                        cost,
                        (heading + turn) & (POINTS - 1),
                        next_speed,
                        next_mode,
                        boost,
                        fouling,
                        turn_cost + CLICK_COST + contact_cost,
                    );
                }
            }
            if self.fault.is_some() || self.zero_divide.get() {
                self.pending()?;
            }
        }
        self.exhausted = self.open.is_empty();
        self.pending()?;
        Ok(None)
    }

    /// Whether any tile the route may end on can be reached; `surely` tries every pose on a tile rather than the step's
    /// heading.
    fn goal_reachable(&mut self, surely: bool) -> bool {
        if surely {
            self.flooded.fill(false);
        }
        let mut queue = Heap::by_high_half(FIRST_TILES);
        queue.enqueue(entry(
            i64::from(self.goal_distance(self.start_x, self.start_y)),
            tile_key(self.start_x, self.start_y) as i32,
        ));
        let start_slot = self.slot(self.start_x, self.start_y);
        self.flooded[start_slot as usize] = true;
        while !queue.is_empty() {
            if self.fault.is_some() {
                return false;
            }
            let key = queue.dequeue() as i32;
            let x = key & COORDINATE_MASK;
            let y = ((key as u32) >> COORDINATE_BITS) as i32 & COORDINATE_MASK;
            let goal = self.objectives[self.last].tile;
            let reached = 1.max(self.objectives[self.last].pivot_reach(self.hull) >> TILE_SHIFT);
            if x.wrapping_sub(goal.0)
                .wrapping_abs()
                .max(y.wrapping_sub(goal.1).wrapping_abs())
                <= reached
            {
                return true;
            }
            for dx in -TICK_REACH..=TICK_REACH {
                for dy in -TICK_REACH..=TICK_REACH {
                    let next_x = x.wrapping_add(dx);
                    let next_y = y.wrapping_add(dy);
                    if self.tile_cost(next_x, next_y) == IMPASSABLE {
                        continue;
                    }
                    let slot = self.slot(next_x, next_y);
                    if self.flooded[slot as usize] {
                        continue;
                    }
                    self.flooded[slot as usize] = true;
                    let open = self.off_the_pinned_start(next_x, next_y)
                        || if surely {
                            self.any_pose_fits(slot, next_x, next_y)
                        } else {
                            self.passage.fits_facing(
                                self.state,
                                &self.grid,
                                self.hull,
                                next_x,
                                next_y,
                                STEP_HEADINGS[(dx + TICK_REACH) as usize]
                                    [(dy + TICK_REACH) as usize],
                            )
                        };
                    if open {
                        queue.enqueue(entry(
                            i64::from(self.goal_distance(next_x, next_y)),
                            tile_key(next_x, next_y) as i32,
                        ));
                    }
                }
            }
        }
        false
    }

    /// Whether a tile lies within the hull's reach of a start the hull does not fit at, where the flood may pass as a
    /// pinned boat's moves off may.
    fn off_the_pinned_start(&self, tile_x: i32, tile_y: i32) -> bool {
        let reach = (self
            .hull
            .across()
            .max(self.hull.along())
            .wrapping_add(1 << TILE_SHIFT)
            .wrapping_sub(1))
            >> TILE_SHIFT;
        self.pinned
            && tile_x
                .wrapping_sub(self.start_x)
                .wrapping_abs()
                .max(tile_y.wrapping_sub(self.start_y).wrapping_abs())
                <= reach
    }

    /// Whether the hull fits at some pose with its pivot on a tile, tried cell by cell where it might.
    fn any_pose_fits(&mut self, slot: i32, tile_x: i32, tile_y: i32) -> bool {
        if self.grid.clearance(tile_x, tile_y) >= self.passage.sure_clearance {
            return true;
        }
        for cell in 0..CELLS_PER_TILE * CELLS_PER_TILE {
            let fine_x = (tile_x << TILE_SHIFT)
                .wrapping_add((cell & (CELLS_PER_TILE - 1)) * (1 << GRID_SHIFT));
            let fine_y = (tile_y << TILE_SHIFT)
                .wrapping_add((cell >> (TILE_SHIFT - GRID_SHIFT)) * (1 << GRID_SHIFT));
            if !self.passage.might_fit(&self.grid, fine_x, fine_y) {
                continue;
            }
            for heading in 0..POINTS {
                if self.fits(slot, fine_x, fine_y, heading, bearing_of(heading)) {
                    return true;
                }
            }
        }
        false
    }

    fn goal_distance(&self, tile_x: i32, tile_y: i32) -> i32 {
        let goal = self.objectives[self.last].tile;
        tile_x
            .wrapping_sub(goal.0)
            .wrapping_abs()
            .max(tile_y.wrapping_sub(goal.1).wrapping_abs())
    }

    /// The slot of a tile's own tables, given when none is yet.
    fn slot(&mut self, tile_x: i32, tile_y: i32) -> i32 {
        let known = self.grid.slot(tile_x, tile_y);
        if known != NO_SLOT {
            return known;
        }
        let slot = self.slots;
        self.slots = self.slots.wrapping_add(1);
        self.grid.set_slot(tile_x, tile_y, slot);
        if slot.wrapping_mul(self.bests_per_tile) >= self.bests_cap {
            self.grow_tables();
        }
        let rows = slot as usize + 1;
        if self.bests.len() < rows * self.bests_per_tile as usize {
            self.bests
                .resize(rows * self.bests_per_tile as usize, i32::MAX);
        }
        if self.fits_known.len() < rows * POSES_PER_TILE as usize {
            self.fits_known
                .resize(rows * POSES_PER_TILE as usize, FIT_UNKNOWN);
        }
        if self.flooded.len() < rows {
            self.flooded.resize(rows, false);
        }
        slot
    }

    /// The tables of the tiles double each time the slots reach their end, as Java's arrays do: here the capacity is
    /// counted and the memory taken as it is needed, but the `int` that doubling overflows is the same, and the table of
    /// the best costs ends in the `OutOfMemoryError` of a JVM that cannot hold it (`MOST_BESTS`).
    fn grow_tables(&mut self) {
        let grown = self.bests_cap.wrapping_mul(2);
        if grown < 0 {
            self.fail(negative_array(grown));
            return;
        }
        if grown >= MOST_BESTS {
            self.fail(JavaError::new(
                "java.lang.OutOfMemoryError",
                "Java heap space",
            ));
            return;
        }
        self.bests_cap = grown;
        let grown = self.fits_cap.wrapping_mul(2);
        if grown < 0 {
            self.fail(negative_array(grown));
            return;
        }
        self.fits_cap = grown;
        let grown = self.flooded_cap.wrapping_mul(2);
        if grown < 0 {
            self.fail(negative_array(grown));
            return;
        }
        self.flooded_cap = grown;
    }

    fn fail(&mut self, error: JavaError) {
        if self.fault.is_none() {
            self.fault = Some(error);
        }
    }

    /// The node for a state, made when none is yet.
    fn node(&mut self, key: i64) -> i32 {
        match self.index.get(&key) {
            Some(&node) => node,
            None => {
                let node = self.nodes.add(key);
                self.index.insert(key, node);
                node
            }
        }
    }

    /// Tries one tick out of a state and files the state it reaches when it is the cheapest way there yet; false if the
    /// move is blocked, true otherwise.
    #[allow(clippy::too_many_arguments)]
    fn expand(
        &mut self,
        from: i32,
        current: i64,
        cost: i32,
        heading: i32,
        speed_index: usize,
        mode_index: usize,
        boost: i32,
        fouling: i32,
        action_cost: i32,
    ) -> bool {
        self.expansions = self.expansions.wrapping_add(1);
        let speed = self.state.speeds[speed_index];
        let angle = bearing_of(heading);
        let fine_x =
            state_fine_x(current).wrapping_add(self.state.advance_x[speed_index][heading as usize]);
        let fine_y =
            state_fine_y(current).wrapping_add(self.state.advance_y[speed_index][heading as usize]);
        let before = bearing_of(state_heading(current));
        let objective = self.passing(
            state_objective(current),
            state_fine_x(current),
            state_fine_y(current),
            fine_x,
            fine_y,
            before,
        );
        let within_last = objective == self.last
            && self.objectives[self.last].passed_between(
                state_fine_x(current),
                state_fine_y(current),
                fine_x,
                fine_y,
                before,
                self.hull,
            );
        let key = state_key(
            fine_x,
            fine_y,
            heading,
            speed_index,
            mode_index,
            boost,
            objective,
            fouling,
            within_last,
        );
        if key == current {
            return true;
        }
        let tile_x = fine_x >> TILE_SHIFT;
        let tile_y = fine_y >> TILE_SHIFT;
        let tile_cost = self.tile_cost(tile_x, tile_y);
        if tile_cost == IMPASSABLE {
            return match self.index.get(&key) {
                Some(&closed) => self.nodes.closed[closed as usize],
                None => false,
            };
        }
        let per_tick = TICK_COST
            * CLEARANCE_MULTIPLIER[self.grid.clearance(tile_x, tile_y) as usize]
            + if speed < 0 {
                ASTERN_COST
            } else if speed == 0 {
                STOPPED_COST
            } else {
                0
            }
            + if self.state.racing && MODES[mode_index] != 2 {
                RACING_COST
            } else {
                0
            };
        let mut tentative = cost
            .wrapping_add(per_tick)
            .wrapping_add(tile_cost)
            .wrapping_add(action_cost);
        let slot = self.slot(tile_x, tile_y);
        let best_index = (slot.wrapping_mul(self.bests_per_tile)
            + (objective as i32 * POINTS + heading) * self.state.speeds.len() as i32
            + speed_index as i32) as usize;
        let best = self.bests[best_index];
        if best != i32::MAX
            && tentative
                > best.wrapping_add(
                    self.state.slack_ticks[speed_index]
                        .wrapping_mul(per_tick)
                        .wrapping_mul(self.slack_scale),
                )
        {
            return true;
        }
        let known = self.index.get(&key).copied().unwrap_or(NO_NODE);
        if known != NO_NODE
            && (self.nodes.closed[known as usize] || tentative >= self.nodes.costs[known as usize])
        {
            return true;
        }
        let depth = self.nodes.depths[from as usize];
        let struck = self
            .barriers
            .as_ref()
            .is_some_and(|barriers| barriers.struck(fine_x, fine_y, angle, depth.wrapping_add(1)));
        if struck {
            return false;
        }
        let mut offences = 0;
        if !self.fits(slot, fine_x, fine_y, heading, angle) {
            offences = self.offences_off_the_ground(from, fine_x, fine_y, angle, mode_index);
            if offences < 0 {
                return false;
            }
            tentative = tentative.wrapping_add(offences.wrapping_mul(GROUNDED_CELL_COST));
            if known != NO_NODE && tentative >= self.nodes.costs[known as usize] {
                return true;
            }
        }
        let node = if known == NO_NODE {
            self.node(key)
        } else {
            known
        };
        if offences > 0 {
            self.grounded.insert(node, offences);
            let from_offences = self.grounded.get(&from).copied().unwrap_or(0);
            let run = if offences == from_offences {
                self.grounded_run
                    .get(&from)
                    .copied()
                    .unwrap_or(0)
                    .wrapping_add(1)
            } else {
                0
            };
            self.grounded_run.insert(node, run);
        }
        self.nodes.costs[node as usize] = tentative;
        self.nodes.parents[node as usize] = from;
        self.nodes.depths[node as usize] = depth.wrapping_add(1);
        if tentative < best {
            self.bests[best_index] = tentative;
        }
        let heuristic = self.heuristic(fine_x, fine_y, objective);
        self.open.enqueue(entry(
            (f64::from(tentative) + self.weight * heuristic as f64) as i64,
            node,
        ));
        self.pushes = self.pushes.wrapping_add(1);
        self.peak_open = self.peak_open.max(self.open.size() as i32);
        true
    }

    /// Tries the moves of a boat held on the ground under sail.
    #[allow(clippy::too_many_arguments)]
    fn hold_on_the_ground(
        &mut self,
        node: i32,
        current: i64,
        cost: i32,
        heading: i32,
        mode: usize,
        boost: i32,
        fouling: i32,
    ) {
        for &next_mode in REACHABLE[mode] {
            if !sails_set(next_mode) {
                continue;
            }
            for turn in -1..=1 {
                if turn != 0 || next_mode != mode {
                    let turn_cost = self.turn_cost(node, current, turn);
                    self.expand(
                        node,
                        current,
                        cost,
                        (heading + turn) & (POINTS - 1),
                        self.state.zero_speed,
                        next_mode,
                        boost,
                        fouling,
                        turn_cost + if next_mode == mode { 0 } else { CLICK_COST },
                    );
                }
            }
        }
    }

    /// Counts how many hull cells lie in the way at a pose that does not fit, where the move to it takes a boat lying
    /// against something further off it than the pose it left; -1 when the move is not allowed.
    fn offences_off_the_ground(
        &mut self,
        from: i32,
        fine_x: i32,
        fine_y: i32,
        angle: i32,
        mode_index: usize,
    ) -> i32 {
        let before = self.grounded.get(&from).copied().unwrap_or(0);
        if before == 0 {
            return -1;
        }
        let after = self
            .hull
            .offences(&self.grid, fine_x, fine_y, angle, &self.state.rule);
        let left = self.nodes.keys[from as usize];
        let stayed = state_fine_x(left) == fine_x && state_fine_y(left) == fine_y;
        let in_place = stayed && bearing_of(state_heading(left)) == angle;
        if after < before || in_place && after == before || stayed && sails_set(mode_index) {
            return after;
        }
        if after == before && self.grounded_run.get(&from).copied().unwrap_or(0) < MOST_GROUNDED_RUN
        {
            let left_cells: HashSet<(i32, i32)> = self
                .hull
                .offending_cells(
                    &self.grid,
                    state_fine_x(left),
                    state_fine_y(left),
                    bearing_of(state_heading(left)),
                    &self.state.rule,
                )
                .into_iter()
                .collect();
            let cells =
                self.hull
                    .offending_cells(&self.grid, fine_x, fine_y, angle, &self.state.rule);
            if cells.iter().all(|cell| left_cells.contains(cell)) {
                return after;
            }
        }
        -1
    }

    /// Whether the state lies near the objective it is sailing for, where crawling and backing are worth their cost.
    fn near_goal(&self, state: i64) -> bool {
        let target = self.objectives[state_objective(state)].tile;
        ((state_fine_x(state) >> TILE_SHIFT).wrapping_sub(target.0))
            .wrapping_abs()
            .max(((state_fine_y(state) >> TILE_SHIFT).wrapping_sub(target.1)).wrapping_abs())
            <= FINISH_WITHIN
    }

    /// Finds the objective a pose reached from a point sails for next.
    fn passing(
        &self,
        objective: usize,
        from_x: i32,
        from_y: i32,
        fine_x: i32,
        fine_y: i32,
        angle: i32,
    ) -> usize {
        let mut next = objective;
        while next < self.last
            && self.objectives[next]
                .passed_between(from_x, from_y, fine_x, fine_y, angle, self.hull)
        {
            next += 1;
        }
        next
    }

    fn near_start(&self, state: i64) -> bool {
        ((state_fine_x(state) >> TILE_SHIFT).wrapping_sub(self.start_x))
            .wrapping_abs()
            .max(((state_fine_y(state) >> TILE_SHIFT).wrapping_sub(self.start_y)).wrapping_abs())
            <= FINISH_WITHIN
    }

    /// What a move's turn costs.
    fn turn_cost(&self, node: i32, current: i64, turn: i32) -> i32 {
        if turn == 0 {
            return 0;
        }
        let parent = self.nodes.parents[node as usize];
        let turned = if parent == NO_NODE {
            0
        } else {
            (state_heading(current) - state_heading(self.nodes.keys[parent as usize]) + POINTS / 2)
                .rem_euclid(POINTS)
                - POINTS / 2
        };
        turn.abs() * TURN_COST + if turned == turn { 0 } else { HELM_CLICK_COST }
    }

    /// The speed of the move out of a pose.
    fn moved(
        &self,
        speed: i32,
        mode: i32,
        boosted: bool,
        stacks: i32,
        pooled: bool,
        fouled: bool,
    ) -> i32 {
        let profile = &self.state.profile;
        let ramped = profile.ramped_speed(speed, mode, boosted, stacks);
        if pooled {
            profile.pooled_speed(speed, ramped, boosted)
        } else if fouled {
            profile.fouled_speed(speed, ramped)
        } else {
            ramped
        }
    }

    /// The rapids boost the moves out of a state's children run on.
    fn boost_after(&self, node: i32, current: i64, stacks: i32) -> i32 {
        if self.rapids.is_empty() && stacks == 0 {
            return 0;
        }
        let here = self.rapids.at(
            state_fine_x(current) >> TILE_SHIFT,
            state_fine_y(current) >> TILE_SHIFT,
        );
        let parent = self.nodes.parents[node as usize];
        let entered = if parent == NO_NODE {
            self.entering
        } else {
            let key = self.nodes.keys[parent as usize];
            Rapids::entered(
                here,
                self.rapids.at(
                    state_fine_x(key) >> TILE_SHIFT,
                    state_fine_y(key) >> TILE_SHIFT,
                ),
            )
        };
        boost_next(stacks, state_clock(current), entered)
    }

    /// Whether the state's tile has an obstacle within two tiles, where crawling and backing are worth their cost.
    fn tight(&self, state: i64) -> bool {
        self.grid.clearance(
            state_fine_x(state) >> TILE_SHIFT,
            state_fine_y(state) >> TILE_SHIFT,
        ) <= TIGHT_CLEARANCE
    }

    /// Whether the hull fits at a pose.
    fn fits(&mut self, slot: i32, fine_x: i32, fine_y: i32, heading: i32, angle: i32) -> bool {
        if self
            .grid
            .clearance(fine_x >> TILE_SHIFT, fine_y >> TILE_SHIFT)
            >= self.passage.sure_clearance
        {
            return true;
        }
        let cell = ((fine_x >> GRID_SHIFT) & 3) | (((fine_y >> GRID_SHIFT) & 3) << 2);
        let known =
            (slot.wrapping_mul(POSES_PER_TILE) + ((cell << HEADING_BITS) | heading)) as usize;
        if self.fits_known[known] == FIT_UNKNOWN {
            self.hull_fits = self.hull_fits.wrapping_add(1);
            self.fits_known[known] =
                if self
                    .hull
                    .fits(&self.grid, fine_x, fine_y, angle, &self.state.rule)
                {
                    FIT_YES
                } else {
                    FIT_NO
                };
        }
        self.fits_known[known] == FIT_YES
    }

    fn at_goal(&self, state: i64) -> bool {
        state_objective(state) == self.last
            && state_within_last(state)
            && (!self.stop || self.state.speeds[state_speed(state)] == 0)
    }

    /// The least the boat must still pay.
    fn heuristic(&self, fine_x: i32, fine_y: i32, objective: usize) -> i64 {
        self.to_objective(fine_x, fine_y, objective)
            .wrapping_add(self.legs_after[objective])
    }

    /// The least the boat must pay from a point to an objective, as the heuristic reckons it to the goal.
    fn to_objective(&self, fine_x: i32, fine_y: i32, objective: usize) -> i64 {
        let dx = 0.max(
            fine_x
                .wrapping_sub(self.objective_fine_x[objective])
                .wrapping_abs()
                .wrapping_sub(self.objective_slack[objective]),
        );
        let dy = 0.max(
            fine_y
                .wrapping_sub(self.objective_fine_y[objective])
                .wrapping_abs()
                .wrapping_sub(self.objective_slack[objective]),
        );
        let full = self.state.profile.full;
        let by_axis = self.state.most_axes_per_tick;
        let by_speed = dx
            .max(dy)
            .wrapping_add(full)
            .wrapping_sub(1)
            .wrapping_div(full);
        let by_axes = if by_axis == 0 {
            self.zero_divide.set(true);
            0
        } else {
            dx.wrapping_add(dy)
                .wrapping_add(by_axis)
                .wrapping_sub(1)
                .wrapping_div(by_axis)
        };
        let ticks = by_speed.max(by_axes);
        let field = self
            .grid
            .field(objective, fine_x >> TILE_SHIFT, fine_y >> TILE_SHIFT);
        (i64::from(ticks) * i64::from(TICK_COST)).max(if field == UNKNOWN_COST {
            0
        } else {
            i64::from(field / FIELD_SCALE)
        })
    }

    fn tile_cost(&mut self, x: i32, y: i32) -> i32 {
        let mut cost = self.grid.tile_cost(x, y);
        if cost == UNKNOWN_COST {
            self.tiles = self.tiles.wrapping_add(1);
            cost = if self.grid.is_water(x, y) && self.corridor.contains(x, y) {
                self.passage.water_cost(self.state, &self.grid, x, y)
            } else {
                IMPASSABLE
            };
            self.grid.set_tile_cost(x, y, cost);
        }
        cost
    }

    fn unwind(&self, first: i32, last: i32, start: (i32, i32, i32)) -> Way {
        let mut poses = Vec::new();
        let mut throttles = Vec::new();
        let mut sailed = Vec::new();
        let mut node = last;
        while node != NO_NODE {
            let key = self.nodes.keys[node as usize];
            poses.push(if node == first {
                start
            } else {
                (
                    state_fine_x(key),
                    state_fine_y(key),
                    bearing_of(state_heading(key)),
                )
            });
            throttles.push(MODES[state_mode(key)]);
            sailed.push(self.state.speeds[state_speed(key)]);
            node = self.nodes.parents[node as usize];
        }
        poses.reverse();
        throttles.reverse();
        sailed.reverse();
        Way {
            poses,
            throttles,
            speeds: sailed,
        }
    }
}

fn negative_array(size: i32) -> JavaError {
    JavaError::new("java.lang.NegativeArraySizeException", size.to_string())
}

// ───────────────────────────────── the plan ─────────────────────────────────

/// The web's line between two tiles: the tiles themselves round the nodes of the cheapest way through the web, empty when
/// the web has none (`SeaPlanner.webLine`).
fn web_line<G: GraphLookup>(graph: &G, from: Pt, to: Pt, avoided: u32) -> Vec<Pt> {
    let first = graph.nearest_node(from.0, from.1, 0, NODE_RADIUS);
    let last = graph.nearest_node(to.0, to.1, 0, NODE_RADIUS);
    if first == -1 || last == -1 {
        return Vec::new();
    }
    let nodes = graph.path(first, last, avoided);
    if nodes.is_empty() {
        return Vec::new();
    }
    let mut line = Vec::with_capacity(nodes.len() + 2);
    line.push(from);
    line.extend(
        nodes
            .iter()
            .map(|&node| (node & ((1 << 13) - 1), (node >> 13) & ((1 << 15) - 1))),
    );
    line.push(to);
    line
}

/// The line through every leg, start to the first objective and each to the next, each leg's line from the way given;
/// empty when any leg has none.
fn leg_lines(
    start: Pt,
    objectives: &[Objective],
    mut leg: impl FnMut(Pt, Pt) -> Vec<Pt>,
) -> Vec<Pt> {
    let mut line: Vec<Pt> = Vec::new();
    let mut from = start;
    for objective in objectives {
        let to = (objective.tile.0, objective.tile.1);
        let part = leg(from, to);
        if part.is_empty() {
            return Vec::new();
        }
        if line.is_empty() {
            line.extend(part);
        } else {
            line.extend(part.into_iter().skip(1));
        }
        from = to;
    }
    line
}

impl PlannerState {
    /// `SeaPlanner.speedIndex`: the index of a speed the boat moves at.
    pub(super) fn speed_index(&self, speed: i32) -> Result<usize, JavaError> {
        self.speeds
            .iter()
            .position(|&known| known == speed)
            .ok_or_else(|| {
                JavaError::new(
                    "java.lang.IllegalArgumentException",
                    format!("speed {speed} is not one the boat moves at"),
                )
            })
    }
}

/// `SeaPlanner.modeIndex`: the index of a throttle mode.
fn mode_index(mode: i32) -> Result<usize, JavaError> {
    MODES
        .iter()
        .position(|&known| known == mode)
        .ok_or_else(|| {
            JavaError::new(
                "java.lang.IllegalArgumentException",
                format!("mode {mode} is not a throttle mode"),
            )
        })
}

/// What the early check of a plan finds wrong with an objective's tile: land, or a family to avoid.
fn objective_refused<S: SeaLookup>(
    sea: &S,
    tile: (i32, i32, i32),
    avoided: u32,
) -> Result<bool, JavaError> {
    let family = sea.info(tile.0, tile.1) & super::boat::FAMILY_MASK;
    if family == 0 {
        return Ok(true);
    }
    if family > 13 {
        return Err(JavaError::new(
            "java.lang.IndexOutOfBoundsException",
            format!("number={family}"),
        ));
    }
    Ok(avoided & (1 << (family - 1)) != 0)
}

/// `SeaPlanner.plan` (the private one that every public plan funnels into): the attempts a plan makes, in order, until
/// one finds the way.
pub(super) fn plan_route<S: SeaLookup, G: GraphLookup>(
    state: &PlannerState,
    sea: &S,
    graph: &G,
    input: &PlanInput,
    hull: &Hull,
    rapids: &Rapids,
    anytime: bool,
) -> Result<PlanOutput, JavaError> {
    let objectives = &input.objectives[..];
    let goal = objectives[objectives.len() - 1].tile;
    if input.hold_ticks < 0 || input.entering < 0 {
        return Err(JavaError::new(
            "java.lang.IllegalArgumentException",
            format!(
                "holdTicks and entering cannot be negative, were {} and {}",
                input.hold_ticks, input.entering
            ),
        ));
    }
    let speed_index = state.speed_index(input.speed)?;
    let mode_index = mode_index(input.mode)?;
    let none = |stats: PlanStats| PlanOutput {
        poses: Vec::new(),
        throttles: Vec::new(),
        speeds: Vec::new(),
        goal,
        stats,
    };
    for objective in objectives {
        if objective_refused(sea, objective.tile, input.avoided)? {
            return Ok(none(PlanStats::default()));
        }
    }
    let hazards = hazards_of(input.avoided);
    let start = (input.start.0, input.start.1, input.start.2 & ANGLE_MASK);
    let start_tile = (start.0 >> TILE_SHIFT, start.1 >> TILE_SHIFT);
    let plan = Plan {
        objectives,
        stop: input.stop,
        hold_ticks: input.hold_ticks,
        gust: input.gust,
        rapids,
        entering: input.entering,
        obstacles: &input.obstacles,
        anytime,
        hazards,
        avoided_tiles: &input.avoided_tiles,
    };
    let kept = state
        .kept_line
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .map(|kept| kept.from(start_tile, objectives, hull, hazards))
        .unwrap_or_default();
    let mut search: Option<Search<S>> = None;
    let mut way: Option<Way> = None;
    if !kept.is_empty() {
        let mut kept_search =
            Search::new(state, sea, hull, &plan, &kept, LINE_CORRIDOR, PLAIN_SLACK)?;
        way = kept_search.run(
            start,
            speed_index,
            mode_index,
            &input.rapids_boost,
            &input.fouling,
        )?;
        search = Some(kept_search);
    }
    let mut line = kept;
    let mut corridor = LINE_CORRIDOR;
    if way.is_none()
        && search
            .as_ref()
            .is_none_or(|search| search.unreachable || search.exhausted)
    {
        line = leg_lines(start_tile, objectives, |from, to| {
            web_line(graph, from, to, input.avoided)
        });
        corridor = CORRIDOR;
        let mut web_search = Search::new(state, sea, hull, &plan, &line, corridor, PLAIN_SLACK)?;
        way = web_search.run(
            start,
            speed_index,
            mode_index,
            &input.rapids_boost,
            &input.fouling,
        )?;
        search = Some(web_search);
    }
    // `first` is the search so far; a later one replaces `search` and `first` stays for the partial way.
    let first = search.take();
    let mut latest: Option<Search<S>> = None;
    let current = |first: &Option<Search<S>>, latest: &Option<Search<S>>| -> (bool, bool) {
        let search = latest.as_ref().or(first.as_ref());
        search.map_or((false, false), |search| {
            (search.unreachable, search.exhausted)
        })
    };
    let (unreachable, exhausted) = current(&first, &latest);
    if way.is_none() && (unreachable || exhausted) && !line.is_empty() {
        state.sea_lines.fetch_add(1, Ordering::SeqCst);
        let sea_line = leg_lines(start_tile, objectives, |from, to| {
            SeaLine::new(state, sea, hull, hazards, &input.avoided_tiles, to).find(from)
        });
        if !sea_line.is_empty() {
            *state
                .kept_line
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(KeptLine {
                goals: objectives.iter().map(|objective| objective.tile).collect(),
                half_across: hull.across(),
                half_along: hull.along(),
                hazards,
                line: sea_line.clone(),
            });
            line = sea_line;
            corridor = LINE_CORRIDOR;
            let mut sea_search =
                Search::new(state, sea, hull, &plan, &line, corridor, PLAIN_SLACK)?;
            way = sea_search.run(
                start,
                speed_index,
                mode_index,
                &input.rapids_boost,
                &input.fouling,
            )?;
            latest = Some(sea_search);
        }
    }
    let (_, exhausted) = current(&first, &latest);
    if way.is_none() && exhausted && !anytime {
        let mut wider = Search::new(state, sea, hull, &plan, &line, corridor, WIDER_SLACK)?;
        way = wider.run(
            start,
            speed_index,
            mode_index,
            &input.rapids_boost,
            &input.fouling,
        )?;
        latest = Some(wider);
    }
    if way.is_none() && anytime {
        let last = latest.as_ref().or(first.as_ref());
        way = last.and_then(|search| search.partial(start));
        if way.is_none() && latest.is_some() {
            way = first.as_ref().and_then(|search| search.partial(start));
        }
    }
    let stats = latest
        .as_ref()
        .or(first.as_ref())
        .map_or_else(PlanStats::default, Search::stats);
    Ok(match way {
        None => none(stats),
        Some(way) => PlanOutput {
            poses: way.poses,
            throttles: way.throttles,
            speeds: way.speeds,
            goal,
            stats,
        },
    })
}

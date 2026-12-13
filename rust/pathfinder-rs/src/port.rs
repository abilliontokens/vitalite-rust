//! The Rust port of the pathfinder: the breadth-first route search of `Pathfinder` with its queue
//! (`HybridIntQueue`), route tree (`BFSCache`) and tile sets (`TileBitSet`), and `BoundedReach`
//! (`api/src/main/java/com/tonic/services/pathfinder/{impl,collections}/`), behind
//! `api/src/main/java/com/tonic/seams/PathfinderSeam.java`.
//!
//! Production entry points (typed; the JNI layer calls these):
//!
//! - [`register_transports`] turns the parallel arrays of the transport graph into a
//!   [`TransportGraph`] once per graph;
//! - [`find_path`] is `Pathfinder.find`: it takes the start, the raw goal tiles, the per-search
//!   availability mask, the teleport landings, the penalty, the tile limit and the live layer as a
//!   [`LiveSnapshot`], and answers a [`FoundPath`] (packed tiles, the transport taken from each
//!   step, and how many tiles the search reached on every exit);
//! - [`bounded_reachable`] is `BoundedReach.anyReachable`.
//!
//! The collision map the original reaches through `Walker.getCollisionMap()` is a [`CollisionView`].
//!
//! Everything is Java `int` arithmetic: tiles are the packed `x | y << 14 | plane << 29` ints and
//! every sum that can wrap does (`wrapping_*`), so the packed tile of `x - 1` at `x = 0` is `-1`, the
//! sentinel of the route tree, as in Java.
//!
//! The rest is the seam: [`find`] and [`bounded_reach`] read the JSON the seam reads, validate it
//! in the seam's order, run the production entry points and write the JSON the seam writes.
//!
//! Where it differs from Java, nothing recorded can see it:
//!
//! - the original reuses pooled workspaces; this allocates per call (a memory policy);
//! - the route tree keeps the same one byte a tile as `BFSCache`, but the held lane, pending
//!   arrivals and transport lists are Rust collections (`BinaryHeap`, `HashMap`): the held lane's
//!   `(level, sequence)` keys are unique, so its order is a function of the keys alone;
//! - a live snapshot whose arrays are shorter than its sizes says is read as blocked tiles where
//!   Java throws an `ArrayIndexOutOfBoundsException` (the seam refuses such input, so it never
//!   reaches the search);
//! - with the seam's `collision: null` and a single target, Java reaches the missing map the first
//!   time `anyWalkable` meets a tile the layer does not cover, in the order of an `IntOpenHashSet`;
//!   this walks the tiles in insertion order, which differs only for an instance goal set that mixes
//!   covered walkable tiles with uncovered ones (no recorded case does).
//! - an availability mask shorter than the transport arrays lets the transports beyond it be taken, as
//!   `TransportAvailability` allows whatever it was not told to block (the seam always gives a transport one
//!   entry);
//! - the seam's JSON is read with `serde_json`, which refuses a document nested more than 128 levels deep,
//!   holding a number beyond the range of a `double` (`1e999`), or holding an unpaired UTF-16 surrogate escape
//!   (`\uD800`..`\uDFFF`) as `json`, where the seam's own reader accepts all three (until it runs out of stack);
//!   no recorded document nests deeper than four levels, holds such a number, or contains a lone surrogate.

#![forbid(unsafe_code)]

use serde_json::{Map, Value, json};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, VecDeque};
use std::fmt::Write as _;

// ───────────────────────────────── packed tiles ─────────────────────────────────

/// `WorldPointUtil.compress`: the parts shifted into place and or-ed, in `int` arithmetic.
fn compress(x: i32, y: i32, plane: i32) -> i32 {
    x | (y << 14) | (plane << 29)
}

/// `WorldPointUtil.getCompressedX`.
fn tile_x(tile: i32) -> i32 {
    tile & 0x3FFF
}

/// `WorldPointUtil.getCompressedY`.
fn tile_y(tile: i32) -> i32 {
    (((tile as u32) >> 14) & 0x7FFF) as i32
}

/// `WorldPointUtil.getCompressedPlane`.
fn tile_plane(tile: i32) -> i32 {
    ((tile as u32) >> 29) as i32
}

/// `WorldPointUtil.dxy`.
fn dxy(tile: i32, dx: i32, dy: i32) -> i32 {
    tile.wrapping_add(dx).wrapping_add(dy << 14)
}

// ───────────────────────────────── paged tile storage ─────────────────────────────────

const SQUARE_SHIFT: u32 = 6;
const SQUARE_CELLS: usize = 1 << (2 * SQUARE_SHIFT);
const SQUARES_Y: usize = (0x7FFF >> SQUARE_SHIFT) + 1;
const SQUARES: usize = ((0x3FFF >> SQUARE_SHIFT) + 1) * SQUARES_Y;
const PLANE_SLOTS: usize = 8;

/// The 64x64 square a tile lies in, within its plane.
fn square_of(tile: i32) -> usize {
    (tile_x(tile) >> SQUARE_SHIFT) as usize * SQUARES_Y + (tile_y(tile) >> SQUARE_SHIFT) as usize
}

/// The tile's cell within its square.
fn cell_of(tile: i32) -> usize {
    ((tile_x(tile) & 63) << SQUARE_SHIFT | (tile_y(tile) & 63)) as usize
}

/// Squares of `N` values a tile, allocated when first written, one table of squares per plane:
/// the layout of `BFSCache` and `TileBitSet`.
struct Pages<T, const N: usize> {
    planes: [Vec<Option<Box<[T; N]>>>; PLANE_SLOTS],
}

impl<T: Copy + Default, const N: usize> Pages<T, N> {
    fn new() -> Self {
        Self {
            planes: std::array::from_fn(|_| Vec::new()),
        }
    }

    fn square(&self, tile: i32) -> Option<&[T; N]> {
        self.planes[tile_plane(tile) as usize]
            .get(square_of(tile))?
            .as_deref()
    }

    fn square_mut(&mut self, tile: i32) -> &mut [T; N] {
        let plane = &mut self.planes[tile_plane(tile) as usize];
        if plane.is_empty() {
            plane.resize_with(SQUARES, || None);
        }
        plane[square_of(tile)].get_or_insert_with(|| Box::new([T::default(); N]))
    }
}

/// A set of tiles, a bit a tile: `TileBitSet`, which also counts what it holds.
struct TileSet {
    pages: Pages<u64, { SQUARE_CELLS / 64 }>,
    len: usize,
}

impl TileSet {
    fn new() -> Self {
        Self {
            pages: Pages::new(),
            len: 0,
        }
    }

    fn insert(&mut self, tile: i32) -> bool {
        let cell = cell_of(tile);
        let word = &mut self.pages.square_mut(tile)[cell >> 6];
        let mask = 1u64 << (cell & 63);
        let fresh = *word & mask == 0;
        *word |= mask;
        self.len += usize::from(fresh);
        fresh
    }

    fn contains(&self, tile: i32) -> bool {
        let cell = cell_of(tile);
        self.pages
            .square(tile)
            .is_some_and(|square| square[cell >> 6] & (1u64 << (cell & 63)) != 0)
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }
}

// ───────────────────────────────── the route tree ─────────────────────────────────

const DX: [i32; 8] = [-1, 0, 1, -1, 1, -1, 0, 1];
const DY: [i32; 8] = [1, 1, 1, 0, 0, -1, -1, -1];
/// `BFSCache.STEP_BY_OFFSET`: the step byte (1 + the index in `DX`/`DY`) of the offset
/// `(dx + 1) * 3 + dy + 1`, 0 for no step.
const STEP_BY_OFFSET: [u8; 9] = [6, 4, 1, 7, 0, 2, 8, 5, 3];
const UNREACHED: u8 = 0;
const ROOT: u8 = 9;
const FAR: u8 = 10;

/// `BFSCache`: which tiles the search has reached, and from which tile and through which transport,
/// a byte a tile holding the step the tile was walked to by, that it began a route, or that its
/// parent is kept aside.
struct Visited {
    states: Pages<u8, SQUARE_CELLS>,
    size: i32,
    far_parents: HashMap<i32, i32>,
    through: HashMap<i32, usize>,
}

impl Visited {
    fn new() -> Self {
        Self {
            states: Pages::new(),
            size: 0,
            far_parents: HashMap::new(),
            through: HashMap::new(),
        }
    }

    /// `BFSCache.step`.
    fn step(point: i32, parent: i32) -> u8 {
        if parent == -1 {
            return ROOT;
        }
        let (parent_x, parent_y, parent_plane) =
            (tile_x(parent), tile_y(parent), tile_plane(parent));
        let dx = tile_x(point) - parent_x;
        let dy = tile_y(point) - parent_y;
        if parent_plane != tile_plane(point)
            || !(-1..=1).contains(&dx)
            || !(-1..=1).contains(&dy)
            || compress(parent_x, parent_y, parent_plane) != parent
        {
            return FAR;
        }
        match STEP_BY_OFFSET[((dx + 1) * 3 + dy + 1) as usize] {
            UNREACHED => FAR,
            step => step,
        }
    }

    /// `BFSCache.put(point, parent)`: false when the tile was reached already.
    fn put(&mut self, point: i32, parent: i32) -> bool {
        let cell = cell_of(point);
        let square = self.states.square_mut(point);
        if square[cell] != UNREACHED {
            return false;
        }
        let step = Self::step(point, parent);
        square[cell] = step;
        if step == FAR {
            self.far_parents.insert(point, parent);
        }
        self.size = self.size.wrapping_add(1);
        true
    }

    /// `BFSCache.put(point, parent, transport)`.
    fn put_through(&mut self, point: i32, parent: i32, transport: usize) -> bool {
        if !self.put(point, parent) {
            return false;
        }
        self.through.insert(point, transport);
        true
    }

    fn contains(&self, point: i32) -> bool {
        let cell = cell_of(point);
        self.states
            .square(point)
            .is_some_and(|square| square[cell] != UNREACHED)
    }

    /// `BFSCache.get`: the tile a reached tile was reached from, -1 for a root or an unreached tile.
    fn parent(&self, point: i32) -> i32 {
        let state = self
            .states
            .square(point)
            .map_or(UNREACHED, |square| square[cell_of(point)]);
        match state {
            UNREACHED | ROOT => -1,
            FAR => self.far_parents.get(&point).copied().unwrap_or(0),
            step => {
                let direction = usize::from(step) - 1;
                compress(
                    tile_x(point) - DX[direction],
                    tile_y(point) - DY[direction],
                    tile_plane(point),
                )
            }
        }
    }

    /// `BFSCache.path`: the route from where the search began to a tile it reached, first to last,
    /// with, for each tile, the transport taken from it (the one its successor was reached through).
    fn path(&self, position: i32) -> (Vec<i32>, Vec<i32>) {
        let mut positions = Vec::new();
        let mut at = position;
        while at != -1 {
            positions.push(at);
            at = self.parent(at);
        }
        let mut packed = Vec::with_capacity(positions.len());
        let mut used = Vec::with_capacity(positions.len());
        for i in (0..positions.len()).rev() {
            packed.push(positions[i]);
            let taken = if i > 0 {
                self.through.get(&positions[i - 1])
            } else {
                None
            };
            used.push(taken.map_or(-1, |&index| index as i32));
        }
        (packed, used)
    }
}

// ───────────────────────────────── the queue ─────────────────────────────────

/// `HybridIntQueue`: a FIFO of tiles in which each level is one step further from the start, and a
/// lane of tiles held until the search is a given number of levels deep, joining at the end of that
/// level in the order they were held.
struct Queue {
    ring: VecDeque<i32>,
    /// The level of the tile last taken out.
    level: i32,
    /// How many tiles are left of the level being taken out; `None` before the first take.
    level_left: Option<usize>,
    held: BinaryHeap<Reverse<(i32, u32, i32)>>,
    sequence: u32,
}

impl Queue {
    fn new() -> Self {
        Self {
            ring: VecDeque::new(),
            level: 0,
            level_left: None,
            held: BinaryHeap::new(),
            sequence: 0,
        }
    }

    fn enqueue(&mut self, tile: i32) {
        self.ring.push_back(tile);
    }

    fn enqueue_at_level(&mut self, tile: i32, at: i32) {
        self.held.push(Reverse((at, self.sequence, tile)));
        self.sequence = self.sequence.wrapping_add(1);
    }

    fn is_empty(&self) -> bool {
        self.ring.is_empty() && self.held.is_empty()
    }

    /// `HybridIntQueue.dequeue`: starts a new level once the current one is used up and lets in the
    /// held tiles that wait for it.
    fn dequeue(&mut self) -> Option<i32> {
        if self.level_left.is_none_or(|left| left == 0) {
            if self.level_left.is_some() {
                self.level = self.level.wrapping_add(1);
            }
            if self.ring.is_empty()
                && let Some(Reverse((held_level, ..))) = self.held.peek()
            {
                self.level = self.level.max(*held_level);
            }
            while let Some(Reverse((held_level, ..))) = self.held.peek() {
                if *held_level > self.level {
                    break;
                }
                if let Some(Reverse((.., tile))) = self.held.pop() {
                    self.ring.push_back(tile);
                }
            }
            self.level_left = Some(self.ring.len());
        }
        let tile = self.ring.pop_front()?;
        self.level_left = self.level_left.map(|left| left.saturating_sub(1));
        Some(tile)
    }
}

// ───────────────────────────────── transports ─────────────────────────────────

/// One transport of the graph: the tile it leaves, the tile it lands on and how many steps of
/// walking it weighs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edge {
    pub from: i32,
    pub to: i32,
    pub steps: i32,
}

/// The transport graph, registered once and read by every search: the edges in the order of the
/// arrays they came from (an edge's index is the transport's), and the edges that leave each tile in
/// that order.
pub struct TransportGraph {
    edges: Vec<Edge>,
    leaving: HashMap<i32, Vec<usize>>,
    marked: TileSet,
}

impl TransportGraph {
    fn leaving(&self, tile: i32) -> &[usize] {
        if !self.marked.contains(tile) {
            return &[];
        }
        self.leaving.get(&tile).map_or(&[], Vec::as_slice)
    }
}

/// Registers the transports `i` leaving `from[i]` for `to[i]` and taking `duration[i]` ticks;
/// `Pathfinder.transportSteps` weighs each at `max(1, duration * 2)` steps.
pub fn register_transports(
    from: &[i32],
    to: &[i32],
    duration: &[i32],
) -> Result<TransportGraph, String> {
    if from.len() != to.len() || from.len() != duration.len() {
        return Err(format!(
            "transport arrays differ in length: {} from, {} to, {} duration",
            from.len(),
            to.len(),
            duration.len()
        ));
    }
    let mut graph = TransportGraph {
        edges: Vec::with_capacity(from.len()),
        leaving: HashMap::new(),
        marked: TileSet::new(),
    };
    for (index, ((&from, &to), &duration)) in from.iter().zip(to).zip(duration).enumerate() {
        graph.edges.push(Edge {
            from,
            to,
            steps: duration.wrapping_mul(2).max(1),
        });
        graph.leaving.entry(from).or_default().push(index);
        graph.marked.insert(from);
    }
    Ok(graph)
}

// ───────────────────────────────── the collision map and the live layer ─────────────────────────────────

/// The static collision map, as `Walker.getCollisionMap()` answers for the tiles the live layer
/// does not cover: the directions a step may be taken in (the `Flags` bits) and whether a tile can
/// be stood on.
pub trait CollisionView {
    fn all(&self, packed: i32) -> u8;
    fn walkable(&self, packed: i32) -> bool;
}

const PLANES: i32 = 4;
const CHUNK_SIZE: i32 = 8;
const CHUNK_MASK: i32 = CHUNK_SIZE - 1;

/// The loaded scene as the search reads it (`LiveLayer` and `InstanceMap`): `flags` and `solid` hold
/// four planes of `size_x * size_y` bytes, each indexed `x * size_y + y`, and the template chunks of an
/// instance are `chunk_dims[plane] = (columns, rows)` chunks plane after plane, each plane a column
/// at a time (`column * rows + row`), `-1` for a chunk copied from nowhere. `LiveSnapshot::default()`
/// is `LiveLayer.NONE`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveSnapshot {
    pub base_x: i32,
    pub base_y: i32,
    pub size_x: i32,
    pub size_y: i32,
    /// West, south, east and north, in tiles.
    pub margins: [i32; 4],
    pub flags: Vec<u8>,
    pub solid: Vec<u8>,
    pub instanced: bool,
    pub inst_base_x: i32,
    pub inst_base_y: i32,
    pub chunk_dims: Vec<(i32, i32)>,
    pub chunks: Vec<i32>,
}

/// `InstanceMap.inverse`: where a tile of a rotated chunk lies in its template.
fn inverse(x: i32, y: i32, rotation: i32) -> (i32, i32) {
    match rotation & 3 {
        1 => (CHUNK_MASK - y, x),
        2 => (CHUNK_MASK - x, CHUNK_MASK - y),
        3 => (y, CHUNK_MASK - x),
        _ => (x, y),
    }
}

/// `InstanceMap.forward`: where a tile of a template lies in its rotated copy.
fn forward(x: i32, y: i32, rotation: i32) -> (i32, i32) {
    match rotation & 3 {
        1 => (y, CHUNK_MASK - x),
        2 => (CHUNK_MASK - x, CHUNK_MASK - y),
        3 => (CHUNK_MASK - y, x),
        _ => (x, y),
    }
}

impl LiveSnapshot {
    /// `LiveLayer.covers`: whether the layer plans this tile rather than the static map.
    pub fn covers(&self, x: i32, y: i32, plane: i32) -> bool {
        let local_x = x.wrapping_sub(self.base_x);
        let local_y = y.wrapping_sub(self.base_y);
        (0..PLANES).contains(&plane)
            && local_x >= self.margins[0]
            && local_y >= self.margins[1]
            && local_x < self.size_x.wrapping_sub(self.margins[2])
            && local_y < self.size_y.wrapping_sub(self.margins[3])
    }

    fn cell(&self, x: i32, y: i32, plane: i32) -> Option<usize> {
        let cell = i64::from(plane) * i64::from(self.size_x) * i64::from(self.size_y)
            + i64::from(x.wrapping_sub(self.base_x)) * i64::from(self.size_y)
            + i64::from(y.wrapping_sub(self.base_y));
        usize::try_from(cell).ok()
    }

    /// `LiveLayer.all`: the directions a step may be taken in from a tile the layer covers.
    pub fn all(&self, x: i32, y: i32, plane: i32) -> u8 {
        self.cell(x, y, plane)
            .and_then(|cell| self.flags.get(cell))
            .copied()
            .unwrap_or(0)
    }

    /// `LiveLayer.walkable`: over the scene where the layer covers the tile, else over the static
    /// map. A tile a loc fills is not, though the scene's collision gives it steps off.
    pub fn walkable(&self, collision: &dyn CollisionView, packed: i32) -> bool {
        let (x, y, plane) = (tile_x(packed), tile_y(packed), tile_plane(packed));
        if self.covers(x, y, plane) {
            self.standable(x, y, plane)
        } else {
            collision.walkable(packed)
        }
    }

    /// Whether a tile the layer covers can be stood on: no loc fills it, and it has a way out.
    fn standable(&self, x: i32, y: i32, plane: i32) -> bool {
        let solid = self
            .cell(x, y, plane)
            .and_then(|cell| self.solid.get(cell))
            .is_some_and(|&byte| byte != 0);
        !solid && self.all(x, y, plane) != 0
    }

    fn plane_chunks(&self, plane: usize) -> Option<(i32, i32, usize)> {
        let &(columns, rows) = self.chunk_dims.get(plane)?;
        let before: i64 = self.chunk_dims[..plane]
            .iter()
            .map(|&(c, r)| i64::from(c) * i64::from(r))
            .sum();
        Some((columns, rows, usize::try_from(before).ok()?))
    }

    fn chunk(&self, plane: usize, column: i32, row: i32) -> Option<i32> {
        let (columns, rows, before) = self.plane_chunks(plane)?;
        if !(0..columns).contains(&column) || !(0..rows).contains(&row) {
            return None;
        }
        let at =
            before + usize::try_from(i64::from(column) * i64::from(rows) + i64::from(row)).ok()?;
        self.chunks.get(at).copied()
    }

    /// `InstanceMap.toTemplate`: the world tile of an instance tile, `None` for a tile that lies
    /// outside the scene or was not copied from anywhere.
    fn to_template(&self, x: i32, y: i32, plane: i32) -> Option<(i32, i32, i32)> {
        let scene_x = x.wrapping_sub(self.inst_base_x);
        let scene_y = y.wrapping_sub(self.inst_base_y);
        if scene_x < 0 || scene_y < 0 {
            return None;
        }
        let chunk = self.chunk(
            usize::try_from(plane).ok()?,
            scene_x / CHUNK_SIZE,
            scene_y / CHUNK_SIZE,
        )?;
        if chunk == -1 {
            return None;
        }
        let rotation = (chunk >> 1) & 3;
        let template_y = ((chunk >> 3) & 0x7FF) * CHUNK_SIZE;
        let template_x = ((chunk >> 14) & 0x3FF) * CHUNK_SIZE;
        let template_plane = (chunk >> 24) & 3;
        let (local_x, local_y) = inverse(scene_x & CHUNK_MASK, scene_y & CHUNK_MASK, rotation);
        Some((template_x + local_x, template_y + local_y, template_plane))
    }

    /// `LiveLayer.templateKey`: where a tile of the layer was copied from, the tile itself outside an
    /// instance, -1 when it was not copied.
    pub fn template_key(&self, packed: i32) -> i32 {
        if !self.instanced {
            return packed;
        }
        self.to_template(tile_x(packed), tile_y(packed), tile_plane(packed))
            .map_or(-1, |(x, y, plane)| compress(x, y, plane))
    }

    /// `LiveLayer.liveKeys`: where a world tile was copied to in the layer, among the tiles the layer
    /// covers, in the order of the chunks; the key itself when it has no copy or outside an instance.
    pub fn live_keys(&self, template_key: i32) -> Vec<i32> {
        let mut keys = Vec::new();
        if self.instanced {
            let (x, y, plane) = (
                tile_x(template_key),
                tile_y(template_key),
                tile_plane(template_key),
            );
            for (at, &(columns, rows)) in self.chunk_dims.iter().enumerate() {
                for column in 0..columns {
                    for row in 0..rows {
                        let Some(chunk) = self.chunk(at, column, row).filter(|&chunk| chunk != -1)
                        else {
                            continue;
                        };
                        let template_y = ((chunk >> 3) & 0x7FF) * CHUNK_SIZE;
                        let template_x = ((chunk >> 14) & 0x3FF) * CHUNK_SIZE;
                        if (chunk >> 24) & 3 != plane
                            || !(template_x..template_x + CHUNK_SIZE).contains(&x)
                            || !(template_y..template_y + CHUNK_SIZE).contains(&y)
                        {
                            continue;
                        }
                        let (local_x, local_y) =
                            forward(x & CHUNK_MASK, y & CHUNK_MASK, (chunk >> 1) & 3);
                        let copy_x = self
                            .inst_base_x
                            .wrapping_add(column.wrapping_mul(CHUNK_SIZE))
                            .wrapping_add(local_x);
                        let copy_y = self
                            .inst_base_y
                            .wrapping_add(row.wrapping_mul(CHUNK_SIZE))
                            .wrapping_add(local_y);
                        let copy_plane = at as i32;
                        if self.covers(copy_x, copy_y, copy_plane) {
                            keys.push(compress(copy_x, copy_y, copy_plane));
                        }
                    }
                }
            }
        }
        if keys.is_empty() {
            keys.push(template_key);
        }
        keys
    }
}

// ───────────────────────────────── the search ─────────────────────────────────

/// What a search found: the packed tiles of the route from the start (or the teleport landing it
/// begins on) to a goal, the index of the transport taken from each tile (-1 for none), and how many
/// tiles the search reached, whether or not it found a route (the route is empty when it did not).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoundPath {
    pub packed: Vec<i32>,
    pub transport_idx: Vec<i32>,
    pub tiles_reached: i32,
}

/// A transport arrival waiting in the held lane: the tile it was taken from, which transport, and the
/// level it lands at.
struct Arrival {
    from: i32,
    transport: usize,
    level: i32,
}

struct Search<'a> {
    collision: &'a dyn CollisionView,
    graph: &'a TransportGraph,
    availability: &'a [bool],
    live: &'a LiveSnapshot,
    goals: TileSet,
    most_tiles: i32,
    visited: Visited,
    queue: Queue,
    pending: HashMap<i32, Arrival>,
    pending_tiles: TileSet,
}

impl Search<'_> {
    /// `Pathfinder.buildPath`: the goal the search reached, if any.
    fn build_path(&mut self, start: i32, teleports: &[i32], penalty: i32) -> Option<i32> {
        self.visited.put(start, -1);
        self.queue.enqueue(start);
        self.step_off_a_blocked_start(start);
        self.seed_teleports(teleports, penalty);
        if self.goals.is_empty() {
            return None;
        }
        self.find_goal()
    }

    /// Lets a route leave a start tile the collision has blocked, which the player stands on all the
    /// same: every walkable tile beside it is reached in the first step.
    fn step_off_a_blocked_start(&mut self, start: i32) {
        if self.live.walkable(self.collision, start) {
            return;
        }
        for dx in -1..=1 {
            for dy in -1..=1 {
                let beside = dxy(start, dx, dy);
                if (dx != 0 || dy != 0)
                    && self.live.walkable(self.collision, beside)
                    && self.visited.put(beside, start)
                {
                    self.queue.enqueue(beside);
                }
            }
        }
    }

    /// Adds each teleport's landing as a further place the route may start from, held back until the
    /// walk is `penalty` steps out.
    fn seed_teleports(&mut self, teleports: &[i32], penalty: i32) {
        for &destination in teleports {
            if self.live.walkable(self.collision, destination) && self.visited.put(destination, -1)
            {
                self.queue.enqueue_at_level(destination, penalty);
            }
        }
    }

    fn find_goal(&mut self) -> Option<i32> {
        while !self.queue.is_empty() {
            if self.visited.size > self.most_tiles {
                return None;
            }
            let current = self.queue.dequeue()?;
            if !self.arrive(current) {
                continue;
            }
            if self.goals.contains(current) {
                return Some(current);
            }
            self.add_neighbors(current);
        }
        None
    }

    /// Takes a tile the search has just reached into the route tree. A tile walked to is in the tree
    /// already; one a transport leads to is put there when its turn in the held lane comes, unless
    /// walking reached it first. A held tile whose arrival was taken already is a stale copy and is not
    /// searched from again.
    fn arrive(&mut self, tile: i32) -> bool {
        if !self.pending_tiles.contains(tile) {
            return true;
        }
        match self.pending.remove(&tile) {
            None => false,
            Some(arrival) => {
                self.visited
                    .put_through(tile, arrival.from, arrival.transport);
                true
            }
        }
    }

    fn add_neighbors(&mut self, node: i32) {
        let (x, y, plane) = (tile_x(node), tile_y(node), tile_plane(node));
        let flags = if self.live.covers(x, y, plane) {
            self.live.all(x, y, plane)
        } else {
            self.collision.all(node)
        };
        match flags {
            0xFF => {
                for (dx, dy) in [
                    (-1, 0),
                    (1, 0),
                    (0, -1),
                    (0, 1),
                    (-1, -1),
                    (1, -1),
                    (-1, 1),
                    (1, 1),
                ] {
                    self.add_neighbor(node, compress(x + dx, y + dy, plane));
                }
            }
            0 => {}
            _ => {
                // West, east, south, north, then the diagonals: SW, SE, NW, NE.
                for (bit, dx, dy) in [
                    (0x08, -1, 0),
                    (0x10, 1, 0),
                    (0x40, 0, -1),
                    (0x02, 0, 1),
                    (0x20, -1, -1),
                    (0x80, 1, -1),
                    (0x01, -1, 1),
                    (0x04, 1, 1),
                ] {
                    if flags & bit != 0 {
                        self.add_neighbor(node, compress(x + dx, y + dy, plane));
                    }
                }
            }
        }
        self.check_transports(node);
    }

    fn check_transports(&mut self, node: i32) {
        let key = if self
            .live
            .covers(tile_x(node), tile_y(node), tile_plane(node))
        {
            self.live.template_key(node)
        } else {
            node
        };
        if key == -1 {
            return;
        }
        let graph = self.graph;
        for &index in graph.leaving(key) {
            if !self.availability.get(index).copied().unwrap_or(true) {
                continue;
            }
            let edge = graph.edges[index];
            let arrival = self.queue.level.wrapping_add(edge.steps);
            for destination in self.live.live_keys(edge.to) {
                if self.visited.contains(destination) {
                    continue;
                }
                if self
                    .pending
                    .get(&destination)
                    .is_some_and(|held| held.level <= arrival)
                {
                    continue;
                }
                self.pending.insert(
                    destination,
                    Arrival {
                        from: node,
                        transport: index,
                        level: arrival,
                    },
                );
                self.pending_tiles.insert(destination);
                self.queue.enqueue_at_level(destination, arrival);
            }
        }
    }

    fn add_neighbor(&mut self, node: i32, neighbor: i32) {
        if !self.held_by(neighbor, self.queue.level.wrapping_add(1))
            && self.visited.put(neighbor, node)
        {
            self.queue.enqueue(neighbor);
        }
    }

    /// Whether a transport lands on a tile no later than walking would reach it, so walking leaves the
    /// tile to that arrival: held tiles join the end of their level, after the tiles walked to from
    /// that level have been claimed.
    fn held_by(&self, tile: i32, level: i32) -> bool {
        self.pending_tiles.contains(tile)
            && self
                .pending
                .get(&tile)
                .is_some_and(|held| held.level <= level)
    }
}

/// `Pathfinder.find`: breadth-first search in which every level is one step from the start,
/// cardinal and diagonal neighbours join the next level, a transport's far end joins `steps` levels on
/// and a teleport's landing joins at `teleport_penalty` (not below 0).
///
/// `goals` are the raw target tiles: each is searched for at the copies of it the live layer covers
/// as well as at itself. `availability[i]` says whether transport `i` of the graph may be taken (a
/// transport beyond the mask may). At most `most_tiles` tiles are reached before the search gives up.
/// `live` is `None` for `LiveLayer.NONE`.
#[allow(clippy::too_many_arguments)]
pub fn find_path(
    collision: &dyn CollisionView,
    graph: &TransportGraph,
    start: i32,
    goals: &[i32],
    availability: &[bool],
    teleport_dests: &[i32],
    teleport_penalty: i32,
    most_tiles: i32,
    live: Option<&LiveSnapshot>,
) -> FoundPath {
    let none = LiveSnapshot::default();
    let live = live.unwrap_or(&none);
    let mut goal_set = TileSet::new();
    for &target in goals {
        for key in live.live_keys(target) {
            goal_set.insert(key);
        }
        goal_set.insert(target);
    }
    let mut search = Search {
        collision,
        graph,
        availability,
        live,
        goals: goal_set,
        most_tiles,
        visited: Visited::new(),
        queue: Queue::new(),
        pending: HashMap::new(),
        pending_tiles: TileSet::new(),
    };
    let reached = search.build_path(start, teleport_dests, teleport_penalty.max(0));
    let (packed, transport_idx) =
        reached.map_or((Vec::new(), Vec::new()), |goal| search.visited.path(goal));
    FoundPath {
        packed,
        transport_idx,
        tiles_reached: search.visited.size,
    }
}

/// `BoundedReach.anyReachable`: whether a route exists from `start` to any of `goals` that never
/// leaves the square of `size` tiles from (`west_x`, `south_y`) (on any plane), over the static map and
/// the transports with both ends inside it. False when the start or every goal lies outside.
#[allow(clippy::too_many_arguments)]
pub fn bounded_reachable(
    collision: &dyn CollisionView,
    graph: &TransportGraph,
    availability: &[bool],
    west_x: i32,
    south_y: i32,
    size: i32,
    start: i32,
    goals: &[i32],
) -> bool {
    let inside = |tile: i32| {
        let x = tile_x(tile).wrapping_sub(west_x);
        let y = tile_y(tile).wrapping_sub(south_y);
        x >= 0 && y >= 0 && x < size && y < size
    };
    let mut targets = TileSet::new();
    for &goal in goals.iter().filter(|&&goal| inside(goal)) {
        targets.insert(goal);
    }
    if targets.is_empty() || !inside(start) {
        return false;
    }
    let mut seen = TileSet::new();
    let mut queue = VecDeque::new();
    seen.insert(start);
    queue.push_back(start);
    while let Some(node) = queue.pop_front() {
        if targets.contains(node) {
            return true;
        }
        let (x, y, plane) = (tile_x(node), tile_y(node), tile_plane(node));
        let open = collision.all(node);
        for (bit, dx, dy) in [
            (0x01, -1, 1),
            (0x02, 0, 1),
            (0x04, 1, 1),
            (0x08, -1, 0),
            (0x10, 1, 0),
            (0x20, -1, -1),
            (0x40, 0, -1),
            (0x80, 1, -1),
        ] {
            if open & bit != 0 {
                let tile = compress(x + dx, y + dy, plane);
                if inside(tile) && seen.insert(tile) {
                    queue.push_back(tile);
                }
            }
        }
        for &index in graph.leaving(node) {
            if availability.get(index).copied().unwrap_or(true) {
                let tile = graph.edges[index].to;
                if inside(tile) && seen.insert(tile) {
                    queue.push_back(tile);
                }
            }
        }
    }
    false
}

// ───────────────────────────────── the seam ─────────────────────────────────

/// `Pathfinder.MOST_TILES`, the most `mostTiles` the seam accepts.
const MOST_TILES: i32 = 10_000_000; // recorded-literal: api/src/main/java/com/tonic/services/pathfinder/impl/Pathfinder.java:42
const MAX_SIDE: i32 = 512;

/// The value of a character of the standard Base64 alphabet.
fn sextet(byte: u8) -> Option<u32> {
    match byte {
        b'A'..=b'Z' => Some(u32::from(byte - b'A')),
        b'a'..=b'z' => Some(u32::from(byte - b'a') + 26),
        b'0'..=b'9' => Some(u32::from(byte - b'0') + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// `Base64.getDecoder().decode(text)` of JDK 11, which the seam decodes with: the standard alphabet, padding
/// left off or whole (`==` after two characters of a group, `=` after three), the bits a last character holds
/// beyond its bytes ignored, and nothing after the end, not even a stray `=`.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let src = text.as_bytes();
    let mut out = Vec::with_capacity(src.len() / 4 * 3 + 3);
    let (mut bits, mut shift, mut at) = (0u32, 18i32, 0usize);
    while at < src.len() {
        let byte = src[at];
        at += 1;
        let Some(six) = sextet(byte) else {
            if byte != b'=' {
                return None;
            }
            // padding at a group boundary, after one character of a group, or short of its second `=`
            let second_missing = shift == 6
                && (at == src.len() || {
                    at += 1;
                    src[at - 1] != b'='
                });
            if shift == 18 || second_missing {
                return None;
            }
            break;
        };
        bits |= six << shift;
        shift -= 6;
        if shift < 0 {
            out.extend([(bits >> 16) as u8, (bits >> 8) as u8, bits as u8]);
            (bits, shift) = (0, 18);
        }
    }
    match shift {
        6 => out.push((bits >> 16) as u8),
        0 => out.extend([(bits >> 16) as u8, (bits >> 8) as u8]),
        12 => return None,
        _ => {}
    }
    (at == src.len()).then_some(out)
}

/// Input the seam refuses, named by the field the seam checks first.
#[derive(Clone, Copy)]
struct Refused(&'static str);

type Check<T> = Result<T, Refused>;

fn int_of(value: Option<&Value>, field: &'static str) -> Check<i32> {
    value
        .and_then(Value::as_i64)
        .and_then(|number| i32::try_from(number).ok())
        .ok_or(Refused(field))
}

fn ints(value: Option<&Value>, field: &'static str) -> Check<Vec<i32>> {
    match value {
        Some(Value::Array(items)) => items.iter().map(|item| int_of(Some(item), field)).collect(),
        _ => Err(Refused(field)),
    }
}

fn bool_of(value: Option<&Value>, field: &'static str) -> Check<bool> {
    value.and_then(Value::as_bool).ok_or(Refused(field))
}

fn bools(value: Option<&Value>, field: &'static str) -> Check<Vec<bool>> {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| bool_of(Some(item), field))
            .collect(),
        _ => Err(Refused(field)),
    }
}

fn base64_of(value: Option<&Value>, field: &'static str) -> Check<Vec<u8>> {
    value
        .and_then(Value::as_str)
        .and_then(decode_base64)
        .ok_or(Refused(field))
}

fn root(json: &str) -> Check<Map<String, Value>> {
    match serde_json::from_str(json) {
        Ok(Value::Object(object)) => Ok(object),
        _ => Err(Refused("json")),
    }
}

/// The transport arrays and the availability mask that go with them.
struct Transports {
    graph: TransportGraph,
    availability: Vec<bool>,
}

fn transports(object: &Map<String, Value>) -> Check<Transports> {
    let Some(Value::Object(arrays)) = object.get("transports") else {
        return Err(Refused("transports"));
    };
    let from = ints(arrays.get("from"), "transports")?;
    let to = ints(arrays.get("to"), "transports")?;
    let duration = ints(arrays.get("duration"), "transports")?;
    let graph = register_transports(&from, &to, &duration).map_err(|_| Refused("transports"))?;
    let availability = bools(object.get("availability"), "availability")?;
    if availability.len() != from.len() {
        return Err(Refused("availability"));
    }
    Ok(Transports {
        graph,
        availability,
    })
}

/// The static map as a table of what it answers for the tiles it lists.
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

enum Collision {
    /// `null`: the original's missing map.
    Missing,
    Table(Table),
    /// `"walker"`: the real map, which only the original has.
    Walker,
}

fn collision(object: &Map<String, Value>) -> Check<Collision> {
    let refused = Refused("collision");
    match object.get("collision") {
        Some(Value::Null) => Ok(Collision::Missing),
        Some(Value::String(name)) if name == "walker" => Ok(Collision::Walker),
        Some(Value::Object(table)) => {
            let default_all = int_of(table.get("defaultAll"), "collision")?;
            let default_walkable = int_of(table.get("defaultWalkable"), "collision")?;
            let (Ok(default_all), 0..=1) = (u8::try_from(default_all), default_walkable) else {
                return Err(refused);
            };
            let Some(Value::Array(rows)) = table.get("table") else {
                return Err(refused);
            };
            let mut entries = HashMap::with_capacity(rows.len());
            for row in rows {
                let Value::Array(cells) = row else {
                    return Err(refused);
                };
                if cells.len() != 3 {
                    return Err(refused);
                }
                let cells = ints(Some(row), "collision")?;
                let (Ok(all), 0..=1) = (u8::try_from(cells[1]), cells[2]) else {
                    return Err(refused);
                };
                entries.insert(cells[0], (all, cells[2] == 1));
            }
            Ok(Collision::Table(Table {
                entries,
                default_all,
                default_walkable: default_walkable == 1,
            }))
        }
        _ => Err(refused),
    }
}

/// The layer of `live`, or `None` for `null`.
fn live(object: &Map<String, Value>) -> Check<Option<LiveSnapshot>> {
    let refused = Refused("live");
    let layer = match object.get("live") {
        Some(Value::Null) => return Ok(None),
        Some(Value::Object(layer)) => layer,
        _ => return Err(refused),
    };
    let mut snapshot = LiveSnapshot {
        base_x: int_of(layer.get("baseX"), "live")?,
        base_y: int_of(layer.get("baseY"), "live")?,
        size_x: int_of(layer.get("sizeX"), "live")?,
        size_y: int_of(layer.get("sizeY"), "live")?,
        ..LiveSnapshot::default()
    };
    if !(0..=MAX_SIDE).contains(&snapshot.size_x) || !(0..=MAX_SIDE).contains(&snapshot.size_y) {
        return Err(refused);
    }
    let margins = ints(layer.get("margins"), "live")?;
    let Ok(margins) = <[i32; 4]>::try_from(margins) else {
        return Err(refused);
    };
    if margins.iter().any(|&margin| margin < 0) {
        return Err(refused);
    }
    snapshot.margins = margins;
    snapshot.flags = base64_of(layer.get("flagsB64"), "live")?;
    snapshot.solid = base64_of(layer.get("solidB64"), "live")?;
    let cells = PLANES as usize * snapshot.size_x as usize * snapshot.size_y as usize;
    if snapshot.flags.len() != cells || snapshot.solid.len() != cells {
        return Err(refused);
    }
    snapshot.instanced = bool_of(layer.get("instanced"), "live")?;
    snapshot.inst_base_x = int_of(layer.get("instBaseX"), "live")?;
    snapshot.inst_base_y = int_of(layer.get("instBaseY"), "live")?;
    let Some(Value::Array(dims)) = layer.get("chunkDims") else {
        return Err(refused);
    };
    if dims.len() > PLANES as usize {
        return Err(refused);
    }
    let mut chunk_count = 0i64;
    for dim in dims {
        let &[columns, rows] = ints(Some(dim), "live")?.as_slice() else {
            return Err(refused);
        };
        if !(0..=256).contains(&columns) || !(0..=256).contains(&rows) {
            return Err(refused);
        }
        chunk_count += i64::from(columns) * i64::from(rows);
        snapshot.chunk_dims.push((columns, rows));
    }
    let raw = base64_of(layer.get("chunksB64"), "live")?;
    if raw.len() as i64 != chunk_count * 4 {
        return Err(refused);
    }
    snapshot.chunks = raw
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| i32::from_be_bytes(*word))
        .collect();
    Ok(Some(snapshot))
}

/// `{"error":{"class":..,"message":..}}` of an exception of the original.
fn error_json(class: &str, message: Option<&str>) -> String {
    json!({ "error": { "class": class, "message": message } }).to_string()
}

fn refusal_json(Refused(field): Refused) -> String {
    json!({ "invalidInput": field }).to_string()
}

fn reached_json(reached: bool) -> String {
    json!({ "reached": reached }).to_string()
}

fn write_array(out: &mut String, values: &[i32]) {
    out.push('[');
    for (i, value) in values.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "{value}");
    }
    out.push(']');
}

/// `Pathfinder.teleportStarting`: the index of the first teleport whose landing is the route's first
/// tile, -1 when there is none or the route starts on the start tile.
fn teleport_index(path: &[i32], start: i32, teleport_dests: &[i32]) -> i32 {
    match path.first() {
        Some(&first) if first != start => teleport_dests
            .iter()
            .position(|&destination| destination == first)
            .map_or(-1, |index| index as i32),
        _ => -1,
    }
}

/// Whether the single-target overload finds a walkable tile among a target and its copies
/// (`Pathfinder.anyWalkable`), or `None` when the original would reach the missing map first: the
/// first tile the layer does not cover.
fn any_walkable(
    live: &LiveSnapshot,
    collision: Option<&dyn CollisionView>,
    target: i32,
) -> Option<bool> {
    let mut tiles = live.live_keys(target);
    tiles.push(target);
    for tile in tiles {
        let (x, y, plane) = (tile_x(tile), tile_y(tile), tile_plane(tile));
        let walkable = if live.covers(x, y, plane) {
            live.standable(x, y, plane)
        } else {
            collision?.walkable(tile)
        };
        if walkable {
            return Some(true);
        }
    }
    Some(false)
}

fn run_find(input: &str) -> Check<String> {
    let object = root(input)?;
    let start = int_of(object.get("start"), "start")?;
    let goals = ints(object.get("goals"), "goals")?;
    let Transports {
        graph,
        availability,
    } = transports(&object)?;
    let teleport_dests = ints(object.get("teleportDests"), "teleportDests")?;
    let teleport_penalty = int_of(object.get("teleportPenalty"), "teleportPenalty")?;
    let most_tiles = match object.get("mostTiles") {
        None => None,
        Some(value) => Some(int_of(Some(value), "mostTiles")?),
    };
    if most_tiles.is_some_and(|tiles| tiles > MOST_TILES) {
        return Err(Refused("mostTiles"));
    }
    let single = bool_of(object.get("single"), "single")?;
    let snapshot = live(&object)?;
    let map = collision(&object)?;

    // `limitedTo` throws for a limit below 1.
    if most_tiles.is_some_and(|tiles| tiles < 1) {
        return Ok(error_json(
            "java.lang.IllegalArgumentException",
            Some("tiles cannot be less than 1"),
        ));
    }
    let table = match &map {
        Collision::Walker => {
            return Ok(error_json(
                "java.lang.UnsupportedOperationException",
                Some("the port has no walker collision map"),
            ));
        }
        Collision::Table(table) => Some(table),
        Collision::Missing => None,
    };
    let layer = snapshot.as_ref();
    let none = LiveSnapshot::default();
    let layer_or_none = layer.unwrap_or(&none);

    let mut targets = goals;
    if single {
        targets.truncate(1);
        if let Some(&target) = targets.first() {
            let view = table.map(|table| table as &dyn CollisionView);
            match any_walkable(layer_or_none, view, target) {
                None => return Ok(error_json("java.lang.NullPointerException", None)),
                Some(false) => targets.clear(),
                Some(true) => {}
            }
        }
    }
    let found = match table {
        Some(table) => find_path(
            table,
            &graph,
            start,
            &targets,
            &availability,
            &teleport_dests,
            teleport_penalty,
            most_tiles.unwrap_or(MOST_TILES),
            layer,
        ),
        // "Collision map is null": the original logs it and answers an empty route, never searching.
        None => FoundPath::default(),
    };
    let mut out = String::from("{\"path\":");
    write_array(&mut out, &found.packed);
    out.push_str(",\"transportIdx\":");
    write_array(&mut out, &found.transport_idx);
    let teleport = teleport_index(&found.packed, start, &teleport_dests);
    let _ = write!(
        out,
        ",\"tilesReached\":{},\"teleportIndex\":{teleport}}}",
        found.tiles_reached
    );
    Ok(out)
}

fn run_reach(input: &str) -> Check<String> {
    let object = root(input)?;
    let start = int_of(object.get("start"), "start")?;
    let goals = ints(object.get("goals"), "goals")?;
    let Transports {
        graph,
        availability,
    } = transports(&object)?;
    let west = int_of(object.get("west"), "west")?;
    let south = int_of(object.get("south"), "south")?;
    let size = int_of(object.get("size"), "size")?;
    if size > MAX_SIDE {
        return Err(Refused("size"));
    }
    let table = match collision(&object)? {
        Collision::Walker => {
            return Ok(error_json(
                "java.lang.UnsupportedOperationException",
                Some("the port has no walker collision map"),
            ));
        }
        Collision::Table(table) => table,
        // A null map is dereferenced when the search first asks it for a tile's directions.
        Collision::Missing => {
            let inside = |tile: i32| {
                let x = tile_x(tile).wrapping_sub(west);
                let y = tile_y(tile).wrapping_sub(south);
                x >= 0 && y >= 0 && x < size && y < size
            };
            if !goals.iter().any(|&goal| inside(goal)) || !inside(start) {
                return Ok(reached_json(false));
            }
            if goals.contains(&start) {
                return Ok(reached_json(true));
            }
            return Ok(error_json("java.lang.NullPointerException", None));
        }
    };
    let reached = bounded_reachable(
        &table,
        &graph,
        &availability,
        west,
        south,
        size,
        start,
        &goals,
    );
    Ok(reached_json(reached))
}

/// Port of `find` (`api/src/main/java/com/tonic/seams/PathfinderSeam.java:94`).
pub fn find(input_json: String) -> Result<String, String> {
    Ok(run_find(&input_json).unwrap_or_else(refusal_json))
}

/// Port of `boundedReach` (`api/src/main/java/com/tonic/seams/PathfinderSeam.java:112`).
pub fn bounded_reach(input_json: String) -> Result<String, String> {
    Ok(run_reach(&input_json).unwrap_or_else(refusal_json))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DIRECTIONS: [(u8, i32, i32); 8] = [
        (0x01, -1, 1),
        (0x02, 0, 1),
        (0x04, 1, 1),
        (0x08, -1, 0),
        (0x10, 1, 0),
        (0x20, -1, -1),
        (0x40, 0, -1),
        (0x80, 1, -1),
    ];

    fn tile(x: i32, y: i32) -> i32 {
        compress(x, y, 0)
    }

    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<(i32, i32)> {
        (x0..=x1)
            .flat_map(|x| (y0..=y1).map(move |y| (x, y)))
            .collect()
    }

    /// A static map of open tiles on plane 0 and nothing else: a step goes to an open tile, and a diagonal one
    /// only round no closed corner.
    fn table_of(open: &[(i32, i32)]) -> Table {
        let is_open = |x, y| open.contains(&(x, y));
        let mut entries = HashMap::new();
        for &(x, y) in open {
            let mut flags = 0u8;
            for (bit, dx, dy) in DIRECTIONS {
                let diagonal = dx != 0 && dy != 0;
                if is_open(x + dx, y + dy)
                    && (!diagonal || (is_open(x + dx, y) && is_open(x, y + dy)))
                {
                    flags |= bit;
                }
            }
            entries.insert(tile(x, y), (flags, true));
        }
        Table {
            entries,
            default_all: 0,
            default_walkable: false,
        }
    }

    fn nothing_registered() -> TransportGraph {
        register_transports(&[], &[], &[]).unwrap()
    }

    fn search(
        table: &Table,
        graph: &TransportGraph,
        start: i32,
        goals: &[i32],
        teleports: &[i32],
        penalty: i32,
        most: i32,
    ) -> FoundPath {
        find_path(
            table,
            graph,
            start,
            goals,
            &[],
            teleports,
            penalty,
            most,
            None,
        )
    }

    #[test]
    fn packed_tiles_wrap_like_java_ints() {
        assert_eq!(compress(-1, 5, 0), -1);
        assert_eq!(compress(0, -1, 3), -16384);
        assert_eq!(
            (tile_x(-16384), tile_y(-16384), tile_plane(-16384)),
            (0, 0x7FFF, 7)
        );
        assert_eq!(
            (tile_x(i32::MIN), tile_y(i32::MIN), tile_plane(i32::MIN)),
            (0, 0, 4)
        );
        assert_eq!(dxy(tile(5, 5), -1, 1), tile(4, 6));
        assert_eq!(dxy(i32::MAX, 1, 0), i32::MIN);
    }

    #[test]
    fn the_step_table_inverts_the_directions() {
        for (direction, (&dx, &dy)) in DX.iter().zip(&DY).enumerate() {
            assert_eq!(
                STEP_BY_OFFSET[((dx + 1) * 3 + dy + 1) as usize],
                direction as u8 + 1
            );
        }
        assert_eq!(STEP_BY_OFFSET[4], 0);
    }

    #[test]
    fn the_route_tree_keeps_the_first_parent_and_far_ones_aside() {
        let mut visited = Visited::new();
        assert!(visited.put(tile(5, 5), -1));
        assert!(visited.put(tile(6, 6), tile(5, 5)));
        assert!(!visited.put(tile(6, 6), tile(6, 5)));
        assert!(visited.put_through(compress(5, 5, 1), tile(5, 5), 7));
        assert!(visited.put(tile(40, 40), tile(5, 5)));
        assert_eq!(visited.parent(tile(5, 5)), -1);
        assert_eq!(visited.parent(tile(6, 6)), tile(5, 5));
        assert_eq!(visited.parent(compress(5, 5, 1)), tile(5, 5));
        assert_eq!(visited.parent(tile(40, 40)), tile(5, 5));
        assert_eq!(visited.parent(tile(9, 9)), -1);
        assert_eq!(visited.size, 4);
        let (packed, used) = visited.path(compress(5, 5, 1));
        assert_eq!(
            (packed, used),
            (vec![tile(5, 5), compress(5, 5, 1)], vec![7, -1])
        );
    }

    #[test]
    fn the_queue_lets_held_tiles_in_by_level_and_then_in_the_order_held() {
        let mut queue = Queue::new();
        queue.enqueue(10);
        queue.enqueue_at_level(20, 2);
        queue.enqueue_at_level(21, 2);
        queue.enqueue_at_level(22, 1);
        let mut taken = Vec::new();
        while !queue.is_empty() {
            let tile = queue.dequeue().unwrap();
            taken.push((tile, queue.level));
        }
        assert_eq!(taken, vec![(10, 0), (22, 1), (20, 2), (21, 2)]);
        assert_eq!(queue.dequeue(), None);
    }

    #[test]
    fn an_empty_ring_jumps_to_the_first_held_level() {
        let mut queue = Queue::new();
        queue.enqueue(1);
        queue.enqueue_at_level(2, 50);
        queue.enqueue_at_level(3, 7);
        let mut taken = Vec::new();
        while let Some(tile) = queue.dequeue() {
            taken.push((tile, queue.level));
        }
        assert_eq!(taken, vec![(1, 0), (3, 7), (2, 50)]);
    }

    #[test]
    fn a_held_level_below_the_current_one_joins_at_once() {
        let mut queue = Queue::new();
        queue.enqueue(1);
        queue.enqueue_at_level(9, -4);
        assert_eq!(queue.dequeue(), Some(1));
        assert_eq!(queue.dequeue(), Some(9));
        assert_eq!(queue.level, 0);
    }

    #[test]
    fn tiles_queued_during_a_level_wait_for_the_next() {
        let mut queue = Queue::new();
        queue.enqueue(1);
        assert_eq!(queue.dequeue(), Some(1));
        queue.enqueue(2);
        queue.enqueue_at_level(3, 1);
        queue.enqueue(4);
        let order: Vec<_> = std::iter::from_fn(|| queue.dequeue()).collect();
        assert_eq!(order, vec![2, 4, 3]);
    }

    #[test]
    fn transports_weigh_two_steps_a_tick_and_at_least_one() {
        let graph = register_transports(
            &[1, 2, 3, 4, 5],
            &[9, 9, 9, 9, 9],
            &[0, -3, 1, 1 << 30, i32::MAX],
        )
        .unwrap();
        let steps: Vec<_> = graph.edges.iter().map(|edge| edge.steps).collect();
        assert_eq!(steps, vec![1, 1, 2, 1, 1]);
        assert!(register_transports(&[1], &[], &[1]).is_err());
    }

    #[test]
    fn a_corridor_is_walked_and_every_tile_of_it_reached() {
        let table = table_of(&rect(100, 200, 105, 200));
        let found = search(
            &table,
            &nothing_registered(),
            tile(100, 200),
            &[tile(105, 200)],
            &[],
            25,
            1000,
        );
        let expected: Vec<_> = (100..=105).map(|x| tile(x, 200)).collect();
        assert_eq!(found.packed, expected);
        assert_eq!(found.transport_idx, vec![-1; 6]);
        assert_eq!(found.tiles_reached, 6);
    }

    #[test]
    fn the_tile_limit_is_checked_before_every_take() {
        let table = table_of(&rect(100, 200, 109, 200));
        let graph = nothing_registered();
        let goal = [tile(109, 200)];
        let abort = search(&table, &graph, tile(100, 200), &goal, &[], 25, 3);
        assert_eq!((abort.packed.len(), abort.tiles_reached), (0, 4));
        let found = search(&table, &graph, tile(100, 200), &goal, &[], 25, 10);
        assert_eq!((found.packed.len(), found.tiles_reached), (10, 10));
        // The goal is queued once the tenth tile is reached, but 10 tiles are more than a limit of 9.
        let late = search(&table, &graph, tile(100, 200), &goal, &[], 25, 9);
        assert_eq!((late.packed.len(), late.tiles_reached), (0, 10));
    }

    #[test]
    fn a_blocked_start_steps_off_onto_every_walkable_tile_beside_it() {
        let mut open = rect(99, 199, 101, 201);
        open.retain(|&t| t != (100, 200));
        let table = table_of(&open);
        let found = search(
            &table,
            &nothing_registered(),
            tile(100, 200),
            &[tile(101, 201)],
            &[],
            25,
            100,
        );
        assert_eq!(found.packed, vec![tile(100, 200), tile(101, 201)]);
        assert_eq!(found.tiles_reached, 9);
    }

    #[test]
    fn no_goal_still_counts_the_seeds() {
        let table = table_of(&rect(100, 200, 105, 200));
        let found = search(
            &table,
            &nothing_registered(),
            tile(100, 200),
            &[],
            &[tile(104, 200), tile(104, 200), tile(900, 900)],
            25,
            100,
        );
        assert_eq!((found.packed.len(), found.tiles_reached), (0, 2));
    }

    #[test]
    fn the_first_of_two_equal_transports_is_kept() {
        let table = table_of(&rect(100, 200, 111, 200));
        let start = tile(100, 200);
        let goal = [tile(111, 200)];
        let leave = [tile(104, 200), tile(104, 200)];
        let land = [tile(109, 200), tile(109, 200)];
        let walk = |first, second| {
            let graph = register_transports(&leave, &land, &[first, second]).unwrap();
            find_path(
                &table,
                &graph,
                start,
                &goal,
                &[true, true],
                &[],
                25,
                1000,
                None,
            )
        };
        let tied = walk(2, 2);
        let expected: Vec<_> = [100, 101, 102, 103, 104, 109, 110, 111]
            .map(|x| tile(x, 200))
            .to_vec();
        assert_eq!(tied.packed, expected);
        assert_eq!(tied.transport_idx, vec![-1, -1, -1, -1, 0, -1, -1, -1]);
        assert_eq!(walk(3, 1).transport_idx[4], 1);
        assert_eq!(walk(1, 3).transport_idx[4], 0);
        let graph = register_transports(&leave, &land, &[2, 2]).unwrap();
        let second_only = find_path(
            &table,
            &graph,
            start,
            &goal,
            &[false, true],
            &[],
            25,
            1000,
            None,
        );
        assert_eq!(second_only.transport_idx[4], 1);
        let none = find_path(
            &table,
            &graph,
            start,
            &goal,
            &[false, false],
            &[],
            25,
            1000,
            None,
        );
        assert_eq!(none.transport_idx, vec![-1; 12]);
    }

    #[test]
    fn a_teleport_wins_only_when_penalty_and_walk_from_it_are_shorter() {
        let table = table_of(&rect(100, 200, 139, 202));
        let graph = nothing_registered();
        let (start, goal, landing) = (tile(100, 201), [tile(139, 201)], [tile(130, 201)]);
        let teleported = search(&table, &graph, start, &goal, &landing, 25, 100_000);
        assert_eq!(teleported.packed.len(), 10);
        assert_eq!(teleported.packed[0], landing[0]);
        let walked = search(&table, &graph, start, &goal, &landing, 31, 100_000);
        assert_eq!(walked.packed.len(), 40);
        assert_eq!(walked.packed[0], start);
        let negative = search(&table, &graph, start, &goal, &landing, -9, 100_000);
        assert_eq!(negative.packed[0], landing[0]);
    }

    #[test]
    fn a_transport_landing_may_be_far_from_the_walk_and_chains_on() {
        let table = table_of(&rect(100, 200, 103, 200));
        let graph = register_transports(
            &[tile(102, 200), tile(900, 900)],
            &[tile(900, 900), tile(103, 200)],
            &[1, 4],
        )
        .unwrap();
        let found = find_path(
            &table,
            &graph,
            tile(100, 200),
            &[tile(103, 200)],
            &[],
            &[],
            25,
            1000,
            None,
        );
        // Walking to 103 takes 3 levels, round the far tile 2 + 8; walking wins and the transports go unused.
        assert_eq!(found.transport_idx, vec![-1; 4]);
        let to_far = find_path(
            &table,
            &graph,
            tile(100, 200),
            &[tile(900, 900)],
            &[],
            &[],
            25,
            1000,
            None,
        );
        assert_eq!(
            (to_far.packed.last().copied(), to_far.transport_idx[2]),
            (Some(tile(900, 900)), 0)
        );
    }

    fn instance_of(rotation: i32) -> LiveSnapshot {
        let chunk = (400 << 14) | (400 << 3) | (rotation << 1);
        LiveSnapshot {
            base_x: 6400,
            base_y: 6400,
            size_x: 8,
            size_y: 8,
            flags: vec![0; 256],
            solid: vec![0; 256],
            instanced: true,
            inst_base_x: 6400,
            inst_base_y: 6400,
            chunk_dims: vec![(1, 1)],
            chunks: vec![chunk],
            ..LiveSnapshot::default()
        }
    }

    #[test]
    fn instance_chunks_map_template_tiles_through_their_rotation() {
        let template = tile(3203, 3201);
        for (rotation, (x, y)) in [(6403, 6401), (6401, 6404), (6404, 6406), (6406, 6403)]
            .into_iter()
            .enumerate()
        {
            let layer = instance_of(rotation as i32);
            assert_eq!(
                layer.live_keys(template),
                vec![tile(x, y)],
                "rotation {rotation}"
            );
            assert_eq!(
                layer.template_key(tile(x, y)),
                template,
                "rotation {rotation}"
            );
        }
        let layer = instance_of(0);
        assert_eq!(layer.template_key(tile(6408, 6400)), -1);
        assert_eq!(layer.live_keys(tile(3300, 3300)), vec![tile(3300, 3300)]);
        assert_eq!(layer.template_key(compress(6403, 6401, 5)), -1);
        let plain = LiveSnapshot::default();
        assert_eq!(plain.template_key(template), template);
        assert_eq!(plain.live_keys(template), vec![template]);
    }

    #[test]
    fn a_goal_with_several_copies_ends_at_the_nearest() {
        let mut layer = instance_of(0);
        layer.size_x = 16;
        layer.chunk_dims = vec![(2, 1)];
        layer.chunks.push(layer.chunks[0]);
        let open = rect(6400, 6400, 6415, 6407);
        layer.flags = vec![0; 4 * 16 * 8];
        let own = table_of(&open);
        for &(x, y) in &open {
            layer.flags[((x - 6400) * 8 + (y - 6400)) as usize] = own.all(tile(x, y));
        }
        let goal = [tile(3201, 3201)];
        let nothing = table_of(&[]);
        let found = find_path(
            &nothing,
            &nothing_registered(),
            tile(6412, 6405),
            &goal,
            &[],
            &[],
            25,
            1000,
            Some(&layer),
        );
        assert_eq!(found.packed.last().copied(), Some(tile(6409, 6401)));
        assert_eq!(found.packed.len(), 5);
    }

    #[test]
    fn bounded_reach_takes_a_transport_only_when_both_ends_are_inside() {
        let mut open = rect(100, 200, 109, 200);
        open.extend(rect(120, 200, 129, 200));
        let table = table_of(&open);
        let graph = register_transports(&[tile(109, 200)], &[tile(129, 200)], &[1]).unwrap();
        let reach = |size, mask: &[bool]| {
            bounded_reachable(
                &table,
                &graph,
                mask,
                100,
                200,
                size,
                tile(100, 200),
                &[tile(120, 200)],
            )
        };
        assert!(reach(30, &[true]));
        assert!(!reach(26, &[true]));
        assert!(!reach(30, &[false]));
        assert!(reach(30, &[]));
        assert!(!bounded_reachable(
            &table,
            &graph,
            &[true],
            100,
            200,
            30,
            tile(100, 200),
            &[tile(150, 200)]
        ));
        assert!(!bounded_reachable(
            &table,
            &graph,
            &[true],
            101,
            200,
            30,
            tile(100, 200),
            &[tile(105, 200)]
        ));
        assert!(bounded_reachable(
            &table,
            &graph,
            &[true],
            100,
            200,
            30,
            tile(100, 200),
            &[tile(100, 200)]
        ));
    }

    fn document(extra: Value) -> String {
        let mut doc = json!({
            "start": tile(100, 200), "goals": [tile(101, 200)],
            "transports": {"from": [], "to": [], "duration": []}, "availability": [],
            "teleportDests": [], "teleportPenalty": 25, "mostTiles": 100, "single": false, "live": null,
            "collision": {"table": [[tile(100, 200), 16, 1], [tile(101, 200), 8, 1]], "defaultAll": 0, "defaultWalkable": 0},
        });
        if let (Value::Object(base), Value::Object(more)) = (&mut doc, extra) {
            base.extend(more);
        }
        doc.to_string()
    }

    #[test]
    fn the_seam_answers_in_the_seams_json() {
        let a = tile(100, 200);
        assert_eq!(
            find(document(json!({}))).unwrap(),
            format!(
                "{{\"path\":[{a},{}],\"transportIdx\":[-1,-1],\"tilesReached\":2,\"teleportIndex\":-1}}",
                a + 1
            )
        );
        assert_eq!(
            find(document(json!({"mostTiles": 0}))).unwrap(),
            "{\"error\":{\"class\":\"java.lang.IllegalArgumentException\",\"message\":\"tiles cannot be less than 1\"}}"
        );
        assert_eq!(
            find(document(json!({"mostTiles": 10_000_001}))).unwrap(),
            "{\"invalidInput\":\"mostTiles\"}"
        );
        assert_eq!(
            find(document(json!({"single": true, "collision": null}))).unwrap(),
            "{\"error\":{\"class\":\"java.lang.NullPointerException\",\"message\":null}}"
        );
        assert_eq!(
            find(document(json!({"collision": null}))).unwrap(),
            "{\"path\":[],\"transportIdx\":[],\"tilesReached\":0,\"teleportIndex\":-1}"
        );
        assert!(
            find(document(json!({"collision": "walker"})))
                .unwrap()
                .starts_with("{\"error\":")
        );
        for junk in ["", "{", "[]", "null", "{\"start\":1,}"] {
            assert_eq!(find(junk.into()).unwrap(), "{\"invalidInput\":\"json\"}");
        }
        assert_eq!(find("{}".into()).unwrap(), "{\"invalidInput\":\"start\"}");
        assert_eq!(
            find(document(json!({"availability": [true]}))).unwrap(),
            "{\"invalidInput\":\"availability\"}"
        );
    }

    #[test]
    fn the_seam_reaches_a_missing_map_as_the_original_does() {
        let reach = |doc: Value| bounded_reach(doc.to_string()).unwrap();
        let base = json!({
            "start": tile(100, 200), "goals": [tile(100, 200)],
            "transports": {"from": [], "to": [], "duration": []}, "availability": [],
            "west": 100, "south": 200, "size": 10, "collision": null,
        });
        assert_eq!(reach(base.clone()), "{\"reached\":true}");
        let mut apart = base.clone();
        apart["goals"] = json!([tile(105, 200)]);
        assert_eq!(
            reach(apart.clone()),
            "{\"error\":{\"class\":\"java.lang.NullPointerException\",\"message\":null}}"
        );
        apart["goals"] = json!([tile(500, 200)]);
        assert_eq!(reach(apart), "{\"reached\":false}");
        let mut big = base;
        big["size"] = json!(513);
        assert_eq!(reach(big), "{\"invalidInput\":\"size\"}");
    }

    #[test]
    fn base64_is_taken_as_the_jdk_takes_it() {
        let four = Some(vec![0, 0x64, 0x0C, 0x80]);
        assert_eq!(decode_base64(""), Some(vec![]));
        assert_eq!(decode_base64("AGQMgA=="), four);
        // padding may be left off, and the spare bits of a last character are ignored
        assert_eq!(decode_base64("AGQMgA"), four);
        assert_eq!(decode_base64("AGQMgB=="), four);
        assert_eq!(decode_base64("AAA="), Some(vec![0, 0]));
        assert_eq!(decode_base64("AAA"), Some(vec![0, 0]));
        assert_eq!(decode_base64("AAAA"), Some(vec![0, 0, 0]));
        // half a padding, padding after a whole group or too much of it, a dangling character, anything after it
        for refused in [
            "AGQMgA=",
            "AGQMgA===",
            "AGQM====",
            "AGQMg",
            "AGQMg=",
            "AAA==",
            "AAAA=",
            "A",
            "=",
            "=AAA",
            "AGQMgA==AAAA",
            "AA A",
            "AA\n",
            "-_",
            "AA\u{c1}A",
        ] {
            assert_eq!(decode_base64(refused), None, "{refused:?}");
        }
    }

    /// A transport of 2^30 - 1 ticks weighs 2^31 - 2 steps: taken at level 3 its arrival level wraps, in Java
    /// `int`s, to a very negative one, so the landing joins the very next level; a teleport held at level 8 then
    /// reaches the goal before the walk from the landing does, and one held at level 12 does not.
    #[test]
    fn an_arrival_level_that_wraps_joins_at_once() {
        let mut corridor: Vec<_> = (3200..=3203)
            .chain(3208..=3215)
            .map(|x| (x, 3200))
            .collect();
        corridor.extend((3208..=3215).map(|x| (x, 3201)));
        let table = table_of(&corridor);
        let graph = register_transports(&[tile(3203, 3200)], &[tile(3208, 3200)], &[(1 << 30) - 1])
            .unwrap();
        let go = |teleports: &[i32], penalty| {
            find_path(
                &table,
                &graph,
                tile(3200, 3200),
                &[tile(3215, 3200)],
                &[true],
                teleports,
                penalty,
                500,
                None,
            )
        };
        let walked = go(&[], 25);
        let expected: Vec<_> = [
            3200, 3201, 3202, 3203, 3208, 3209, 3210, 3211, 3212, 3213, 3214, 3215,
        ]
        .map(|x| tile(x, 3200))
        .to_vec();
        assert_eq!(walked.packed, expected);
        assert_eq!(walked.transport_idx[3], 0);
        let side = tile(3214, 3201);
        assert_eq!(go(&[side], 8).packed, vec![side, tile(3215, 3200)]);
        assert_eq!(go(&[side], 12).packed, walked.packed);
    }

    /// `InstanceMap.toLive` adds `baseX + x * 8 + localX` in wrapping Java `int` arithmetic;
    /// `live_keys` must not panic in debug builds when `inst_base_x`/`inst_base_y` are near `i32::MAX`.
    #[test]
    fn live_keys_wraps_near_int_max() {
        let chunk = ((3200 / 8) << 14) | ((3200 / 8) << 3);
        let snap = LiveSnapshot {
            base_x: i32::MIN,
            base_y: 6400,
            size_x: 8,
            size_y: 8,
            margins: [0, 0, 0, 0],
            flags: vec![0xFF; 4 * 64],
            solid: vec![0; 4 * 64],
            instanced: true,
            inst_base_x: i32::MAX,
            inst_base_y: 6400,
            chunk_dims: vec![(1, 1)],
            chunks: vec![chunk],
        };
        // local_x = 1 => copy_x = i32::MAX.wrapping_add(1) = i32::MIN, which `covers` accepts.
        let keys = snap.live_keys(tile(3201, 3200));
        assert_eq!(keys, vec![compress(i32::MIN, 6400, 0)]);

        let snap_y = LiveSnapshot {
            base_x: 6400,
            base_y: 6400,
            inst_base_x: 6400,
            inst_base_y: i32::MAX,
            ..snap
        };
        // local_y = 1 => copy_y wraps to i32::MIN, outside base_y=6400, so template key is returned.
        assert_eq!(snap_y.live_keys(tile(3200, 3201)), vec![tile(3200, 3201)]);
    }
}

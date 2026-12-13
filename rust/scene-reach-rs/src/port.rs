//! The Rust port of `api/src/main/java/com/tonic/seams/SceneReachSeam.java`: the scene-local
//! searches of `SceneFlood`, `WalkDistances` and `StrategicPathing` (with `LocalCollisionMap`'s
//! edge tests).
//!
//! `flood_scene`, `walk_distances_scene` and `strategic_path_scene` are the typed production
//! entry points. `flood`, `walk_distances` and `strategic_path` are the seam exports: they check
//! the dimensions like the seam, mirror the allocation failures and wrapping arithmetic of the
//! original where it can be reached, and call the production functions.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

/// `CollisionDataFlag.BLOCK_MOVEMENT_FULL`: object, floor decoration and floor. The line of
/// sight bits (including 0x20000) do not take a tile up.
const BLOCK_FULL: i32 = OBJECT | FLOOR_DECORATION | FLOOR;
const OBJECT: i32 = 0x100;
const FLOOR_DECORATION: i32 = 0x40000;
const FLOOR: i32 = 0x200000;
const NORTH: i32 = 0x2;
const EAST: i32 = 0x8;
const SOUTH: i32 = 0x20;
const WEST: i32 = 0x80;
const NORTH_WEST: i32 = 0x1;
const NORTH_EAST: i32 = 0x4;
const SOUTH_EAST: i32 = 0x10;
const SOUTH_WEST: i32 = 0x40;

// `LocalCollisionMap.BLOCKED_*`: a full block, the edge itself or either corner on that side.
const BLOCKED_NORTH: i32 = BLOCK_FULL | NORTH | NORTH_EAST | NORTH_WEST;
const BLOCKED_EAST: i32 = BLOCK_FULL | EAST | NORTH_EAST | SOUTH_EAST;
const BLOCKED_SOUTH: i32 = BLOCK_FULL | SOUTH | SOUTH_EAST | SOUTH_WEST;
const BLOCKED_WEST: i32 = BLOCK_FULL | WEST | NORTH_WEST | SOUTH_WEST;

/// The largest length HotSpot gives an object array; longer ones fail with the VM limit.
const VM_ARRAY_LIMIT: i64 = 2_147_483_645;
/// Largest scene the search allocates; beyond it the original runs out of heap.
const MAX_SCENE: i32 = 46_340;
/// Most cells the faithful flood slow path allocates.
const MAX_FLOOD_CELLS: i32 = 1 << 28;

fn oob(index: i32, len: usize) -> String {
    format!("Index {index} out of bounds for length {len}")
}

thread_local! {
    static FLOOD_STACK: RefCell<Vec<(u32, u32)>> = const { RefCell::new(Vec::new()) };
    static WALK_QUEUE: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

// ---------------------------------------------------------------------------------------------
// SceneFlood
// ---------------------------------------------------------------------------------------------

/// `SceneFlood.floodFlat`: the tiles reachable from a start by stepping across edges that
/// the source tile does not block, onto tiles nothing takes up. `flags` holds the plane as
/// `(x + inset) * height + (y + inset)` over `width * height` tiles; `out` becomes
/// `size_x * size_y` flags by `x * size_y + y`, all false when the start is off the scene.
/// The start is included even where something takes it up.
///
/// The scene must lie inside `flags`: `inset + size_x <= width`, `inset + size_y <= height`.
#[allow(clippy::too_many_arguments)]
pub fn flood_scene(
    flags: &[i32],
    width: usize,
    height: usize,
    inset: usize,
    size_x: usize,
    size_y: usize,
    start_x: i32,
    start_y: i32,
    out: &mut Vec<bool>,
) {
    out.clear();
    out.resize(size_x * size_y, false);
    let (Ok(sx), Ok(sy)) = (usize::try_from(start_x), usize::try_from(start_y)) else {
        return;
    };
    if sx >= size_x || sy >= size_y {
        return;
    }
    let flags = &flags[..width * height];
    FLOOD_STACK.with(|cell| {
        let mut stack = cell.borrow_mut();
        stack.clear();
        out[sx * size_y + sy] = true;
        stack.push((sx as u32, sy as u32));
        while let Some((x, y)) = stack.pop() {
            let (x, y) = (x as usize, y as usize);
            let from = flags[(x + inset) * height + y + inset];
            let mut step = |tx: usize, ty: usize| {
                let i = tx * size_y + ty;
                if !out[i] && flags[(tx + inset) * height + ty + inset] & BLOCK_FULL == 0 {
                    out[i] = true;
                    stack.push((tx as u32, ty as u32));
                }
            };
            if y > 0 && from & SOUTH == 0 {
                step(x, y - 1);
            }
            if y + 1 < size_y && from & NORTH == 0 {
                step(x, y + 1);
            }
            if x > 0 && from & WEST == 0 {
                step(x - 1, y);
            }
            if x + 1 < size_x && from & EAST == 0 {
                step(x + 1, y);
            }
        }
    });
}

/// `SceneFlood.floodFlat` with Java's `int` arithmetic and array checks, for the dimensions the
/// seam lets through although `inset + size` wraps or a side does not fit the 16 bits the
/// original packs a tile into.
fn flood_unchecked(
    flags: &[i32],
    height: i32,
    inset: i32,
    size_x: i32,
    size_y: i32,
    start_x: i32,
    start_y: i32,
) -> Result<Vec<bool>, String> {
    let at = |i: i32, len: usize| {
        usize::try_from(i)
            .ok()
            .filter(|&u| u < len)
            .ok_or_else(|| format!("ArrayIndexOutOfBoundsException: {}", oob(i, len)))
    };
    let cells = size_x.wrapping_mul(size_y);
    if cells < 0 {
        return Err(format!("NegativeArraySizeException: {cells}"));
    }
    if i64::from(cells) > VM_ARRAY_LIMIT {
        return Err("OutOfMemoryError: Requested array size exceeds VM limit".to_string());
    }
    if cells > MAX_FLOOD_CELLS {
        return Err("OutOfMemoryError: Java heap space".to_string());
    }
    let mut visited = vec![false; cells as usize];
    if start_x < 0 || start_y < 0 || start_x >= size_x || start_y >= size_y {
        return Ok(visited);
    }
    let first = at(
        start_x.wrapping_mul(size_y).wrapping_add(start_y),
        visited.len(),
    )?;
    visited[first] = true;
    let mut queue = VecDeque::from([start_x << 16 | start_y]);
    while let Some(point) = queue.pop_front() {
        let from_x = ((point as u32) >> 16) as i32;
        let from_y = point & 0xFFFF;
        let from_at = from_x
            .wrapping_add(inset)
            .wrapping_mul(height)
            .wrapping_add(from_y.wrapping_add(inset));
        let from = flags[at(from_at, flags.len())?];
        for (dx, dy, bit) in [(0, -1, SOUTH), (0, 1, NORTH), (-1, 0, WEST), (1, 0, EAST)] {
            let to_x = from_x.wrapping_add(dx);
            let to_y = from_y.wrapping_add(dy);
            if to_x < 0 || to_y < 0 || to_x >= size_x || to_y >= size_y {
                continue;
            }
            let i = at(to_x.wrapping_mul(size_y).wrapping_add(to_y), visited.len())?;
            if visited[i] || from & bit != 0 {
                continue;
            }
            let to_at = to_x
                .wrapping_add(inset)
                .wrapping_mul(height)
                .wrapping_add(to_y.wrapping_add(inset));
            if flags[at(to_at, flags.len())?] & BLOCK_FULL != 0 {
                continue;
            }
            visited[i] = true;
            queue.push_back(to_x << 16 | to_y);
        }
    }
    Ok(visited)
}

/// Port of `flood` (`api/src/main/java/com/tonic/seams/SceneReachSeam.java:16`).
#[allow(clippy::too_many_arguments)]
pub fn flood(
    flags: Vec<i64>,
    width: i64,
    height: i64,
    inset: i64,
    size_x: i64,
    size_y: i64,
    start_x: i64,
    start_y: i64,
) -> Result<Vec<bool>, String> {
    let [width, height, inset, size_x, size_y, start_x, start_y] =
        [width, height, inset, size_x, size_y, start_x, start_y].map(|v| v as i32);
    // The seam adds in `int`, so a huge inset slips past the fit checks.
    if width < 0
        || height < 0
        || size_x < 0
        || size_y < 0
        || inset < 0
        || i64::from(width) * i64::from(height) != flags.len() as i64
        || inset.wrapping_add(size_x) > width
        || inset.wrapping_add(size_y) > height
    {
        // The message the seam throws.
        return Err("IllegalArgumentException: bad scene dimensions".to_string());
    }
    let flags: Vec<i32> = flags.iter().map(|&v| v as i32).collect();
    let fits = i64::from(inset) + i64::from(size_x) <= i64::from(width)
        && i64::from(inset) + i64::from(size_y) <= i64::from(height)
        && size_x <= 0xFFFF
        && size_y <= 0xFFFF;
    if !fits {
        return flood_unchecked(&flags, height, inset, size_x, size_y, start_x, start_y);
    }
    let mut out = Vec::new();
    flood_scene(
        &flags,
        width as usize,
        height as usize,
        inset as usize,
        size_x as usize,
        size_y as usize,
        start_x,
        start_y,
        &mut out,
    );
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// WalkDistances / LiveCollision
// ---------------------------------------------------------------------------------------------

/// `LiveCollision.edge`.
fn edge(dx: i32, dy: i32) -> i32 {
    if dy > 0 {
        NORTH
    } else if dy < 0 {
        SOUTH
    } else if dx > 0 {
        EAST
    } else {
        WEST
    }
}

/// `LiveCollision.corner`.
fn corner(dx: i32, dy: i32) -> i32 {
    match (dx > 0, dy > 0) {
        (true, true) => NORTH_EAST,
        (false, true) => NORTH_WEST,
        (true, false) => SOUTH_EAST,
        (false, false) => SOUTH_WEST,
    }
}

/// `LiveCollision.canMove` for a step whose source and target lie on the scene.
fn can_move(flags: &[i32], size_y: usize, x: i32, y: i32, dx: i32, dy: i32) -> bool {
    let at = |ax: i32, ay: i32| flags[ax as usize * size_y + ay as usize];
    let from = at(x, y);
    if at(x + dx, y + dy) & BLOCK_FULL != 0 {
        return false;
    }
    if dx == 0 || dy == 0 {
        return from & edge(dx, dy) == 0;
    }
    let vertical = edge(0, dy);
    let horizontal = edge(dx, 0);
    from & (vertical | horizontal | corner(dx, dy)) == 0
        && at(x + dx, y) & vertical == 0
        && at(x, y + dy) & horizontal == 0
        && at(x + dx, y) & BLOCK_FULL == 0
        && at(x, y + dy) & BLOCK_FULL == 0
}

/// `WalkDistances.search`: how many steps the walk from a tile takes to each tile of the scene,
/// `-1` where it cannot be made. `flags` is the plane by `x * size_y + y`; `out` becomes
/// `size_x * size_y` distances by the same index, all `-1` when the start is off the scene.
pub fn walk_distances_scene(
    flags: &[i32],
    size_x: usize,
    size_y: usize,
    start_x: i32,
    start_y: i32,
    out: &mut Vec<i32>,
) {
    const DX: [i32; 8] = [-1, 0, 1, -1, 1, -1, 0, 1];
    const DY: [i32; 8] = [1, 1, 1, 0, 0, -1, -1, -1];
    out.clear();
    out.resize(size_x * size_y, -1);
    let (Ok(sx), Ok(sy)) = (usize::try_from(start_x), usize::try_from(start_y)) else {
        return;
    };
    if sx >= size_x || sy >= size_y {
        return;
    }
    let flags = &flags[..size_x * size_y];
    WALK_QUEUE.with(|cell| {
        let mut queue = cell.borrow_mut();
        queue.clear();
        out[sx * size_y + sy] = 0;
        queue.push((sx * size_y + sy) as u32);
        let mut head = 0;
        while head < queue.len() {
            let at = queue[head] as usize;
            head += 1;
            let (x, y) = ((at / size_y) as i32, (at % size_y) as i32);
            let steps = out[at];
            for (dx, dy) in DX.into_iter().zip(DY) {
                let (tx, ty) = (x + dx, y + dy);
                if tx < 0 || ty < 0 || tx as usize >= size_x || ty as usize >= size_y {
                    continue;
                }
                let to = tx as usize * size_y + ty as usize;
                if out[to] != -1 || !can_move(flags, size_y, x, y, dx, dy) {
                    continue;
                }
                out[to] = steps + 1;
                queue.push(to as u32);
            }
        }
    });
}

/// Port of `walkDistances` (`api/src/main/java/com/tonic/seams/SceneReachSeam.java:25`).
pub fn walk_distances(
    flags: Vec<i64>,
    size_x: i64,
    size_y: i64,
    start_x: i64,
    start_y: i64,
) -> Result<Vec<i64>, String> {
    if size_x <= 0
        || size_y <= 0
        || size_x * size_y != flags.len() as i64
        || start_x < 0
        || start_y < 0
        || start_x >= size_x
        || start_y >= size_y
    {
        // The message the seam throws.
        return Err("IllegalArgumentException: bad walkDistances dimensions".to_string());
    }
    let flags: Vec<i32> = flags.iter().map(|&v| v as i32).collect();
    let mut out = Vec::new();
    walk_distances_scene(
        &flags,
        size_x as usize,
        size_y as usize,
        start_x as i32,
        start_y as i32,
        &mut out,
    );
    Ok(out.into_iter().map(i64::from).collect())
}

// ---------------------------------------------------------------------------------------------
// StrategicPathing / LocalCollisionMap
// ---------------------------------------------------------------------------------------------

/// `WorldPointUtil.compress`, in `int` arithmetic: bits overlap outside x < 16384, y < 32768,
/// plane < 8.
fn compress(x: i32, y: i32, z: i32) -> i32 {
    x | y << 14 | z << 29
}

/// The player view's tiles, as `LocalCollisionMap` keeps them in a map from `compress`.
enum Tiles<'a> {
    Absent,
    /// The view lies where `compress` is injective, so a key decodes to the tile it names.
    Dense {
        flags: &'a [i32],
        w: usize,
        h: usize,
    },
    /// Anything else: the same map, later tiles replacing earlier ones with the same key.
    Hashed(HashMap<i32, i32>),
}

struct View<'a> {
    tiles: Tiles<'a>,
    base_x: i32,
    base_y: i32,
    plane: i32,
    /// What `local_plane << 29` keeps of the plane.
    plane_bits: u32,
}

impl<'a> View<'a> {
    fn new(
        flags: Option<&'a [i32]>,
        w: usize,
        h: usize,
        base_x: i32,
        base_y: i32,
        local_plane: i32,
        plane: i32,
    ) -> Self {
        let tiles = match flags {
            Some(flags) if w > 0 && h > 0 => {
                let dense = base_x >= 0
                    && base_y >= 0
                    && base_x as usize + w <= 16384
                    && base_y as usize + h <= 32768;
                if dense {
                    Tiles::Dense { flags, w, h }
                } else {
                    let mut map = HashMap::with_capacity(w * h);
                    for lx in 0..w {
                        for ly in 0..h {
                            let key = compress(
                                base_x.wrapping_add(lx as i32),
                                base_y.wrapping_add(ly as i32),
                                local_plane,
                            );
                            map.insert(key, flags[lx * h + ly]);
                        }
                    }
                    Tiles::Hashed(map)
                }
            }
            _ => Tiles::Absent,
        };
        View {
            tiles,
            base_x,
            base_y,
            plane,
            plane_bits: (local_plane << 29) as u32 >> 29,
        }
    }

    /// The flags `LocalCollisionMap.getFlags` sees at a world tile on the searched plane; a
    /// tile the view does not hold is a full block.
    fn flags_at(&self, x: i32, y: i32) -> i32 {
        let key = compress(x, y, self.plane);
        match &self.tiles {
            Tiles::Absent => BLOCK_FULL,
            Tiles::Hashed(map) => map.get(&key).copied().unwrap_or(BLOCK_FULL),
            Tiles::Dense { flags, w, h } => {
                if key as u32 >> 29 != self.plane_bits {
                    return BLOCK_FULL;
                }
                let lx = (key & 0x3FFF) - self.base_x;
                let ly = ((key >> 14) & 0x7FFF) - self.base_y;
                if lx as u32 as usize >= *w || ly as u32 as usize >= *h {
                    return BLOCK_FULL;
                }
                flags
                    .get(lx as usize * h + ly as usize)
                    .copied()
                    .unwrap_or(BLOCK_FULL)
            }
        }
    }
}

const EDGE_N: u16 = 1;
const EDGE_E: u16 = 2;
const EDGE_S: u16 = 4;
const EDGE_W: u16 = 8;
const KNOWN: u16 = 0x10;
const GOAL: u16 = 0x20;
const DANGEROUS: u16 = 0x40;
const IMPASSIBLE: u16 = 0x80;
const VISITED: u16 = 0x100;

/// `StrategicPathing.DIRECTIONS_MAP`, in order.
const MOVES: [(i32, i32); 24] = [
    (-2, 0),
    (0, 2),
    (2, 0),
    (0, -2),
    (1, 0),
    (0, 1),
    (-1, 0),
    (0, -1),
    (1, 1),
    (-1, -1),
    (-1, 1),
    (1, -1),
    (-2, 2),
    (-2, -2),
    (2, 2),
    (2, -2),
    (-2, -1),
    (-2, 1),
    (-1, -2),
    (-1, 2),
    (1, -2),
    (1, 2),
    (2, -1),
    (2, 1),
];

/// One search. Tiles are scene coordinates (`world - base`); every tile the move checks name
/// lies in the box of the move, hence on the scene. `tiles` holds per scene tile the sets it
/// is in, whether it was reached, and the lazily computed `LocalCollisionMap.n/e/s/w`.
struct Search<'a> {
    n: i32,
    base_x: i32,
    base_y: i32,
    view: View<'a>,
    tiles: Vec<u16>,
}

impl Search<'_> {
    fn slot(&self, x: i32, y: i32) -> Option<usize> {
        (x >= 0 && y >= 0 && x < self.n && y < self.n)
            .then(|| x as usize * self.n as usize + y as usize)
    }

    fn compute_edges(&self, x: i32, y: i32) -> u16 {
        let (wx, wy) = (self.base_x.wrapping_add(x), self.base_y.wrapping_add(y));
        let here = self.view.flags_at(wx, wy);
        let up = self.view.flags_at(wx, wy.wrapping_add(1));
        let right = self.view.flags_at(wx.wrapping_add(1), wy);
        let down = self.view.flags_at(wx, wy.wrapping_sub(1));
        let left = self.view.flags_at(wx.wrapping_sub(1), wy);
        let mut edges = 0;
        if here & BLOCKED_NORTH != 0 || up & BLOCKED_SOUTH != 0 {
            edges |= EDGE_N;
        }
        if here & BLOCKED_EAST != 0 || right & BLOCKED_WEST != 0 {
            edges |= EDGE_E;
        }
        if here & BLOCKED_SOUTH != 0 || down & BLOCKED_NORTH != 0 {
            edges |= EDGE_S;
        }
        if here & BLOCKED_WEST != 0 || left & BLOCKED_EAST != 0 {
            edges |= EDGE_W;
        }
        edges
    }

    fn edges(&mut self, x: i32, y: i32) -> u16 {
        let Some(i) = self.slot(x, y) else {
            return self.compute_edges(x, y);
        };
        if self.tiles[i] & KNOWN == 0 {
            let edges = self.compute_edges(x, y);
            self.tiles[i] |= KNOWN | edges;
        }
        self.tiles[i] & 0xF
    }

    fn n(&mut self, x: i32, y: i32) -> bool {
        self.edges(x, y) & EDGE_N != 0
    }
    fn e(&mut self, x: i32, y: i32) -> bool {
        self.edges(x, y) & EDGE_E != 0
    }
    fn s(&mut self, x: i32, y: i32) -> bool {
        self.edges(x, y) & EDGE_S != 0
    }
    fn w(&mut self, x: i32, y: i32) -> bool {
        self.edges(x, y) & EDGE_W != 0
    }

    fn ne(&mut self, x: i32, y: i32) -> bool {
        self.n(x, y)
            || self.e(x, y)
            || self.s(x, y + 1)
            || self.w(x + 1, y)
            || self.s(x + 1, y + 1)
            || self.w(x + 1, y + 1)
    }
    fn se(&mut self, x: i32, y: i32) -> bool {
        self.s(x, y)
            || self.e(x, y)
            || self.n(x, y - 1)
            || self.w(x + 1, y)
            || self.n(x + 1, y - 1)
            || self.w(x + 1, y - 1)
    }
    fn sw(&mut self, x: i32, y: i32) -> bool {
        self.s(x, y)
            || self.w(x, y)
            || self.n(x, y - 1)
            || self.e(x - 1, y)
            || self.n(x - 1, y - 1)
            || self.e(x - 1, y - 1)
    }
    fn nw(&mut self, x: i32, y: i32) -> bool {
        self.n(x, y)
            || self.w(x, y)
            || self.s(x, y + 1)
            || self.e(x - 1, y)
            || self.s(x - 1, y + 1)
            || self.e(x - 1, y + 1)
    }

    /// Whether the tile is in `impassible`.
    fn imp(&self, x: i32, y: i32) -> bool {
        self.slot(x, y)
            .is_some_and(|i| self.tiles[i] & IMPASSIBLE != 0)
    }

    // Single-tile diagonals.
    fn nw_obstructed(&mut self, x: i32, y: i32) -> bool {
        if self.imp(x - 1, y) || self.w(x, y) {
            return true;
        }
        self.imp(x, y + 1) || self.n(x, y)
    }
    fn ne_obstructed(&mut self, x: i32, y: i32) -> bool {
        if self.imp(x + 1, y) || self.e(x, y) {
            return true;
        }
        self.imp(x, y + 1) || self.n(x, y)
    }
    fn se_obstructed(&mut self, x: i32, y: i32) -> bool {
        if self.imp(x + 1, y) || self.e(x, y) {
            return true;
        }
        self.imp(x, y - 1) || self.s(x, y)
    }
    fn sw_obstructed(&mut self, x: i32, y: i32) -> bool {
        if self.imp(x - 1, y) || self.w(x, y) {
            return true;
        }
        self.imp(x, y - 1) || self.s(x, y)
    }

    // Far cardinals.
    fn far_n_obstructed(&mut self, x: i32, y: i32) -> bool {
        self.imp(x, y + 1) || self.n(x, y) || self.n(x, y + 1)
    }
    fn far_s_obstructed(&mut self, x: i32, y: i32) -> bool {
        self.imp(x, y - 1) || self.s(x, y) || self.s(x, y - 1)
    }
    fn far_e_obstructed(&mut self, x: i32, y: i32) -> bool {
        self.imp(x + 1, y) || self.e(x, y) || self.e(x + 1, y)
    }
    fn far_w_obstructed(&mut self, x: i32, y: i32) -> bool {
        self.imp(x - 1, y) || self.w(x, y) || self.w(x - 1, y)
    }

    // Far diagonals.
    fn far_sw_obstructed(&mut self, x: i32, y: i32) -> bool {
        if self.imp(x - 1, y - 2) || self.imp(x - 2, y - 1) {
            return true;
        }
        if self.imp(x, y - 1) || self.s(x, y) {
            return true;
        }
        if self.imp(x - 1, y) || self.w(x, y) {
            return true;
        }
        self.imp(x - 1, y - 1) || self.sw(x, y)
    }
    fn far_nw_obstructed(&mut self, x: i32, y: i32) -> bool {
        if self.imp(x - 1, y + 2) || self.imp(x - 2, y + 1) {
            return true;
        }
        if self.imp(x, y + 1) || self.n(x, y) {
            return true;
        }
        if self.imp(x - 1, y) || self.w(x, y) {
            return true;
        }
        self.imp(x - 1, y + 1) || self.nw(x, y)
    }
    fn far_ne_obstructed(&mut self, x: i32, y: i32) -> bool {
        if self.imp(x + 1, y + 2) || self.imp(x + 2, y + 1) {
            return true;
        }
        if self.imp(x, y + 1) || self.n(x, y) {
            return true;
        }
        if self.imp(x + 1, y) || self.e(x, y) {
            return true;
        }
        self.imp(x + 1, y + 1) || self.ne(x, y)
    }
    fn far_se_obstructed(&mut self, x: i32, y: i32) -> bool {
        if self.imp(x + 1, y - 2) || self.imp(x + 2, y - 1) {
            return true;
        }
        if self.imp(x, y - 1) || self.s(x, y) {
            return true;
        }
        if self.imp(x + 1, y) || self.e(x, y) {
            return true;
        }
        self.imp(x + 1, y - 1) || self.se(x, y)
    }

    // L-shaped moves.
    fn north_east_l_obstructed(&mut self, x: i32, y: i32) -> bool {
        if self.imp(x + 1, y + 1) || self.ne(x, y) {
            return true;
        }
        if self.imp(x, y + 1) || self.n(x, y) {
            return true;
        }
        self.imp(x, y + 2) || self.n(x, y + 1)
    }
    fn east_north_l_obstructed(&mut self, x: i32, y: i32) -> bool {
        if self.imp(x + 1, y + 1) || self.ne(x, y) {
            return true;
        }
        if self.imp(x + 1, y) || self.e(x, y) {
            return true;
        }
        self.imp(x + 2, y) || self.e(x + 1, y)
    }
    fn east_south_l_obstructed(&mut self, x: i32, y: i32) -> bool {
        if self.imp(x + 1, y - 1) || self.se(x, y) {
            return true;
        }
        if self.imp(x + 1, y) || self.e(x, y) {
            return true;
        }
        self.imp(x + 2, y) || self.e(x + 1, y)
    }
    fn south_east_l_obstructed(&mut self, x: i32, y: i32) -> bool {
        if self.imp(x + 1, y - 1) || self.se(x, y) {
            return true;
        }
        if self.imp(x, y - 1) || self.s(x, y) {
            return true;
        }
        self.imp(x, y - 2) || self.s(x, y - 1)
    }
    fn south_west_l_obstructed(&mut self, x: i32, y: i32) -> bool {
        if self.imp(x - 1, y - 1) || self.sw(x, y) {
            return true;
        }
        if self.imp(x, y - 1) || self.s(x, y) {
            return true;
        }
        self.imp(x, y - 2) || self.s(x, y - 1)
    }
    fn west_south_l_obstructed(&mut self, x: i32, y: i32) -> bool {
        if self.imp(x - 1, y - 1) || self.sw(x, y) {
            return true;
        }
        if self.imp(x - 1, y) || self.w(x, y) {
            return true;
        }
        self.imp(x - 2, y) || self.w(x - 1, y)
    }
    fn west_north_l_obstructed(&mut self, x: i32, y: i32) -> bool {
        if self.imp(x - 1, y + 1) || self.nw(x, y) {
            return true;
        }
        if self.imp(x - 1, y) || self.w(x, y) {
            return true;
        }
        self.imp(x - 2, y) || self.w(x - 1, y)
    }
    fn north_west_l_obstructed(&mut self, x: i32, y: i32) -> bool {
        if self.imp(x - 1, y + 1) || self.nw(x, y) {
            return true;
        }
        if self.imp(x, y + 1) || self.n(x, y) {
            return true;
        }
        self.imp(x, y + 2) || self.n(x, y + 1)
    }

    /// The move's check, as `StrategicPathing.searchFlagsFlat` picks it.
    fn obstructed(&mut self, x: i32, y: i32, dx: i32, dy: i32) -> bool {
        match (dx, dy) {
            (1, 0) => self.e(x, y),
            (-1, 0) => self.w(x, y),
            (0, 1) => self.n(x, y),
            (0, -1) => self.s(x, y),
            (-2, 0) => self.far_w_obstructed(x, y),
            (2, 0) => self.far_e_obstructed(x, y),
            (0, -2) => self.far_s_obstructed(x, y),
            (0, 2) => self.far_n_obstructed(x, y),
            (1, 2) => self.north_east_l_obstructed(x, y),
            (2, 1) => self.east_north_l_obstructed(x, y),
            (2, -1) => self.east_south_l_obstructed(x, y),
            (1, -2) => self.south_east_l_obstructed(x, y),
            (-1, -2) => self.south_west_l_obstructed(x, y),
            (-2, -1) => self.west_south_l_obstructed(x, y),
            (-2, 1) => self.west_north_l_obstructed(x, y),
            (-1, 2) => self.north_west_l_obstructed(x, y),
            (1, -1) => self.se_obstructed(x, y),
            (1, 1) => self.ne_obstructed(x, y),
            (-1, 1) => self.nw_obstructed(x, y),
            (-1, -1) => self.sw_obstructed(x, y),
            (-2, -2) => self.far_sw_obstructed(x, y),
            (-2, 2) => self.far_nw_obstructed(x, y),
            (2, -2) => self.far_se_obstructed(x, y),
            (2, 2) => self.far_ne_obstructed(x, y),
            _ => false,
        }
    }

    /// Marks the tiles of a packed-coordinate set that lie on the scene. Every tile a search
    /// tests is on the scene, so the others never matter.
    fn mark(&mut self, packed: &[i64], bit: u16) {
        for &v in packed {
            let x = i64::from((v >> 32) as i32) - i64::from(self.base_x);
            let y = i64::from(v as i32) - i64::from(self.base_y);
            if (0..i64::from(self.n)).contains(&x) && (0..i64::from(self.n)).contains(&y) {
                self.tiles[x as usize * self.n as usize + y as usize] |= bit;
            }
        }
    }
}

/// `StrategicPathing.searchFlagsFlat`: a breadth-first search over the 24 moves, in the order of
/// `DIRECTIONS_MAP`, from the start to any goal over a scene of `scene_size` squared world tiles
/// based at (`base_x`, `base_y`), with collision from the player's view (`local_flags` by
/// `x * local_h + y` over `local_w` by `local_h` tiles at the local base and plane, absent
/// when `None`). `dangerous` and `impassible` hold packed `(x << 32) | (y & 0xFFFFFFFF)`
/// tiles: neither may be stepped onto, and `impassible` ones may not be crossed by a far or
/// L-shaped move either.
///
/// Returns the packed tiles after the start up to the goal, `Some(vec![])` when the start is a
/// goal, `None` when no goal is reachable, and for a start off the scene the message of the
/// `ArrayIndexOutOfBoundsException` the original throws (`x` first), as
/// `Index <i> out of bounds for length <scene_size>`.
#[allow(clippy::too_many_arguments)]
pub fn strategic_path_scene(
    scene_size: i32,
    base_x: i32,
    base_y: i32,
    plane: i32,
    local_flags: Option<&[i32]>,
    local_w: usize,
    local_h: usize,
    local_base_x: i32,
    local_base_y: i32,
    local_plane: i32,
    start_x: i32,
    start_y: i32,
    goals: &[i64],
    dangerous: &[i64],
    impassible: &[i64],
) -> Result<Option<Vec<i64>>, String> {
    if !(1..=MAX_SCENE).contains(&scene_size) {
        return Err(format!("scene size {scene_size} is not searchable"));
    }
    let start_scene_x = start_x.wrapping_sub(base_x);
    let start_scene_y = start_y.wrapping_sub(base_y);
    let size = scene_size as usize;
    if !(0..scene_size).contains(&start_scene_x) {
        return Err(oob(start_scene_x, size));
    }
    if !(0..scene_size).contains(&start_scene_y) {
        return Err(oob(start_scene_y, size));
    }
    if goals.is_empty() {
        return Ok(None);
    }
    let mut search = Search {
        n: scene_size,
        base_x,
        base_y,
        view: View::new(
            local_flags,
            local_w,
            local_h,
            local_base_x,
            local_base_y,
            local_plane,
            plane,
        ),
        tiles: vec![0; size * size],
    };
    search.mark(goals, GOAL);
    search.mark(dangerous, DANGEROUS);
    search.mark(impassible, IMPASSIBLE);
    // A far edge past the largest int makes every neighbour test fail in the original.
    let moves_possible =
        base_x.checked_add(scene_size).is_some() && base_y.checked_add(scene_size).is_some();

    let start = start_scene_x as usize * size + start_scene_y as usize;
    search.tiles[start] |= VISITED;
    // Each entry: the tile and the queue position it was reached from.
    let mut queue: Vec<(u32, u32)> = Vec::with_capacity(size.min(4096));
    queue.push((start as u32, u32::MAX));
    let mut head = 0;
    while head < queue.len() {
        let at = queue[head].0 as usize;
        let (x, y) = ((at / size) as i32, (at % size) as i32);
        if search.tiles[at] & GOAL != 0 {
            let mut path = Vec::new();
            let mut node = head;
            while queue[node].1 != u32::MAX {
                let tile = queue[node].0 as usize;
                let wx = i64::from(base_x) + (tile / size) as i64;
                let wy = i64::from(base_y) + (tile % size) as i64;
                path.push(wx << 32 | (wy & 0xFFFF_FFFF));
                node = queue[node].1 as usize;
            }
            path.reverse();
            return Ok(Some(path));
        }
        if moves_possible {
            for (dx, dy) in MOVES {
                let (nx, ny) = (x + dx, y + dy);
                let Some(next) = search.slot(nx, ny) else {
                    continue;
                };
                if search.tiles[next] & (VISITED | DANGEROUS | IMPASSIBLE) != 0
                    || search.obstructed(x, y, dx, dy)
                {
                    continue;
                }
                search.tiles[next] |= VISITED;
                queue.push((next as u32, head as u32));
            }
        }
        head += 1;
    }
    Ok(None)
}

/// `SeamJson.escapeString`: quotes, backslashes and anything outside printable ASCII escaped.
fn json_string(text: &str) -> String {
    let mut out = String::from('"');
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

fn json_key(key: &str) -> String {
    format!("{}:", json_string(key))
}

/// What the seam writes for a caught throwable: the error object with its class and message.
fn error_json(class: &str, message: &str) -> String {
    let error = format!(
        "{{{}{},{}{}}}",
        json_key("class"),
        json_string(&format!("java.lang.{class}")),
        json_key("message"),
        json_string(message)
    );
    format!("{{{}{error}}}", json_key("error"))
}

/// Port of `strategicPath` (`api/src/main/java/com/tonic/seams/SceneReachSeam.java:37`).
#[allow(clippy::too_many_arguments)]
pub fn strategic_path(
    scene_size: i64,
    base_x: i64,
    base_y: i64,
    plane: i64,
    local_flags: Vec<i64>,
    local_w: i64,
    local_h: i64,
    local_base_x: i64,
    local_base_y: i64,
    local_plane: i64,
    start_x: i64,
    start_y: i64,
    goals: Vec<i64>,
    dangerous: Vec<i64>,
    impassible: Vec<i64>,
) -> Result<String, String> {
    if scene_size <= 0
        || local_w < -1
        || (local_w >= 0 && (local_h < 0 || local_w * local_h != local_flags.len() as i64))
    {
        return Ok(format!("{{\"invalidInput\":\"{}\"}}", "dims"));
    }
    // `new int[localW][localH]`, then `new boolean[sceneSize][sceneSize]`.
    if local_w > VM_ARRAY_LIMIT || scene_size > VM_ARRAY_LIMIT {
        return Ok(error_json(
            "OutOfMemoryError",
            "Requested array size exceeds VM limit",
        ));
    }
    if scene_size > i64::from(MAX_SCENE) {
        return Ok(error_json("OutOfMemoryError", "Java heap space"));
    }
    let flags: Vec<i32> = local_flags.iter().map(|&v| v as i32).collect();
    let result = strategic_path_scene(
        scene_size as i32,
        base_x as i32,
        base_y as i32,
        plane as i32,
        (local_w >= 0).then_some(flags.as_slice()),
        local_w.max(0) as usize,
        local_h.max(0) as usize,
        local_base_x as i32,
        local_base_y as i32,
        local_plane as i32,
        start_x as i32,
        start_y as i32,
        &goals,
        &dangerous,
        &impassible,
    );
    Ok(match result {
        Err(message) => error_json("ArrayIndexOutOfBoundsException", &message),
        Ok(path) => {
            let body = path.map_or_else(
                || String::from("null"),
                |tiles| {
                    let tiles: Vec<String> = tiles
                        .iter()
                        .map(|&v| format!("[{},{}]", (v >> 32) as i32, v as i32))
                        .collect();
                    format!("[{}]", tiles.join(","))
                },
            );
            format!("{{{}{body}}}", json_key("path"))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(x: i32, y: i32) -> i64 {
        i64::from(x) << 32 | (i64::from(y) & 0xFFFF_FFFF)
    }

    fn flood_of(flags: &[i32], w: usize, h: usize, sx: i32, sy: i32) -> Vec<bool> {
        let mut out = Vec::new();
        flood_scene(flags, w, h, 0, w, h, sx, sy, &mut out);
        out
    }

    #[test]
    fn flood_stops_at_source_edges_and_full_blocks_but_keeps_a_blocked_start() {
        // 3 wide, 2 high, index x * 2 + y. Tile (1,0) is blocked, (1,1) cannot step east.
        let mut flags = vec![0; 6];
        flags[2] = 0x100;
        flags[3] = EAST;
        // From (0,0) the column x = 1 is reached through its upper tile but not passed.
        assert_eq!(
            flood_of(&flags, 3, 2, 0, 0),
            vec![true, true, false, true, false, false]
        );
        // A blocked start is part of the result and still steps out of it.
        assert_eq!(flood_of(&flags, 3, 2, 1, 0), vec![true; 6]);
        // Line of sight bits stop nothing; the edge of the target tile is not tested.
        let see = vec![0x20000 | 0x400 | 0x1000, 0, SOUTH, 0, 0, 0];
        assert!(flood_of(&see, 3, 2, 0, 0).iter().all(|&v| v));
        assert_eq!(flood_of(&see, 3, 2, 9, 0), vec![false; 6]);
    }

    #[test]
    fn flood_reads_the_scene_through_the_inset_only() {
        // 2x2 scene inside a 4x3 array with an inset of 1 and everything blocked around it.
        let mut flags = vec![BLOCK_FULL; 12];
        for (x, y) in [(1, 1), (1, 2), (2, 1), (2, 2)] {
            flags[x * 3 + y] = 0;
        }
        flags[2 * 3 + 2] = EAST;
        let mut out = vec![true; 99];
        flood_scene(&flags, 4, 3, 1, 2, 2, 1, 1, &mut out);
        assert_eq!(out, vec![true, true, true, true]);
        flags[5] = BLOCK_FULL;
        flood_scene(&flags, 4, 3, 1, 2, 2, 0, 0, &mut out);
        assert_eq!(out, vec![true, false, true, true]);
    }

    #[test]
    fn flood_seam_mirrors_the_original_on_wrapping_sizes() {
        let args = |inset: i64, sx: i64, sy: i64| flood(vec![], 0, 2, inset, 100, sy, sx, 1);
        assert_eq!(
            args(2_147_483_647, 1, 2_147_483_647).unwrap_err(),
            "NegativeArraySizeException: -100"
        );
        assert!(flood(vec![0; 4], 2, 2, 1, 2, 2, 0, 0).is_err());
        assert_eq!(
            flood(vec![], 0, 0, 2_147_483_647, 1, 1, 0, 0).unwrap_err(),
            "ArrayIndexOutOfBoundsException: Index 2147483647 out of bounds for length 0"
        );
    }

    #[test]
    fn distances_step_diagonally_only_round_clear_corners() {
        // 3x3, index x * 3 + y, start in the middle.
        let mut out = Vec::new();
        let open = vec![0; 9];
        walk_distances_scene(&open, 3, 3, 1, 1, &mut out);
        assert_eq!(out, vec![1, 1, 1, 1, 0, 1, 1, 1, 1]);
        // A wall on the middle's north edge stops north and both northern diagonals.
        let mut walled = open.clone();
        walled[4] = NORTH;
        walk_distances_scene(&walled, 3, 3, 1, 1, &mut out);
        assert_eq!(out[5], 3);
        assert_eq!(out[2], 2);
        // A blocked tile beside the diagonal stops it, and blocked targets are never entered.
        let mut pillar = open.clone();
        pillar[2 * 3 + 1] = 0x100;
        walk_distances_scene(&pillar, 3, 3, 1, 1, &mut out);
        assert_eq!(out[2 * 3 + 1], -1);
        assert_eq!(out[2 * 3 + 2], 2);
        assert_eq!(out[2 * 3], 2);
        // A corner bit on the source stops that diagonal only.
        let mut corner = open.clone();
        corner[4] = NORTH_EAST;
        walk_distances_scene(&corner, 3, 3, 1, 1, &mut out);
        assert_eq!(out[2 * 3 + 2], 2);
        assert_eq!(out[2 * 3 + 1], 1);
        // Off the scene nothing is reached and the buffer is resized.
        walk_distances_scene(&open, 3, 3, 3, 0, &mut out);
        assert_eq!(out, vec![-1; 9]);
    }

    #[test]
    fn distance_seam_rejects_what_the_seam_rejects() {
        assert_eq!(
            walk_distances(vec![0; 4], 2, 2, 0, 2).unwrap_err(),
            "IllegalArgumentException: bad walkDistances dimensions"
        );
        assert_eq!(
            walk_distances(vec![0; 4], 2, 2, 1, 1).unwrap(),
            vec![1, 1, 1, 0]
        );
    }

    fn open_scene(
        goals: &[i64],
        dangerous: &[i64],
        impassible: &[i64],
        flags: Option<&[i32]>,
        start: (i32, i32),
    ) -> Result<Option<Vec<i64>>, String> {
        strategic_path_scene(
            7, 100, 200, 0, flags, 7, 7, 100, 200, 0, start.0, start.1, goals, dangerous,
            impassible,
        )
    }

    #[test]
    fn path_prefers_the_first_move_that_reaches_the_goal() {
        let flags = vec![0; 49];
        let far_east = open_scene(&[pack(105, 203)], &[], &[], Some(&flags), (103, 203));
        assert_eq!(far_east, Ok(Some(vec![pack(105, 203)])));
        let knight = open_scene(&[pack(104, 205)], &[], &[], Some(&flags), (103, 203));
        assert_eq!(knight, Ok(Some(vec![pack(104, 205)])));
        assert_eq!(
            open_scene(&[pack(103, 203)], &[], &[], Some(&flags), (103, 203)),
            Ok(Some(vec![]))
        );
        assert_eq!(
            open_scene(&[pack(103, 203)], &[], &[], None, (103, 203)),
            Ok(Some(vec![]))
        );
        assert_eq!(
            open_scene(&[pack(105, 203)], &[], &[], None, (103, 203)),
            Ok(None)
        );
        assert_eq!(
            open_scene(&[], &[], &[], Some(&flags), (103, 203)),
            Ok(None)
        );
        assert_eq!(
            open_scene(&[pack(900, 900)], &[], &[], Some(&flags), (103, 203)),
            Ok(None)
        );
    }

    #[test]
    fn impassible_tiles_stop_the_jump_over_them_and_dangerous_ones_do_not() {
        let flags = vec![0; 49];
        let goal = [pack(105, 203)];
        let over = pack(104, 203);
        assert_eq!(
            open_scene(&goal, &[over], &[], Some(&flags), (103, 203)),
            Ok(Some(vec![pack(105, 203)]))
        );
        let around = open_scene(&goal, &[], &[over], Some(&flags), (103, 203))
            .unwrap()
            .unwrap();
        assert!(around.len() > 1);
        assert!(!around.contains(&over));
        // The destination itself is out for both.
        let none: &[i64] = &[];
        for (dangerous, impassible) in [(&goal[..], none), (none, &goal[..])] {
            assert_eq!(
                open_scene(&goal, dangerous, impassible, Some(&flags), (103, 203)),
                Ok(None)
            );
        }
    }

    #[test]
    fn walls_in_the_players_view_decide_and_a_view_elsewhere_blocks_everything() {
        let mut flags = vec![0; 49];
        // Full row at y = 4 (scene), except x = 6.
        for x in 0..6 {
            flags[x * 7 + 4] = 0x100;
        }
        let goal = [pack(103, 205)];
        let path = open_scene(&goal, &[], &[], Some(&flags), (103, 203))
            .unwrap()
            .unwrap();
        assert!(path.len() > 1);
        assert!(
            path.iter()
                .all(|&p| (p as i32 - 200) != 4 || (p >> 32) as i32 == 106)
        );
        // The same walls through a view one tile over: the tiles it lacks are full blocks.
        let shifted = strategic_path_scene(
            7,
            100,
            200,
            0,
            Some(&flags),
            7,
            7,
            101,
            200,
            0,
            103,
            203,
            &goal,
            &[],
            &[],
        );
        assert_eq!(shifted, Ok(None));
        let other_plane = strategic_path_scene(
            7,
            100,
            200,
            0,
            Some(&flags),
            7,
            7,
            100,
            200,
            1,
            103,
            203,
            &goal,
            &[],
            &[],
        );
        assert_eq!(other_plane, Ok(None));
        // A plane that wraps onto the view's reads the view.
        let aliased = strategic_path_scene(
            7,
            100,
            200,
            8,
            Some(&flags),
            7,
            7,
            100,
            200,
            0,
            103,
            203,
            &goal,
            &[],
            &[],
        );
        assert_eq!(aliased, Ok(Some(path)));
    }

    #[test]
    fn views_where_compress_collides_keep_the_last_tile_written() {
        // Tiles (0,1) and (16384,0) share a key; the later one's flags win.
        let mut flags = vec![0; 16385 * 2];
        flags[16384 * 2 + 1] = BLOCK_FULL;
        let blocked = strategic_path_scene(
            8,
            0,
            0,
            0,
            Some(&flags),
            16385,
            2,
            0,
            0,
            0,
            0,
            0,
            &[pack(0, 1)],
            &[],
            &[],
        );
        assert_ne!(blocked, Ok(Some(vec![pack(0, 1)])));
        let open = vec![0; 16385 * 2];
        let reached = strategic_path_scene(
            8,
            0,
            0,
            0,
            Some(&open),
            16385,
            2,
            0,
            0,
            0,
            0,
            0,
            &[pack(0, 1)],
            &[],
            &[],
        );
        assert_eq!(reached, Ok(Some(vec![pack(0, 1)])));
        // Searching past x = 16383 over a view that fits reads the tile one row up.
        let mut inside = vec![0; 16384 * 3];
        inside[1] = BLOCK_FULL;
        let spilled = strategic_path_scene(
            8,
            16380,
            0,
            0,
            Some(&inside),
            16384,
            3,
            0,
            0,
            0,
            16383,
            0,
            &[pack(16384, 0)],
            &[],
            &[],
        );
        assert_ne!(spilled, Ok(Some(vec![pack(16384, 0)])));
    }

    #[test]
    fn start_off_the_scene_reports_x_before_y_with_wrapped_offsets() {
        let flags = vec![0; 49];
        let err = |start: (i32, i32), base: (i32, i32)| {
            strategic_path_scene(
                7,
                base.0,
                base.1,
                0,
                Some(&flags),
                7,
                7,
                0,
                0,
                0,
                start.0,
                start.1,
                &[pack(0, 0)],
                &[],
                &[],
            )
            .unwrap_err()
        };
        assert_eq!(
            err((99, 205), (100, 200)),
            "Index -1 out of bounds for length 7"
        );
        assert_eq!(
            err((107, 300), (100, 200)),
            "Index 7 out of bounds for length 7"
        );
        assert_eq!(
            err((103, 300), (100, 200)),
            "Index 100 out of bounds for length 7"
        );
        assert_eq!(
            err((i32::MIN, 0), (5, 0)),
            "Index 2147483643 out of bounds for length 7"
        );
    }

    #[test]
    fn a_scene_whose_far_edge_overflows_searches_nothing_but_its_start() {
        let flags = vec![0; 49];
        let base = i32::MAX - 3;
        let on = |goal: i32| {
            strategic_path_scene(
                7,
                base,
                0,
                0,
                Some(&flags),
                7,
                7,
                base,
                0,
                0,
                base,
                3,
                &[pack(goal, 3)],
                &[],
                &[],
            )
        };
        assert_eq!(on(base), Ok(Some(vec![])));
        assert_eq!(on(base + 1), Ok(None));
    }

    #[test]
    fn seam_documents_are_the_ones_the_seam_writes() {
        let flags: Vec<i64> = vec![0; 49];
        let call = |sx: i64, goal: i64, size: i64| {
            strategic_path(
                size,
                100,
                200,
                0,
                flags.clone(),
                7,
                7,
                100,
                200,
                0,
                sx,
                203,
                vec![goal],
                vec![],
                vec![],
            )
            .unwrap()
        };
        assert_eq!(call(103, pack(105, 203), 7), "{\"path\":[[105,203]]}");
        assert_eq!(call(103, pack(103, 203), 7), "{\"path\":[]}");
        assert_eq!(call(103, pack(900, 203), 7), "{\"path\":null}");
        assert_eq!(
            call(150, pack(105, 203), 7),
            "{\"error\":{\"class\":\"java.lang.ArrayIndexOutOfBoundsException\",\"message\":\"Index 50 out of bounds for length 7\"}}"
        );
        assert_eq!(call(103, 0, 0), "{\"invalidInput\":\"dims\"}");
        assert!(call(103, 0, 2_147_483_647).contains("Requested array size exceeds VM limit"));
    }
}

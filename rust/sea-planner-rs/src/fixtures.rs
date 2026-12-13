use super::{GraphLookup, SeaLookup};

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::io::Read;
use std::sync::LazyLock;

use flate2::read::GzDecoder;

/// The repository's sea map (`sea-242.dat`, a gzip-compressed VSEA file), embedded.
static SEA_242: &[u8] = include_bytes!("../fixtures/sea-242.dat");
/// The repository's sea web (`graph-v2.dat`, a GWEB version 2 file written from `graph.dat`), embedded.
static GRAPH_V2: &[u8] = include_bytes!("../fixtures/graph-v2.dat");

/// `SeaCodec`'s magic: `"VSEA"`.
const SEA_MAGIC: i32 = 0x5653_4541;
/// `SeaCodec`'s version byte.
const SEA_VERSION: u8 = 1;
/// `SeaMap.REGIONS`: the ids a region can have.
const REGIONS: usize = 1 << 16;
/// The tiles of one region: 64 x 64.
const TILES: usize = 64 * 64;
/// The family bits of an info byte; none set is land.
const FAMILY_MASK: u8 = 0xF;
/// `SeaMap.ALL_CELLS`: the cell mask of a tile that is all water.
const ALL_CELLS: u16 = 0xFFFF;

const GRAPH_MAGIC: [u8; 4] = *b"GWEB";
const GRAPH_VERSION: u8 = 2;
const X_BITS: u32 = 13;
const Y_BITS: u32 = 15;
const X_MASK: i32 = (1 << X_BITS) - 1;
const Y_MASK: i32 = (1 << Y_BITS) - 1;
const PLANE_SHIFT: u32 = X_BITS + Y_BITS;
const PLANE_MASK: i32 = 0xF;
/// `SeaGraph.NONE`: no node, and no parent.
const NONE: i32 = -1;
/// `SeaGraph.MOST_ITERATIONS`: the most nodes `path` polls.
const MOST_ITERATIONS: u32 = 100_000;

const EOF: &str = "unexpected end of file";

// ───────────────────────────────── reading ─────────────────────────────────

/// The next `count` bytes of `input`, which moves behind them (a `DataInputStream` read).
fn take<'a>(input: &mut &'a [u8], count: usize) -> Result<&'a [u8], String> {
    let (head, tail) = input.split_at_checked(count).ok_or(EOF)?;
    *input = tail;
    Ok(head)
}

/// The next `N` bytes of `input` as an array.
fn array<'a, const N: usize>(input: &mut &'a [u8]) -> Result<&'a [u8; N], String> {
    let (head, tail) = input.split_first_chunk::<N>().ok_or(EOF)?;
    *input = tail;
    Ok(head)
}

/// `DataInputStream.readInt`: a big-endian int.
fn int(input: &mut &[u8]) -> Result<i32, String> {
    array::<4>(input).map(|bytes| i32::from_be_bytes(*bytes))
}

// ───────────────────────────────── the sea map ─────────────────────────────────

/// One region's 64 x 64 tiles: the info bytes, and the cell masks that `SeaMap.densify` works out from them.
struct Region {
    info: [u8; TILES],
    cells: [u16; TILES],
}

impl Region {
    /// `SeaMap.regionCells` of a region: no cells for land, the mask of the key for water that has one in `masks`
    /// (four bytes an entry: a short key, a short mask), every cell otherwise.
    fn new(info: &[u8; TILES], masks: &[u8]) -> Self {
        let mut cells = info.map(|byte| {
            if byte & FAMILY_MASK == 0 {
                0
            } else {
                ALL_CELLS
            }
        });
        for &[key_high, key_low, mask_high, mask_low] in masks.as_chunks::<4>().0 {
            // a negative key reads as `TILES`, which no tile has
            let key = usize::try_from(i16::from_be_bytes([key_high, key_low])).unwrap_or(TILES);
            if let (Some(cell), Some(byte)) = (cells.get_mut(key), info.get(key))
                && byte & FAMILY_MASK != 0
            {
                *cell = u16::from_be_bytes([mask_high, mask_low]);
            }
        }
        Region { info: *info, cells }
    }
}

/// The bundled sea map: the tile info bytes and cell masks of every region the file holds (`SeaMap.info`, `SeaMap.cells`).
pub(super) struct BundledSea {
    regions: Vec<Option<Box<Region>>>,
}

/// `(x >> 6) << 8 | (y >> 6)`: the id of the region of a tile, in 32-bit arithmetic.
fn region_of(x: i32, y: i32) -> i32 {
    (x >> 6).wrapping_shl(8) | (y >> 6)
}

/// `(x & 63) * 64 + (y & 63)`: the index of a tile among the tiles of its region.
fn index_of(x: i32, y: i32) -> usize {
    ((x & 63) * 64 + (y & 63)) as usize
}

impl BundledSea {
    /// `SeaMap.load` of the bytes of a VSEA file: gzip over the magic, the version, the region count and per region its
    /// id, its 4096 info bytes and its cell masks. The docks behind the regions are not read. A region id given twice
    /// keeps the last tile bytes and, unless that one has no masks, the masks of the first.
    fn load(gzip: &[u8]) -> Result<Self, String> {
        let mut raw = Vec::new();
        GzDecoder::new(gzip)
            .read_to_end(&mut raw)
            .map_err(|error| format!("cannot gunzip the sea map: {error}"))?;
        Self::parse(&raw)
    }

    /// The regions of a VSEA file's bytes once they are gunzipped.
    fn parse(raw: &[u8]) -> Result<Self, String> {
        let mut input = raw;
        let magic = int(&mut input)?;
        if magic != SEA_MAGIC {
            return Err(format!("not a sea map (bad magic 0x{magic:x})"));
        }
        let [version] = *array::<1>(&mut input)?;
        if version != SEA_VERSION {
            return Err(format!("unsupported sea map version {version}"));
        }
        let mut found: Vec<Option<(&[u8; TILES], &[u8])>> = vec![None; REGIONS];
        for _ in 0..int(&mut input)? {
            let id = int(&mut input)?;
            let info = array::<TILES>(&mut input)?;
            let count = usize::try_from(int(&mut input)?).unwrap_or(0);
            let masks = take(&mut input, count.checked_mul(4).ok_or(EOF)?)?;
            let slot = usize::try_from(id)
                .ok()
                .and_then(|id| found.get_mut(id))
                .ok_or_else(|| format!("sea map region id {id} out of range"))?;
            let kept = slot.map_or(&[][..], |(_, kept)| kept);
            *slot = Some((info, if masks.is_empty() { kept } else { masks }));
        }
        let regions = found
            .into_iter()
            .map(|region| region.map(|(info, masks)| Box::new(Region::new(info, masks))))
            .collect();
        Ok(BundledSea { regions })
    }

    /// The region that holds a tile, `None` for an id no region has.
    fn region(&self, x: i32, y: i32) -> Option<&Region> {
        let id = usize::try_from(region_of(x, y)).ok()?;
        self.regions.get(id)?.as_deref()
    }
}

impl SeaLookup for BundledSea {
    /// `SeaMap.info`: 0 for a tile no region holds.
    fn info(&self, x: i32, y: i32) -> u8 {
        self.region(x, y)
            .and_then(|region| region.info.get(index_of(x, y)).copied())
            .unwrap_or(0)
    }

    /// `SeaMap.cells`: 0 for land and for a tile no region holds.
    fn cells(&self, x: i32, y: i32) -> u16 {
        self.region(x, y)
            .and_then(|region| region.cells.get(index_of(x, y)).copied())
            .unwrap_or(0)
    }
}

// ───────────────────────────────── the sea web ─────────────────────────────────

/// A hasher for the int keys of the web, whose maps are looked up and never walked: a multiply and a rotate a word, and
/// the product's well mixed high bits rotated down to where a table takes its index from.
#[derive(Default)]
struct KeyHasher(u64);

impl Hasher for KeyHasher {
    fn finish(&self) -> u64 {
        self.0.rotate_left(26)
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(u64::from(byte));
        }
    }

    fn write_i32(&mut self, value: i32) {
        self.write_u64(u64::from(value as u32));
    }

    fn write_i64(&mut self, value: i64) {
        self.write_u64(value as u64);
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

type Keys = BuildHasherDefault<KeyHasher>;

/// The bundled sea web: its nodes, the edges at each node in the order of the file, and the families on each edge.
pub(super) struct BundledGraph {
    /// The node set, ascending: what the `SparseBitSet` holds.
    nodes: Vec<i32>,
    /// What an edge joins to each key it touches, in the order of the file (the order `path` breaks ties by).
    neighbours: HashMap<i32, Vec<i32>, Keys>,
    /// The mask of each edge, by `edge_key`.
    edge_masks: HashMap<i64, i16, Keys>,
}

/// `SeaGraph.pack`: the key of a tile, 13 bits of x, 15 of y and 4 of plane (what does not fit wraps).
fn pack(x: i32, y: i32, plane: i32) -> i32 {
    (x & X_MASK) | ((y & Y_MASK) << X_BITS) | ((plane & PLANE_MASK) << PLANE_SHIFT)
}

/// `SeaGraph.edgeKey`: the two keys, the lower (signed) in the high half, whichever way the edge is asked for.
fn edge_key(a: i32, b: i32) -> i64 {
    let (low, high) = if a <= b { (a, b) } else { (b, a) };
    (i64::from(low) << 32) | i64::from(high as u32)
}

/// `SeaGraph.distance`: the Chebyshev distance of two keys' tiles.
fn distance(a: i32, b: i32) -> i32 {
    let dx = (a & X_MASK) - (b & X_MASK);
    let dy = ((a >> X_BITS) & Y_MASK) - ((b >> X_BITS) & Y_MASK);
    dx.abs().max(dy.abs())
}

impl BundledGraph {
    /// `SeaGraph.load` of the bytes of a GWEB version 2 file: `"GWEB"`, the version 2, the node count and the nodes
    /// (ascending, big-endian ints), the edge count and, per edge in file order, its two nodes and its mask (two ints and a
    /// short). Every edge adds each end to the other's neighbours, and a later edge of the same two nodes replaces the mask.
    fn load(bytes: &[u8]) -> Result<Self, String> {
        let mut input = bytes;
        if array::<4>(&mut input)? != &GRAPH_MAGIC {
            return Err("not a sea graph (bad magic)".into());
        }
        let [version] = *array::<1>(&mut input)?;
        if version != GRAPH_VERSION {
            return Err(format!("unsupported sea graph version {version}"));
        }
        let count =
            usize::try_from(int(&mut input)?).map_err(|_| "sea graph node count is negative")?;
        let raw = take(&mut input, count.checked_mul(4).ok_or(EOF)?)?;
        let nodes: Vec<i32> = raw
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&node| i32::from_be_bytes(node))
            .collect();
        // keys the bit set of `SeaGraph` could not hold (negative, `Integer.MAX_VALUE`) are no nodes
        if nodes.first().is_some_and(|&first| first < 0)
            || nodes.last().is_some_and(|&last| last == i32::MAX)
            || nodes.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err("sea graph nodes are not ascending keys from 0".into());
        }
        let count =
            usize::try_from(int(&mut input)?).map_err(|_| "sea graph edge count is negative")?;
        let raw = take(&mut input, count.checked_mul(10).ok_or(EOF)?)?;
        let mut neighbours: HashMap<i32, Vec<i32>, Keys> =
            HashMap::with_capacity_and_hasher(nodes.len(), Keys::default());
        let mut edge_masks = HashMap::with_capacity_and_hasher(count, Keys::default());
        for &[a, b, c, d, e, f, g, h, i, j] in raw.as_chunks::<10>().0 {
            let source = i32::from_be_bytes([a, b, c, d]);
            let target = i32::from_be_bytes([e, f, g, h]);
            neighbours.entry(source).or_default().push(target);
            neighbours.entry(target).or_default().push(source);
            edge_masks.insert(edge_key(source, target), i16::from_be_bytes([i, j]));
        }
        Ok(BundledGraph {
            nodes,
            neighbours,
            edge_masks,
        })
    }

    /// `SeaGraph.hasNode`. The nodes are all keys the bit set holds, so a key it would reject is simply not one.
    fn has_node(&self, key: i32) -> bool {
        self.nodes.binary_search(&key).is_ok()
    }

    /// `SeaGraph.neighbours`: the nodes an edge joins to this one, in file order; none for a key no edge touches.
    fn neighbours(&self, key: i32) -> &[i32] {
        self.neighbours
            .get(&key)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// `SeaGraph.crossable`: whether the edge's line crosses none of the avoided families (0 where no edge joins the two).
    fn crossable(&self, from: i32, to: i32, avoided_mask: u32) -> bool {
        let mask = self
            .edge_masks
            .get(&edge_key(from, to))
            .copied()
            .unwrap_or(0);
        u32::from(mask.cast_unsigned()) & avoided_mask == 0
    }
}

impl GraphLookup for BundledGraph {
    /// `SeaGraph.nearestNode`: the tile's own key first, then ring `r` from 1: `dx` from `-r`, `dy` from `-r`, the cells
    /// of the ring only, the first node found.
    fn nearest_node(&self, x: i32, y: i32, plane: i32, max_radius: i32) -> i32 {
        let centre = pack(x, y, plane);
        if self.has_node(centre) {
            return centre;
        }
        let probe = |dx: i32, dy: i32| {
            let key = pack(x.wrapping_add(dx), y.wrapping_add(dy), plane);
            self.has_node(key).then_some(key)
        };
        for r in 1..=max_radius {
            for dx in -r..=r {
                if dx.abs() == r {
                    for dy in -r..=r {
                        if let Some(found) = probe(dx, dy) {
                            return found;
                        }
                    }
                } else {
                    for dy in [-r, r] {
                        if let Some(found) = probe(dx, dy) {
                            return found;
                        }
                    }
                }
            }
        }
        NONE
    }

    /// `SeaGraph.path`: the keys of the cheapest way through the web from one node to another, by A* on Chebyshev
    /// distance, taking no edge whose line crosses an avoided family; empty when there is none, the one key when the two
    /// are the same.
    fn path(&self, from: i32, to: i32, avoided_mask: u32) -> Vec<i32> {
        if from == to {
            return vec![from];
        }
        let size = self.neighbours.len();
        let mut costs: HashMap<i32, i32, Keys> =
            HashMap::with_capacity_and_hasher(size, Keys::default());
        let mut parents: HashMap<i32, i32, Keys> =
            HashMap::with_capacity_and_hasher(size, Keys::default());
        let mut closed: HashSet<i32, Keys> =
            HashSet::with_capacity_and_hasher(size, Keys::default());
        let mut open = Open::default();
        costs.insert(from, 0);
        open.add((i64::from(distance(from, to)), from));
        let mut polls = 0;
        while !open.is_empty() && polls < MOST_ITERATIONS {
            polls += 1;
            let Some((_, current)) = open.poll() else {
                break;
            };
            if !closed.insert(current) {
                continue;
            }
            if current == to {
                return unwind(&parents, to);
            }
            let cost = costs.get(&current).copied().unwrap_or(i32::MAX);
            for &neighbour in self.neighbours(current) {
                if closed.contains(&neighbour) || !self.crossable(current, neighbour, avoided_mask)
                {
                    continue;
                }
                let tentative = cost.wrapping_add(distance(current, neighbour));
                if tentative < costs.get(&neighbour).copied().unwrap_or(i32::MAX) {
                    costs.insert(neighbour, tentative);
                    parents.insert(neighbour, current);
                    let estimate = i64::from(tentative) + i64::from(distance(neighbour, to));
                    open.add((estimate, neighbour));
                }
            }
        }
        Vec::new()
    }
}

/// `SeaGraph.unwind`: the keys from the goal back through the parents, in travel order.
fn unwind(parents: &HashMap<i32, i32, Keys>, to: i32) -> Vec<i32> {
    let mut path = Vec::new();
    let mut node = to;
    while node != NONE {
        path.push(node);
        node = parents.get(&node).copied().unwrap_or(NONE);
    }
    path.reverse();
    path
}

/// `java.util.PriorityQueue<long[]>` ordered by the first element alone (`Comparator.comparingLong(a -> a[0])`), as
/// `SeaGraph.path` makes it: the pairs are `(estimate, node)`. The array heap's own sifts, not a sort, so that pairs of
/// the same estimate leave in the order Java's heap shape gives them.
#[derive(Default)]
struct Open(Vec<(i64, i32)>);

impl Open {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// `offer`: sift the new pair up from the end while it is strictly below its parent.
    fn add(&mut self, entry: (i64, i32)) {
        let mut k = self.0.len();
        self.0.push(entry);
        while k > 0 {
            let parent = (k - 1) >> 1;
            let above = self.0[parent];
            if entry.0 >= above.0 {
                break;
            }
            self.0[k] = above;
            k = parent;
        }
        self.0[k] = entry;
    }

    /// `poll`: take the root, move the last pair there and sift it down, to the smaller child (the left one on a tie)
    /// while that child is strictly below it.
    fn poll(&mut self) -> Option<(i64, i32)> {
        let last = self.0.pop()?;
        let Some(&root) = self.0.first() else {
            return Some(last);
        };
        let n = self.0.len();
        let half = n >> 1;
        let mut k = 0;
        while k < half {
            let mut child = 2 * k + 1;
            let right = child + 1;
            if right < n && self.0[child].0 > self.0[right].0 {
                child = right;
            }
            let smaller = self.0[child];
            if last.0 <= smaller.0 {
                break;
            }
            self.0[k] = smaller;
            k = child;
        }
        self.0[k] = last;
        Some(root)
    }
}

// ───────────────────────────────── the pair ─────────────────────────────────

/// The embedded sea map, read once per process.
static SEA: LazyLock<Result<BundledSea, String>> = LazyLock::new(|| {
    BundledSea::load(SEA_242).map_err(|error| format!("bundled sea-242.dat: {error}"))
});

/// The embedded sea web, read once per process.
static GRAPH: LazyLock<Result<BundledGraph, String>> = LazyLock::new(|| {
    BundledGraph::load(GRAPH_V2).map_err(|error| format!("bundled graph-v2.dat: {error}"))
});

/// The embedded sea map and sea web, each parsed on first use; the error is why one of them could not be read (which
/// the real files never cause).
pub(super) fn bundled() -> Result<(&'static BundledSea, &'static BundledGraph), String> {
    match (&*SEA, &*GRAPH) {
        (Ok(sea), Ok(graph)) => Ok((sea, graph)),
        (Err(error), _) | (_, Err(error)) => Err(error.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn real() -> (&'static BundledSea, &'static BundledGraph) {
        bundled().expect("the bundled files parse")
    }

    /// A VSEA entry's bytes: the region id, tiles 0..4 as the info bytes and the cell masks `(key, mask)`.
    fn entry(out: &mut Vec<u8>, id: i32, info: [u8; 4], masks: &[(i16, u16)]) {
        let mut tiles = [0u8; TILES];
        tiles[..4].copy_from_slice(&info);
        out.extend(id.to_be_bytes());
        out.extend(tiles);
        out.extend(i32::try_from(masks.len()).unwrap().to_be_bytes());
        for (key, mask) in masks {
            out.extend(key.to_be_bytes());
            out.extend(mask.to_be_bytes());
        }
    }

    /// A VSEA file's bytes (gunzipped) with the entries the closure adds.
    fn vsea(count: i32, add: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
        let mut raw = SEA_MAGIC.to_be_bytes().to_vec();
        raw.push(SEA_VERSION);
        raw.extend(count.to_be_bytes());
        add(&mut raw);
        raw
    }

    #[test]
    fn real_sea_has_the_recorded_regions_and_tiles() {
        let (sea, _) = real();
        // regionCount of the recorded `probe` cases of rust/sea-map-rs/cases.jsonl on sea-242.dat
        assert_eq!(sea.regions.iter().flatten().count(), 1652);
        // (x, y, info, cells) of tiles in the same cases' `tiles` rows
        let recorded = [
            (3840, 4160, 234, 65535), // all-water tile
            (1281, 3780, 17, 4991),   // water narrowed by a cell mask
            (1284, 3778, 17, 23),     // water narrowed by a cell mask
            (3863, 4172, 17, 65535),  // walk-blocked water, no narrower mask
            (3845, 4224, 0, 0),       // no region holds it
            (14829, -33, 0, 0),       // negative y: no region
            (-2, 6965, 0, 0),         // negative x: no region
            (1 << 22, 3000, 0, 0),    // region id beyond 65535
        ];
        for (x, y, info, cells) in recorded {
            assert_eq!(sea.info(x, y), info, "info at {x},{y}");
            assert_eq!(sea.cells(x, y), cells, "cells at {x},{y}");
        }
    }

    #[test]
    fn a_repeated_region_keeps_the_last_tiles_and_the_first_masks() {
        // region 5 is x 0..63, y 320..383: tiles 0..4 are (0, 320) to (0, 323)
        let masks = [(0, 0x00F0), (1, 0x1234), (2, 0x0F0F), (-1, 3), (9999, 1)];
        let raw = vsea(2, |raw| {
            entry(raw, 5, [0x11, 0, 0x01, 0x11], &masks);
            entry(raw, 5, [0x11, 0x01, 0, 0x11], &[]);
        });
        let sea = BundledSea::parse(&raw).unwrap();
        assert_eq!(sea.regions.iter().flatten().count(), 1);
        let tiles = [(0, 320), (0, 321), (0, 322), (0, 323)];
        assert_eq!(tiles.map(|(x, y)| sea.info(x, y)), [0x11, 0x01, 0, 0x11]);
        // a mask applies to a tile that is water in the last bytes (0, 1), not to land (2); water without one is whole (3)
        assert_eq!(
            tiles.map(|(x, y)| sea.cells(x, y)),
            [0x00F0, 0x1234, 0, 0xFFFF]
        );
    }

    #[test]
    fn a_region_outside_the_table_or_a_bad_header_is_an_error() {
        let outside = vsea(1, |raw| entry(raw, 65536, [0; 4], &[]));
        assert!(BundledSea::parse(&outside).err().unwrap().contains("65536"));
        let mut bad = vsea(0, |_| {});
        bad[4] = 2;
        assert!(BundledSea::parse(&bad).err().unwrap().contains("version 2"));
        assert!(BundledSea::parse(&vsea(1, |_| {})).is_err());
    }

    #[test]
    fn real_web_has_the_recorded_nodes_and_edges() {
        let (_, graph) = real();
        // `stats` cases of rust/sea-graph-rs/cases.jsonl: nodes 1209, edges 6716
        assert_eq!(graph.nodes.len(), 1209);
        assert_eq!(graph.edge_masks.len(), 6716);
        // the first node is the one the recorded `nearest` case (1748, 2142, plane 0) finds
        assert_eq!(graph.nodes.first(), Some(&17_549_012));
    }

    #[test]
    fn nearest_node_scans_rings_around_the_tile() {
        let (_, graph) = real();
        // recorded `nearest` cases of rust/sea-graph-rs/cases.jsonl: (x, y, plane, radius) -> node
        assert_eq!(graph.nearest_node(1748, 2142, 0, 3), 17_549_012);
        assert_eq!(graph.nearest_node(1949, 2149, 0, 3), 17_606_557);
        assert_eq!(graph.nearest_node(3051, 3193, 0, 1), -1);
        assert_eq!(graph.nearest_node(3051, 3193, 0, 100), 26_217_457);
        assert_eq!(graph.nearest_node(-100, -100, i32::MIN, -100), -1);
    }

    #[test]
    fn path_follows_the_recorded_routes() {
        let (_, graph) = real();
        // recorded `path` cases of rust/sea-graph-rs/cases.jsonl: (from, to, avoided mask) -> keys
        assert_eq!(graph.path(17_549_012, 17_549_012, 7798), [17_549_012]);
        assert_eq!(
            graph.path(26_618_541, 27_855_599, 0),
            [26_618_541, 26_659_517, 27_445_994, 27_855_599]
        );
        let (from, to) = (25_397_132, 30_304_808);
        assert_eq!(
            graph.path(from, to, 0),
            [
                25_397_132, 25_806_749, 26_625_980, 27_101_149, 27_445_249, 27_854_849, 28_682_283,
                29_100_087, 29_902_950, 29_903_000, 30_083_324, 30_337_276, 30_304_608, 30_304_758,
                30_304_808,
            ]
        );
        // avoiding families 2, 5, 6, 7, 8, 9, 10, 11, 12 and 13 sends it another way
        assert_eq!(
            graph.path(from, to, 8178),
            [
                25_397_132, 25_806_749, 26_625_980, 27_101_149, 27_445_249, 27_854_849, 29_083_649,
                29_902_892, 30_312_600, 30_337_276, 30_386_478, 30_304_658, 30_304_808,
            ]
        );
        assert_eq!(
            graph.path(25_799_297, 24_177_335, 4096),
            [25_799_297, 25_389_708, 24_578_746, 24_177_335]
        );
        assert!(graph.path(22_932_509, 24_177_335, 7782).is_empty());
    }
}

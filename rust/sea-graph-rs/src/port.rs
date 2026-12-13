//! The Rust port of `api/src/main/java/com/tonic/seams/SeaGraphSeam.java`: the sea's navigation web ("GWEB"), the graph
//! of nodes and edges that the sea planner's search follows (`SeaGraph`, in `api/.../pathfinder/sailing/sea/`).
//!
//! Production entry points (typed, for `vitalite-jni`, which binds the plan's `NativeSeaGraph` natives to them):
//!
//! * [`SeaGraph::load_v2`] reads a web from the bytes of its GWEB version 2 file, or fails with the exception Java's
//!   `SeaGraph.load` ends in ([`JavaError`]: its class and message) for bytes that are not one;
//! * [`SeaGraph::pack`], [`SeaGraph::x`], [`SeaGraph::y`] and [`SeaGraph::plane`] are the key of a tile and its parts;
//! * [`SeaGraph::has_node`], [`SeaGraph::neighbours`], [`SeaGraph::edge_mask`] and [`SeaGraph::crossable`] answer for a
//!   key, [`SeaGraph::nodes`], [`SeaGraph::edges`], [`SeaGraph::node_count`] and [`SeaGraph::edge_count`] for the whole web;
//! * [`SeaGraph::nearest_node`] and [`SeaGraph::path`] are the two queries of `SeaPlanner.webLine`.
//!
//! The seam exports call those and write the JSON `SeaGraphSeam` writes. The families to avoid are a mask, bit
//! `number - 1` of each family numbered 1 to 16, as the plan's `NativeSeaGraph` passes them: an edge is crossable when
//! its families, the 16 bits of its mask, share none with the avoided ones.
//!
//! The file format is the one thing that changes. Java reads GWEB version 1, whose node set is a Java-serialized
//! `SparseBitSet`; this port reads version 2, which `rust/tools/GraphV2Converter.java` writes from it: the nodes as plain
//! ascending ints, a fixed edge count, and the edges in the very order of the file. That order is the order of each
//! node's neighbours, which `SeaGraph.path` breaks ties by, so the converter never walks the edges through a hash map. A
//! recorded case holds keys, masks and radii, no bytes of either format, and the answers can only agree if the v2 file
//! rebuilds the v1 web: `stats` digests all of it (every node, its neighbours in order, every mask, every edge).
//!
//! Java behavior that shows through and is reproduced: a key the bit set cannot hold (negative, or `Integer.MAX_VALUE`,
//! which `nearestNode` reaches with plane 7 or any plane from 8 up) is an `IndexOutOfBoundsException` saying `i=<key>`;
//! the ring scan visits the exact centre and then each ring's cells in the order `dx` then `dy`, ring cells only, the first
//! node found winning, with every key wrapped to 13, 15 and 4 bits; the search is `java.util.PriorityQueue`'s array heap
//! (the same sifts, the same strict comparisons, ordered by the first of the pair alone) so that cells of equal cost
//! come out in Java's order; a cost starts at `Integer.MAX_VALUE`, a parent at -1, a node is closed when it is polled,
//! a better cost is strictly less, and at most 100,000 polls are made.
//!
//! Where it differs from Java, nothing recorded can see it:
//!
//! * `load_v2` reads version 2. A version 2 file can be wrong in ways version 1 cannot (a negative count, nodes that do not
//!   ascend), which `load_v2` refuses with an `IOException` of its own; no recorded case holds one, as Java has no such file.
//! * The seam's `loadErrors` records bytes in the version 1 framing, which only Java reads. `v1_framing` answers it:
//!   it reads the header, the node blob's length, skips the blob and reads the varint edge count and the edge records,
//!   failing where Java fails (`varint too long` has no version 2 counterpart, and exists only here for the recording).
//!   It does not read the blob, a Java-serialized object, so a blob that Java refuses is answered as if it were good: the
//!   recorded cases that get past the blob carry the real one, and none of them loads (what a v1 file that loads comes to
//!   is `stats`, over the web the converter makes from it).
//! * A web with a repeated edge, an edge from a node to itself or an edge end that is no node is built as Java builds it
//!   (each record adds to both lists, the last mask of a pair wins); the real web has none of the first two and three of the
//!   last, so only the third is recorded. The unit tests hold all three, and the cap below, to what Java answered on webs
//!   made of them (version 1 files written with a serialized `SparseBitSet` and read by `SeaGraph.load`).
//! * The cap of 100,000 polls cannot be reached on the real web (at most two pushes an edge, 13,433 in all), so no case
//!   holds it. `nearest_node` with a radius of `Integer.MAX_VALUE` never ends in Java, where `r++` wraps; here it ends.

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::hash::{BuildHasherDefault, Hasher};
#[cfg(feature = "fixtures")]
use std::sync::LazyLock;

use sha2::{Digest, Sha256};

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
const MAGIC: [u8; 4] = *b"GWEB";
const V1: i8 = 1;
const V2: i8 = 2;
/// The families a seam mask can name: the numbers 1 to 13 that `WaterFamily` has.
const FAMILIES: u32 = 13;
/// The furthest ring the seam lets a probe scan.
const MAX_RADIUS: i64 = 1000;

const IO: &str = "java.io.IOException";
const EOF: &str = "java.io.EOFException";
const NEGATIVE_ARRAY: &str = "java.lang.NegativeArraySizeException";
const INDEX_BOUNDS: &str = "java.lang.IndexOutOfBoundsException";

// ───────────────────────────────── the exception ─────────────────────────────────

/// A Java exception as the original throws it: what reading a web and asking the bit set about a key fail with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JavaError {
    /// The dotted class name, such as `java.io.IOException`.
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

    fn bare(class: &'static str) -> Self {
        JavaError {
            class,
            message: None,
        }
    }
}

impl fmt::Display for JavaError {
    /// The message, or the class name for an exception without one.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message.as_deref().unwrap_or(self.class))
    }
}

fn eof() -> JavaError {
    JavaError::bare(EOF)
}

// ───────────────────────────────── reading ─────────────────────────────────

/// A `DataInputStream` over bytes: big-endian reads that end in an `EOFException` (no message) where the bytes run out.
struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], JavaError> {
        let (head, tail) = self.0.split_at_checked(count).ok_or_else(eof)?;
        self.0 = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], JavaError> {
        let (head, tail) = self.0.split_first_chunk::<N>().ok_or_else(eof)?;
        self.0 = tail;
        Ok(*head)
    }

    fn byte(&mut self) -> Result<i8, JavaError> {
        self.array().map(i8::from_be_bytes)
    }

    fn int(&mut self) -> Result<i32, JavaError> {
        self.array().map(i32::from_be_bytes)
    }

    /// A count written as an int, which Java makes an array or a loop of: a negative one fails with `negative`.
    fn count(&mut self, negative: impl FnOnce(i32) -> JavaError) -> Result<usize, JavaError> {
        let count = self.int()?;
        usize::try_from(count).map_err(|_| negative(count))
    }

    /// `SeaGraph.readVarInt`: seven bits a byte, least significant first, as a long that is then cut to an int; a tenth
    /// byte that still continues is `varint too long`.
    fn varint(&mut self) -> Result<i32, JavaError> {
        let mut result = 0u64;
        for shift in (0..u64::BITS).step_by(7) {
            let [byte] = self.array()?;
            result |= u64::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return Ok(result as i32);
            }
        }
        Err(JavaError::new(IO, "varint too long"))
    }
}

/// The magic and the version byte, as `SeaGraph.load` reads them, for the format whose version is `expected`.
fn header(input: &mut Input, expected: i8) -> Result<(), JavaError> {
    if input.array::<4>()? != MAGIC {
        return Err(JavaError::new(IO, "not a sea graph (bad magic)"));
    }
    let version = input.byte()?;
    if version != expected {
        return Err(JavaError::new(
            IO,
            format!("unsupported sea graph version {version}"),
        ));
    }
    Ok(())
}

/// `SeaGraph.load(InputStream)` as far as version 1's framing goes: the header, the length of the node blob (a negative
/// one is the `NegativeArraySizeException` of `new byte[length]`) and the blob, which is skipped and not read, the varint
/// edge count and the edge records. `Ok` is a file that is framed as a web and may or may not load.
fn v1_framing(bytes: &[u8]) -> Result<(), JavaError> {
    let mut input = Input(bytes);
    header(&mut input, V1)?;
    let blob = input.count(|length| JavaError::new(NEGATIVE_ARRAY, length.to_string()))?;
    input.take(blob)?;
    // A count that is negative (as an int) reads no edge: the loop does not run.
    let edges = usize::try_from(input.varint()?).unwrap_or(0);
    input.take(edges.checked_mul(10).ok_or_else(eof)?)?;
    Ok(())
}

// ───────────────────────────────── the web ─────────────────────────────────

/// A hasher for the int keys of the web, whose maps are looked up and never walked: a multiply and a rotate a word, and
/// the product's well mixed high bits rotated down to where a table takes its index from (a product's low bits depend on
/// the key's low bits alone, and keys that differ only high up, like the tiles of a column, would all meet in one bucket).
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

/// The sea's navigation web: its nodes, the edges at each node in the order of the file, and the families on each edge.
pub struct SeaGraph {
    /// The node set, ascending: what the `SparseBitSet` holds.
    nodes: Vec<i32>,
    /// What an edge joins to each key it touches (a key that is no node may be one), in the order of the file.
    neighbours: HashMap<i32, Vec<i32>, Keys>,
    /// The mask of each edge, by `edge_key`.
    edge_masks: HashMap<i64, i16, Keys>,
}

/// `SeaGraph.edgeKey`: the two keys, the lower (signed) in the high half, whichever way the edge is asked for.
fn edge_key(a: i32, b: i32) -> i64 {
    let (low, high) = if a <= b { (a, b) } else { (b, a) };
    (i64::from(low) << 32) | i64::from(high as u32)
}

/// `SeaGraph.distance`: the Chebyshev distance of two keys' tiles.
fn distance(a: i32, b: i32) -> i32 {
    let dx = SeaGraph::x(a) - SeaGraph::x(b);
    let dy = SeaGraph::y(a) - SeaGraph::y(b);
    dx.abs().max(dy.abs())
}

impl SeaGraph {
    /// Reads a web from the bytes of a GWEB version 2 file: `"GWEB"`, the version 2, the node count and the nodes
    /// (ascending, big-endian ints), the edge count and, per edge in file order, its two nodes and its mask (two ints and a
    /// short). Every edge adds each end to the other's neighbours, as `SeaGraph.load` does, and a later edge of the same
    /// two nodes replaces the mask.
    pub fn load_v2(bytes: &[u8]) -> Result<SeaGraph, JavaError> {
        let mut input = Input(bytes);
        header(&mut input, V2)?;
        let count = input.count(|_| JavaError::new(IO, "sea graph node count is negative"))?;
        let raw = input.take(count.checked_mul(4).ok_or_else(eof)?)?;
        let nodes: Vec<i32> = raw
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&node| i32::from_be_bytes(node))
            .collect();
        if nodes.first().is_some_and(|&first| first < 0)
            || nodes.last().is_some_and(|&last| last == i32::MAX)
            || nodes.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err(JavaError::new(
                IO,
                "sea graph nodes are not ascending keys from 0",
            ));
        }
        let count = input.count(|_| JavaError::new(IO, "sea graph edge count is negative"))?;
        let raw = input.take(count.checked_mul(10).ok_or_else(eof)?)?;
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
        Ok(SeaGraph {
            nodes,
            neighbours,
            edge_masks,
        })
    }

    /// `SeaGraph.pack`: the key of a tile, 13 bits of x, 15 of y and 4 of plane (what does not fit wraps).
    pub fn pack(x: i32, y: i32, plane: i32) -> i32 {
        (x & X_MASK) | ((y & Y_MASK) << X_BITS) | ((plane & PLANE_MASK) << PLANE_SHIFT)
    }

    /// `SeaGraph.x`: the tile x of a key.
    pub fn x(packed: i32) -> i32 {
        packed & X_MASK
    }

    /// `SeaGraph.y`: the tile y of a key.
    pub fn y(packed: i32) -> i32 {
        (packed >> X_BITS) & Y_MASK
    }

    /// `SeaGraph.plane`: the plane of a key.
    pub fn plane(packed: i32) -> i32 {
        (packed >> PLANE_SHIFT) & PLANE_MASK
    }

    /// `SeaGraph.nodeCount`: how many nodes the web has.
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// `SeaGraph.edgeCount`: how many edges the web has (two nodes joined twice are one edge).
    pub fn edge_count(&self) -> usize {
        self.edge_masks.len()
    }

    /// `SeaGraph.forEachNode`: the nodes' keys, ascending.
    pub fn nodes(&self) -> &[i32] {
        &self.nodes
    }

    /// `SeaGraph.forEachEdge`: the two nodes of every edge once, the lower (signed) first, ascending by `edge_key`. Java
    /// walks a hash map and so in an order of its own, which nothing depends on.
    pub fn edges(&self) -> Vec<(i32, i32)> {
        let mut keys: Vec<i64> = self.edge_masks.keys().copied().collect();
        keys.sort_unstable();
        keys.into_iter()
            .map(|key| ((key >> 32) as i32, key as i32))
            .collect()
    }

    /// `SeaGraph.hasNode`, which asks the bit set: a key it cannot hold (below 0, or `Integer.MAX_VALUE`) is an
    /// `IndexOutOfBoundsException`.
    pub fn has_node(&self, packed: i32) -> Result<bool, JavaError> {
        if packed.wrapping_add(1) < 1 {
            return Err(JavaError::new(INDEX_BOUNDS, format!("i={packed}")));
        }
        Ok(self.nodes.binary_search(&packed).is_ok())
    }

    /// `SeaGraph.neighbours`: the nodes an edge joins to this one, in file order; none for a key no edge touches.
    pub fn neighbours(&self, packed: i32) -> &[i32] {
        self.neighbours
            .get(&packed)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// `SeaGraph.edgeMask`: the families on the edge's line, a bit each (`number - 1`); 0 where no edge joins the two.
    pub fn edge_mask(&self, from: i32, to: i32) -> i32 {
        let mask = self.edge_masks.get(&edge_key(from, to)).copied();
        i32::from(mask.unwrap_or(0).cast_unsigned())
    }

    /// `SeaGraph.crossable`: whether the edge's line crosses none of the avoided families, given as a mask.
    pub fn crossable(&self, from: i32, to: i32, avoided_mask: u32) -> bool {
        (self.edge_mask(from, to).cast_unsigned() & avoided_mask) == 0
    }

    /// `SeaGraph.nearestNode`: the key of the node nearest to a tile by Chebyshev distance, -1 for none within
    /// `max_radius`. The tile's own key first, then ring `r` from 1: `dx` from `-r`, `dy` from `-r`, the cells of the ring
    /// only, the first node found. A key the bit set cannot hold ends the scan with its exception.
    pub fn nearest_node(
        &self,
        x: i32,
        y: i32,
        plane: i32,
        max_radius: i32,
    ) -> Result<i32, JavaError> {
        let centre = Self::pack(x, y, plane);
        if self.has_node(centre)? {
            return Ok(centre);
        }
        let probe = |dx: i32, dy: i32| {
            let packed = Self::pack(x.wrapping_add(dx), y.wrapping_add(dy), plane);
            self.has_node(packed).map(|node| node.then_some(packed))
        };
        for r in 1..=max_radius {
            for dx in -r..=r {
                if dx.abs() == r {
                    for dy in -r..=r {
                        if let Some(found) = probe(dx, dy)? {
                            return Ok(found);
                        }
                    }
                } else {
                    for dy in [-r, r] {
                        if let Some(found) = probe(dx, dy)? {
                            return Ok(found);
                        }
                    }
                }
            }
        }
        Ok(NONE)
    }

    /// `SeaGraph.path`: the keys of the cheapest way through the web from one node to another, by A* on Chebyshev
    /// distance, taking no edge whose line crosses an avoided family; empty when there is none, the one key when the two
    /// are the same.
    pub fn path(&self, from: i32, to: i32, avoided_mask: u32) -> Vec<i32> {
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
/// the same estimate leave in the order Java's heap shape gives them. Growth is not modelled; it changes no order.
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

// ───────────────────────────────── JSON ─────────────────────────────────

/// `SeamJson.escapeString`: ASCII only, a `"` and a `\` escaped, and every UTF-16 unit below 0x20 or above 0x7E as `\uXXXX`.
fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for unit in text.encode_utf16() {
        match unit {
            0x22 => out.push_str("\\\""),
            0x5C => out.push_str("\\\\"),
            0x20..=0x7E => out.push(char::from(unit as u8)),
            _ => {
                let _ = write!(out, "\\u{unit:04x}");
            }
        }
    }
    out.push('"');
    out
}

/// `SeamJson.errorObject`: the exception's class and message, which is `null` for none.
fn error_json(error: &JavaError) -> String {
    let message = error
        .message
        .as_deref()
        .map_or_else(|| "null".to_owned(), quote);
    format!("{{\"class\":{},\"message\":{message}}}", quote(error.class))
}

fn error_doc(error: &JavaError) -> String {
    format!("{{\"error\":{}}}", error_json(error))
}

fn invalid(what: &str) -> String {
    format!("{{\"invalidInput\":{}}}", quote(what))
}

fn hex(data: &[u8]) -> String {
    data.iter()
        .fold(String::with_capacity(data.len() * 2), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}

/// The bytes of a hexadecimal text, `None` for an odd length or anything but ASCII hexadecimal digits.
fn decode_hex(text: &str) -> Option<Vec<u8>> {
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    pairs
        .iter()
        .map(|&[high, low]| {
            let high = char::from(high).to_digit(16)?;
            let low = char::from(low).to_digit(16)?;
            u8::try_from((high << 4) | low).ok()
        })
        .collect()
}

/// The mask of the avoided families a seam export was given: bits 0 to 12, as the seam builds its set of families from.
fn family_mask(avoided_mask: i64) -> Option<u32> {
    u32::try_from(avoided_mask)
        .ok()
        .filter(|&mask| (mask >> FAMILIES) == 0)
}

// ───────────────────────────────── seam exports ─────────────────────────────────

/// The bundled web's version 2 file, embedded for the seam exports.
#[cfg(feature = "fixtures")]
static BUNDLED_V2: &[u8] = include_bytes!("../fixtures/graph-v2.dat");

/// The web read from it, once per process: what `SeaGraph.load()` answers.
#[cfg(feature = "fixtures")]
static BUNDLED: LazyLock<Result<SeaGraph, JavaError>> =
    LazyLock::new(|| SeaGraph::load_v2(BUNDLED_V2));

#[cfg(feature = "fixtures")]
fn bundled() -> Result<&'static Result<SeaGraph, JavaError>, String> {
    Ok(&BUNDLED)
}

#[cfg(not(feature = "fixtures"))]
fn bundled() -> Result<&'static Result<SeaGraph, JavaError>, String> {
    Err(
        "the seam exports need the `fixtures` feature, which embeds the bundled web (fixtures/graph-v2.dat)"
            .to_owned(),
    )
}

/// The seam's answer for the bundled web: what `ask` writes of it, or the exception that loading it or asking ends in.
fn answer(ask: impl FnOnce(&SeaGraph) -> Result<String, JavaError>) -> Result<String, String> {
    let loaded = bundled()?.as_ref().map_err(Clone::clone).and_then(ask);
    Ok(loaded.unwrap_or_else(|error| error_doc(&error)))
}

/// Port of `stats` (`api/src/main/java/com/tonic/seams/SeaGraphSeam.java:73`).
pub fn stats(avoided_mask: i64) -> Result<String, String> {
    let Some(mask) = family_mask(avoided_mask) else {
        return Ok(invalid("avoidedMask"));
    };
    answer(|graph| {
        let mut digest = Sha256::new();
        let mut crossable = 0u64;
        for &node in graph.nodes() {
            let next = graph.neighbours(node);
            digest.update(node.to_be_bytes());
            digest.update((next.len() as i32).to_be_bytes());
            for &to in next {
                digest.update(to.to_be_bytes());
                digest.update(graph.edge_mask(node, to).to_be_bytes());
                crossable += u64::from(node < to && graph.crossable(node, to, mask));
            }
        }
        let edges = graph.edges();
        digest.update((edges.len() as i32).to_be_bytes());
        for (from, to) in edges {
            digest.update(from.to_be_bytes());
            digest.update(to.to_be_bytes());
            digest.update(graph.edge_mask(from, to).to_be_bytes());
        }
        Ok(format!(
            "{{\"error\":null,\"nodes\":{},\"edges\":{},\"digest\":{},\"crossable\":{crossable}}}",
            graph.node_count(),
            graph.edge_count(),
            quote(&hex(&digest.finalize()))
        ))
    })
}

/// Port of `pack` (`api/src/main/java/com/tonic/seams/SeaGraphSeam.java:108`).
pub fn pack(x: i64, y: i64, plane: i64) -> Result<String, String> {
    let packed = SeaGraph::pack(x as i32, y as i32, plane as i32);
    Ok(format!(
        "{{\"error\":null,\"packed\":{packed},\"x\":{},\"y\":{},\"plane\":{}}}",
        SeaGraph::x(packed),
        SeaGraph::y(packed),
        SeaGraph::plane(packed)
    ))
}

/// Port of `nearest` (`api/src/main/java/com/tonic/seams/SeaGraphSeam.java:126`).
pub fn nearest(x: i64, y: i64, plane: i64, radius: i64) -> Result<String, String> {
    if radius > MAX_RADIUS {
        return Ok(invalid("radius"));
    }
    answer(|graph| {
        let node = graph.nearest_node(x as i32, y as i32, plane as i32, radius as i32)?;
        Ok(format!("{{\"error\":null,\"node\":{node}}}"))
    })
}

/// Port of `neighbours` (`api/src/main/java/com/tonic/seams/SeaGraphSeam.java:144`).
pub fn neighbours(packed: i64) -> Result<String, String> {
    answer(|graph| {
        let packed = packed as i32;
        let node = graph.has_node(packed)?;
        let mut out = format!("{{\"error\":null,\"node\":{node},\"neighbours\":[");
        for (i, next) in graph.neighbours(packed).iter().enumerate() {
            let _ = write!(out, "{}{next}", if i > 0 { "," } else { "" });
        }
        out.push_str("]}");
        Ok(out)
    })
}

/// Port of `edgeMask` (`api/src/main/java/com/tonic/seams/SeaGraphSeam.java:166`).
pub fn edge_mask(from: i64, to: i64) -> Result<String, String> {
    answer(|graph| {
        let mask = graph.edge_mask(from as i32, to as i32);
        Ok(format!("{{\"error\":null,\"mask\":{mask}}}"))
    })
}

/// Port of `path` (`api/src/main/java/com/tonic/seams/SeaGraphSeam.java:179`).
pub fn path(from: i64, to: i64, avoided_mask: i64) -> Result<String, String> {
    let Some(mask) = family_mask(avoided_mask) else {
        return Ok(invalid("avoidedMask"));
    };
    answer(|graph| {
        let mut out = String::from("{\"error\":null,\"tiles\":[");
        for (i, &node) in graph.path(from as i32, to as i32, mask).iter().enumerate() {
            let (x, y, plane) = (SeaGraph::x(node), SeaGraph::y(node), SeaGraph::plane(node));
            let _ = write!(out, "{}[{x},{y},{plane}]", if i > 0 { "," } else { "" });
        }
        out.push_str("]}");
        Ok(out)
    })
}

/// Port of `loadErrors` (`api/src/main/java/com/tonic/seams/SeaGraphSeam.java:204`). The bytes are in the version 1
/// framing, which only `v1_framing` reads; one that is framed as a web is a load the port cannot answer.
pub fn load_errors(hex_v: String) -> Result<String, String> {
    let Some(bytes) = decode_hex(&hex_v) else {
        return Ok(invalid("hex"));
    };
    match v1_framing(&bytes) {
        Err(error) => Ok(error_doc(&error)),
        Ok(()) => Err(
            "the bytes are framed as a version 1 web, whose node set is a serialized Java object that the port does not read"
                .to_owned(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bytes of a version 2 file.
    fn v2(nodes: &[i32], edges: &[(i32, i32, i16)]) -> Vec<u8> {
        let mut bytes = b"GWEB\x02".to_vec();
        bytes.extend((nodes.len() as i32).to_be_bytes());
        nodes
            .iter()
            .for_each(|node| bytes.extend(node.to_be_bytes()));
        bytes.extend((edges.len() as i32).to_be_bytes());
        for &(from, to, mask) in edges {
            bytes.extend(from.to_be_bytes());
            bytes.extend(to.to_be_bytes());
            bytes.extend(mask.to_be_bytes());
        }
        bytes
    }

    fn key(x: i32, y: i32) -> i32 {
        SeaGraph::pack(x, y, 0)
    }

    /// The class and message of the exception a version 2 load ends in.
    fn failure(bytes: &[u8]) -> (&'static str, Option<String>) {
        let error = SeaGraph::load_v2(bytes).err().unwrap();
        (error.class, error.message)
    }

    fn failed(class: &'static str, message: &str) -> (&'static str, Option<String>) {
        (class, Some(message.to_owned()))
    }

    /// A web whose answers below were taken from Java: the same records as a version 1 file, read by `SeaGraph.load`. It
    /// has a node with no edge (I), an edge end that is no node (D), an edge from a node to itself (B) and a pair joined
    /// twice (S and A).
    fn hand_web() -> (SeaGraph, [i32; 7]) {
        let [s, a, b, c, t, i, d] = [
            key(10, 10),
            key(12, 8),
            key(12, 12),
            key(12, 10),
            key(14, 10),
            key(30, 30),
            key(12, 13),
        ];
        let mut nodes = [s, a, b, c, t, i];
        nodes.sort_unstable();
        let edges = [
            (s, a, 0x01),
            (s, b, 0),
            (s, c, 0x02),
            (a, t, 0),
            (b, t, 0),
            (c, t, 0x04),
            (b, b, 0x08),
            (b, d, 0),
            (a, s, 0x10),
            (d, t, 0x20),
        ];
        let graph = SeaGraph::load_v2(&v2(&nodes, &edges)).unwrap();
        (graph, [s, a, b, c, t, i, d])
    }

    #[test]
    fn a_key_keeps_13_bits_of_x_15_of_y_and_4_of_plane() {
        assert_eq!(SeaGraph::pack(8192, 32768, 16), 0);
        assert_eq!(SeaGraph::pack(-1, -1, -1), -1);
        assert_eq!(SeaGraph::pack(8191, 32767, 7), i32::MAX);
        assert_eq!(SeaGraph::pack(0, 0, 8), i32::MIN);
        let packed = SeaGraph::pack(1234, 21_000, 9);
        let parts = (
            SeaGraph::x(packed),
            SeaGraph::y(packed),
            SeaGraph::plane(packed),
        );
        assert_eq!(parts, (1234, 21_000, 9));
    }

    #[test]
    fn the_bit_set_refuses_the_keys_it_cannot_hold() {
        let (graph, _) = hand_web();
        let refused = |key: i32| JavaError::new(INDEX_BOUNDS, format!("i={key}"));
        assert_eq!(graph.has_node(-1), Err(refused(-1)));
        assert_eq!(graph.has_node(i32::MAX), Err(refused(i32::MAX)));
        assert_eq!(graph.has_node(0), Ok(false));
        assert_eq!(graph.nearest_node(0, 0, 8, 5), Err(refused(i32::MIN)));
        assert_eq!(
            graph.nearest_node(8191, 32767, 7, 0),
            Err(refused(i32::MAX))
        );
        assert_eq!(
            graph.nearest_node(8190, 32767, 7, 1),
            Err(refused(i32::MAX))
        );
    }

    #[test]
    fn a_hand_made_web_answers_as_java_does() {
        let (graph, keys) = hand_web();
        let [s, a, b, c, t, _, d] = keys;
        assert_eq!((graph.node_count(), graph.edge_count()), (6, 9));
        assert_eq!(graph.neighbours(s), [a, b, c, a]);
        assert_eq!(graph.neighbours(b), [s, t, b, b, d]);
        assert_eq!(graph.neighbours(d), [b, t]);
        assert_eq!((graph.edge_mask(s, a), graph.edge_mask(a, s)), (0x10, 0x10));
        let edges = [
            (a, s),
            (a, t),
            (s, c),
            (s, b),
            (c, t),
            (t, b),
            (t, d),
            (b, b),
            (b, d),
        ];
        assert_eq!(graph.edges(), edges);
        assert_eq!(graph.path(s, t, 0), [s, a, t]);
        assert_eq!(graph.path(s, t, 0x10), [s, b, t]);
        assert_eq!(graph.path(s, c, 0x02), [s, a, t, c]);
        assert_eq!(graph.nearest_node(13, 9, 0, 1), Ok(a));
        assert_eq!(graph.nearest_node(12, 9, 0, 1), Ok(a));
        // Everything that web answered, in one number: counts, lists, masks, every path, the probes.
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let mut mix = |value: i64| {
            h ^= value as u64;
            h = h.wrapping_mul(0x100_0000_01b3);
        };
        mix(graph.node_count() as i64);
        mix(graph.edge_count() as i64);
        for &node in &keys {
            mix(i64::from(graph.has_node(node).unwrap()));
            mix(graph.neighbours(node).len() as i64);
            graph
                .neighbours(node)
                .iter()
                .for_each(|&n| mix(i64::from(n)));
        }
        for &from in &keys {
            for &to in &keys {
                mix(i64::from(graph.edge_mask(from, to)));
            }
        }
        for &from in &keys {
            for &to in keys.iter().filter(|&&to| to != from) {
                for mask in [0, 1, 2, 4, 8, 0x10, 0x20, 0x34, 0x1FFF] {
                    let path = graph.path(from, to, mask);
                    mix(path.len() as i64);
                    for node in path {
                        mix(i64::from(SeaGraph::x(node)));
                        mix(i64::from(SeaGraph::y(node)));
                        mix(i64::from(SeaGraph::plane(node)));
                    }
                }
            }
        }
        let probes = [
            (10, 10, 0, 0),
            (11, 10, 3, 0),
            (11, 11, 0, 5),
            (20, 20, 0, 3),
            (20, 20, 0, 30),
            (13, 9, 0, 1),
            (13, 9, 0, 2),
            (0, 0, 0, 12),
            (8191, 0, 0, 10),
            (12, 9, 0, 1),
        ];
        for (x, y, plane, radius) in probes {
            mix(i64::from(graph.nearest_node(x, y, plane, radius).unwrap()));
        }
        assert_eq!(h as i64, -5_506_919_753_393_251_079);
    }

    /// A chain of `length` nodes along the columns of the key space, each joined to the next: the search polls each once.
    fn chain(length: usize) -> (SeaGraph, i32, i32) {
        let at = |i: usize| {
            let (column, row) = ((i / 32768) as i32, (i % 32768) as i32);
            key(column, if column % 2 == 0 { row } else { 32767 - row })
        };
        let mut nodes: Vec<i32> = (0..length).map(at).collect();
        nodes.sort_unstable();
        let edges: Vec<(i32, i32, i16)> = (1..length).map(|i| (at(i - 1), at(i), 0)).collect();
        let graph = SeaGraph::load_v2(&v2(&nodes, &edges)).unwrap();
        (graph, at(0), at(length - 1))
    }

    #[test]
    fn a_search_makes_at_most_100_000_polls() {
        // What Java answers on these chains: the goal is the last poll of the first two, one past the cap on the third.
        for (length, found) in [(99_999, 99_999), (100_000, 100_000), (100_001, 0)] {
            let (graph, from, to) = chain(length);
            assert_eq!(graph.path(from, to, 0).len(), found, "a chain of {length}");
        }
    }

    #[test]
    fn the_open_set_leaves_in_the_order_of_java_util_priority_queue() {
        // Java's `PriorityQueue<long[]>` under 150 steps of a generator: an add (key 0 to 3, the next number) or a poll.
        let mut seed = 20_261_213u64;
        let mut open = Open::default();
        let (mut polled, mut counter) = (Vec::new(), 0);
        for _ in 0..150 {
            seed = (seed * 1_103_515_245 + 12_345) & 0x7fff_ffff;
            if (seed >> 8).is_multiple_of(3) && !open.is_empty() {
                polled.extend(open.poll().map(|(_, node)| node));
            } else {
                open.add((((seed >> 16) % 4) as i64, counter));
                counter += 1;
            }
        }
        while let Some((_, node)) = open.poll() {
            polled.push(node);
        }
        let expected = [
            1, 0, 2, 3, 4, 11, 15, 25, 26, 14, 23, 5, 12, 27, 30, 6, 32, 33, 36, 38, 42, 44, 46,
            54, 47, 48, 35, 59, 60, 67, 73, 20, 39, 72, 69, 76, 43, 80, 45, 85, 84, 75, 89, 90, 94,
            91, 95, 13, 34, 96, 63, 24, 98, 88, 7, 16, 68, 17, 37, 40, 52, 64, 66, 9, 79, 78, 93,
            51, 19, 50, 21, 49, 53, 29, 22, 18, 86, 65, 71, 77, 83, 87, 10, 28, 81, 8, 58, 55, 56,
            62, 70, 82, 97, 41, 57, 61, 74, 99, 31, 92,
        ];
        assert_eq!(polled, expected);
    }

    #[test]
    fn a_version_2_file_that_is_not_a_web_fails_as_the_reader_does() {
        assert_eq!(failure(b""), (EOF, None));
        assert_eq!(failure(b"GWE"), (EOF, None));
        assert_eq!(failure(b"GWEB"), (EOF, None));
        assert_eq!(
            failure(b"GWEX\x02"),
            failed(IO, "not a sea graph (bad magic)")
        );
        assert_eq!(
            failure(b"GWEB\x01"),
            failed(IO, "unsupported sea graph version 1")
        );
        assert_eq!(
            failure(b"GWEB\xff"),
            failed(IO, "unsupported sea graph version -1")
        );
        assert_eq!(failure(b"GWEB\x02\0\0\0"), (EOF, None));
        assert_eq!(failure(b"GWEB\x02\0\0\0\x02\0\0\0\x01"), (EOF, None));
        let nodes_cut = &v2(&[1, 2], &[(1, 2, 0)])[..13];
        assert_eq!(failure(nodes_cut), (EOF, None));
        let edges_cut = v2(&[1, 2], &[(1, 2, 0), (2, 1, 0)]);
        assert_eq!(failure(&edges_cut[..edges_cut.len() - 1]), (EOF, None));
        let ascending = failed(IO, "sea graph nodes are not ascending keys from 0");
        assert_eq!(failure(&v2(&[2, 1], &[])), ascending);
        assert_eq!(failure(&v2(&[1, 1], &[])), ascending);
        assert_eq!(failure(&v2(&[-1, 1], &[])), ascending);
        let negative = |count: i32| [b"GWEB\x02".as_slice(), &count.to_be_bytes()].concat();
        assert_eq!(
            failure(&negative(-1)),
            failed(IO, "sea graph node count is negative")
        );
        let no_nodes = [negative(0), (-5i32).to_be_bytes().to_vec()].concat();
        assert_eq!(
            failure(&no_nodes),
            failed(IO, "sea graph edge count is negative")
        );
        assert!(SeaGraph::load_v2(&v2(&[], &[])).is_ok());
        assert!(
            SeaGraph::load_v2(&[v2(&[3], &[]), vec![9, 9]].concat()).is_ok(),
            "bytes after the last edge are not read"
        );
    }

    #[test]
    fn a_version_1_file_fails_where_java_reads_it_to_fail() {
        let blob = |length: i32, body: &[u8]| {
            [b"GWEB\x01".as_slice(), &length.to_be_bytes(), body].concat()
        };
        let framed = |tail: &[u8]| v1_framing(&[blob(2, b"xy"), tail.to_vec()].concat());
        let fail = |bytes: &[u8]| v1_framing(bytes).unwrap_err();
        assert_eq!(
            fail(b"GWEB\x02"),
            JavaError::new(IO, "unsupported sea graph version 2")
        );
        assert_eq!(fail(&blob(-7, b"")), JavaError::new(NEGATIVE_ARRAY, "-7"));
        assert_eq!(fail(&blob(3, b"xy")), JavaError::bare(EOF));
        assert_eq!(framed(b"").unwrap_err(), JavaError::bare(EOF));
        assert_eq!(framed(&[0x80]).unwrap_err(), JavaError::bare(EOF));
        let too_long = JavaError::new(IO, "varint too long");
        assert_eq!(framed(&[0x80; 10]).unwrap_err(), too_long);
        assert_eq!(
            framed(&[[0x80; 10].as_slice(), &[1]].concat()).unwrap_err(),
            too_long
        );
        assert_eq!(framed(&[0x80; 9]).unwrap_err(), JavaError::bare(EOF));
        // Nine continuing bytes and a 1 put the one bit in bit 63, which the cut to an int drops: no edges, a good file.
        assert_eq!(framed(&[[0x80; 9].as_slice(), &[1]].concat()), Ok(()));
        assert_eq!(framed(&[0]), Ok(()));
        // A count whose int is negative reads no edge; one whose high bits are cut off is the low bits' count.
        assert_eq!(framed(&[0xff, 0xff, 0xff, 0xff, 0x0f]), Ok(()));
        assert_eq!(
            framed(&[0x81, 0x80, 0x80, 0x80, 0x10]).unwrap_err(),
            JavaError::bare(EOF)
        );
        assert_eq!(framed(&[[2].as_slice(), &[7; 20]].concat()), Ok(()));
        assert_eq!(
            framed(&[[2].as_slice(), &[7; 19]].concat()).unwrap_err(),
            JavaError::bare(EOF)
        );
    }

    #[test]
    fn hexadecimal_is_ascii_digits_in_pairs_and_text_is_quoted_as_seam_json_does() {
        assert_eq!(decode_hex("00fF7f"), Some(vec![0, 255, 127]));
        assert_eq!(decode_hex(""), Some(Vec::new()));
        for bad in [
            "0",
            "0g",
            "+1",
            "-1",
            " 1",
            "\u{663}1",
            "\u{ff11}\u{ff11}",
            "é",
            "abc",
        ] {
            assert_eq!(decode_hex(bad), None, "{bad:?}");
        }
        assert_eq!(
            quote("a\"b\\c\n\u{7f}\u{e9}\u{1f600}"),
            "\"a\\\"b\\\\c\\u000a\\u007f\\u00e9\\ud83d\\ude00\""
        );
    }

    #[cfg(feature = "fixtures")]
    #[test]
    fn the_bundled_web_is_the_real_one() {
        let graph = BUNDLED.as_ref().unwrap();
        assert_eq!((graph.node_count(), graph.edge_count()), (1209, 6716));
        assert_eq!(graph.nodes().first(), Some(&17_549_012));
        assert_eq!(graph.nodes().last(), Some(&34_055_943));
        // Three nodes that no edge touches, and three edge ends that are no node.
        assert_eq!(
            (
                graph.has_node(30_157_277),
                graph.neighbours(30_157_277).len()
            ),
            (Ok(true), 0)
        );
        assert_eq!(
            (
                graph.has_node(29_895_144),
                graph.neighbours(29_895_144).len()
            ),
            (Ok(false), 10)
        );
        assert_eq!(graph.nearest_node(2525, 3681, 0, 0), Ok(30_157_277));
    }
}

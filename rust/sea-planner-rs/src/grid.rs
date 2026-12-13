//! What a search is built on: its view of the sea map with the per-tile tables it files (`SeaGrid`), the heap it takes its
//! next state from (`SeaPlanner.Heap`, fastutil's sift), the states it has met (`Nodes`) and the corridor along a line.

use std::hash::{BuildHasherDefault, Hasher};

use super::boat::{ALL_CELLS, FAMILY_MASK, SeaView, WALK_BLOCKED, water_at_cells};
use super::jmath;
use super::{JavaError, SeaLookup};

/// `SeaGrid.UNKNOWN_COST`: a cost the search has not worked out yet.
pub(super) const UNKNOWN_COST: i32 = i32::MIN;
/// `SeaGrid.NO_SLOT`: a tile the search has given no slot yet.
pub(super) const NO_SLOT: i32 = -1;
/// `SeaGrid.MOST_OBJECTIVES`: the most objectives a search keeps a field for.
pub(super) const MOST_OBJECTIVES: usize = 4;
const REGION_SHIFT: i32 = 6;
const REGIONS_X: i32 = 256;
const REGIONS_Y: i32 = 1024;
const TILES: usize = 64 * 64;

/// A hash for the integer keys of the search's maps: the product of a key and a large odd constant, its well mixed high
/// bits rotated down to where a table takes its index from (a product's low bits depend on the key's low bits alone,
/// and keys that differ only high up, like the tiles of a column, would all meet in one bucket).
#[derive(Default)]
pub(super) struct KeyHasher(u64);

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

/// The builder of [`KeyHasher`]s.
pub(super) type Keys = BuildHasherDefault<KeyHasher>;

/// One map region as the grid files its tables: each made when first written.
#[derive(Clone, Default)]
struct Region {
    costs: Option<Box<[i32; TILES]>>,
    fields: [Option<Box<[i32; TILES]>>; MOST_OBJECTIVES],
    slots: Option<Box<[i32; TILES]>>,
}

fn filled(value: i32) -> Box<[i32; TILES]> {
    Box::new([value; TILES])
}

/// A search's view of the sea map (`SeaGrid`): what the map says of a tile, and the tables the search files per tile.
pub(super) struct SeaGrid<'a, S: SeaLookup> {
    sea: &'a S,
    regions: Vec<Option<Box<Region>>>,
}

/// The index of a tile within its region's tables.
fn index(x: i32, y: i32) -> usize {
    ((x & 63) * 64 + (y & 63)) as usize
}

impl<'a, S: SeaLookup> SeaGrid<'a, S> {
    pub(super) fn new(sea: &'a S) -> Self {
        SeaGrid {
            sea,
            regions: vec![None; (REGIONS_X * REGIONS_Y) as usize],
        }
    }

    /// The slot of a tile's region in the grid: none for a tile outside the 256 x 1024 regions the grid has.
    fn region_at(x: i32, y: i32) -> Option<usize> {
        let region_x = x >> REGION_SHIFT;
        let region_y = y >> REGION_SHIFT;
        if !(0..REGIONS_X).contains(&region_x) || !(0..REGIONS_Y).contains(&region_y) {
            return None;
        }
        Some((region_x * REGIONS_Y + region_y) as usize)
    }

    fn region(&self, x: i32, y: i32) -> Option<&Region> {
        self.regions.get(Self::region_at(x, y)?)?.as_deref()
    }

    fn region_mut(&mut self, x: i32, y: i32) -> Option<&mut Region> {
        let at = Self::region_at(x, y)?;
        Some(self.regions.get_mut(at)?.get_or_insert_with(Box::default))
    }

    /// The info byte of a tile: 0 outside the grid's regions.
    pub(super) fn info(&self, x: i32, y: i32) -> u8 {
        if Self::region_at(x, y).is_some() {
            self.sea.info(x, y)
        } else {
            0
        }
    }

    pub(super) fn is_water(&self, x: i32, y: i32) -> bool {
        self.info(x, y) & FAMILY_MASK != 0
    }

    /// The number of a tile's water family, as stored (a tile no region holds is 0, NONE).
    pub(super) fn family(&self, x: i32, y: i32) -> u8 {
        self.info(x, y) & FAMILY_MASK
    }

    /// The tile's clearance, 0 to 7.
    pub(super) fn clearance(&self, x: i32, y: i32) -> i32 {
        i32::from(self.info(x, y) >> 5)
    }

    pub(super) fn cells(&self, x: i32, y: i32) -> u16 {
        if Self::region_at(x, y).is_some() {
            self.sea.cells(x, y)
        } else {
            0
        }
    }

    /// The cost the search filed for a tile, `UNKNOWN_COST` until it is filed.
    pub(super) fn tile_cost(&self, x: i32, y: i32) -> i32 {
        self.region(x, y)
            .and_then(|region| region.costs.as_ref())
            .map_or(UNKNOWN_COST, |costs| costs[index(x, y)])
    }

    /// Files a tile's cost.
    pub(super) fn set_tile_cost(&mut self, x: i32, y: i32, cost: i32) {
        if let Some(region) = self.region_mut(x, y) {
            region.costs.get_or_insert_with(|| filled(UNKNOWN_COST))[index(x, y)] = cost;
        }
    }

    /// The least cost the search reckons from a tile to an objective, `UNKNOWN_COST` until it is worked out.
    pub(super) fn field(&self, objective: usize, x: i32, y: i32) -> i32 {
        self.region(x, y)
            .and_then(|region| region.fields[objective].as_ref())
            .map_or(UNKNOWN_COST, |field| field[index(x, y)])
    }

    /// Files the least cost reckoned from a tile to one of the search's objectives.
    pub(super) fn set_field(&mut self, objective: usize, x: i32, y: i32, cost: i32) {
        if let Some(region) = self.region_mut(x, y) {
            region.fields[objective].get_or_insert_with(|| filled(UNKNOWN_COST))[index(x, y)] =
                cost;
        }
    }

    /// The slot the search gave a tile for its own per-tile tables, `NO_SLOT` until one is given.
    pub(super) fn slot(&self, x: i32, y: i32) -> i32 {
        self.region(x, y)
            .and_then(|region| region.slots.as_ref())
            .map_or(NO_SLOT, |slots| slots[index(x, y)])
    }

    /// Gives a tile a slot.
    pub(super) fn set_slot(&mut self, x: i32, y: i32, slot: i32) {
        if let Some(region) = self.region_mut(x, y) {
            region.slots.get_or_insert_with(|| filled(NO_SLOT))[index(x, y)] = slot;
        }
    }
}

impl<S: SeaLookup> SeaView for SeaGrid<'_, S> {
    fn full_water(&self, x: i32, y: i32) -> bool {
        self.cells(x, y) == ALL_CELLS
    }

    fn walk_blocked(&self, x: i32, y: i32) -> bool {
        self.info(x, y) & WALK_BLOCKED != 0
    }

    fn water_at(&self, fine_x: i32, fine_y: i32) -> bool {
        water_at_cells(self.cells(fine_x >> 7, fine_y >> 7), fine_x, fine_y)
    }
}

/// A binary min-heap of longs ordered by their whole value or their high half, ties broken as fastutil's heap queue
/// breaks them (`SeaPlanner.Heap`).
pub(super) struct Heap {
    entries: Vec<i64>,
    shift: u32,
}

impl Heap {
    /// `Heap.whole()`.
    pub(super) fn whole() -> Heap {
        Heap {
            entries: Vec::with_capacity(super::search::FIRST_NODES),
            shift: 0,
        }
    }

    /// `Heap.byHighHalf(capacity)`.
    pub(super) fn by_high_half(capacity: usize) -> Heap {
        Heap {
            entries: Vec::with_capacity(capacity),
            shift: 32,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn size(&self) -> usize {
        self.entries.len()
    }

    /// `entry >>> shift`.
    fn order(&self, entry: i64) -> i64 {
        ((entry as u64) >> self.shift) as i64
    }

    pub(super) fn enqueue(&mut self, entry: i64) {
        let order = self.order(entry);
        let mut at = self.entries.len();
        self.entries.push(entry);
        while at != 0 {
            let parent = (at - 1) >> 1;
            let above = self.entries[parent];
            if self.order(above) <= order {
                break;
            }
            self.entries[at] = above;
            at = parent;
        }
        self.entries[at] = entry;
    }

    /// Takes the least entry; the heap must not be empty.
    pub(super) fn dequeue(&mut self) -> i64 {
        let first = self.entries[0];
        let Some(entry) = self.entries.pop() else {
            return first;
        };
        let size = self.entries.len();
        if size != 0 {
            self.entries[0] = entry;
            let order = self.order(entry);
            let mut at = 0;
            loop {
                let mut child = (at << 1) + 1;
                if child >= size {
                    break;
                }
                let mut below = self.entries[child];
                let right = child + 1;
                if right < size && self.order(self.entries[right]) < self.order(below) {
                    child = right;
                    below = self.entries[child];
                }
                if order <= self.order(below) {
                    break;
                }
                self.entries[at] = below;
                at = child;
            }
            self.entries[at] = entry;
        }
        first
    }
}

/// The states a search has met, by node number (`SeaPlanner.Nodes`).
#[derive(Default)]
pub(super) struct Nodes {
    pub(super) keys: Vec<i64>,
    pub(super) costs: Vec<i32>,
    pub(super) parents: Vec<i32>,
    pub(super) depths: Vec<i32>,
    pub(super) closed: Vec<bool>,
}

impl Nodes {
    pub(super) fn new(capacity: usize) -> Nodes {
        Nodes {
            keys: Vec::with_capacity(capacity),
            costs: Vec::with_capacity(capacity),
            parents: Vec::with_capacity(capacity),
            depths: Vec::with_capacity(capacity),
            closed: Vec::with_capacity(capacity),
        }
    }

    /// How many nodes there are (`Nodes.count`).
    pub(super) fn count(&self) -> i32 {
        self.keys.len() as i32
    }

    /// Adds a state: its cost is not known, it has no parent and lies no moves from the start.
    pub(super) fn add(&mut self, key: i64) -> i32 {
        self.keys.push(key);
        self.costs.push(i32::MAX);
        self.parents.push(-1);
        self.depths.push(0);
        self.closed.push(false);
        self.count() - 1
    }
}

/// The tiles within a width of a line, its segments filed by the squares of the sea they come near so a tile tests only
/// those; every tile when the line is empty (`SeaPlanner.Corridor`).
pub(super) struct Corridor {
    xs: Vec<i32>,
    ys: Vec<i32>,
    width: i32,
    first_square_x: i32,
    first_square_y: i32,
    squares_x: i32,
    squares_y: i32,
    /// The segments of each square: `ranges[square]` is where they start in `segments` and where they stop.
    ranges: Vec<(u32, u32)>,
    segments: Vec<i32>,
}

const SQUARE_SHIFT: i32 = 5;
/// The squares a corridor may have: the whole sea map is a million of them, and a line that wants the 33 million of this
/// (tiles no sea has) is one whose table Java's heap cannot hold, where `new IntArrayList[squares]` and the lists filed
/// in it end in an `OutOfMemoryError`.
const MOST_SQUARES: i32 = 1 << 25;

impl Corridor {
    /// `new Corridor(line, width)`. The count of squares is an `int` as in Java, and a line that no tile of the sea could
    /// make (its start, say, a tile that only the web's wrapped keys take for a node) ends as Java ends: a count that
    /// wraps negative is a `NegativeArraySizeException`, a square filed outside the table an
    /// `ArrayIndexOutOfBoundsException` (the JDK gives no message for it that holds run to run, so none), and a table
    /// too big for the heap an `OutOfMemoryError`.
    pub(super) fn new(line: &[(i32, i32)], width: i32) -> Result<Corridor, JavaError> {
        let xs: Vec<i32> = line.iter().map(|point| point.0).collect();
        let ys: Vec<i32> = line.iter().map(|point| point.1).collect();
        let mut corridor = Corridor {
            xs,
            ys,
            width,
            first_square_x: 0,
            first_square_y: 0,
            squares_x: 0,
            squares_y: 0,
            ranges: Vec::new(),
            segments: Vec::new(),
        };
        if corridor.xs.is_empty() {
            return Ok(corridor);
        }
        let min_x = corridor.xs.iter().copied().min().unwrap_or(i32::MAX);
        let min_y = corridor.ys.iter().copied().min().unwrap_or(i32::MAX);
        let max_x = corridor.xs.iter().copied().max().unwrap_or(i32::MIN);
        let max_y = corridor.ys.iter().copied().max().unwrap_or(i32::MIN);
        let reach = width.wrapping_add(1);
        corridor.first_square_x = min_x.wrapping_sub(reach) >> SQUARE_SHIFT;
        corridor.first_square_y = min_y.wrapping_sub(reach) >> SQUARE_SHIFT;
        corridor.squares_x = (max_x.wrapping_add(reach) >> SQUARE_SHIFT)
            .wrapping_sub(corridor.first_square_x)
            .wrapping_add(1);
        corridor.squares_y = (max_y.wrapping_add(reach) >> SQUARE_SHIFT)
            .wrapping_sub(corridor.first_square_y)
            .wrapping_add(1);
        let squares = corridor.squares_x.wrapping_mul(corridor.squares_y);
        if squares < 0 {
            return Err(JavaError::new(
                "java.lang.NegativeArraySizeException",
                squares.to_string(),
            ));
        }
        if squares >= MOST_SQUARES {
            return Err(JavaError::new(
                "java.lang.OutOfMemoryError",
                "Java heap space",
            ));
        }
        let mut filed: Vec<Vec<i32>> = vec![Vec::new(); squares as usize];
        for segment in 1..corridor.xs.len() {
            let (from_x, to_x) = (corridor.xs[segment - 1], corridor.xs[segment]);
            let (from_y, to_y) = (corridor.ys[segment - 1], corridor.ys[segment]);
            let from_square_x = from_x.min(to_x).wrapping_sub(reach) >> SQUARE_SHIFT;
            let to_square_x = from_x.max(to_x).wrapping_add(reach) >> SQUARE_SHIFT;
            let from_square_y = from_y.min(to_y).wrapping_sub(reach) >> SQUARE_SHIFT;
            let to_square_y = from_y.max(to_y).wrapping_add(reach) >> SQUARE_SHIFT;
            for square_x in from_square_x..=to_square_x {
                for square_y in from_square_y..=to_square_y {
                    let square = square_x
                        .wrapping_sub(corridor.first_square_x)
                        .wrapping_mul(corridor.squares_y)
                        .wrapping_add(square_y)
                        .wrapping_sub(corridor.first_square_y);
                    match usize::try_from(square)
                        .ok()
                        .and_then(|at| filed.get_mut(at))
                    {
                        Some(list) => list.push(segment as i32),
                        None => {
                            return Err(JavaError {
                                class: "java.lang.ArrayIndexOutOfBoundsException",
                                message: None,
                            });
                        }
                    }
                }
            }
        }
        for list in filed {
            let start = corridor.segments.len() as u32;
            corridor.segments.extend(list);
            corridor
                .ranges
                .push((start, corridor.segments.len() as u32));
        }
        Ok(corridor)
    }

    /// Whether the tile lies within the width of the line: every tile when the line is empty.
    pub(super) fn contains(&self, x: i32, y: i32) -> bool {
        if self.xs.is_empty() {
            return true;
        }
        let square_x = (x >> SQUARE_SHIFT).wrapping_sub(self.first_square_x);
        let square_y = (y >> SQUARE_SHIFT).wrapping_sub(self.first_square_y);
        if square_x < 0 || square_y < 0 || square_x >= self.squares_x || square_y >= self.squares_y
        {
            return false;
        }
        let square = square_x.wrapping_mul(self.squares_y).wrapping_add(square_y) as usize;
        let Some(&(start, end)) = self.ranges.get(square) else {
            return false;
        };
        self.segments[start as usize..end as usize]
            .iter()
            .any(|&segment| self.distance(x, y, segment as usize) <= f64::from(self.width))
    }

    /// How far the tile is from a segment of the line.
    fn distance(&self, x: i32, y: i32, segment: usize) -> f64 {
        let abx = f64::from(self.xs[segment].wrapping_sub(self.xs[segment - 1]));
        let aby = f64::from(self.ys[segment].wrapping_sub(self.ys[segment - 1]));
        let apx = f64::from(x.wrapping_sub(self.xs[segment - 1]));
        let apy = f64::from(y.wrapping_sub(self.ys[segment - 1]));
        let length_squared = abx * abx + aby * aby;
        let t = if length_squared == 0.0 {
            0.0
        } else {
            jmath::max(
                0.0,
                jmath::min(1.0, (apx * abx + apy * aby) / length_squared),
            )
        };
        jmath::hypot(apx - t * abx, apy - t * aby)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The order fastutil's heap queue gives ties: reference, a Java-style sift over a plain array.
    fn drain(shift: u32, entries: &[i64]) -> Vec<i64> {
        let mut heap = Heap {
            entries: Vec::new(),
            shift,
        };
        for &entry in entries {
            heap.enqueue(entry);
        }
        let mut out = Vec::new();
        while !heap.is_empty() {
            out.push(heap.dequeue());
        }
        out
    }

    #[test]
    fn the_heap_pops_in_order_of_the_high_half_and_keeps_ties_as_siftdown_leaves_them() {
        let entry = |f: i64, node: i64| f << 32 | node;
        let popped = drain(
            32,
            &[
                entry(5, 1),
                entry(3, 2),
                entry(3, 3),
                entry(9, 4),
                entry(3, 5),
                entry(1, 6),
            ],
        );
        let orders: Vec<i64> = popped.iter().map(|e| e >> 32).collect();
        assert_eq!(orders, [1, 3, 3, 3, 5, 9]);
        // The ties come out in the order the sift of fastutil's heap queue leaves them, which is not insertion order.
        let nodes: Vec<i64> = popped.iter().map(|e| e & 0xFFFF_FFFF).collect();
        assert_eq!(nodes, [6, 3, 5, 2, 1, 4]);
    }

    #[test]
    fn the_whole_heap_orders_by_signed_value() {
        assert_eq!(drain(0, &[3, -5, 2, i64::MIN, 7]), [i64::MIN, -5, 2, 3, 7]);
    }

    #[test]
    fn the_corridor_holds_the_tiles_near_a_segment_and_every_tile_when_empty() {
        let corridor = Corridor::new(&[(100, 100), (200, 100)], 20).unwrap();
        assert!(corridor.contains(150, 119));
        assert!(!corridor.contains(150, 121));
        assert!(corridor.contains(85, 100));
        assert!(!corridor.contains(70, 100));
        assert!(!corridor.contains(-5000, 100));
        assert!(Corridor::new(&[], 20).unwrap().contains(-5, 99_999));
    }

    #[test]
    fn a_line_no_sea_tile_could_make_ends_as_java_does() {
        let refused = |line: &[(i32, i32)]| Corridor::new(line, 20).err().expect("refused");
        // Squares of 65538 by 32770 wrap the `int` that counts them: the exception and the message Java gave for the
        // start `((nx - 256 * 8192) << 7, (ny - 32 * 32768) << 7)` of a plan whose line is the web's near `(nx, ny)`.
        let wrapped = refused(&[(0, 0), (2_097_152, 1_048_576)]);
        assert_eq!(wrapped.class, "java.lang.NegativeArraySizeException");
        assert_eq!(wrapped.message.as_deref(), Some("-2147287036"));
        // Squares that do not wrap but are more than a heap can file.
        let heavy = refused(&[(0, 0), (819_200, 655_360)]);
        assert_eq!(heavy.class, "java.lang.OutOfMemoryError");
        assert_eq!(heavy.message.as_deref(), Some("Java heap space"));
        // A count that wraps to a small positive one: the first square that falls outside the table.
        let outside = refused(&[(0, 0), (4_194_304, 2_097_152)]);
        assert_eq!(outside.class, "java.lang.ArrayIndexOutOfBoundsException");
        assert_eq!(outside.message, None);
        // The whole sea, corner to corner, is a corridor like any other.
        assert!(Corridor::new(&[(0, 0), (16_383, 65_535)], 20).is_ok());
    }
}

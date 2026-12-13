//! The Rust port of `api/src/main/java/com/tonic/seams/SeaMapSeam.java`: the sea map, what the world's water is like
//! for a boat tile by tile on the ground plane, read from its VSEA file and queried (`SeaMap`, `SeaCodec.read`, the
//! queries of `SeaView` and the range of `WaterFamily.of`, in `api/.../pathfinder/sailing/sea/`).
//!
//! Production entry points (typed, for `vitalite-jni`, which binds the plan's `NativeSea` natives `loadSeaMap`,
//! `seaRegionCount`, `seaDocks`, `seaInfo`, `seaCells` and `seaQueryBlock` to them):
//!
//! * [`SeaMap::load_bytes`] reads the file's bytes into a map that Rust owns, or fails with the exception Java's
//!   `SeaCodec.read` ends in ([`JavaError`]: its class and message), for every input Java refuses;
//! * [`SeaMap::info`] and [`SeaMap::cells`] answer for a tile (0 where no region holds it), [`SeaMap::query_block_into`]
//!   for a rectangle of tiles, row by row, into buffers the caller keeps, and [`SeaMap::docks`] and
//!   [`SeaMap::region_count`] for the rest of the map;
//! * [`SeaMap::family`], [`SeaMap::is_water`], [`SeaMap::walk_blocked`], [`SeaMap::clearance`], [`SeaMap::full_water`]
//!   and [`SeaMap::water_at`] are `SeaView`'s queries, worked out from the two as `SeaMap` works them out.
//!
//! The seam exports `probe` and `load_errors` call those and write the JSON `SeaMapSeam` writes.
//!
//! Java behavior that shows through and is reproduced: the file is read through `GZIPInputStream` and
//! `DataInputStream` call by call (an int is four reads of one byte, a region's tiles one read of 4096, the input
//! comes in fills of 512 bytes, the trailer is looked at only when a read goes past the data, a second gzip member is
//! read on), so a cut or refused deflate stream ends the load at the same read with zlib's message, including the
//! error that zlib finds in the symbol behind the last byte a read asks for; a region id given twice keeps the last
//! tile bytes and, unless that one has none, the cell masks of the first; the region count is the number of different
//! ids, and an id outside 0..65535 ends the load (once the docks are read) with an `ArrayIndexOutOfBoundsException`,
//! whose message is not stable in JDK 11 and so is not given; a partial count of zero or less reads nothing, one that
//! fastutil cannot make a hash map for is an `IllegalArgumentException`; keys that no tile reads are kept out and the
//! last of a repeated key wins; a dock count below zero is an `IllegalArgumentException`, and `Integer.MAX_VALUE` or
//! one less an `OutOfMemoryError`; a tile is in a region by 32-bit arithmetic, so `y >= 16384` reaches the next column
//! of regions and `x = 2^30` wraps to the first.
//!
//! Where it differs from Java, nothing recorded can see it: a count that makes Java allocate more than its heap holds
//! (a partial count below 805,306,368, a dock count below 2,147,483,646) is read as a count, where Java throws
//! `OutOfMemoryError: Java heap space` or not as its heap allows; thousands of consecutive empty GZIP members are read
//! iteratively instead of recursing to `StackOverflowError` as `GZIPInputStream.read` does; the cells of a region are
//! worked out when the file is loaded, where Java works them out when a region is first asked for them.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt::{self, Write as _};
#[cfg(feature = "fixtures")]
use std::sync::LazyLock;

use flate2::{Crc, Decompress, FlushDecompress, Status};
use sha2::{Digest, Sha256};

/// `SeaMap.ALL_CELLS`: the cell mask of a tile that is all water.
pub const ALL_CELLS: u16 = 0xFFFF;
/// `SeaMap.MOST_CLEARANCE`: the most clearance the map records.
pub const MOST_CLEARANCE: u8 = 7;
/// The most tiles one block may hold: 128 x 128, more than the 104 x 104 of a loaded scene.
pub const MAX_BLOCK_TILES: i64 = 1 << 14;

const MAGIC: i32 = 0x5653_4541;
const VERSION: u8 = 1;
/// `SeaMap.REGIONS`: the ids a region can have.
const REGIONS: usize = 1 << 16;
const REGION_SIZE: i32 = 64;
const TILES: usize = (REGION_SIZE * REGION_SIZE) as usize;
const FAMILY_MASK: u8 = 0xF;
const WALK_BLOCKED: u8 = 0x10;
const CLEARANCE_SHIFT: u32 = 5;
const FINE_SHIFT: u32 = 7;
const CELL_SHIFT: u32 = 5;
const CELLS_PER_SIDE: i32 = 4;
/// `WaterFamily.values().length`: the numbers that name a family.
const FAMILIES: u8 = 14;
/// The dock counts that Java cannot make an `ArrayList` for: `Integer.MAX_VALUE` less the VM's array header and above.
const LIST_LIMIT: i32 = i32::MAX - 1;

const IO: &str = "java.io.IOException";
const EOF: &str = "java.io.EOFException";
const ZIP: &str = "java.util.zip.ZipException";
const ILLEGAL_ARGUMENT: &str = "java.lang.IllegalArgumentException";
const ARRAY_BOUNDS: &str = "java.lang.ArrayIndexOutOfBoundsException";
const INDEX_BOUNDS: &str = "java.lang.IndexOutOfBoundsException";
const OUT_OF_MEMORY: &str = "java.lang.OutOfMemoryError";

// ───────────────────────────────── the exception ─────────────────────────────────

/// A Java exception as the original throws it: what reading a sea map and asking it for a family fail with.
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

    /// The class of the Java exception.
    pub fn java_class(&self) -> &'static str {
        self.class
    }

    /// The exception's `getMessage()`.
    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }
}

impl fmt::Display for JavaError {
    /// The message, or the class name for an exception without one.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message().unwrap_or(self.class))
    }
}

fn eof() -> JavaError {
    JavaError::bare(EOF)
}

// ───────────────────────────────── gzip ─────────────────────────────────

/// `InflaterInputStream`'s input buffer: the inflater is given its input in fills of this many bytes.
const FILL: usize = 512;
/// The most input left behind a member's trailer for which `GZIPInputStream` does not look for another member.
const MEMBER_PROBE: usize = 26;
const FHCRC: u8 = 2;
const FEXTRA: u8 = 4;
const FNAME: u8 = 8;
const FCOMMENT: u8 = 16;

fn byte_at(src: &[u8], at: &mut usize) -> Result<u8, JavaError> {
    let byte = *src.get(*at).ok_or_else(eof)?;
    *at += 1;
    Ok(byte)
}

fn short_at(src: &[u8], at: &mut usize) -> Result<u16, JavaError> {
    let low = byte_at(src, at)?;
    Ok(u16::from_le_bytes([low, byte_at(src, at)?]))
}

fn int_at(src: &[u8], at: &mut usize) -> Result<u32, JavaError> {
    let low = short_at(src, at)?;
    Ok(u32::from(low) | (u32::from(short_at(src, at)?) << 16))
}

/// Skips `count` bytes as `GZIPInputStream.skipBytes` does: the `EOFException` is thrown when they run out.
fn skip_at(src: &[u8], at: &mut usize, count: usize) -> Result<(), JavaError> {
    if src.len() - *at < count {
        *at = src.len();
        return Err(eof());
    }
    *at += count;
    Ok(())
}

/// `GZIPInputStream.readHeader` of the header at `at`: the number of bytes it used, `at` moved behind them.
fn read_header(src: &[u8], at: &mut usize) -> Result<usize, JavaError> {
    let start = *at;
    if short_at(src, at)? != 0x8B1F {
        return Err(JavaError::new(ZIP, "Not in GZIP format"));
    }
    if byte_at(src, at)? != 8 {
        return Err(JavaError::new(ZIP, "Unsupported compression method"));
    }
    let flags = byte_at(src, at)?;
    skip_at(src, at, 6)?;
    if flags & FEXTRA != 0 {
        let length = usize::from(short_at(src, at)?);
        skip_at(src, at, length)?;
    }
    for flag in [FNAME, FCOMMENT] {
        if flags & flag != 0 {
            while byte_at(src, at)? != 0 {}
        }
    }
    if flags & FHCRC != 0 {
        let mut crc = Crc::new();
        crc.update(&src[start..*at]);
        if u32::from(short_at(src, at)?) != crc.sum() & 0xFFFF {
            return Err(JavaError::new(ZIP, "Corrupt GZIP header"));
        }
    }
    Ok(*at - start)
}

/// A `GZIPInputStream` over a `ByteArrayInputStream`, read the way `DataInputStream` reads it, call by call: what zlib
/// says of a call depends on how many bytes the call asks for.
struct Gzip<'a> {
    src: &'a [u8],
    /// The position of the byte stream: what the header, the fills and the trailer have taken from it.
    pos: usize,
    /// The inflater's input is `src[next..pos]`: what is left of the last fill.
    next: usize,
    inflater: Decompress,
    finished: bool,
    end_of_stream: bool,
    crc: Crc,
    written: u64,
}

impl<'a> Gzip<'a> {
    /// `new GZIPInputStream(stream)`: the first member's header is read at once.
    fn open(src: &'a [u8]) -> Result<Self, JavaError> {
        let mut at = 0;
        read_header(src, &mut at)?;
        Ok(Gzip {
            src,
            pos: at,
            next: at,
            inflater: Decompress::new(false),
            finished: false,
            end_of_stream: false,
            crc: Crc::new(),
            written: 0,
        })
    }

    /// `GZIPInputStream.read(buf, 0, buf.length)`: how many bytes were read, 0 for the end of the stream.
    fn read(&mut self, out: &mut [u8]) -> Result<usize, JavaError> {
        loop {
            if self.end_of_stream {
                return Ok(0);
            }
            let n = self.read_inflated(out)?;
            if n > 0 {
                self.crc.update(&out[..n]);
                return Ok(n);
            }
            if self.read_trailer()? {
                self.end_of_stream = true;
                return Ok(0);
            }
        }
    }

    /// `InflaterInputStream.read`: inflate into `out`, filling the input when it runs dry; 0 once the member is over.
    fn read_inflated(&mut self, out: &mut [u8]) -> Result<usize, JavaError> {
        loop {
            let (read, written) = (self.inflater.total_in(), self.inflater.total_out());
            let input = &self.src[self.next..self.pos];
            let status = self.inflater.decompress(input, out, FlushDecompress::None);
            self.next += (self.inflater.total_in() - read) as usize;
            let n = (self.inflater.total_out() - written) as usize;
            match status {
                Ok(Status::StreamEnd) => self.finished = true,
                Ok(_) => {}
                Err(e) => {
                    let message = e.message().unwrap_or("Invalid ZLIB data format");
                    return Err(JavaError::new(ZIP, message));
                }
            }
            self.written += n as u64;
            if n > 0 {
                return Ok(n);
            }
            if self.finished {
                return Ok(0);
            }
            if self.next == self.pos {
                // `fill()`: the next 512 bytes of the stream, or the end of it
                let len = (self.src.len() - self.pos).min(FILL);
                if len == 0 {
                    return Err(JavaError::new(EOF, "Unexpected end of ZLIB input stream"));
                }
                self.next = self.pos;
                self.pos += len;
            }
        }
    }

    /// `GZIPInputStream.readTrailer`: whether the stream ends here; if not, another member starts and the inflater is
    /// ready for it. The trailer is read from what the last fill left over and then from the stream.
    fn read_trailer(&mut self) -> Result<bool, JavaError> {
        let left = self.pos - self.next;
        let corrupt = || JavaError::new(ZIP, "Corrupt GZIP trailer");
        let mut at = self.next;
        if int_at(self.src, &mut at)? != self.crc.sum() {
            return Err(corrupt());
        }
        if int_at(self.src, &mut at)? != self.written as u32 {
            return Err(corrupt());
        }
        self.pos = self.pos.max(at);
        if self.src.len() == self.pos && left <= MEMBER_PROBE {
            return Ok(true);
        }
        let mut header = at;
        let Ok(used) = read_header(self.src, &mut header) else {
            return Ok(true);
        };
        self.inflater.reset(false);
        self.finished = false;
        self.crc = Crc::new();
        self.written = 0;
        if left > 8 + used {
            self.next += 8 + used;
        } else {
            self.pos = self.pos.max(header);
            self.next = self.pos;
        }
        Ok(false)
    }

    /// `DataInputStream.read()` and the reads built on it: a byte, or the `EOFException` at the end of the stream.
    fn byte(&mut self) -> Result<u8, JavaError> {
        let mut one = [0u8];
        match self.read(&mut one)? {
            0 => Err(eof()),
            _ => Ok(one[0]),
        }
    }

    fn short(&mut self) -> Result<i16, JavaError> {
        let high = self.byte()?;
        Ok(i16::from_be_bytes([high, self.byte()?]))
    }

    fn int(&mut self) -> Result<i32, JavaError> {
        let high = self.short()?;
        Ok((i32::from(high) << 16) | i32::from(self.short()? as u16))
    }

    /// `DataInputStream.readFully`.
    fn fully(&mut self, out: &mut [u8]) -> Result<(), JavaError> {
        let mut done = 0;
        while done < out.len() {
            match self.read(&mut out[done..])? {
                0 => return Err(eof()),
                n => done += n,
            }
        }
        Ok(())
    }
}

// ───────────────────────────────── the map ─────────────────────────────────

/// A tile of the world, as a dock names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tile {
    pub x: i32,
    pub y: i32,
    pub plane: i32,
}

/// A dock's place in the world (`SeaMap.Dock`); a tile the file leaves out (its x is -1) is `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dock {
    pub dock_id: i32,
    pub loc_id: i32,
    pub land: Option<Tile>,
    pub approach: Option<Tile>,
}

/// One region's 64 x 64 tiles: the info bytes, and the cell masks that `SeaMap.densify` works out from them.
struct Region {
    info: [u8; TILES],
    cells: [u16; TILES],
}

/// A region as the file gives it: its info bytes and the cell masks of the last entry of the file that had any.
struct Found {
    info: Box<[u8; TILES]>,
    masks: Vec<(i16, u16)>,
}

/// The sea map: tile info bytes and cell masks by region, the docks, and the number of regions.
pub struct SeaMap {
    regions: Vec<Option<Box<Region>>>,
    region_count: i32,
    docks: Vec<Dock>,
}

/// `(x >> 6) << 8 | (y >> 6)`: the id of the region of a tile, in 32-bit arithmetic.
fn region_of(x: i32, y: i32) -> i32 {
    (x >> 6).wrapping_shl(8) | (y >> 6)
}

/// `(x & 63) * 64 + (y & 63)`: the index of a tile among the tiles of its region.
fn index_of(x: i32, y: i32) -> usize {
    ((x & (REGION_SIZE - 1)) * REGION_SIZE + (y & (REGION_SIZE - 1))) as usize
}

/// `new Short2ShortOpenHashMap(expected)`: whether fastutil refuses to make room for that many entries, which is when
/// the slots it needs at a load of 0.75 are more than 2^30. `expected` is divided as the float it is in Java.
fn map_too_large(expected: i32) -> bool {
    let wanted = f64::from(expected as f32 / 0.75f32).ceil() as u64;
    wanted.next_power_of_two().max(2) > 1 << 30
}

fn read_tile(input: &mut Gzip<'_>) -> Result<Option<Tile>, JavaError> {
    let (x, y, plane) = (input.short()?, input.short()?, input.byte()?);
    Ok((x != -1).then(|| Tile {
        x: i32::from(x),
        y: i32::from(y),
        plane: i32::from(plane),
    }))
}

/// `SeaCodec.read`: the file into the maps of regions and the docks, which `SeaMap`'s constructor puts together.
fn read_map(bytes: &[u8]) -> Result<SeaMap, JavaError> {
    let mut input = Gzip::open(bytes)?;
    let magic = input.int()?;
    if magic != MAGIC {
        let message = format!("not a sea map (bad magic 0x{:x})", magic as u32);
        return Err(JavaError::new(IO, message));
    }
    let version = input.byte()?;
    if version != VERSION {
        return Err(JavaError::new(
            IO,
            format!("unsupported sea map version {version}"),
        ));
    }
    let mut found: HashMap<i32, Found> = HashMap::new();
    for _ in 0..input.int()? {
        let id = input.int()?;
        let mut info = Box::new([0u8; TILES]);
        input.fully(&mut info[..])?;
        let count = input.int()?;
        let mut masks = Vec::new();
        if count > 0 {
            if map_too_large(count) {
                let message =
                    format!("Too large ({count} expected elements with load factor 0.75)");
                return Err(JavaError::new(ILLEGAL_ARGUMENT, message));
            }
            for _ in 0..count {
                let key = input.short()?;
                masks.push((key, input.short()? as u16));
            }
        }
        // `info.put` replaces the tile bytes of an id, `masks.put` (only for a count above zero) its masks
        match found.entry(id) {
            Entry::Occupied(mut known) => {
                let known = known.get_mut();
                known.info = info;
                if count > 0 {
                    known.masks = masks;
                }
            }
            Entry::Vacant(slot) => {
                slot.insert(Found { info, masks });
            }
        }
    }
    let dock_count = input.int()?;
    if dock_count < 0 {
        return Err(JavaError::new(
            ILLEGAL_ARGUMENT,
            format!("Illegal Capacity: {dock_count}"),
        ));
    }
    if dock_count >= LIST_LIMIT {
        return Err(JavaError::new(
            OUT_OF_MEMORY,
            "Requested array size exceeds VM limit",
        ));
    }
    let mut docks = Vec::new();
    for _ in 0..dock_count {
        let dock_id = i32::from(input.byte()?);
        let loc_id = input.int()?;
        let land = read_tile(&mut input)?;
        let approach = read_tile(&mut input)?;
        docks.push(Dock {
            dock_id,
            loc_id,
            land,
            approach,
        });
    }
    SeaMap::new(found, docks)
}

impl SeaMap {
    /// `SeaMap`'s constructor: the tile bytes go into a table of 65,536 regions, so an id outside it ends the load, and
    /// the cells of each region are worked out (`SeaMap.densify`): none for land, the mask of the key for water that
    /// has one, every cell otherwise.
    fn new(found: HashMap<i32, Found>, docks: Vec<Dock>) -> Result<Self, JavaError> {
        if found.keys().any(|id| !(0..REGIONS as i32).contains(id)) {
            return Err(JavaError::bare(ARRAY_BOUNDS));
        }
        let region_count = found.len() as i32;
        let mut regions: Vec<Option<Box<Region>>> = Vec::new();
        regions.resize_with(REGIONS, || None);
        for (id, region) in found {
            let mut cells = [0u16; TILES];
            for (cell, &info) in cells.iter_mut().zip(region.info.iter()) {
                *cell = if info & FAMILY_MASK == 0 {
                    0
                } else {
                    ALL_CELLS
                };
            }
            for &(key, mask) in &region.masks {
                if let Ok(key) = usize::try_from(key)
                    && key < TILES
                    && region.info[key] & FAMILY_MASK != 0
                {
                    cells[key] = mask;
                }
            }
            regions[id as usize] = Some(Box::new(Region {
                info: *region.info,
                cells,
            }));
        }
        Ok(SeaMap {
            regions,
            region_count,
            docks,
        })
    }

    /// `SeaMap.load(stream)`: reads a map from the bytes of its VSEA file (gzip over big-endian fields).
    pub fn load_bytes(bytes: &[u8]) -> Result<SeaMap, JavaError> {
        read_map(bytes)
    }

    fn region(&self, x: i32, y: i32) -> Option<&Region> {
        let id = usize::try_from(region_of(x, y)).ok()?;
        self.regions.get(id)?.as_deref()
    }

    /// A tile's info byte: the family in its low four bits, bit 4 walking blocked, the clearance in the top three. 0 for
    /// a tile no region holds.
    pub fn info(&self, x: i32, y: i32) -> u8 {
        self.region(x, y)
            .map_or(0, |region| region.info[index_of(x, y)])
    }

    /// A tile's water cells, a bit for each of its 4 x 4 sub-cells (`row * 4 + column`): none for land, [`ALL_CELLS`] for
    /// water that no mask narrows.
    pub fn cells(&self, x: i32, y: i32) -> u16 {
        self.region(x, y)
            .map_or(0, |region| region.cells[index_of(x, y)])
    }

    /// The info bytes and the cell masks of the tiles `min_x..=max_x` by `min_y..=max_y`, row by row from `min_y`, a
    /// row from `min_x` to `max_x`: `(y - min_y) * w + (x - min_x)` with `w = max_x - min_x + 1`. The buffers are
    /// cleared first and keep their room. A side that runs backwards makes an empty block; a block of more than
    /// [`MAX_BLOCK_TILES`] tiles is not made and the answer is `false`.
    pub fn query_block_into(
        &self,
        (min_x, min_y, max_x, max_y): (i32, i32, i32, i32),
        info: &mut Vec<i32>,
        cells: &mut Vec<i32>,
    ) -> bool {
        info.clear();
        cells.clear();
        let (w, h) = block_dims(min_x, min_y, max_x, max_y);
        if !block_fits(w, h) {
            return false;
        }
        if w == 0 || h == 0 {
            return true;
        }
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                info.push(i32::from(self.info(x, y)));
                cells.push(i32::from(self.cells(x, y)));
            }
        }
        true
    }

    /// Every dock the map found a gangplank or mooring for, in the file's order.
    pub fn docks(&self) -> &[Dock] {
        &self.docks
    }

    /// How many different regions the file carried water for.
    pub fn region_count(&self) -> i32 {
        self.region_count
    }

    /// The number of the tile's water family (`WaterFamily.of(info & 0xF).number()`); the numbers 14 and 15, which no
    /// family has, are the `IndexOutOfBoundsException` `WaterFamily.of` throws.
    pub fn family(&self, x: i32, y: i32) -> Result<u8, JavaError> {
        match self.info(x, y) & FAMILY_MASK {
            number if number < FAMILIES => Ok(number),
            number => Err(JavaError::new(INDEX_BOUNDS, format!("number={number}"))),
        }
    }

    /// Whether the tile carries water of any family.
    pub fn is_water(&self, x: i32, y: i32) -> bool {
        self.info(x, y) & FAMILY_MASK != 0
    }

    /// Whether walking is blocked on the tile by its flags.
    pub fn walk_blocked(&self, x: i32, y: i32) -> bool {
        self.info(x, y) & WALK_BLOCKED != 0
    }

    /// How many tiles of open water lie between the tile and the nearest obstacle, up to [`MOST_CLEARANCE`].
    pub fn clearance(&self, x: i32, y: i32) -> u8 {
        self.info(x, y) >> CLEARANCE_SHIFT
    }

    /// Whether every sub-cell of the tile is water.
    pub fn full_water(&self, x: i32, y: i32) -> bool {
        self.cells(x, y) == ALL_CELLS
    }

    /// Whether the sub-cell under a fine position (a tile is 128 fine units, a cell 32) is water.
    pub fn water_at(&self, fine_x: i32, fine_y: i32) -> bool {
        let column = (fine_x >> CELL_SHIFT) & (CELLS_PER_SIDE - 1);
        let row = (fine_y >> CELL_SHIFT) & (CELLS_PER_SIDE - 1);
        let cells = self.cells(fine_x >> FINE_SHIFT, fine_y >> FINE_SHIFT);
        u32::from(cells) & (1 << (row * CELLS_PER_SIDE + column)) != 0
    }
}

/// The width and height of the block `min..=max` on each axis, 0 for a side that runs backwards.
fn block_dims(min_x: i32, min_y: i32, max_x: i32, max_y: i32) -> (i64, i64) {
    let side = |min: i32, max: i32| (i64::from(max) - i64::from(min) + 1).max(0);
    (side(min_x, max_x), side(min_y, max_y))
}

fn block_fits(w: i64, h: i64) -> bool {
    w == 0 || h == 0 || (w <= MAX_BLOCK_TILES && h <= MAX_BLOCK_TILES && w * h <= MAX_BLOCK_TILES)
}

// ───────────────────────────────── Java text rules ─────────────────────────────────

/// `Base64.getDecoder().decode(String)`: the standard alphabet, padding optional (but exact when present),
/// anything outside the alphabet, a lone last character or a misplaced `=` rejected, unused trailing bits
/// ignored. Text reaches the decoder as ISO-8859-1, so every non-ASCII character is rejected either way.
/// (The same decoder as `shared-map-file-rs`'s, which its recording checks against Java.)
fn java_base64_decode(text: &str) -> Option<Vec<u8>> {
    let src = text.as_bytes();
    let mut out = Vec::with_capacity(src.len() / 4 * 3 + 3);
    let (mut bits, mut shift, mut sp) = (0u32, 18i32, 0usize);
    while sp < src.len() {
        let c = src[sp];
        sp += 1;
        let sextet = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                // padding: only as the last one or two characters of a unit that has two or three
                if shift == 18 {
                    return None;
                }
                if shift == 6 {
                    if sp == src.len() || src[sp] != b'=' {
                        return None;
                    }
                    sp += 1;
                }
                break;
            }
            _ => return None,
        };
        bits |= u32::from(sextet) << shift;
        shift -= 6;
        if shift < 0 {
            out.extend_from_slice(&[(bits >> 16) as u8, (bits >> 8) as u8, bits as u8]);
            (bits, shift) = (0, 18);
        }
    }
    match shift {
        6 => out.push((bits >> 16) as u8),
        0 => out.extend_from_slice(&[(bits >> 16) as u8, (bits >> 8) as u8]),
        12 => return None,
        _ => {}
    }
    (sp == src.len()).then_some(out)
}

/// `SeamJson.escapeString` of a string: quotes and backslashes escaped, every UTF-16 unit outside 0x20..=0x7E as
/// `\uXXXX` (lower-case hex).
fn quote(text: &str) -> String {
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
fn error_json(error: &JavaError) -> String {
    let message = error.message().map_or_else(|| "null".to_owned(), quote);
    format!("{{\"class\":{},\"message\":{message}}}", quote(error.class))
}

fn invalid(what: &str) -> String {
    format!("{{\"invalidInput\":{}}}", quote(what))
}

// ───────────────────────────────── seam exports ─────────────────────────────────

/// The bundled map's name: what a case passes instead of its 746,059 bytes as Base64.
const BUNDLED: &str = "sea-242.dat"; // recorded-literal: SeaMapSeam.RESOURCE

/// The bundled map's file, embedded for the seam exports.
#[cfg(feature = "fixtures")]
static SEA_242: &[u8] = include_bytes!("../fixtures/sea-242.dat");

/// The map read from it, once per process.
#[cfg(feature = "fixtures")]
static BUNDLED_MAP: LazyLock<Result<SeaMap, JavaError>> =
    LazyLock::new(|| SeaMap::load_bytes(SEA_242));

fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// A tile as the seam writes it: its info byte, then what each query of the view says of it.
fn write_tile(out: &mut String, map: &SeaMap, x: i32, y: i32) {
    let _ = write!(out, "[{},", map.info(x, y));
    match map.family(x, y) {
        Ok(number) => {
            let _ = write!(out, "{number}");
        }
        Err(error) => {
            let _ = write!(out, "{{\"error\":{}}}", error_json(&error));
        }
    }
    let _ = write!(
        out,
        ",{},{},{},{},{},{}]",
        map.is_water(x, y),
        map.walk_blocked(x, y),
        map.clearance(x, y),
        map.cells(x, y),
        map.full_water(x, y),
        water_mask(map, x, y)
    );
}

/// The sixteen sub-cells of a tile asked one by one through a fine position, a bit each; the position inside a cell
/// differs from cell to cell, and the arithmetic wraps as Java's does.
fn water_mask(map: &SeaMap, x: i32, y: i32) -> u32 {
    (0..16).fold(0, |mask, k: i32| {
        let fine_x = x
            .wrapping_shl(7)
            .wrapping_add(((k & 3) << 5) + ((k * 7) & 31));
        let fine_y = y
            .wrapping_shl(7)
            .wrapping_add(((k >> 2) << 5) + ((k * 13 + 5) & 31));
        mask | (u32::from(map.water_at(fine_x, fine_y)) << k)
    })
}

fn write_point(out: &mut String, tile: Option<Tile>) {
    match tile {
        Some(Tile { x, y, plane }) => {
            let _ = write!(out, "[{x},{y},{plane}]");
        }
        None => out.push_str("null"),
    }
}

fn write_ints(out: &mut String, values: &[i32]) {
    out.push('[');
    for (i, value) in values.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "{value}");
    }
    out.push(']');
}

/// The seam's answer for a map that was read: the digest, the region count, the docks, each tile asked about and each
/// block. `rects` were checked to fit.
fn render(map: &SeaMap, sha256: &str, xyz: &[i64], rects: &[i64]) -> String {
    let mut out = String::with_capacity(256 + xyz.len() / 3 * 48);
    let regions = map.region_count();
    let _ = write!(
        out,
        "{{\"error\":null,\"sha256\":{},\"regionCount\":{regions},\"docks\":[",
        quote(sha256)
    );
    for (i, dock) in map.docks().iter().enumerate() {
        let _ = write!(
            out,
            "{}[{},{},",
            if i > 0 { "," } else { "" },
            dock.dock_id,
            dock.loc_id
        );
        write_point(&mut out, dock.land);
        out.push(',');
        write_point(&mut out, dock.approach);
        out.push(']');
    }
    out.push_str("],\"tiles\":[");
    for (i, [x, y, _plane]) in xyz.as_chunks::<3>().0.iter().enumerate() {
        out.push_str(if i > 0 { "," } else { "" });
        write_tile(&mut out, map, *x as i32, *y as i32);
    }
    out.push_str("],\"blocks\":[");
    let (mut info, mut cells) = (Vec::new(), Vec::new());
    for (i, [min_x, min_y, max_x, max_y]) in rects.as_chunks::<4>().0.iter().enumerate() {
        let rect = (*min_x as i32, *min_y as i32, *max_x as i32, *max_y as i32);
        let (w, h) = block_dims(rect.0, rect.1, rect.2, rect.3);
        map.query_block_into(rect, &mut info, &mut cells);
        let _ = write!(
            out,
            "{}{{\"w\":{w},\"h\":{h},\"info\":",
            if i > 0 { "," } else { "" }
        );
        write_ints(&mut out, &info);
        out.push_str(",\"cells\":");
        write_ints(&mut out, &cells);
        out.push('}');
    }
    out.push_str("]}");
    out
}

/// The seam's answer for what reading the map came to.
fn answer(sha256: &str, map: &Result<SeaMap, JavaError>, xyz: &[i64], rects: &[i64]) -> String {
    match map {
        Ok(map) => render(map, sha256, xyz, rects),
        Err(error) => format!(
            "{{\"error\":{},\"sha256\":{},\"regionCount\":-1,\"docks\":[],\"tiles\":[],\"blocks\":[]}}",
            error_json(error),
            quote(sha256)
        ),
    }
}

#[cfg(feature = "fixtures")]
fn bundled(xyz: &[i64], rects: &[i64]) -> Result<String, String> {
    static SHA256: LazyLock<String> = LazyLock::new(|| sha256_hex(SEA_242));
    Ok(answer(&SHA256, &BUNDLED_MAP, xyz, rects))
}

#[cfg(not(feature = "fixtures"))]
fn bundled(_: &[i64], _: &[i64]) -> Result<String, String> {
    Err(
        "probe needs the `fixtures` feature, which embeds the bundled map (fixtures/sea-242.dat)"
            .to_owned(),
    )
}

/// Port of `probe` (`api/src/main/java/com/tonic/seams/SeaMapSeam.java:69`).
pub fn probe(
    vsea_base64: String,
    xyz_flat: Vec<i64>,
    block_rects: Vec<i64>,
) -> Result<String, String> {
    if !xyz_flat.len().is_multiple_of(3) {
        return Ok(invalid("xyz"));
    }
    let fits = block_rects.chunks(4).all(|rect| match *rect {
        [min_x, min_y, max_x, max_y] => {
            let (w, h) = block_dims(min_x as i32, min_y as i32, max_x as i32, max_y as i32);
            block_fits(w, h)
        }
        _ => false,
    });
    if !fits {
        return Ok(invalid("rects"));
    }
    if vsea_base64 == BUNDLED {
        return bundled(&xyz_flat, &block_rects);
    }
    let Some(bytes) = java_base64_decode(&vsea_base64) else {
        return Ok(invalid("base64"));
    };
    Ok(answer(
        &sha256_hex(&bytes),
        &SeaMap::load_bytes(&bytes),
        &xyz_flat,
        &block_rects,
    ))
}

/// Port of `loadErrors` (`api/src/main/java/com/tonic/seams/SeaMapSeam.java:106`).
pub fn load_errors(bad_base64: String) -> Result<String, String> {
    let Some(bytes) = java_base64_decode(&bad_base64) else {
        return Ok(invalid("base64"));
    };
    Ok(match SeaMap::load_bytes(&bytes) {
        Ok(map) => format!(
            "{{\"error\":null,\"regionCount\":{},\"dockCount\":{}}}",
            map.region_count(),
            map.docks().len()
        ),
        Err(error) => format!(
            "{{\"error\":{},\"regionCount\":-1,\"dockCount\":-1}}",
            error_json(&error)
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A gzip member whose deflate data is stored blocks of at most `chunk` bytes.
    fn gzip_stored(data: &[u8], chunk: usize) -> Vec<u8> {
        let mut out = vec![0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 255];
        let blocks: Vec<&[u8]> = if data.is_empty() {
            vec![data]
        } else {
            data.chunks(chunk).collect()
        };
        for (i, block) in blocks.iter().enumerate() {
            out.push(u8::from(i + 1 == blocks.len()));
            out.extend_from_slice(&(block.len() as u16).to_le_bytes());
            out.extend_from_slice(&(!(block.len() as u16)).to_le_bytes());
            out.extend_from_slice(block);
        }
        let mut crc = Crc::new();
        crc.update(data);
        out.extend_from_slice(&crc.sum().to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out
    }

    fn tile(x: i16, y: i16, plane: u8) -> Vec<u8> {
        [x.to_be_bytes().as_slice(), &y.to_be_bytes(), &[plane]].concat()
    }

    /// A region of a test file: its id, its tile bytes and its cell masks.
    type Spec = (i32, Vec<u8>, Vec<(i16, u16)>);

    /// A VSEA file: regions as (id, tile bytes, masks), docks as (id, loc, land, approach).
    fn vsea(regions: &[Spec], docks: &[(u8, i32, Vec<u8>, Vec<u8>)]) -> Vec<u8> {
        let mut out = MAGIC.to_be_bytes().to_vec();
        out.push(VERSION);
        out.extend_from_slice(&(regions.len() as i32).to_be_bytes());
        for (id, info, masks) in regions {
            out.extend_from_slice(&id.to_be_bytes());
            out.extend_from_slice(info);
            out.extend_from_slice(&(masks.len() as i32).to_be_bytes());
            for (key, mask) in masks {
                out.extend_from_slice(&key.to_be_bytes());
                out.extend_from_slice(&mask.to_be_bytes());
            }
        }
        out.extend_from_slice(&(docks.len() as i32).to_be_bytes());
        for (id, loc, land, approach) in docks {
            out.push(*id);
            out.extend_from_slice(&loc.to_be_bytes());
            out.extend_from_slice(land);
            out.extend_from_slice(approach);
        }
        out
    }

    fn load(plain: &[u8]) -> Result<SeaMap, JavaError> {
        SeaMap::load_bytes(&gzip_stored(plain, 1000))
    }

    fn failure(plain: &[u8]) -> JavaError {
        load(plain).err().expect("the load fails")
    }

    fn water() -> Vec<u8> {
        vec![0x01 | 0x60; TILES]
    }

    #[test]
    fn a_region_answers_for_its_tiles_and_the_ids_alias_by_32_bit_arithmetic() {
        let mut info = water();
        info[5 * 64 + 9] = 0x00;
        info[6 * 64 + 9] = 0xFF;
        let map = load(&vsea(
            &[(
                256,
                info,
                vec![(6 * 64 + 8, 0x8001), (5 * 64 + 9, 0x1234), (9, 0)],
            )],
            &[],
        ))
        .unwrap();
        // region 256 is x 64..=127, y 0..=63; y 16384 and up reaches it from column 0
        for (x, y) in [(69, 9), (69, 9 + 16384), (69 + (1 << 30), 9)] {
            assert_eq!(
                (map.info(x, y), map.cells(x, y)),
                (0, 0),
                "land has no cells, mask or not"
            );
        }
        for (x, y) in [(70, 9), (70, 9 + 16384), (70 + (1 << 30), 9)] {
            assert_eq!((map.info(x, y), map.family(x, y).is_err()), (0xFF, true));
        }
        assert_eq!(map.cells(70, 8), 0x8001);
        assert_eq!(map.cells(64, 1), 0xFFFF);
        for (x, y) in [
            (63, 0),
            (-1, 0),
            (64, -1),
            (1 << 24, 0),
            (i32::MIN, i32::MIN),
            (i32::MAX, 3),
        ] {
            assert_eq!(
                (map.info(x, y), map.cells(x, y)),
                (0, 0),
                "no region at {x},{y}"
            );
        }
        assert_eq!(map.region_count(), 1);
    }

    #[test]
    fn info_bytes_are_unsigned_and_the_families_stop_at_13() {
        let mut info = water();
        info[0] = 0xEF;
        info[1] = 0x1D;
        info[2] = 0x8E;
        let map = load(&vsea(&[(0, info, vec![])], &[])).unwrap();
        assert_eq!(
            (map.info(0, 0), map.clearance(0, 0), map.walk_blocked(0, 0)),
            (0xEF, 7, false)
        );
        assert_eq!(
            map.family(0, 0),
            Err(JavaError::new(INDEX_BOUNDS, "number=15"))
        );
        assert_eq!(
            (
                map.family(0, 1),
                map.walk_blocked(0, 1),
                map.clearance(0, 1)
            ),
            (Ok(13), true, 0)
        );
        assert_eq!(
            map.family(0, 2),
            Err(JavaError::new(INDEX_BOUNDS, "number=14"))
        );
        assert!(map.is_water(0, 0) && !map.is_water(100, 100));
    }

    #[test]
    fn masks_narrow_water_only_and_the_last_of_a_key_wins() {
        let mut info = water();
        info[1] = 0;
        let masks = vec![
            (0, 0x00F0),
            (0, 0x0F00),
            (1, 0xFFFF),
            (2, 0),
            (3, 0xFFFE),
            (2, 0x0001),
            (4096, 7),
            (-1, 7),
        ];
        let map = load(&vsea(&[(0, info, masks)], &[])).unwrap();
        let cells: Vec<u16> = (0..5).map(|y| map.cells(0, y)).collect();
        assert_eq!(cells, [0x0F00, 0, 0x0001, 0xFFFE, 0xFFFF]);
        assert!(!map.full_water(0, 0) && map.full_water(0, 4) && !map.full_water(0, 1));
        // a fine position is the tile (x >> 7, y >> 7) and, in its mask, the column (x >> 5) % 4 of the row (y >> 5) % 4
        assert!(
            map.water_at(0, 2 << 5) && !map.water_at(0, 0) && map.water_at(3 << 5 | 5, 2 << 5 | 7)
        );
        assert!(!map.water_at(-1 << 7, 0), "x = -1 is no region");
    }

    #[test]
    fn a_region_given_twice_keeps_the_last_tile_bytes_and_the_last_masks_it_had() {
        let mut other = water();
        other[0] = 0x02;
        let first = (0, water(), vec![(0, 0x0001), (1, 0x0002)]);
        let second = (0, other, vec![]);
        let map = load(&vsea(&[first, second.clone()], &[])).unwrap();
        assert_eq!(
            (map.info(0, 0), map.cells(0, 0), map.cells(0, 1)),
            (0x02, 0x0001, 0x0002)
        );
        assert_eq!(map.region_count(), 1);
        let third = (0, water(), vec![(0, 0x0003)]);
        let map = load(&vsea(&[second, third], &[])).unwrap();
        assert_eq!(
            (map.info(0, 0), map.cells(0, 0), map.cells(0, 1)),
            (0x61, 0x0003, 0xFFFF)
        );
    }

    #[test]
    fn docks_read_their_tiles_unless_x_is_minus_one() {
        let docks = [
            (255, -7, tile(-5, 6, 200), tile(-1, 5, 1)),
            (0, i32::MAX, tile(7, -1, 255), tile(-1, -1, 0)),
        ];
        let map = load(&vsea(&[], &docks)).unwrap();
        let first = &map.docks()[0];
        assert_eq!((first.dock_id, first.loc_id), (255, -7));
        assert_eq!(
            first.land,
            Some(Tile {
                x: -5,
                y: 6,
                plane: 200
            })
        );
        assert_eq!(first.approach, None);
        assert_eq!(
            map.docks()[1].land,
            Some(Tile {
                x: 7,
                y: -1,
                plane: 255
            })
        );
        assert_eq!((map.docks()[1].approach, map.region_count()), (None, 0));
    }

    #[test]
    fn blocks_run_row_by_row_and_a_side_that_runs_backwards_is_empty() {
        let mut info = water();
        info[3 * 64 + 4] = 0x01;
        let map = load(&vsea(&[(0, info, vec![(3 * 64 + 4, 0x00FF)])], &[])).unwrap();
        let (mut tiles, mut cells) = (vec![9], vec![9]);
        assert!(map.query_block_into((3, 4, 5, 5), &mut tiles, &mut cells));
        assert_eq!(tiles, [0x01, 0x61, 0x61, 0x61, 0x61, 0x61]);
        assert_eq!(
            cells,
            [0x00FF, 0xFFFF, 0xFFFF, 0xFFFF, 0xFFFF, 0xFFFF].map(i32::from)
        );
        assert!(
            map.query_block_into((3, 4, 2, 4), &mut tiles, &mut cells)
                && tiles.is_empty()
                && cells.is_empty()
        );
        assert!(
            map.query_block_into((i32::MAX - 1, 0, i32::MAX, 0), &mut tiles, &mut cells)
                && tiles == [0, 0]
        );
        assert!(
            map.query_block_into((0, 0, 127, 127), &mut tiles, &mut cells) && tiles.len() == 16384
        );
        assert!(
            !map.query_block_into((0, 0, 128, 127), &mut tiles, &mut cells) && tiles.is_empty()
        );
        assert!(!map.query_block_into((i32::MIN, 0, i32::MAX, 0), &mut tiles, &mut cells));
    }

    #[test]
    fn a_file_that_is_not_a_map_fails_with_the_exception_java_throws() {
        let good = vsea(&[(0, water(), vec![])], &[]);
        let patched =
            |at: usize, bytes: &[u8]| [&good[..at], bytes, &good[at + bytes.len()..]].concat();
        assert_eq!(
            failure(&patched(0, &[0, 0, 0x12, 0x34])),
            JavaError::new(IO, "not a sea map (bad magic 0x1234)")
        );
        assert_eq!(
            failure(&patched(0, &[0xFF; 4])),
            JavaError::new(IO, "not a sea map (bad magic 0xffffffff)")
        );
        assert_eq!(
            failure(&patched(4, &[200])),
            JavaError::new(IO, "unsupported sea map version 200")
        );
        assert_eq!(failure(&good[..good.len() - 1]), JavaError::bare(EOF));
        assert_eq!(failure(&[]), JavaError::bare(EOF));
        let big = |count: i32, at: usize| patched(at, &count.to_be_bytes());
        let docks_at = good.len() - 4;
        assert_eq!(
            failure(&big(-3, docks_at)),
            JavaError::new(ILLEGAL_ARGUMENT, "Illegal Capacity: -3")
        );
        assert_eq!(
            failure(&big(i32::MAX, docks_at)),
            JavaError::new(OUT_OF_MEMORY, "Requested array size exceeds VM limit")
        );
        assert_eq!(failure(&big(2, docks_at)), JavaError::bare(EOF));
        let masks_at = 9 + 4 + TILES;
        let too_large = "Too large (805306624 expected elements with load factor 0.75)";
        assert_eq!(
            failure(&big(0x3000_0100, masks_at)),
            JavaError::new(ILLEGAL_ARGUMENT, too_large)
        );
        assert_eq!(failure(&big(1000, masks_at)), JavaError::bare(EOF));
        assert!(
            load(&big(-1, masks_at)).is_ok(),
            "a negative count reads nothing"
        );
        assert_eq!(
            failure(&patched(9, &65536i32.to_be_bytes())),
            JavaError::bare(ARRAY_BOUNDS)
        );
        assert_eq!(
            failure(&patched(9, &(-1i32).to_be_bytes())),
            JavaError::bare(ARRAY_BOUNDS)
        );
        assert!(load(&patched(9, &65535i32.to_be_bytes())).is_ok());
    }

    #[test]
    fn the_gzip_layer_follows_gzip_input_stream() {
        let plain = vsea(&[(1, water(), vec![])], &[]);
        let member = gzip_stored(&plain, 1000);
        assert!(SeaMap::load_bytes(&member).is_ok());
        // a trailer nobody reads, whatever it says
        let mut spoiled = member.clone();
        let end = spoiled.len();
        spoiled[end - 8..].fill(0x55);
        assert!(SeaMap::load_bytes(&spoiled).is_ok());
        // a map cut short reads the trailer: the wrong one is a ZipException, a right one the end
        let cut = gzip_stored(&plain[..plain.len() - 2], 1000);
        assert_eq!(SeaMap::load_bytes(&cut).err(), Some(JavaError::bare(EOF)));
        let mut corrupt = cut.clone();
        let end = corrupt.len();
        corrupt[end - 8] ^= 1;
        assert_eq!(
            SeaMap::load_bytes(&corrupt).err(),
            Some(JavaError::new(ZIP, "Corrupt GZIP trailer"))
        );
        // the deflate stream is cut
        assert_eq!(
            SeaMap::load_bytes(&member[..member.len() - 9]).err(),
            Some(JavaError::new(EOF, "Unexpected end of ZLIB input stream"))
        );
        assert_eq!(
            SeaMap::load_bytes(&member[..9]).err(),
            Some(JavaError::bare(EOF))
        );
        // two members are read as one stream, and a stored block of the wrong length is refused
        let split = [
            gzip_stored(&plain[..10], 100),
            gzip_stored(&plain[10..], 1000),
        ]
        .concat();
        assert!(SeaMap::load_bytes(&split).is_ok());
        let mut bad = member.clone();
        bad[12] ^= 0xFF;
        let message = "invalid stored block lengths";
        assert_eq!(
            SeaMap::load_bytes(&bad).err(),
            Some(JavaError::new(ZIP, message))
        );
        assert_eq!(
            SeaMap::load_bytes(&[0x1F, 0x8C]).err(),
            Some(JavaError::new(ZIP, "Not in GZIP format"))
        );
        assert_eq!(
            SeaMap::load_bytes(&[0x1F, 0x8B, 7]).err(),
            Some(JavaError::new(ZIP, "Unsupported compression method"))
        );
    }

    #[test]
    fn an_error_in_the_symbol_after_the_last_byte_asked_for_ends_that_read() {
        // fixed-Huffman block: the 28 bytes of an empty map with one dock, then the symbol 286, which is no code
        let plain = vsea(&[], &[(1, 2, tile(3, 4, 5), tile(6, 7, 8))]);
        let (mut bits, mut have) = (Vec::new(), 0u32);
        let mut put = |value: u32, count: u32, reversed: bool| {
            for i in 0..count {
                let bit = if reversed {
                    value >> (count - 1 - i)
                } else {
                    value >> i
                } & 1;
                if have % 8 == 0 {
                    bits.push(0);
                }
                *bits.last_mut().unwrap() |= (bit as u8) << (have % 8);
                have += 1;
            }
        };
        put(1, 1, false);
        put(1, 2, false);
        for &byte in &plain {
            put(
                if byte < 144 {
                    0x30 + u32::from(byte)
                } else {
                    0x190 + u32::from(byte) - 144
                },
                if byte < 144 { 8 } else { 9 },
                true,
            );
        }
        put(0xC0 + 6, 8, true);
        let mut member = vec![0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 255];
        member.extend_from_slice(&bits);
        member.extend_from_slice(&[0; 8]);
        let message = "invalid literal/length code";
        assert_eq!(
            SeaMap::load_bytes(&member).err(),
            Some(JavaError::new(ZIP, message))
        );
    }

    #[test]
    fn base64_is_javas_basic_decoder() {
        assert_eq!(java_base64_decode("QUJD"), Some(b"ABC".to_vec()));
        assert_eq!(java_base64_decode("QUI"), Some(b"AB".to_vec()));
        assert_eq!(java_base64_decode("QUI="), Some(b"AB".to_vec()));
        assert_eq!(java_base64_decode("QQ=="), Some(b"A".to_vec()));
        for bad in ["Q", "QQ=", "=QQQ", "QQ=x", "QU\nJD", "Q-JD", "QUJD=", "é"] {
            assert_eq!(java_base64_decode(bad), None, "{bad:?}");
        }
        assert_eq!(java_base64_decode(""), Some(Vec::new()));
    }

    #[test]
    fn the_seam_answers_in_the_json_the_java_seam_writes() {
        let mut info = water();
        info[0] = 0x0E;
        let plain = vsea(
            &[(0, info, vec![(1, 0x0F0F)])],
            &[(3, -4, tile(9, 8, 1), tile(-1, 0, 0))],
        );
        let data = base64_of(&gzip_stored(&plain, 4096));
        let out = probe(
            data.clone(),
            vec![0, 0, 9, 0, 1, -1, 70, 1, 0],
            vec![0, 0, 1, 1, 5, 5, 4, 4],
        )
        .unwrap();
        let sha = sha256_hex(&gzip_stored(&plain, 4096));
        let tiles = "[[14,{\"error\":{\"class\":\"java.lang.IndexOutOfBoundsException\",\"message\":\"number=14\"}},true,false,0,65535,true,65535],\
                      [97,1,true,false,3,3855,false,3855],[0,0,false,false,0,0,false,0]]";
        let blocks = "[{\"w\":2,\"h\":2,\"info\":[14,97,97,97],\"cells\":[65535,65535,3855,65535]},{\"w\":0,\"h\":0,\"info\":[],\"cells\":[]}]";
        let want = format!(
            "{{\"error\":null,\"sha256\":\"{sha}\",\"regionCount\":1,\"docks\":[[3,-4,[9,8,1],null]],\"tiles\":{tiles},\"blocks\":{blocks}}}"
        );
        assert_eq!(out, want);
        assert_eq!(
            probe(data.clone(), vec![1], vec![]).unwrap(),
            "{\"invalidInput\":\"xyz\"}"
        );
        assert_eq!(
            probe(data.clone(), vec![], vec![0, 0, 128, 128]).unwrap(),
            "{\"invalidInput\":\"rects\"}"
        );
        assert_eq!(
            probe(data, vec![], vec![0, 0, 1]).unwrap(),
            "{\"invalidInput\":\"rects\"}"
        );
        assert_eq!(
            load_errors("!".to_owned()).unwrap(),
            "{\"invalidInput\":\"base64\"}"
        );
        assert_eq!(
            load_errors(base64_of(&gzip_stored(&plain, 4096))).unwrap(),
            "{\"error\":null,\"regionCount\":1,\"dockCount\":1}"
        );
        assert_eq!(
            load_errors(String::new()).unwrap(),
            "{\"error\":{\"class\":\"java.io.EOFException\",\"message\":null},\"regionCount\":-1,\"dockCount\":-1}"
        );
    }

    fn base64_of(data: &[u8]) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let n =
                chunk.iter().fold(0u32, |n, &b| n << 8 | u32::from(b)) << (8 * (3 - chunk.len()));
            for i in 0..=chunk.len() {
                out.push(char::from(ALPHABET[(n >> (18 - 6 * i) & 63) as usize]));
            }
            out.push_str(&"=".repeat(3 - chunk.len()));
        }
        out
    }

    #[cfg(feature = "fixtures")]
    #[test]
    fn the_bundled_map_has_its_regions_and_docks() {
        let map = BUNDLED_MAP.as_ref().unwrap();
        assert_eq!((map.region_count(), map.docks().len()), (1652, 59));
        assert_eq!(
            map.docks()[0].land,
            Some(Tile {
                x: 3051,
                y: 3193,
                plane: 0
            })
        );
        assert!(
            bundled(&[0, 0, 0], &[])
                .unwrap()
                .contains("\"regionCount\":1652")
        );
    }
}

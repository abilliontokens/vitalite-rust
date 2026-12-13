//! The Rust port of `api/src/main/java/com/tonic/seams/CollisionMapSeam.java`: the world's collision map, built
//! from the walker's vcol resource and queried tile by tile.
//!
//! Production entry points (typed, for `vitalite-jni`):
//!
//! * [`build_payload`]: a gzip'd vcol stream (`VcolCodec.readStream`) into the format-2 payload that
//!   `GlobalCollisionMap.write` puts behind the shared file's 8-byte header, byte for byte: blocks of the
//!   blocked-edge bit set de-duplicated in first-encounter order, then every 64x64 square that holds a set bit
//!   (in ascending bit order) decoded to a table of ways out, uniform tables stored as the open or shut table
//!   and the others de-duplicated in first-encounter order;
//! * [`open_payload`] into a [`CollisionMap`], whose queries are `GlobalCollisionMap`'s (`all`, `computedAll`,
//!   `walkable`, `n`, `e`, and the `CollisionMap` interface defaults `s`, `w`, `ne`, `nw`, `se`, `sw` over them)
//!   plus the packed batch forms and `nearestWalkableXY`'s ring search.
//!
//! The seam exports (`probe_file`, `probe_bytes`, `nearest`) call those and write the JSON the seam writes.
//! Errors are `Throwable.toString()` of the exception Java throws (`java.io.IOException: Not a collision map
//! (bad magic: 0x1234)`), which is also what the seam puts under `error`.
//!
//! Java behavior that shows through and is reproduced: the gzip layer follows `GZIPInputStream` (its header
//! rules, 512-byte input fills, the trailer checked only when a read goes past the data, concatenated members),
//! so a stream whose vcol content ends early or whose trailer is wrong fails the way Java fails and a corrupt
//! trailer behind a complete map goes unnoticed; a page index shifts through a 32-bit `<< 15`; a set bit index
//! below zero, or `Integer.MAX_VALUE`, is refused by the bit set, as is the read of that index by a square next
//! to the top of the map; the east edge of a tile is bit 30, the plane bits 28 and 29, the row bits 13 to 27 with
//! no upper bound of y, so the row after 32767 aliases the next plane; the index of blocks is open past its last
//! slot; and the walkable test of a square without table is "any of the four edges open".
//!
//! Deviations nothing recorded can see: a payload `open_payload` finds short or inconsistent is refused with an
//! `IOException` of its own where Java's slices would throw buffer exceptions; an inflate error in a corrupt
//! deflate stream is noticed at the same stream position, but Java's one-`inflate`-call lookahead can make the
//! bytes of the call that hits it unavailable where this port still delivers them.

#![forbid(unsafe_code)]

use std::collections::HashMap;
#[cfg(feature = "fixtures")]
use std::sync::LazyLock;

use flate2::{Crc, Decompress, FlushDecompress, Status};
use sha2::{Digest, Sha256};

/// `GlobalCollisionMap.FORMAT`: the layout version of the shared file this payload goes into.
pub const FORMAT: i32 = 2;
/// `GlobalCollisionMap.MAX_X`: the largest x the map holds.
pub const MAX_X: i32 = 8191;
/// `GlobalCollisionMap.MAX_PLANE`: the highest plane the map holds.
pub const MAX_PLANE: i32 = 3;

const W_FLAG: i32 = 1 << 30;
const HEADER_INTS: usize = 4;
const BLOCK_SHIFT: u32 = 11;
const BLOCK_WORDS: usize = 32;
const SQUARE_SHIFT: u32 = 6;
const SQUARE: usize = 1 << SQUARE_SHIFT;
const SQUARE_MASK: i32 = (1 << SQUARE_SHIFT) - 1;
const SQUARE_TILES: usize = SQUARE * SQUARE;
const SQUARES_Y_SHIFT: u32 = 9;
const SQUARES_PER_PLANE: usize = (((MAX_X + 1) >> SQUARE_SHIFT) << SQUARES_Y_SHIFT) as usize;
const SQUARE_COUNT: usize = SQUARES_PER_PLANE * (MAX_PLANE as usize + 1);
const GRID: usize = SQUARE + 2;
const TABLE_NONE: i32 = 0;
const TABLE_OPEN: i32 = 1;
const TABLE_SHUT: i32 = 2;
const TABLE_FIRST: i32 = 3;

const VCOL_MAGIC: i32 = 0x5643_4F4C;
const VCOL_VERSION: u8 = 1;
const PAGE_BITS: u32 = 15;
const WORDS_PER_PAGE: usize = 1 << (PAGE_BITS - 6);

const IO: &str = "java.io.IOException";
const EOF: &str = "java.io.EOFException";
const ZIP: &str = "java.util.zip.ZipException";
const BOUNDS: &str = "java.lang.IndexOutOfBoundsException";

/// A Java exception: its class and message (`null` when the message is `None`).
#[derive(Clone, Debug, PartialEq, Eq)]
struct JavaError {
    class: &'static str,
    message: Option<String>,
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

    /// `Throwable.toString()`.
    fn text(&self) -> String {
        match &self.message {
            Some(message) => format!("{}: {message}", self.class),
            None => self.class.to_owned(),
        }
    }
}

fn eof() -> JavaError {
    JavaError::bare(EOF)
}

/// What the bit set throws for a bit index it refuses: below zero or `Integer.MAX_VALUE`.
fn refused(index: i32) -> JavaError {
    JavaError::new(BOUNDS, format!("i={index}"))
}

// ───────────────────────────────── gzip ─────────────────────────────────

/// `InflaterInputStream`'s input buffer, which the inflater is refilled from.
const FILL: usize = 512;
/// The most remaining input after a member's deflate data for which `GZIPInputStream` does not look for another.
const MEMBER_PROBE: usize = 26;
const FHCRC: u8 = 2;
const FEXTRA: u8 = 4;
const FNAME: u8 = 8;
const FCOMMENT: u8 = 16;

/// The bytes a `GZIPInputStream` hands to its reader, and what it throws once the reader asks for more.
struct Inflated {
    data: Vec<u8>,
    end: JavaError,
}

/// Reads of a gzip header or trailer, which throw `EOFException` when the stream ends inside them.
struct Input<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Input<'_> {
    fn byte(&mut self) -> Result<u8, JavaError> {
        let byte = *self.bytes.get(self.pos).ok_or_else(eof)?;
        self.pos += 1;
        Ok(byte)
    }

    fn short(&mut self) -> Result<u16, JavaError> {
        let low = self.byte()?;
        let high = self.byte()?;
        Ok(u16::from_le_bytes([low, high]))
    }

    fn int(&mut self) -> Result<u32, JavaError> {
        let low = self.short()?;
        let high = self.short()?;
        Ok(u32::from(low) | (u32::from(high) << 16))
    }

    fn skip(&mut self, count: usize) -> Result<(), JavaError> {
        if self.bytes.len() - self.pos < count {
            return Err(eof());
        }
        self.pos += count;
        Ok(())
    }
}

/// `GZIPInputStream.readHeader`: the position behind the header that starts at `start`.
fn read_header(bytes: &[u8], start: usize) -> Result<usize, JavaError> {
    let mut input = Input { bytes, pos: start };
    if input.short()? != 0x8B1F {
        return Err(JavaError::new(ZIP, "Not in GZIP format"));
    }
    if input.byte()? != 8 {
        return Err(JavaError::new(ZIP, "Unsupported compression method"));
    }
    let flags = input.byte()?;
    input.skip(6)?;
    if flags & FEXTRA != 0 {
        let length = usize::from(input.short()?);
        input.skip(length)?;
    }
    if flags & FNAME != 0 {
        while input.byte()? != 0 {}
    }
    if flags & FCOMMENT != 0 {
        while input.byte()? != 0 {}
    }
    if flags & FHCRC != 0 {
        let mut crc = Crc::new();
        crc.update(&bytes[start..input.pos]);
        if u32::from(input.short()?) != crc.sum() & 0xFFFF {
            return Err(JavaError::new(ZIP, "Corrupt GZIP header"));
        }
    }
    Ok(input.pos)
}

/// How inflating one member's deflate data ended.
enum Member {
    /// The deflate stream is complete; this many input bytes were used.
    Finished(usize),
    /// The input ended inside the deflate stream.
    Truncated,
    /// The inflater refused the data, with zlib's message.
    Corrupt(String),
}

/// Inflates raw deflate data into `out`, which keeps whatever was inflated before a failure.
fn inflate_member(input: &[u8], out: &mut Vec<u8>) -> Member {
    let mut inflater = Decompress::new(false);
    loop {
        let (read, written) = (inflater.total_in(), inflater.total_out());
        out.reserve(1 << 16);
        let rest = usize::try_from(read)
            .ok()
            .and_then(|read| input.get(read..))
            .unwrap_or_default();
        match inflater.decompress_vec(rest, out, FlushDecompress::None) {
            Ok(Status::StreamEnd) => {
                return Member::Finished(
                    usize::try_from(inflater.total_in()).unwrap_or(usize::MAX),
                );
            }
            Ok(_) if inflater.total_in() == read && inflater.total_out() == written => {
                return Member::Truncated;
            }
            Ok(_) => {}
            Err(e) => {
                return Member::Corrupt(
                    e.message().unwrap_or("Invalid ZLIB data format").to_owned(),
                );
            }
        }
    }
}

/// What `new GZIPInputStream(stream)` plus the reads of `VcolCodec` see of `gz`. The header is checked at once
/// (an error is the constructor's); everything else is deferred to the first read that needs it.
fn inflate_gzip(gz: &[u8]) -> Result<Inflated, JavaError> {
    let mut pos = read_header(gz, 0)?;
    // How far the underlying stream has been read: a header is read byte by byte, the inflater's input in
    // fills of `FILL` bytes, a trailer byte by byte from what the last fill left over and then the stream.
    let mut fetched = pos;
    let mut data = Vec::new();
    loop {
        let from = data.len();
        let used = match inflate_member(gz.get(pos..).unwrap_or_default(), &mut data) {
            Member::Finished(used) => used,
            Member::Truncated => {
                let end = JavaError::new(EOF, "Unexpected end of ZLIB input stream");
                return Ok(Inflated { data, end });
            }
            Member::Corrupt(message) => {
                return Ok(Inflated {
                    data,
                    end: JavaError::new(ZIP, message),
                });
            }
        };
        let deflate_end = pos + used;
        if deflate_end > fetched {
            let fills = (deflate_end - fetched).div_ceil(FILL);
            fetched = (fetched + fills * FILL).min(gz.len());
        }
        let left = fetched - deflate_end;

        let mut trailer = Input {
            bytes: gz,
            pos: deflate_end,
        };
        let corrupt = || JavaError::new(ZIP, "Corrupt GZIP trailer");
        let checked = (|| {
            let mut crc = Crc::new();
            crc.update(&data[from..]);
            if trailer.int()? != crc.sum() {
                return Err(corrupt());
            }
            if u64::from(trailer.int()?) != ((data.len() - from) as u64 & 0xFFFF_FFFF) {
                return Err(corrupt());
            }
            Ok(())
        })();
        if let Err(end) = checked {
            return Ok(Inflated { data, end });
        }
        fetched = fetched.max(trailer.pos);

        // Another member follows when something is left and it reads as a gzip header; whatever else is there ends the stream.
        let next = if gz.len() > fetched || left > MEMBER_PROBE {
            read_header(gz, trailer.pos).ok()
        } else {
            None
        };
        match next {
            Some(start) => {
                pos = start;
                fetched = fetched.max(start);
            }
            None => {
                return Ok(Inflated { data, end: eof() });
            }
        }
    }
}

// ───────────────────────────────── the blocked-edge bit set ─────────────────────────────────

/// The set bits of `SparseBitSet` as far as the writer reads it: blocks of 32 words (2048 bits), the non-empty
/// ones reachable by slot (`bit >>> 11`).
#[derive(Default)]
struct BitSet {
    /// Per slot: 1 + the index in `blocks`, or 0 when the slot holds no bit.
    slots: Vec<u32>,
    blocks: Vec<[u64; BLOCK_WORDS]>,
}

impl BitSet {
    /// Sets the bits of the word `w` of the page that starts at bit `page_base`, in the order `VcolCodec` sets them:
    /// the first bit the bit set refuses ends the read with its exception.
    fn or_word(&mut self, page_base: i32, w: usize, word: u64) -> Result<(), JavaError> {
        let base = page_base.wrapping_add((w as i32) << 6);
        let first = base.wrapping_add(word.trailing_zeros() as i32);
        if first < 0 {
            return Err(refused(first));
        }
        if base == i32::MAX - 63 && word >> 63 == 1 {
            return Err(refused(i32::MAX));
        }
        let at = (base >> 6) as usize;
        let slot = at / BLOCK_WORDS;
        if slot >= self.slots.len() {
            self.slots.resize(slot + 1, 0);
        }
        if self.slots[slot] == 0 {
            self.blocks.push([0; BLOCK_WORDS]);
            self.slots[slot] = self.blocks.len() as u32;
        }
        self.blocks[self.slots[slot] as usize - 1][at % BLOCK_WORDS] |= word;
        Ok(())
    }

    /// The 64 bits from bit `64 * at` on.
    fn word(&self, at: usize) -> u64 {
        match self.slots.get(at / BLOCK_WORDS) {
            Some(&block) if block != 0 => self.blocks[block as usize - 1][at % BLOCK_WORDS],
            _ => 0,
        }
    }

    /// The x of a row of tiles `base_x - 1 ..= base_x + 64` (66 of them, bit 0 the first) whose edge `flag` is open:
    /// in the map and not set. The bit index is `GlobalCollisionMap.edge`'s, so the one the bit set refuses is refused.
    fn open_row(&self, base_x: i32, y: i32, z: i32, flag: i32) -> Result<u128, JavaError> {
        if y < 0 {
            return Ok(0);
        }
        let row = (y << 13) | (z << 28) | flag;
        let beyond = base_x + SQUARE as i32 > MAX_X;
        if beyond && (row | MAX_X) == i32::MAX {
            return Err(refused(i32::MAX));
        }
        let word_of = |x: i32| self.word(((row | x) >> 6) as usize);
        let before = if base_x > 0 {
            word_of(base_x - 1) >> 63
        } else {
            0
        };
        let after = if beyond {
            0
        } else {
            word_of(base_x + SQUARE as i32) & 1
        };
        let set = u128::from(before)
            | (u128::from(word_of(base_x)) << 1)
            | (u128::from(after) << (GRID - 1));
        let mut inside = (1u128 << GRID) - 1;
        if base_x == 0 {
            inside &= !1;
        }
        if beyond {
            inside &= !(1u128 << (GRID - 1));
        }
        Ok(!set & inside)
    }

    /// `GlobalCollisionMap.decodeSquare`: the ways out of each tile of the square at (`base_x`, `base_y`).
    fn decode_square(
        &self,
        base_x: i32,
        base_y: i32,
        z: i32,
    ) -> Result<[u8; SQUARE_TILES], JavaError> {
        let mut north = [0u8; GRID * GRID];
        let mut east = [0u8; GRID * GRID];
        for gy in 0..GRID {
            let y = base_y + gy as i32 - 1;
            let north_row = self.open_row(base_x, y, z, 0)?;
            let east_row = self.open_row(base_x, y, z, W_FLAG)?;
            for gx in 0..GRID {
                north[gx * GRID + gy] = ((north_row >> gx) & 1) as u8;
                east[gx * GRID + gy] = ((east_row >> gx) & 1) as u8;
            }
        }
        let mut all = [0u8; SQUARE_TILES];
        for dx in 0..SQUARE {
            for dy in 0..SQUARE {
                let at = (dx + 1) * GRID + dy + 1;
                let (n, e, s, w) = (north[at], east[at], north[at - 1], east[at - GRID]);
                if (n | e | s | w) != 0 {
                    let sw = s & w & east[at - GRID - 1] & north[at - GRID - 1];
                    let se = s & e & east[at - 1] & north[at + GRID - 1];
                    let nw = n & w & east[at - GRID + 1] & north[at - GRID];
                    let ne = n & e & east[at + 1] & north[at + GRID];
                    all[(dx << SQUARE_SHIFT) | dy] = nw
                        | (n << 1)
                        | (ne << 2)
                        | (w << 3)
                        | (e << 4)
                        | (sw << 5)
                        | (s << 6)
                        | (se << 7);
                }
            }
        }
        Ok(all)
    }
}

/// `VcolCodec.readStream`: the blocked edges of a gzip'd vcol stream.
fn read_vcol(gz: &[u8]) -> Result<BitSet, JavaError> {
    let inflated = inflate_gzip(gz)?;
    let mut at = 0usize;
    let mut take = |count: usize| -> Result<&[u8], JavaError> {
        let bytes = inflated
            .data
            .get(at..at + count)
            .ok_or_else(|| inflated.end.clone())?;
        at += count;
        Ok(bytes)
    };
    let int = |bytes: &[u8]| i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);

    let magic = int(take(4)?);
    if magic != VCOL_MAGIC {
        let message = format!("Not a collision map (bad magic: 0x{:x})", magic as u32);
        return Err(JavaError::new(IO, message));
    }
    let version = take(1)?[0];
    if version != VCOL_VERSION {
        return Err(JavaError::new(
            IO,
            format!("Unsupported collision map version: {version}"),
        ));
    }
    let mut set = BitSet::default();
    let pages = int(take(4)?);
    for _ in 0..pages.max(0) {
        let page_base = int(take(4)?).wrapping_shl(PAGE_BITS);
        for w in 0..WORDS_PER_PAGE {
            let bytes = take(8)?;
            let word = u64::from_be_bytes([
                bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
            ]);
            if word != 0 {
                set.or_word(page_base, w, word)?;
            }
        }
    }
    Ok(set)
}

// ───────────────────────────────── the payload ─────────────────────────────────

fn square_of(x: i32, y: i32, z: i32) -> usize {
    z as usize * SQUARES_PER_PLANE
        + ((((x >> SQUARE_SHIFT) << SQUARES_Y_SHIFT) | (y >> SQUARE_SHIFT)) as usize)
}

/// `GlobalCollisionMap.write`: the format-2 payload of a bit set.
fn write_payload(set: &BitSet) -> Result<Vec<u8>, JavaError> {
    let mut block_ids: HashMap<&[u64; BLOCK_WORDS], i32> = HashMap::new();
    let mut distinct_blocks: Vec<&[u64; BLOCK_WORDS]> = Vec::new();
    let mut slot_blocks: Vec<i32> = Vec::new();
    for (slot, &block) in set.slots.iter().enumerate() {
        if block == 0 {
            continue;
        }
        let words = &set.blocks[block as usize - 1];
        let id = *block_ids.entry(words).or_insert_with(|| {
            distinct_blocks.push(words);
            distinct_blocks.len() as i32
        });
        slot_blocks.resize(slot + 1, 0);
        slot_blocks[slot] = id;
    }

    // The squares, in the order of the first set bit of each: a word never spans two squares.
    let mut square_tables = vec![TABLE_NONE; SQUARE_COUNT];
    let mut table_ids: HashMap<Vec<u8>, i32> = HashMap::new();
    let mut tables: Vec<u8> = Vec::new();
    for (slot, &block) in set.slots.iter().enumerate() {
        if block == 0 {
            continue;
        }
        for (at, &word) in set.blocks[block as usize - 1].iter().enumerate() {
            if word == 0 {
                continue;
            }
            let bit = ((slot * BLOCK_WORDS + at) as i32) << 6;
            let (x, y, z) = (bit & MAX_X, (bit >> 13) & 0x7FFF, (bit >> 28) & 3);
            let square = square_of(x, y, z);
            if square_tables[square] != TABLE_NONE {
                continue;
            }
            let table = set.decode_square(x & !SQUARE_MASK, y & !SQUARE_MASK, z)?;
            square_tables[square] = if table.iter().all(|&ways| ways == 0xFF) {
                TABLE_OPEN
            } else if table.iter().all(|&ways| ways == 0) {
                TABLE_SHUT
            } else if let Some(&id) = table_ids.get(&table[..]) {
                id
            } else {
                let id = TABLE_FIRST + (tables.len() / SQUARE_TILES) as i32;
                table_ids.insert(table.to_vec(), id);
                tables.extend_from_slice(&table);
                id
            };
        }
    }

    let slot_count = slot_blocks.len();
    let mut out = Vec::with_capacity(
        (HEADER_INTS + slot_count + 1) * 4
            + distinct_blocks.len() * BLOCK_WORDS * 8
            + SQUARE_COUNT * 4
            + tables.len(),
    );
    for header in [
        slot_count as i32,
        distinct_blocks.len() as i32,
        (tables.len() / SQUARE_TILES) as i32,
        0,
    ] {
        out.extend_from_slice(&header.to_le_bytes());
    }
    for &block in &slot_blocks {
        out.extend_from_slice(&block.to_le_bytes());
    }
    if slot_count & 1 != 0 {
        out.extend_from_slice(&0i32.to_le_bytes());
    }
    for words in distinct_blocks {
        for word in words {
            out.extend_from_slice(&word.to_le_bytes());
        }
    }
    for table in square_tables {
        out.extend_from_slice(&table.to_le_bytes());
    }
    out.extend_from_slice(&tables);
    Ok(out)
}

fn build(gz: &[u8]) -> Result<Vec<u8>, JavaError> {
    write_payload(&read_vcol(gz)?)
}

/// The format-2 payload (the bytes after the shared file's 8-byte header) of a gzip'd vcol stream:
/// `VcolCodec.readStream` then `GlobalCollisionMap.write`. The error is the `Throwable.toString()` of what Java throws.
pub fn build_payload(gzip_bytes: &[u8]) -> Result<Vec<u8>, String> {
    build(gzip_bytes).map_err(|e| e.text())
}

// ───────────────────────────────── queries ─────────────────────────────────

/// A collision map viewed in place in its payload, the way `GlobalCollisionMap` views the mapped file: the four
/// sections are slices of the payload, each int and long read little-endian where a query touches it, so opening
/// copies and scans nothing and the payload may sit at any alignment.
pub struct CollisionMap<'a> {
    /// `slots` ints: the block id of each 2048-bit slot, 0 for a slot without a bit.
    index: &'a [u8],
    /// The distinct blocks, 32 longs each.
    blocks: &'a [u8],
    /// `SQUARE_COUNT` ints: the table id of each 64x64 square.
    squares: &'a [u8],
    /// The distinct tables, `SQUARE_TILES` bytes of ways out each.
    tables: &'a [u8],
}

fn le_i32(bytes: &[u8], at: usize) -> Option<i32> {
    match bytes.get(at..at.checked_add(4)?)? {
        &[a, b, c, d] => Some(i32::from_le_bytes([a, b, c, d])),
        _ => None,
    }
}

fn le_u64(bytes: &[u8], at: usize) -> Option<u64> {
    match bytes.get(at..at.checked_add(8)?)? {
        &[a, b, c, d, e, f, g, h] => Some(u64::from_le_bytes([a, b, c, d, e, f, g, h])),
        _ => None,
    }
}

fn open(payload: &[u8]) -> Result<CollisionMap<'_>, JavaError> {
    let corrupt = || JavaError::new(IO, "Corrupt collision map data");
    let count = |at: usize| le_i32(payload, at).and_then(|n| usize::try_from(n).ok());
    let (Some(slots), Some(block_count), Some(table_count)) = (count(0), count(4), count(8)) else {
        return Err(corrupt());
    };
    // The sections follow the header in order; the blocks start on a multiple of 8.
    let layout = || -> Option<[usize; 5]> {
        let index_at = HEADER_INTS * 4;
        let blocks_at = index_at
            .checked_add(slots.checked_mul(4)?)?
            .checked_add(7)?
            & !7;
        let squares_at = blocks_at.checked_add(block_count.checked_mul(BLOCK_WORDS * 8)?)?;
        let tables_at = squares_at.checked_add(SQUARE_COUNT * 4)?;
        let end = tables_at.checked_add(table_count.checked_mul(SQUARE_TILES)?)?;
        Some([index_at, blocks_at, squares_at, tables_at, end])
    };
    let Some([index_at, blocks_at, squares_at, tables_at, end]) =
        layout().filter(|layout| layout[4] <= payload.len())
    else {
        return Err(corrupt());
    };
    Ok(CollisionMap {
        index: &payload[index_at..index_at + slots * 4],
        blocks: &payload[blocks_at..squares_at],
        squares: &payload[squares_at..tables_at],
        tables: &payload[tables_at..end],
    })
}

/// Opens a payload as `GlobalCollisionMap`'s constructor maps it: a view of its sections, no copy and no scan.
/// A payload that is cut short, or whose header holds a negative count, is refused (`Err`, an `IOException`). The
/// ids of the index and the squares are read where a query reaches them: a block or table the payload does not
/// hold reads as an open edge and as no way out instead of failing the open.
pub fn open_payload(payload: &[u8]) -> Result<CollisionMap<'_>, String> {
    open(payload).map_err(|e| e.text())
}

/// `WorldPointUtil`'s unpacking: x in 14 bits, y in the next 15, the plane in the top three.
fn unpack(packed: i32) -> (i16, i16, i8) {
    let bits = packed as u32;
    (
        (bits & 0x3FFF) as i16,
        ((bits >> 14) & 0x7FFF) as i16,
        ((bits >> 29) & 7) as i8,
    )
}

impl CollisionMap<'_> {
    fn outside(x: i32, y: i32, z: i32) -> bool {
        !(0..=MAX_X).contains(&x) || y < 0 || !(0..=MAX_PLANE).contains(&z)
    }

    /// 1 when the edge with the bit index `bit` is open; every edge past the last slot of the index is.
    fn open(&self, bit: i32) -> i8 {
        let bits = bit as u32;
        let Some(block) = le_i32(self.index, (bits >> BLOCK_SHIFT) as usize * 4) else {
            return 1;
        };
        let word =
            ((block as usize).wrapping_sub(1) << 5) | ((bits >> 6) as usize & (BLOCK_WORDS - 1));
        let blocked = block != 0
            && le_u64(self.blocks, word.wrapping_mul(8))
                .is_some_and(|word| word & (1u64 << (bits & 63)) != 0);
        i8::from(!blocked)
    }

    fn table(&self, x: i32, y: i32, z: i32) -> i32 {
        if Self::outside(x, y, z) {
            TABLE_NONE
        } else {
            le_i32(self.squares, square_of(x, y, z) * 4).unwrap_or(TABLE_NONE)
        }
    }

    fn decoded(&self, table: i32, x: i32, y: i32) -> i8 {
        match table {
            TABLE_OPEN => -1,
            TABLE_SHUT => 0,
            _ => {
                let tile = ((x & SQUARE_MASK) << SQUARE_SHIFT) | (y & SQUARE_MASK);
                usize::try_from(table.wrapping_sub(TABLE_FIRST))
                    .ok()
                    .and_then(|first| first.checked_mul(SQUARE_TILES))
                    .and_then(|base| self.tables.get(base.checked_add(tile as usize)?))
                    .map_or(0, |&ways| ways as i8)
            }
        }
    }

    /// 1 when a tile's north edge is open.
    pub fn n(&self, x: i16, y: i16, z: i8) -> i8 {
        let (x, y, z) = (i32::from(x), i32::from(y), i32::from(z));
        if Self::outside(x, y, z) {
            0
        } else {
            self.open(x | (y << 13) | (z << 28))
        }
    }

    /// 1 when a tile's east edge is open.
    pub fn e(&self, x: i16, y: i16, z: i8) -> i8 {
        let (x, y, z) = (i32::from(x), i32::from(y), i32::from(z));
        if Self::outside(x, y, z) {
            0
        } else {
            self.open(x | (y << 13) | (z << 28) | W_FLAG)
        }
    }

    pub fn s(&self, x: i16, y: i16, z: i8) -> i8 {
        self.n(x, y.wrapping_sub(1), z)
    }

    pub fn w(&self, x: i16, y: i16, z: i8) -> i8 {
        self.e(x.wrapping_sub(1), y, z)
    }

    pub fn ne(&self, x: i16, y: i16, z: i8) -> i8 {
        self.n(x, y, z)
            & self.e(x, y, z)
            & self.e(x, y.wrapping_add(1), z)
            & self.n(x.wrapping_add(1), y, z)
    }

    pub fn nw(&self, x: i16, y: i16, z: i8) -> i8 {
        self.n(x, y, z)
            & self.w(x, y, z)
            & self.w(x, y.wrapping_add(1), z)
            & self.n(x.wrapping_sub(1), y, z)
    }

    pub fn se(&self, x: i16, y: i16, z: i8) -> i8 {
        self.s(x, y, z)
            & self.e(x, y, z)
            & self.e(x, y.wrapping_sub(1), z)
            & self.s(x.wrapping_add(1), y, z)
    }

    pub fn sw(&self, x: i16, y: i16, z: i8) -> i8 {
        self.s(x, y, z)
            & self.w(x, y, z)
            & self.w(x, y.wrapping_sub(1), z)
            & self.s(x.wrapping_sub(1), y, z)
    }

    /// `GlobalCollisionMap.computedAll`: the ways out of a tile worked out from its edges (`Flags` bits).
    pub fn computed_all(&self, x: i16, y: i16, z: i8) -> i8 {
        let (n, e, s, w) = (
            self.n(x, y, z),
            self.e(x, y, z),
            self.s(x, y, z),
            self.w(x, y, z),
        );
        if (n | e | s | w) == 0 {
            return 0;
        }
        let (sw, se, nw, ne) = (
            self.sw(x, y, z),
            self.se(x, y, z),
            self.nw(x, y, z),
            self.ne(x, y, z),
        );
        let flags = [
            nw,
            n << 1,
            ne << 2,
            w << 3,
            e << 4,
            sw << 5,
            s << 6,
            se << 7,
        ];
        flags.iter().fold(0i32, |all, &flag| all | i32::from(flag)) as i8
    }

    /// `GlobalCollisionMap.all`: the stored ways out of a tile whose square has a table, else `computed_all`.
    pub fn all(&self, x: i16, y: i16, z: i8) -> i8 {
        let table = self.table(i32::from(x), i32::from(y), i32::from(z));
        if table != TABLE_NONE {
            self.decoded(table, i32::from(x), i32::from(y))
        } else {
            self.computed_all(x, y, z)
        }
    }

    /// `GlobalCollisionMap.walkable(short, short, byte)`.
    pub fn walkable_xyz(&self, x: i16, y: i16, z: i8) -> bool {
        let table = self.table(i32::from(x), i32::from(y), i32::from(z));
        if table != TABLE_NONE {
            return self.decoded(table, i32::from(x), i32::from(y)) != 0;
        }
        (self.n(x, y, z) | self.e(x, y, z) | self.s(x, y, z) | self.w(x, y, z)) == 1
    }

    /// `GlobalCollisionMap.walkable(int)`: a `WorldPointUtil`-packed tile.
    pub fn walkable_packed(&self, packed: i32) -> bool {
        let (x, y, z) = unpack(packed);
        self.walkable_xyz(x, y, z)
    }

    /// `all` of each packed tile, in order.
    pub fn all_batch(&self, packed: &[i32], out: &mut Vec<i8>) {
        out.clear();
        out.extend(packed.iter().map(|&tile| {
            let (x, y, z) = unpack(tile);
            self.all(x, y, z)
        }));
    }

    /// `walkable` of each packed tile, in order.
    pub fn walkable_batch(&self, packed: &[i32], out: &mut Vec<bool>) {
        out.clear();
        out.extend(packed.iter().map(|&tile| self.walkable_packed(tile)));
    }

    /// `CollisionMap.nearestWalkableXY`: the tile itself when walkable, else the walkable tile of the nearest
    /// ring by Euclidean distance within `max_radius` (the first in scan order, x then y, among equally near
    /// ones). Ring `r` is searched while `r * r` can still beat the best found.
    pub fn nearest_walkable_euclidean(
        &self,
        x: i32,
        y: i32,
        z: i8,
        max_radius: i32,
    ) -> Option<(i32, i32)> {
        let walkable = |x: i32, y: i32| self.walkable_xyz(x as i16, y as i16, z);
        if walkable(x, y) {
            return Some((x, y));
        }
        let mut best: Option<(i32, i32)> = None;
        let mut best_dist_sq = i32::MAX;
        let mut r = 1i32;
        while r <= max_radius {
            if best.is_some() && r.wrapping_mul(r) > best_dist_sq {
                break;
            }
            for dx in -r..=r {
                // Only the perimeter of the ring: every dy on the first and last column, two on the others.
                let step: i64 = if dx.abs() == r { 1 } else { 2 * i64::from(r) };
                let mut dy = -i64::from(r);
                while dy <= i64::from(r) {
                    let dy32 = dy as i32;
                    let dist_sq = dx.wrapping_mul(dx).wrapping_add(dy32.wrapping_mul(dy32));
                    let (tx, ty) = (x.wrapping_add(dx), y.wrapping_add(dy32));
                    if dist_sq < best_dist_sq && walkable(tx, ty) {
                        best_dist_sq = dist_sq;
                        best = Some((tx, ty));
                    }
                    dy += step;
                }
            }
            match r.checked_add(1) {
                Some(next) => r = next,
                None => break,
            }
        }
        best
    }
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

/// `SeamJson.toJson` of a map whose values are already written: compact, keys in insertion order.
fn object(fields: &[(&str, String)]) -> String {
    let mut out = String::from("{");
    for (i, (key, value)) in fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&quote(key));
        out.push(':');
        out.push_str(value);
    }
    out.push('}');
    out
}

fn invalid(what: &str) -> String {
    object(&[("invalidInput", quote(what))])
}

// ───────────────────────────────── seam exports ─────────────────────────────────

/// The walker resource the seam reads by name.
#[cfg(feature = "fixtures")]
const RESOURCE: &str = "collision.dat"; // recorded-literal: GlobalCollisionMap.RESOURCE

/// A payload built from a stream and the digest of its bytes. The map is opened over it where it is queried:
/// opening is bounds arithmetic.
struct Built {
    payload: Vec<u8>,
    sha256: String,
}

impl Built {
    fn from_gzip(gz: &[u8]) -> Result<Built, JavaError> {
        let payload = build(gz)?;
        open(&payload)?;
        let digest = Sha256::digest(&payload);
        let sha256 = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        Ok(Built { payload, sha256 })
    }
}

/// The repository's `collision.dat`, embedded for the seam exports.
#[cfg(feature = "fixtures")]
static COLLISION: &[u8] = include_bytes!("../fixtures/collision.dat");

/// The map built from it, once per process.
#[cfg(feature = "fixtures")]
static BUILT: LazyLock<Result<Built, JavaError>> = LazyLock::new(|| Built::from_gzip(COLLISION));

/// The map of a walker resource: `readResource` then the seam's build.
fn resource(name: &str) -> Result<&'static Built, JavaError> {
    #[cfg(feature = "fixtures")]
    if name == RESOURCE {
        return BUILT.as_ref().map_err(Clone::clone);
    }
    Err(JavaError::new(
        IO,
        format!("Missing walker resource {name}"),
    ))
}

fn int_json(value: impl ToString) -> String {
    value.to_string()
}

/// The seam's answer when building failed.
fn failure(error: &JavaError) -> String {
    object(&[
        ("error", quote(&error.text())),
        ("slots", int_json(0)),
        ("blockCount", int_json(0)),
        ("tableCount", int_json(0)),
        ("payloadSha256", "null".to_owned()),
        ("payloadSize", int_json(0)),
        ("results", "[]".to_owned()),
    ])
}

/// `(short) x, (short) y, (byte) z` of each flattened triple of ints.
fn tiles_of(xyz: &[i64]) -> Vec<(i16, i16, i8)> {
    xyz.as_chunks::<3>()
        .0
        .iter()
        .map(|t| (t[0] as i32 as i16, t[1] as i32 as i16, t[2] as i32 as i8))
        .collect()
}

/// `all` and `walkable` of each tile: through the packed batch queries for the tiles that survive packing
/// (x below 2^14, y below 2^15, a plane below 8), tile by tile for the others.
fn all_and_walkable(map: &CollisionMap<'_>, tiles: &[(i16, i16, i8)]) -> (Vec<i8>, Vec<bool>) {
    let packable =
        |&(x, y, z): &(i16, i16, i8)| (0..=0x3FFF).contains(&x) && y >= 0 && (0..=7).contains(&z);
    let packed: Vec<i32> = tiles
        .iter()
        .filter(|tile| packable(tile))
        .map(|&(x, y, z)| i32::from(x) | (i32::from(y) << 14) | (i32::from(z) << 29))
        .collect();
    let (mut all_packed, mut walkable_packed) = (Vec::new(), Vec::new());
    map.all_batch(&packed, &mut all_packed);
    map.walkable_batch(&packed, &mut walkable_packed);
    let mut next = 0;
    let (mut all, mut walkable) = (
        Vec::with_capacity(tiles.len()),
        Vec::with_capacity(tiles.len()),
    );
    for tile in tiles {
        if packable(tile) {
            all.push(all_packed[next]);
            walkable.push(walkable_packed[next]);
            next += 1;
        } else {
            all.push(map.all(tile.0, tile.1, tile.2));
            walkable.push(map.walkable_xyz(tile.0, tile.1, tile.2));
        }
    }
    (all, walkable)
}

/// The seam's answer for a map built from a stream.
fn render(built: &Built, tiles: &[(i16, i16, i8)]) -> String {
    let map = match open(&built.payload) {
        Ok(map) => map,
        Err(error) => return failure(&error),
    };
    let (all, walkable) = all_and_walkable(&map, tiles);
    let rows: Vec<String> = tiles
        .iter()
        .enumerate()
        .map(|(i, &(x, y, z))| {
            object(&[
                ("x", int_json(x)),
                ("y", int_json(y)),
                ("z", int_json(z)),
                ("all", int_json(all[i])),
                ("walkable", int_json(walkable[i])),
                ("n", int_json(map.n(x, y, z))),
                ("e", int_json(map.e(x, y, z))),
                ("s", int_json(map.s(x, y, z))),
                ("w", int_json(map.w(x, y, z))),
                ("ne", int_json(map.ne(x, y, z))),
                ("nw", int_json(map.nw(x, y, z))),
                ("se", int_json(map.se(x, y, z))),
                ("sw", int_json(map.sw(x, y, z))),
                ("computedAll", int_json(map.computed_all(x, y, z))),
            ])
        })
        .collect();
    let header = |at: usize| le_i32(&built.payload, at).unwrap_or(0);
    object(&[
        ("error", "null".to_owned()),
        ("slots", int_json(header(0))),
        ("blockCount", int_json(header(4))),
        ("tableCount", int_json(header(8))),
        ("payloadSha256", quote(&built.sha256)),
        ("payloadSize", int_json(built.payload.len())),
        ("results", format!("[{}]", rows.join(","))),
    ])
}

/// Port of `probeFile` (`api/src/main/java/com/tonic/seams/CollisionMapSeam.java:28`).
pub fn probe_file(resource_name: String, xyz_flat: Vec<i64>) -> Result<String, String> {
    if !xyz_flat.len().is_multiple_of(3) {
        return Ok(invalid("xyz"));
    }
    Ok(match resource(&resource_name) {
        Ok(built) => render(built, &tiles_of(&xyz_flat)),
        Err(error) => failure(&error),
    })
}

/// Port of `probeBytes` (`api/src/main/java/com/tonic/seams/CollisionMapSeam.java:39`).
pub fn probe_bytes(gzip_base64: String, xyz_flat: Vec<i64>) -> Result<String, String> {
    if !xyz_flat.len().is_multiple_of(3) {
        return Ok(invalid("xyz"));
    }
    let Some(gzip) = java_base64_decode(&gzip_base64) else {
        return Ok(invalid("base64"));
    };
    Ok(match Built::from_gzip(&gzip) {
        Ok(built) => render(&built, &tiles_of(&xyz_flat)),
        Err(error) => failure(&error),
    })
}

/// Port of `nearest` (`api/src/main/java/com/tonic/seams/CollisionMapSeam.java:56`).
pub fn nearest(
    resource_name: String,
    x: i64,
    y: i64,
    z: i64,
    radius: i64,
) -> Result<String, String> {
    let plane = z as i32 as i8;
    let searched = resource(&resource_name).and_then(|built| {
        open(&built.payload)
            .map(|map| map.nearest_walkable_euclidean(x as i32, y as i32, plane, radius as i32))
    });
    Ok(match searched {
        Ok(found) => {
            let at = |value: Option<String>| value.unwrap_or_else(|| "null".to_owned());
            object(&[
                ("error", "null".to_owned()),
                ("found", int_json(found.is_some())),
                ("x", at(found.map(|(x, _)| int_json(x)))),
                ("y", at(found.map(|(_, y)| int_json(y)))),
                ("z", at(found.map(|_| int_json(plane)))),
            ])
        }
        Err(error) => object(&[
            ("error", quote(&error.text())),
            ("found", int_json(false)),
            ("x", "null".to_owned()),
            ("y", "null".to_owned()),
            ("z", "null".to_owned()),
        ]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn bit(x: i32, y: i32, z: i32, east: bool) -> i32 {
        x | (y << 13) | (z << 28) | if east { W_FLAG } else { 0 }
    }

    /// A vcol stream of the given bits, pages in ascending order.
    fn vcol(bits: &[i32]) -> Vec<u8> {
        let mut pages: BTreeMap<i32, [u64; 512]> = BTreeMap::new();
        for &b in bits {
            pages.entry(b >> 15).or_insert([0; 512])[((b >> 6) & 511) as usize] |= 1 << (b & 63);
        }
        let mut out = vec![0x56, 0x43, 0x4F, 0x4C, 1];
        out.extend_from_slice(&(pages.len() as i32).to_be_bytes());
        for (index, words) in pages {
            out.extend_from_slice(&index.to_be_bytes());
            for word in words {
                out.extend_from_slice(&word.to_be_bytes());
            }
        }
        out
    }

    fn crc(bytes: &[u8]) -> u32 {
        let mut crc = Crc::new();
        crc.update(bytes);
        crc.sum()
    }

    /// A gzip member of stored deflate blocks, with a trailer made of the given values.
    fn gzip_with(content: &[u8], crc: u32, size: u32) -> Vec<u8> {
        let mut out = vec![0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 255];
        let mut chunks = content.chunks(65535).peekable();
        if chunks.peek().is_none() {
            out.extend_from_slice(&[1, 0, 0, 0xFF, 0xFF]);
        }
        while let Some(chunk) = chunks.next() {
            out.push(u8::from(chunks.peek().is_none()));
            out.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
            out.extend_from_slice(&(!(chunk.len() as u16)).to_le_bytes());
            out.extend_from_slice(chunk);
        }
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out
    }

    fn gzip(content: &[u8]) -> Vec<u8> {
        gzip_with(content, crc(content), content.len() as u32)
    }

    fn payload_of(bits: &[i32]) -> Vec<u8> {
        build_payload(&gzip(&vcol(bits))).unwrap()
    }

    /// The table id of the square of a tile, read from the squares section.
    fn square_id(map: &CollisionMap<'_>, x: i32, y: i32, z: i32) -> i32 {
        le_i32(map.squares, square_of(x, y, z) * 4).unwrap()
    }

    fn word_at(payload: &[u8], at: usize) -> i32 {
        le_i32(payload, at).unwrap()
    }

    #[test]
    fn payload_layout_of_one_north_edge() {
        let payload = payload_of(&[bit(0, 0, 0, false)]);
        let map = open_payload(&payload).unwrap();
        // slots, blocks, tables, 0; one index entry and its pad; the block; the squares; the table
        let blocks_at = 16 + 8;
        let squares_at = blocks_at + BLOCK_WORDS * 8;
        let tables_at = squares_at + SQUARE_COUNT * 4;
        assert_eq!(payload.len(), tables_at + SQUARE_TILES);
        assert_eq!([0, 4, 8, 12].map(|at| word_at(&payload, at)), [1, 1, 1, 0]);
        assert_eq!(word_at(&payload, 16), 1);
        assert_eq!(word_at(&payload, 20), 0);
        assert_eq!(payload[blocks_at], 1);
        assert_eq!(word_at(&payload, squares_at), TABLE_FIRST);
        assert_eq!(word_at(&payload, squares_at + 4), 0);
        // tile (0,0): north shut, east open, nothing beyond the map: east only. Tile (1,0): north, east and
        // west open and the north east corner: 2 + 4 + 8 + 16. Tile (5,5) has all eight.
        let table = &payload[tables_at..];
        assert_eq!(table[0], 16);
        assert_eq!(table[1 << 6], 30);
        assert_eq!(table[(5 << 6) | 5], 0xFF);
        assert_eq!(map.all(0, 0, 0), 16);
        assert_eq!(map.all(5, 5, 0), -1);
    }

    #[test]
    fn equal_blocks_and_tables_are_stored_once() {
        // Two squares with the same wall, a third with another, and bits in two slots with equal blocks.
        let mut bits: Vec<i32> = Vec::new();
        for y in 64..128 {
            bits.push(bit(138, y, 0, true));
            bits.push(bit(202, y, 0, true));
            bits.push(bit(268, y, 0, true));
        }
        let payload = payload_of(&bits);
        let map = open_payload(&payload).unwrap();
        assert_eq!(word_at(&payload, 8), 2, "three walls, two distinct tables");
        let at = |x: i32, y: i32| square_id(&map, x, y, 0);
        assert_eq!(at(138, 64), at(202, 64));
        assert_ne!(at(138, 64), at(268, 64));
        assert!(map.all(138, 90, 0) != map.all(139, 90, 0));

        let payload = payload_of(&[bit(2050, 0, 0, false), bit(2050, 1, 0, false)]);
        assert_eq!(
            [0, 4].map(|at| word_at(&payload, at)),
            [6, 1],
            "slots 1 and 5 share one block"
        );
        assert_eq!([16 + 4, 16 + 20].map(|at| word_at(&payload, at)), [1, 1]);
    }

    #[test]
    fn a_shut_square_is_the_shut_table() {
        let mut bits = Vec::new();
        for x in 127..193 {
            for y in 63..129 {
                bits.push(bit(x, y, 0, false));
                bits.push(bit(x, y, 0, true));
            }
        }
        let payload = payload_of(&bits);
        let map = open_payload(&payload).unwrap();
        assert_eq!(square_id(&map, 150, 90, 0), TABLE_SHUT);
        let shut = (0..SQUARE_COUNT)
            .filter(|&square| le_i32(map.squares, square * 4) == Some(TABLE_SHUT))
            .count();
        assert_eq!(shut, 1);
        assert_eq!(
            word_at(&payload, 8) as usize,
            map.tables.len() / SQUARE_TILES
        );
        assert!(!map.walkable_xyz(150, 90, 0));
        assert_eq!(map.all(150, 90, 0), 0);
    }

    #[test]
    fn squares_follow_the_order_of_their_first_bit() {
        // North bits come before east bits, plane 0 before plane 1: the table ids follow that order.
        let bits = [
            bit(300, 5, 1, false),
            bit(200, 5, 0, true),
            bit(70, 5, 0, false),
            bit(9, 6, 0, false),
        ];
        let payload = payload_of(&bits);
        let map = open_payload(&payload).unwrap();
        let id = |x: i32, y: i32, z: i32| square_id(&map, x, y, z);
        assert_eq!(
            [id(70, 5, 0), id(9, 6, 0), id(300, 5, 1), id(200, 5, 0)],
            [3, 4, 5, 6]
        );
    }

    #[test]
    fn queries_read_edges_and_quirks() {
        let payload = payload_of(&[bit(3, 3, 0, true), bit(7, 7, 2, false)]);
        let map = open_payload(&payload).unwrap();
        // tile (3,3): east shut; (4,3) has its west shut
        assert_eq!(
            [
                map.e(3, 3, 0),
                map.w(4, 3, 0),
                map.e(2, 3, 0),
                map.n(3, 3, 0)
            ],
            [0, 0, 1, 1]
        );
        // diagonals need all four edges around the corner
        assert_eq!(
            [
                map.ne(3, 3, 0),
                map.ne(2, 2, 0),
                map.se(4, 4, 0),
                map.nw(4, 2, 0)
            ],
            [0, 1, 1, 0]
        );
        // outside: x, y or plane out of range answer 0, whatever lies beyond; y has no upper limit
        assert_eq!(
            [
                map.n(-1, 0, 0),
                map.n(8192u16 as i16, 0, 0),
                map.n(0, -1, 0),
                map.n(0, 0, 4)
            ],
            [0, 0, 0, 0]
        );
        assert_eq!(map.n(0, 32767, 0), 1);
        // a tile just past the east edge reaches back to x 8191 through its west edge
        assert!(map.walkable_xyz(8192u16 as i16, 100, 0));
        assert_eq!(map.all(8192u16 as i16, 100, 0), 8);
        assert!(!map.walkable_xyz(8200u16 as i16, 100, 0));
        // a short that wraps is a different tile, a plane is a byte
        assert_eq!(
            tiles_of(&[65536 + 3, 3, 256 + 2, 40000, 3, -255]),
            [(3, 3, 2), (-25536, 3, 1)]
        );
        // the table of a square decides over the edges around a tile: a corner of a shut tile
        assert_eq!(map.all(7, 7, 2), map.computed_all(7, 7, 2));
        assert!(map.walkable_xyz(7, 7, 2));
        // slots past the index are open: plane 3, east edges of high rows
        assert_eq!(map.e(100, 20000, 3), 1);
    }

    #[test]
    fn packed_queries_match_the_scalar_ones() {
        let payload = payload_of(&[
            bit(3, 3, 0, true),
            bit(3, 4, 0, false),
            bit(20, 20, 1, false),
        ]);
        let map = open_payload(&payload).unwrap();
        let tiles = [
            (3i16, 3i16, 0i8),
            (4, 3, 0),
            (3, 4, 0),
            (20, 20, 1),
            (20, 21, 1),
            (16383, 32767, 7),
            (0, 0, 0),
        ];
        let packed: Vec<i32> = tiles
            .iter()
            .map(|&(x, y, z)| i32::from(x) | (i32::from(y) << 14) | (i32::from(z) << 29))
            .collect();
        let (mut all, mut walkable) = (vec![9], vec![true]);
        map.all_batch(&packed, &mut all);
        map.walkable_batch(&packed, &mut walkable);
        assert_eq!(all, tiles.map(|(x, y, z)| map.all(x, y, z)));
        assert_eq!(walkable, tiles.map(|(x, y, z)| map.walkable_xyz(x, y, z)));
        assert_eq!(unpack(packed[5]), (16383, 32767, 7));
    }

    #[test]
    fn nearest_walkable_prefers_the_closer_ring_and_the_first_tie() {
        // A shut pillar at (5,5): every edge around it shut.
        let bits = [
            bit(5, 5, 0, false),
            bit(5, 5, 0, true),
            bit(5, 4, 0, false),
            bit(4, 5, 0, true),
        ];
        let payload = payload_of(&bits);
        let map = open_payload(&payload).unwrap();
        assert!(!map.walkable_xyz(5, 5, 0));
        // four neighbours at distance 1: the scan goes x then y, so the west one comes first
        assert_eq!(map.nearest_walkable_euclidean(5, 5, 0, 3), Some((4, 5)));
        assert_eq!(map.nearest_walkable_euclidean(5, 5, 0, 0), None);
        assert_eq!(map.nearest_walkable_euclidean(5, 5, 0, -4), None);
        assert_eq!(map.nearest_walkable_euclidean(9, 9, 0, 3), Some((9, 9)));
        // outside the map the rings reach in: from x = -5 the nearest walkable tile is (0, 100)
        assert_eq!(
            map.nearest_walkable_euclidean(-5, 100, 0, 10),
            Some((0, 100))
        );
        assert_eq!(map.nearest_walkable_euclidean(-5, 100, 0, 4), None);
        // a plane that does not exist has no walkable tile, rings or not
        assert_eq!(map.nearest_walkable_euclidean(3, 3, 4, 5), None);
    }

    #[test]
    fn bit_set_refusals_are_the_ones_of_java() {
        let words = |idx: i32, w: usize, bits: u64| {
            let mut out = vcol(&[]);
            out[5..9].copy_from_slice(&1i32.to_be_bytes());
            out.extend_from_slice(&idx.to_be_bytes());
            for k in 0..512 {
                out.extend_from_slice(&(if k == w { bits } else { 0 }).to_be_bytes());
            }
            build_payload(&gzip(&out))
        };
        assert_eq!(
            words(-1, 0, 1 << 3).unwrap_err(),
            "java.lang.IndexOutOfBoundsException: i=-32765"
        );
        assert_eq!(
            words(65535, 511, 1 << 63).unwrap_err(),
            "java.lang.IndexOutOfBoundsException: i=2147483647"
        );
        assert_eq!(
            words(65536, 0, 1).unwrap_err(),
            "java.lang.IndexOutOfBoundsException: i=-2147483648"
        );
        assert!(
            words(-1, 0, 0).is_ok(),
            "a negative page without a bit sets nothing"
        );
        assert!(words(65535, 510, 1 << 62).is_ok());
        // an index above 2^17 wraps in the 32-bit shift onto page 0
        assert_eq!(
            words(0x20000, 1, 1 << 5).unwrap(),
            words(0, 1, 1 << 5).unwrap()
        );
        // the table of a square at the top of the map reads index 2^31 - 1 itself
        let top = build_payload(&gzip(&vcol(&[bit(8130, 32710, 3, false)])));
        assert_eq!(
            top.unwrap_err(),
            "java.lang.IndexOutOfBoundsException: i=2147483647"
        );
    }

    #[test]
    fn the_row_past_the_last_aliases_the_next_plane() {
        // The east bit at (5, 0) of plane 1 is the east bit at y 32768 of plane 0, which the table of the square
        // of (5, 32767) reads for the north east corner; the computed answer has no such row.
        let (with, without) = (
            payload_of(&[bit(5, 32760, 0, false), bit(5, 0, 1, true)]),
            payload_of(&[bit(5, 32760, 0, false)]),
        );
        let (with, without) = (
            open_payload(&with).unwrap(),
            open_payload(&without).unwrap(),
        );
        assert_eq!((with.all(5, 32767, 0), without.all(5, 32767, 0)), (-5, -1));
        assert_eq!(with.computed_all(5, 32767, 0), -6);
        assert_eq!(without.computed_all(5, 32767, 0), -6);
    }

    #[test]
    fn vcol_errors_are_the_ones_of_java() {
        let err = |content: &[u8]| build_payload(&gzip(content)).unwrap_err();
        let mut bad = vcol(&[]);
        bad[..4].copy_from_slice(&0x1234i32.to_be_bytes());
        assert_eq!(
            err(&bad),
            "java.io.IOException: Not a collision map (bad magic: 0x1234)"
        );
        let mut other = vcol(&[]);
        other[4] = 2;
        assert_eq!(
            err(&other),
            "java.io.IOException: Unsupported collision map version: 2"
        );
        let full = vcol(&[bit(0, 0, 0, false)]);
        for cut in [0, 3, 4, 8, 12, 100] {
            assert_eq!(err(&full[..cut]), "java.io.EOFException", "cut at {cut}");
        }
        // pages promised and not there; a negative count reads none; more pages than promised are left alone
        let mut count = full.clone();
        count[5..9].copy_from_slice(&5i32.to_be_bytes());
        assert_eq!(err(&count), "java.io.EOFException");
        count[5..9].copy_from_slice(&(-1i32).to_be_bytes());
        assert_eq!(word_at(&build_payload(&gzip(&count)).unwrap(), 0), 0);
        count[5..9].copy_from_slice(&0i32.to_be_bytes());
        assert_eq!(word_at(&build_payload(&gzip(&count)).unwrap(), 0), 0);
    }

    #[test]
    fn gzip_layer_follows_gzip_input_stream() {
        let content = vcol(&[bit(0, 0, 0, false), bit(100, 100, 0, false)]);
        let good = build_payload(&gzip(&content)).unwrap();
        let err = |gz: &[u8]| build_payload(gz).unwrap_err();
        assert_eq!(err(b""), "java.io.EOFException");
        assert_eq!(err(&[0x1F]), "java.io.EOFException");
        assert_eq!(
            err(b"hello"),
            "java.util.zip.ZipException: Not in GZIP format"
        );
        let mut method = gzip(&content);
        method[2] = 7;
        assert_eq!(
            err(&method),
            "java.util.zip.ZipException: Unsupported compression method"
        );
        // the deflate data ends early
        let whole = gzip(&content);
        assert_eq!(
            err(&whole[..40]),
            "java.io.EOFException: Unexpected end of ZLIB input stream"
        );
        // a wrong trailer is not noticed while the content is complete, and is when a read goes past it
        assert_eq!(
            build_payload(&gzip_with(&content, 0xDEADBEEF, 12345)).unwrap(),
            good
        );
        let short = &content[..content.len() - 8];
        assert_eq!(
            err(&gzip_with(short, 1, short.len() as u32)),
            "java.util.zip.ZipException: Corrupt GZIP trailer"
        );
        assert_eq!(
            err(&gzip_with(short, crc(short), 3)),
            "java.util.zip.ZipException: Corrupt GZIP trailer"
        );
        assert_eq!(err(&gzip(short)), "java.io.EOFException");
        let mut cut = gzip(short);
        cut.truncate(cut.len() - 5);
        assert_eq!(err(&cut), "java.io.EOFException");
        // header fields: extra, name, comment and a header CRC
        let mut flags = vec![
            0x1F,
            0x8B,
            8,
            FEXTRA | FNAME | FCOMMENT | FHCRC,
            0,
            0,
            0,
            0,
            0,
            255,
        ];
        flags.extend_from_slice(&[2, 0, b'x', b'y']);
        flags.extend_from_slice(b"name\0comment\0");
        flags.extend_from_slice(&((crc(&flags) & 0xFFFF) as u16).to_le_bytes());
        flags.extend_from_slice(&gzip(&content)[10..]);
        assert_eq!(build_payload(&flags).unwrap(), good);
        let at = flags.len() - gzip(&content)[10..].len() - 2;
        flags[at] ^= 1;
        assert_eq!(
            err(&flags),
            "java.util.zip.ZipException: Corrupt GZIP header"
        );
    }

    #[test]
    fn members_concatenate_and_garbage_ends_the_stream() {
        let content = vcol(&[bit(0, 0, 0, false), bit(100, 100, 0, false)]);
        let good = build_payload(&gzip(&content)).unwrap();
        let mut two = gzip(&content[..20]);
        two.extend_from_slice(&gzip(&content[20..]));
        assert_eq!(build_payload(&two).unwrap(), good);
        let mut garbage = gzip(&content);
        garbage.extend_from_slice(b"garbage after the member, long enough to be probed");
        assert_eq!(build_payload(&garbage).unwrap(), good);
        let short = &content[..content.len() - 1];
        let mut tail = gzip(short);
        tail.extend_from_slice(b"garbage");
        assert_eq!(build_payload(&tail).unwrap_err(), "java.io.EOFException");
    }

    #[test]
    fn open_payload_refuses_what_it_cannot_map() {
        let payload = payload_of(&[bit(0, 0, 0, false)]);
        assert!(open_payload(&payload).is_ok());
        assert!(open_payload(&payload[..payload.len() - 1]).is_err());
        assert!(open_payload(&payload[..15]).is_err());
        let mut negative = payload.clone();
        negative[0..4].copy_from_slice(&(-1i32).to_le_bytes());
        assert!(open_payload(&negative).is_err());
        // The ids of the index and the squares are not scanned at open: one that names a block or a table the
        // payload does not hold reads as an open edge and as no way out, where the real ones read blocked and 16.
        let mut bad = payload;
        bad[16..20].copy_from_slice(&9i32.to_le_bytes());
        let squares_at = 16 + 8 + BLOCK_WORDS * 8;
        bad[squares_at..squares_at + 4].copy_from_slice(&4i32.to_le_bytes());
        let map = open_payload(&bad).unwrap();
        assert_eq!((map.n(0, 0, 0), map.all(0, 0, 0)), (1, 0));
    }

    #[test]
    fn a_map_reads_its_own_slice_whatever_surrounds_it() {
        // Walls (tables), edges in two slots and a shut square, in a buffer with a prefix that puts every int and
        // long off its natural alignment and a tail that is not part of the payload.
        let mut bits = vec![
            bit(2050, 0, 0, false),
            bit(2050, 1, 0, false),
            bit(70, 70, 1, true),
        ];
        bits.extend((64..128).flat_map(|y| [bit(138, y, 0, true), bit(202, y, 0, true)]));
        let payload = payload_of(&bits);
        let mut buffer = vec![0xA5; 3];
        buffer.extend_from_slice(&payload);
        buffer.extend_from_slice(&[0xFF; 100]);
        let inner = open_payload(&buffer[3..3 + payload.len()]).unwrap();
        let alone = open_payload(&payload).unwrap();
        for (x, y, z) in [
            (137, 64, 0),
            (138, 100, 0),
            (139, 127, 0),
            (201, 63, 0),
            (202, 90, 0),
            (203, 128, 0),
        ]
        .into_iter()
        .chain([
            (2049, 0, 0),
            (2050, 0, 0),
            (2050, 1, 0),
            (2051, 1, 0),
            (70, 70, 1),
            (71, 70, 1),
            (70, 71, 1),
        ])
        .chain([(0, 0, 0), (8191, 0, 3), (5, 40000u16 as i16, 2)])
        {
            let probe = |map: &CollisionMap<'_>| {
                [
                    map.n(x, y, z),
                    map.e(x, y, z),
                    map.all(x, y, z),
                    map.computed_all(x, y, z),
                    i8::from(map.walkable_xyz(x, y, z)),
                ]
            };
            assert_eq!(probe(&inner), probe(&alone), "tile ({x}, {y}, {z})");
        }
        assert_eq!(inner.all(138, 100, 0), alone.all(138, 100, 0));
        assert_ne!(
            alone.all(138, 100, 0),
            alone.all(139, 100, 0),
            "the wall is in the data compared"
        );
    }

    #[test]
    fn java_text_rules() {
        assert_eq!(
            quote("a\"b\\c\n\u{7f}é😀"),
            "\"a\\\"b\\\\c\\u000a\\u007f\\u00e9\\ud83d\\ude00\""
        );
        assert_eq!(java_base64_decode("AAEC").unwrap(), [0, 1, 2]);
        assert_eq!(java_base64_decode("AAE=").unwrap(), [0, 1]);
        assert_eq!(java_base64_decode("AAE").unwrap(), [0, 1]);
        assert_eq!(java_base64_decode("").unwrap(), Vec::<u8>::new());
        for bad in ["A", "AAAA=", "AA=", "A===", "!!!!", "AA==AA"] {
            assert!(java_base64_decode(bad).is_none(), "{bad}");
        }
        assert_eq!(
            probe_file("x".into(), vec![1, 2]).unwrap(),
            "{\"invalidInput\":\"xyz\"}"
        );
        assert_eq!(
            probe_bytes("!".into(), vec![]).unwrap(),
            "{\"invalidInput\":\"base64\"}"
        );
    }

    #[test]
    fn seam_json_has_the_seams_shape() {
        let json = probe_bytes(String::new(), vec![0, 0, 0]).unwrap();
        assert_eq!(
            json,
            "{\"error\":\"java.io.EOFException\",\"slots\":0,\"blockCount\":0,\"tableCount\":0,\"payloadSha256\":null,\"payloadSize\":0,\"results\":[]}"
        );
        let gz = gzip(&vcol(&[bit(0, 0, 0, false)]));
        let encoded: String = {
            const ALPHABET: &[u8] =
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut out = String::new();
            for chunk in gz.chunks(3) {
                let n = chunk.iter().fold(0u32, |n, &b| (n << 8) | u32::from(b))
                    << (8 * (3 - chunk.len()));
                for k in 0..=chunk.len() {
                    out.push(char::from(ALPHABET[((n >> (18 - 6 * k)) & 63) as usize]));
                }
                out.push_str(&"=".repeat(3 - chunk.len()));
            }
            out
        };
        let json = probe_bytes(encoded, vec![0, 0, 0, 5, 5, 0]).unwrap();
        let payload = payload_of(&[bit(0, 0, 0, false)]);
        assert!(json.starts_with(
            "{\"error\":null,\"slots\":1,\"blockCount\":1,\"tableCount\":1,\"payloadSha256\":\""
        ));
        assert!(json.contains(&format!("\"payloadSize\":{},\"results\":[{{\"x\":0,\"y\":0,\"z\":0,\"all\":16,\"walkable\":true,", payload.len())));
        assert!(json.ends_with("\"computedAll\":16},{\"x\":5,\"y\":5,\"z\":0,\"all\":-1,\"walkable\":true,\"n\":1,\"e\":1,\"s\":1,\"w\":1,\"ne\":1,\"nw\":1,\"se\":1,\"sw\":1,\"computedAll\":-1}]}"));
    }
}

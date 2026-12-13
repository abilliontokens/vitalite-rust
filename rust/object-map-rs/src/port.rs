//! The Rust port of the object map: `ObjectMap` and the read side of `VarInt`
//! (`api/src/main/java/com/tonic/services/pathfinder/objects/`), behind
//! `api/src/main/java/com/tonic/seams/ObjectMapSeam.java`.
//!
//! Production entry points:
//!
//! - [`build_payload`] (and [`try_build_payload`], which names the Java exception) decodes a saved object
//!   map (`objects.dat`, version 2) into the format-1 payload the shared file holds behind its 8-byte header;
//! - [`try_open_payload`] reads that payload into an [`ObjectMap`], whose queries are the Java class's
//!   `getObjects`, `hasObjects`, `size` and `getVersion`. Building, opening, and `get_objects` on a payload
//!   whose tables disagree fail with the exception Java throws, its class and its message ([`JavaError`]).
//!
//! The rest is the seam: [`probe_file`] and [`probe_bytes`] build a payload from a saved object map, and
//! [`open_payload`] takes one as it is; all three open it and answer for every tile asked, as the compact
//! JSON `ObjectMapSeam` writes.
//!
//! Where it differs from Java, nothing recorded can see it: [`ObjectMap`] borrows the payload and reads each
//! int from its little-endian bytes when a query asks for it, as Java's buffers view the mapped file, so
//! opening it copies and scans nothing and the payload may lie at any address; room is reserved for the
//! entries the input can hold, not for the count it claims (a file that claims ten million entries and ends
//! gives the same `EOFException`, without two 40 MB arrays first); and a `get_objects` whose offsets ask for
//! a list that fits the VM but not the heap goes on to read the ids they name, where Java throws
//! `OutOfMemoryError: Java heap space` or not, as its heap allows.

#![forbid(unsafe_code)]

use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::fmt::{self, Write as _};

/// `ObjectMap.FORMAT`: the layout version of the shared file that holds [`build_payload`]'s output.
pub const FORMAT: i32 = 1;
/// The only version of a saved object map that [`build_payload`] reads.
pub const SOURCE_VERSION: i32 = 2;
/// Bytes of the four-int header of a payload: version, tiles, tiles with extras, extra ids.
pub const HEADER_LEN: usize = 16;
/// `ObjectMap.NO_OBJECT`: the first id of a tile that lists no object.
pub const NO_OBJECT: i32 = -1;
const MAX_ENTRIES: i32 = 10_000_000;
const MAX_OBJECTS: i32 = 1000;

// ───────────────────────────────── the exception ─────────────────────────────────

/// A Java exception as the original throws it: what building a payload, opening it and asking it for a
/// tile's objects fail with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JavaError {
    /// The dotted class name, such as `java.lang.IllegalArgumentException`.
    pub class: &'static str,
    /// The exception's `getMessage()`; `None` for a null message.
    pub message: Option<String>,
}

impl JavaError {
    /// `java.io.EOFException`: the data ended inside a value. It has no message.
    pub fn eof() -> Self {
        thrown("java.io.EOFException", None)
    }

    /// `java.io.IOException` with its message.
    pub fn io(message: impl Into<String>) -> Self {
        thrown("java.io.IOException", Some(message.into()))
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
    /// The message, or the class name for an exception without one, as the seam gives an exception as text.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message().unwrap_or(self.class))
    }
}

fn thrown(class: &'static str, message: Option<String>) -> JavaError {
    JavaError { class, message }
}

// ───────────────────────────────── building the payload ─────────────────────────────────

/// What `DataInputStream` over the saved object map reads (big-endian ints, `VarInt`'s LEB128 values) from
/// the bytes that are left.
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn byte(&mut self) -> Result<u8, JavaError> {
        let (&byte, rest) = self.0.split_first().ok_or_else(JavaError::eof)?;
        self.0 = rest;
        Ok(byte)
    }

    /// `DataInputStream.readInt`.
    fn int(&mut self) -> Result<i32, JavaError> {
        let (bytes, rest) = self.0.split_first_chunk::<4>().ok_or_else(JavaError::eof)?;
        self.0 = rest;
        Ok(i32::from_be_bytes(*bytes))
    }

    /// `VarInt.readVarLong`: seven bits a byte, low group first; a continuation bit still set after the
    /// tenth byte is an error.
    fn var_long(&mut self) -> Result<i64, JavaError> {
        let (mut result, mut shift) = (0i64, 0u32);
        loop {
            let byte = self.byte()?;
            result |= i64::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return Ok(result);
            }
            shift += 7;
            if shift >= 64 {
                return Err(JavaError::io("VarLong too long"));
            }
        }
    }

    /// `VarInt.readVarInt`: the long cut to its low 32 bits, so a longer varint wraps rather than fails.
    fn var_int(&mut self) -> Result<i32, JavaError> {
        self.var_long().map(|value| value as i32)
    }
}

/// `ObjectMap.write`: decodes a saved object map into the payload of the shared file: the version, the
/// number of tiles, of tiles with more than one object and of their further ids, then the packed
/// coordinates, the first ids, the tiles with extras, their offsets into the extra ids, and the extra ids,
/// all little-endian ints. Bytes after the last entry are ignored.
pub fn try_build_payload(objects_dat: &[u8]) -> Result<Vec<u8>, JavaError> {
    let mut input = Reader(objects_dat);
    let invalid = |message: String| Err(JavaError::io(message));
    let version = input.int()?;
    if version != SOURCE_VERSION {
        return invalid(format!("Unsupported compressed format version: {version}"));
    }
    let entry_count = input.var_int()?;
    if !(0..=MAX_ENTRIES).contains(&entry_count) {
        return invalid(format!("Invalid entry count: {entry_count}"));
    }

    // An entry takes at least two bytes, so an input that is shorter ends before its last entry.
    let room = (entry_count as usize).min(input.0.len() / 2 + 1);
    let (mut coords, mut first) = (Vec::with_capacity(room), Vec::with_capacity(room));
    let (mut extra_tiles, mut extra_offsets, mut extra_ids) = (Vec::new(), Vec::new(), Vec::new());
    let mut current = 0i64;
    for i in 0..entry_count {
        current = current.wrapping_add(input.var_long()?);
        if !(0..=i64::from(i32::MAX)).contains(&current) {
            return invalid(format!("Invalid coordinate at entry {i}: {current}"));
        }
        coords.push(current as i32);

        let object_count = input.var_int()?;
        if !(0..=MAX_OBJECTS).contains(&object_count) {
            return invalid(format!("Invalid object count at entry {i}: {object_count}"));
        }
        if object_count == 0 {
            first.push(NO_OBJECT);
            continue;
        }
        first.push(input.var_int()?);
        if object_count > 1 {
            extra_tiles.push(i);
            extra_offsets.push(extra_ids.len() as i32);
            for _ in 1..object_count {
                extra_ids.push(input.var_int()?);
            }
        }
    }

    // the counts fit an int: each id takes a byte of the input, which would have to run past 2 GiB
    let (tiles, ids) = (extra_tiles.len() as i32, extra_ids.len() as i32);
    let header = [version, entry_count, tiles, ids];
    let sections = [&coords, &first, &extra_tiles, &extra_offsets, &extra_ids];
    let mut payload =
        Vec::with_capacity(HEADER_LEN + 4 * sections.iter().map(|s| s.len()).sum::<usize>());
    for value in header.iter().chain(sections.into_iter().flatten()) {
        payload.extend_from_slice(&value.to_le_bytes());
    }
    Ok(payload)
}

/// [`try_build_payload`] with the exception as its text: the message, or the class name when the exception
/// has none (a file that ends inside a value).
pub fn build_payload(objects_dat: &[u8]) -> Result<Vec<u8>, String> {
    try_build_payload(objects_dat).map_err(|error| error.to_string())
}

// ───────────────────────────────── the map ─────────────────────────────────

// The classes `ByteBuffer`, `Buffer` and `ArrayList` throw with.
const IAE: &str = "java.lang.IllegalArgumentException";
const IOOBE: &str = "java.lang.IndexOutOfBoundsException";
const OOM: &str = "java.lang.OutOfMemoryError";
/// The longest `Object[]` HotSpot allocates: `new ArrayList<>(n)` for more is an `OutOfMemoryError` whatever the
/// heap.
const MAX_ARRAY_LENGTH: i32 = i32::MAX - 2;

/// A section of the payload: little-endian ints, each read from its four bytes when asked for, so the payload
/// may lie at any address and nothing is copied.
#[derive(Clone, Copy, Default)]
struct Ints<'a>(&'a [u8]);

impl Ints<'_> {
    fn len(&self) -> usize {
        self.0.len() / 4
    }

    fn get(&self, index: usize) -> Option<i32> {
        let chunk = self.0.get(index.checked_mul(4)?..)?.first_chunk::<4>()?;
        Some(i32::from_le_bytes(*chunk))
    }

    /// `IntBuffer.get(index)` of the view: the int, or the `IndexOutOfBoundsException`. Its message is not
    /// reproduced: JDK 11 gives it the bare index in C1-compiled code and none in the interpreter and in C2, so
    /// the original's message is not a stable fact.
    fn at(&self, index: i32) -> Result<i32, JavaError> {
        let found = usize::try_from(index).ok().and_then(|i| self.get(i));
        found.ok_or_else(|| thrown(IOOBE, None))
    }
}

impl fmt::Debug for Ints<'_> {
    /// The count, not the ints, which run to tens of megabytes.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ints", self.len())
    }
}

/// The object ids at each world tile: each tile keeps its first id beside its packed coordinate, and the few
/// tiles with more than one keep the rest in an overflow table. The map borrows the payload it reads and
/// holds no copy of it, so over a mapped file a query touches only the pages it visits.
#[derive(Clone, Copy, Debug, Default)]
pub struct ObjectMap<'a> {
    version: i32,
    coords: Ints<'a>,
    first: Ints<'a>,
    extra_tiles: Ints<'a>,
    extra_offsets: Ints<'a>,
    extra_ids: Ints<'a>,
}

/// `SharedMapFile.slice(data, offset, length)` over a buffer that is all of `data`, as the constructor calls
/// it: the part as an int view, or the `IllegalArgumentException` that `Buffer.limit` or `Buffer.position`
/// throws for it. The sum wraps as a Java int does. (`offset` is never negative here: it starts at the
/// header's 16 and only ever becomes a limit that passed.)
fn slice(data: &[u8], offset: i32, length: i32) -> Result<Ints<'_>, JavaError> {
    let capacity = i32::try_from(data.len()).unwrap_or(i32::MAX);
    let limit = offset.wrapping_add(length);
    let message = if limit > capacity {
        format!("newLimit > capacity: ({limit} > {capacity})")
    } else if limit < 0 {
        format!("newLimit < 0: ({limit} < 0)")
    } else if offset > limit {
        format!("newPosition > limit: ({offset} > {limit})")
    } else {
        let part = data.get(offset as usize..limit as usize);
        return Ok(Ints(part.unwrap_or_default()));
    };
    Err(thrown(IAE, Some(message)))
}

/// `ObjectMap(ByteBuffer)`: reads a payload, throwing what the constructor throws for one that its header
/// does not fit: an `IndexOutOfBoundsException` with no message when it is shorter than the four counts, and
/// an `IllegalArgumentException` from `Buffer.limit` or `Buffer.position` (`newLimit > capacity: (a > b)`,
/// `newLimit < 0: (n < 0)`, `newPosition > limit: (a > b)`) when a section does not lie inside it. The counts
/// are ints, so one whose byte length wraps past 2^32 opens with the bytes that are left; bytes after the
/// sections are ignored. Only the header is read; the sections are cut out of the payload by their lengths
/// and not looked at.
pub fn try_open_payload(payload: &[u8]) -> Result<ObjectMap<'_>, JavaError> {
    let header = Ints(payload);
    let int = |index| header.get(index).ok_or_else(|| thrown(IOOBE, None));
    let (version, tiles, extras, extra_ids) = (int(0)?, int(1)?, int(2)?, int(3)?);
    let mut at = HEADER_LEN as i32;
    let mut section = |count: i32| {
        let length = count.wrapping_mul(4);
        let part = slice(payload, at, length)?;
        at = at.wrapping_add(length);
        Ok::<_, JavaError>(part)
    };
    Ok(ObjectMap {
        version,
        coords: section(tiles)?,
        first: section(tiles)?,
        extra_tiles: section(extras)?,
        extra_offsets: section(extras)?,
        extra_ids: section(extra_ids)?,
    })
}

/// `ObjectMap.packCoordinate` after its callers' casts to `short`, `short` and `byte`: 13 bits of x, 15 of
/// y and 4 of the plane, so a coordinate outside those ranges lands on the tile it aliases.
fn pack_coordinate(x: i32, y: i32, z: i32) -> i32 {
    let (x, y, z) = (i32::from(x as i16), i32::from(y as i16), i32::from(z as i8));
    (x & 8191) | ((y & 32767) << 13) | ((z & 15) << 28)
}

/// `ObjectMap.binarySearch`, loop for loop: with duplicate keys it lands on the one the halving meets first.
fn binary_search(values: &Ints<'_>, key: i32) -> Option<usize> {
    let (mut low, mut high) = (0i64, values.len() as i64 - 1);
    while low <= high {
        let mid = (low + high) >> 1;
        match values.get(mid as usize)?.cmp(&key) {
            Ordering::Less => low = mid + 1,
            Ordering::Greater => high = mid - 1,
            Ordering::Equal => return Some(mid as usize),
        }
    }
    None
}

impl ObjectMap<'_> {
    /// `ObjectMap.getVersion`.
    pub fn version(&self) -> i32 {
        self.version
    }

    /// `ObjectMap.size`: the number of tiles the map lists.
    pub fn size(&self) -> i32 {
        self.coords.len() as i32
    }

    /// `ObjectMap.hasObjects`: whether the map lists the tile, even one whose only entry holds no object.
    pub fn has_objects(&self, x: i32, y: i32, z: i32) -> bool {
        binary_search(&self.coords, pack_coordinate(x, y, z)).is_some()
    }

    /// `ObjectMap.getObjects`: the object ids on the tile; empty when the map does not list it and also
    /// when its first id is [`NO_OBJECT`], whatever else the tile holds. On a payload whose tables disagree
    /// it throws what Java throws: `IllegalArgumentException: Illegal Capacity: n` when a tile's further ids
    /// run backwards by more than one, `OutOfMemoryError: Requested array size exceeds VM limit` when they
    /// ask for more than a list can hold, and an `IndexOutOfBoundsException` (no message, see [`Ints::at`])
    /// when they leave the extra ids.
    pub fn get_objects(&self, x: i32, y: i32, z: i32) -> Result<Vec<i32>, JavaError> {
        let Some(tile) = binary_search(&self.coords, pack_coordinate(x, y, z)) else {
            return Ok(Vec::new());
        };
        let tile = tile as i32;
        let first = self.first.at(tile)?;
        if first == NO_OBJECT {
            return Ok(Vec::new());
        }
        let Some(extra) = binary_search(&self.extra_tiles, tile) else {
            return Ok(vec![first]);
        };
        let start = self.extra_offsets.at(extra as i32)?;
        let total = self.extra_ids.len() as i32;
        let end = self.extra_offsets.get(extra + 1).unwrap_or(total);
        // `new ArrayList<>(1 + end - start)`
        let capacity = 1i32.wrapping_add(end).wrapping_sub(start);
        if capacity < 0 {
            return Err(thrown(IAE, Some(format!("Illegal Capacity: {capacity}"))));
        }
        if capacity > MAX_ARRAY_LENGTH {
            let message = "Requested array size exceeds VM limit";
            return Err(thrown(OOM, Some(message.into())));
        }
        let mut ids = vec![first];
        for i in start..end {
            ids.push(self.extra_ids.at(i)?);
        }
        Ok(ids)
    }
}

// ───────────────────────────────── the seam ─────────────────────────────────

/// What `Walker.class.getResourceAsStream` answers for the one resource the seam serves: the saved object map
/// bundled with the walker. The host leaves the copy out (the `fixtures` feature is off for it).
#[cfg(feature = "fixtures")]
static BUNDLED: Option<&[u8]> = Some(include_bytes!("../fixtures/objects.dat"));
#[cfg(not(feature = "fixtures"))]
static BUNDLED: Option<&[u8]> = None;

/// The answer for input the seam refuses: `{"invalidInput":"<what>"}`.
fn invalid_input(what: &str) -> String {
    format!("{{\"invalidInput\":\"{what}\"}}")
}

/// `SeamJson.escapeString`: quotes and backslashes escaped, everything outside printable ASCII as `\uXXXX`
/// per UTF-16 code unit.
fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            ' '..='~' => out.push(c),
            _ => c.encode_utf16(&mut [0u16; 2]).iter().for_each(|unit| {
                let _ = write!(out, "\\u{unit:04x}");
            }),
        }
    }
    out.push('"');
    out
}

fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `Base64.getDecoder().decode(String)`: the standard alphabet, padding optional but exact when present,
/// anything outside the alphabet, a lone last character or a misplaced `=` refused, unused trailing bits
/// ignored. The text reaches the decoder as ISO-8859-1, so every non-ASCII character is refused either way.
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
                // padding closes a unit that has two or three characters, and then only as its last ones
                if shift == 18 || (shift == 6 && src.get(sp) != Some(&b'=')) {
                    return None;
                }
                sp += usize::from(shift == 6);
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

/// The seam's answer: the JSON a map's answers make or, when the original throws, its exception and nothing
/// else.
fn answer(result: Result<String, JavaError>) -> String {
    result.unwrap_or_else(|error| {
        let message = error.message().map_or("null".to_string(), json_string);
        format!(
            "{{\"error\":{{\"class\":{},\"message\":{message}}},\"version\":-1,\"size\":-1,\"payloadSha256\":null,\"results\":[]}}",
            json_string(error.java_class())
        )
    })
}

/// The map a payload makes and what it says of the tiles asked about, three ints each: its version and size,
/// the payload's digest and every tile's answer; or the exception that opening it, or the first tile whose
/// answer throws, ends in.
fn render(payload: &[u8], xyz: &[i64]) -> Result<String, JavaError> {
    let map = try_open_payload(payload)?;
    let mut out = String::with_capacity(160 + xyz.len() / 3 * 48);
    let _ = write!(
        out,
        "{{\"error\":null,\"version\":{},\"size\":{},\"payloadSha256\":\"{}\",\"results\":[",
        map.version(),
        map.size(),
        sha256_hex(payload)
    );
    for (i, &[x, y, z]) in xyz.as_chunks::<3>().0.iter().enumerate() {
        let (x, y, z) = (x as i32, y as i32, z as i32);
        let _ = write!(
            out,
            "{}{{\"x\":{x},\"y\":{y},\"z\":{z},\"has\":{},\"ids\":[",
            if i > 0 { "," } else { "" },
            map.has_objects(x, y, z)
        );
        for (j, id) in map.get_objects(x, y, z)?.iter().enumerate() {
            let _ = write!(out, "{}{id}", if j > 0 { "," } else { "" });
        }
        out.push_str("]}");
    }
    out.push_str("]}");
    Ok(out)
}

/// The seam's answer for a saved object map (`None` when the resource is missing) and the tiles to ask about.
fn probe(objects_dat: Option<&[u8]>, xyz: &[i64]) -> String {
    let missing = || JavaError::io("Missing walker resource objects.dat");
    let payload = objects_dat.ok_or_else(missing).and_then(try_build_payload);
    answer(payload.and_then(|payload| render(&payload, xyz)))
}

/// Port of `probeFile` (`api/src/main/java/com/tonic/seams/ObjectMapSeam.java`). Only the walker resource
/// `objects.dat` exists; any other name is a missing resource.
pub fn probe_file(resource_name: String, xyz_flat: Vec<i64>) -> Result<String, String> {
    if !xyz_flat.len().is_multiple_of(3) {
        return Ok(invalid_input("xyz"));
    }
    let resource = (resource_name == "objects.dat")
        .then(|| BUNDLED.ok_or("probeFile needs the `fixtures` feature and fixtures/objects.dat"))
        .transpose()?;
    Ok(probe(resource, &xyz_flat))
}

/// Port of `probeBytes` (`api/src/main/java/com/tonic/seams/ObjectMapSeam.java`): `xyz` is refused first.
pub fn probe_bytes(dat_base64: String, xyz_flat: Vec<i64>) -> Result<String, String> {
    Ok(
        match (xyz_flat.len() % 3, java_base64_decode(&dat_base64)) {
            (0, Some(dat)) => probe(Some(&dat), &xyz_flat),
            (0, None) => invalid_input("base64"),
            _ => invalid_input("xyz"),
        },
    )
}

/// Port of `openPayload` (`api/src/main/java/com/tonic/seams/ObjectMapSeam.java`): `probe_bytes` for a
/// payload as the shared file holds it, opened as it is; its digest is over the decoded bytes.
pub fn open_payload(payload_base64: String, xyz_flat: Vec<i64>) -> Result<String, String> {
    Ok(
        match (xyz_flat.len() % 3, java_base64_decode(&payload_base64)) {
            (0, Some(payload)) => answer(render(&payload, &xyz_flat)),
            (0, None) => invalid_input("base64"),
            _ => invalid_input("xyz"),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// `VarInt.writeVarLong`.
    fn var_long(value: i64) -> Vec<u8> {
        let (mut rest, mut out) = (value as u64, Vec::new());
        while rest & !0x7F != 0 {
            out.push((rest & 0x7F) as u8 | 0x80);
            rest >>= 7;
        }
        out.push(rest as u8);
        out
    }

    /// `VarInt.writeVarInt`: the unsigned 32 bits of the int.
    fn var_int(value: i32) -> Vec<u8> {
        var_long(i64::from(value as u32))
    }

    fn entry(delta: i64, ids: &[i32]) -> Vec<u8> {
        let mut out = [var_long(delta), var_int(ids.len() as i32)].concat();
        out.extend(ids.iter().flat_map(|&id| var_int(id)));
        out
    }

    /// A version 2 saved object map: its encoded entry count, then its entries.
    fn saved(count: &[u8], entries: &[Vec<u8>]) -> Vec<u8> {
        [&2i32.to_be_bytes()[..], count, &entries.concat()].concat()
    }

    /// A saved object map of entries with one id each, at these deltas.
    fn deltas(deltas: &[i64]) -> Vec<u8> {
        let entries: Vec<_> = deltas.iter().map(|&delta| entry(delta, &[1])).collect();
        saved(&var_int(entries.len() as i32), &entries)
    }

    /// A saved object map of one tile at coordinate 5, with these encoded count and ids.
    fn one(count: &[u8], ids: &[u8]) -> Vec<u8> {
        let tile = [var_long(5), count.to_vec(), ids.to_vec()].concat();
        saved(&var_int(1), &[tile])
    }

    type Xyz = (i32, i32, i32);
    type Tile<'a> = (Xyz, &'a [i32]);

    /// The tiles, in the order given, as a saved object map.
    fn saved_tiles(tiles: &[Tile]) -> Vec<u8> {
        let mut previous = 0;
        let entries: Vec<_> = tiles
            .iter()
            .map(|&((x, y, z), ids)| {
                let packed = i64::from(pack_coordinate(x, y, z));
                entry(packed - std::mem::replace(&mut previous, packed), ids)
            })
            .collect();
        saved(&var_int(entries.len() as i32), &entries)
    }

    /// The payload of a saved object map.
    fn built(data: &[u8]) -> Vec<u8> {
        build_payload(data).unwrap()
    }

    /// The payload of these tiles, in the order given.
    fn payload_of(tiles: &[Tile]) -> Vec<u8> {
        built(&saved_tiles(tiles))
    }

    fn failure(data: &[u8]) -> JavaError {
        try_build_payload(data).unwrap_err()
    }

    /// The ints as little-endian bytes: a payload, or a section of one.
    fn le(values: &[i32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect()
    }

    fn open(payload: &[u8]) -> ObjectMap<'_> {
        try_open_payload(payload).unwrap()
    }

    #[test]
    fn var_long_reads_seven_bits_a_byte_and_gives_up_after_ten() {
        let read = |bytes: &[u8]| Reader(bytes).var_long();
        let ten = |first: u8, last: u8| [&[first; 9][..], &[last]].concat();
        assert_eq!(read(&[0x00]), Ok(0));
        assert_eq!(read(&[0x80, 0x01]), Ok(128));
        assert_eq!(read(&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]), Ok(0xFFFF_FFFF));
        assert_eq!(read(&ten(0xFF, 0x01)), Ok(-1));
        assert_eq!(read(&ten(0xFF, 0x7F)), Ok(-1)); // one bit of the tenth byte
        assert_eq!(read(&ten(0x80, 0x02)), Ok(0)); // the rest is shifted out
        assert_eq!(read(&[0x80; 10]), Err(JavaError::io("VarLong too long")));
        for ends_early in [&[][..], &[0x80], &[0xFF; 9]] {
            assert_eq!(read(ends_early), Err(JavaError::eof()));
        }
    }

    #[test]
    fn var_int_keeps_the_low_32_bits_of_the_long() {
        let cases = [(0xFFFF_FFFF, -1), (1 << 31, i32::MIN), ((1 << 32) + 5, 5)];
        for (long, int) in cases.into_iter().chain([(1 << 32, 0), (i64::MAX, -1)]) {
            assert_eq!(Reader(&var_long(long)).var_int(), Ok(int), "{long}");
        }
    }

    #[test]
    fn only_version_two_is_read_and_it_is_judged_first() {
        for version in [0, 1, 3, -1, i32::MIN, i32::MAX] {
            let message = format!("Unsupported compressed format version: {version}");
            assert_eq!(failure(&version.to_be_bytes()), JavaError::io(message));
        }
        for short in [&[][..], &[0, 0, 2], &2i32.to_be_bytes()] {
            assert_eq!(failure(short), JavaError::eof());
        }
    }

    #[test]
    fn counts_and_coordinates_keep_the_originals_ranges_and_messages() {
        let max = i64::from(i32::MAX);
        let ids = |n: i32| (0..n).flat_map(var_int).collect::<Vec<u8>>();
        for count in [-1, 10_000_001] {
            let want = JavaError::io(format!("Invalid entry count: {count}"));
            assert_eq!(failure(&saved(&var_int(count), &[])), want);
        }
        let coordinates: [(&[i64], &str); 5] = [
            (&[-1], "0: -1"),
            (&[max, 1], "1: 2147483648"),
            (&[1, -2], "1: -1"),
            (&[max, i64::MAX], "1: -9223372034707292162"), // the sum wraps as a Java long does
            (&[i64::MIN], "0: -9223372036854775808"),
        ];
        for (steps, tail) in coordinates {
            let want = JavaError::io(format!("Invalid coordinate at entry {tail}"));
            assert_eq!(failure(&deltas(steps)), want);
        }
        for count in [1001, -1] {
            let want = JavaError::io(format!("Invalid object count at entry 0: {count}"));
            assert_eq!(failure(&one(&var_int(count), &ids(count.max(0)))), want);
        }

        // ten million entries and a thousand ids are allowed, but then they have to be there
        assert_eq!(failure(&saved(&var_int(10_000_000), &[])), JavaError::eof());
        assert_eq!(failure(&one(&var_int(1000), &ids(999))), JavaError::eof());
        let thousand = one(&var_int(1000), &ids(1000));
        for allowed in [deltas(&[max]), deltas(&[5, -5]), thousand] {
            assert!(try_build_payload(&allowed).is_ok());
        }
        // 2^32 is 0 after the cut to an int, and 2^32 + 2 is 2
        let empty = try_build_payload(&saved(&[0], &[]));
        assert_eq!(try_build_payload(&saved(&var_long(1 << 32), &[])), empty);
        let none = built(&one(&var_long(1 << 32), &[]));
        assert!(open(&none).has_objects(5, 0, 0));
        let two = built(&one(&var_long((1 << 32) + 2), &ids(2)));
        assert_eq!(open(&two).get_objects(5, 0, 0), Ok(vec![0, 1]));
    }

    #[test]
    fn payload_is_the_layout_of_the_shared_file() {
        let data = saved_tiles(&[
            ((3, 0, 0), &[10]),
            ((4, 0, 0), &[]),
            ((5, 0, 0), &[20, 21, 22]),
            ((9, 0, 0), &[30, 31]),
        ]);
        let expected = [
            2, 4, 2, 3, // version, tiles, tiles with more than one object, their further ids
            3, 4, 5, 9, // packed coordinates
            10, -1, 20, 30, // first ids, -1 for a tile without objects
            2, 3, // the tiles with further ids, by entry
            0, 2, // where their ids start in the further ids
            21, 22, 31, // the further ids
        ];
        let bytes = expected.map(i32::to_le_bytes).concat();
        assert_eq!(build_payload(&data), Ok(bytes));
        // bytes after the last entry are ignored; a missing byte ends the build
        let longer = [&data[..], &[0xFF; 20]].concat();
        assert_eq!(build_payload(&longer), build_payload(&data));
        assert_eq!(failure(&data[..data.len() - 1]), JavaError::eof());
        assert_eq!(build_payload(&[]), Err("java.io.EOFException".to_string()));
    }

    #[test]
    fn binary_search_is_the_java_loop() {
        let cases: [(&[i32], i32, Option<usize>); 14] = [
            (&[], 5, None),
            (&[1, 3, 5, 7, 9], 1, Some(0)),
            (&[1, 3, 5, 7, 9], 9, Some(4)),
            (&[1, 3, 5, 7, 9], 4, None),
            (&[1, 3, 5, 7, 9], 10, None),
            (&[i32::MIN, -5, 0, i32::MAX], i32::MAX, Some(3)),
            // with duplicates the first probe that hits wins
            (&[7, 7], 7, Some(0)),
            (&[7, 7, 7], 7, Some(1)),
            (&[7, 7, 7, 7], 7, Some(1)),
            (&[1, 7, 7, 7, 7, 7, 9], 7, Some(3)),
            // out of order, the halving can walk past a key that is there
            (&[5, 1, 9], 1, Some(1)),
            (&[5, 1, 9], 5, None),
            (&[5, 1, 9], 9, Some(2)),
            (&[9, 5, 1], 9, None),
        ];
        for (values, key, expected) in cases {
            let bytes = le(values);
            assert_eq!(
                binary_search(&Ints(&bytes), key),
                expected,
                "{values:?} {key}"
            );
        }
    }

    #[test]
    fn coordinates_fold_to_13_15_and_4_bits_after_the_casts() {
        let cases = [
            ((3200, 3201, 1), 3200 | (3201 << 13) | (1 << 28)),
            ((8191, 32767, 7), i32::MAX),
            ((8192 + 5, 0, 0), 5),
            ((-1, 0, 0), 8191),
            ((0, 32768 + 5, 0), 5 << 13),
            ((0, -1, 0), 32767 << 13),
            ((0, 0, 16 + 3), 3 << 28),
            ((0, 0, 8), i32::MIN),
            ((0, 0, -1), 0xF000_0000_u32 as i32),
            // the cast to short or byte comes first: only the low 16 or 8 bits of the argument count
            ((65536 + 5, 65536 + 5, 256 + 3), 5 | (5 << 13) | (3 << 28)),
            ((i32::MAX, i32::MAX, i32::MAX), pack_coordinate(-1, -1, -1)),
        ];
        for ((x, y, z), packed) in cases {
            assert_eq!(pack_coordinate(x, y, z), packed, "{x} {y} {z}");
        }
    }

    #[test]
    fn a_tile_without_a_first_object_is_listed_but_answers_nothing() {
        let payload = payload_of(&[
            ((10, 0, 0), &[]),
            ((11, 0, 0), &[-1]),
            ((12, 0, 0), &[-1, 5, 6]),
            ((13, 0, 0), &[5, -1]),
            ((14, 0, 0), &[5]),
        ]);
        let map = open(&payload);
        for x in 10..=12 {
            assert!(map.has_objects(x, 0, 0), "{x}");
            assert_eq!(map.get_objects(x, 0, 0), Ok(vec![]), "{x}");
        }
        assert_eq!(map.get_objects(13, 0, 0), Ok(vec![5, -1]));
        assert_eq!(map.get_objects(14, 0, 0), Ok(vec![5]));
        assert!(!map.has_objects(15, 0, 0));
        assert_eq!((map.size(), map.version()), (5, 2));
    }

    #[test]
    fn further_ids_run_to_the_next_offset_and_the_last_tile_to_the_end() {
        let ids: [&[i32]; 5] = [&[1, 2, 3], &[4], &[5, 6], &[7], &[8, 9, 10, 11]];
        let tiles: Vec<Tile> = (0..5).map(|i| ((i * 2, 0, 0), ids[i as usize])).collect();
        let payload = payload_of(&tiles);
        let map = open(&payload);
        for (i, ids) in (0..).zip(ids) {
            assert_eq!(map.get_objects(i * 2, 0, 0), Ok(ids.to_vec()));
            assert!(!map.has_objects(i * 2 + 1, 0, 0));
        }
    }

    #[test]
    fn duplicate_and_unsorted_coordinates_are_searched_as_they_are() {
        let three = payload_of(&[((5, 0, 0), &[1]), ((5, 0, 0), &[2, 3]), ((5, 0, 0), &[4])]);
        let three = open(&three);
        assert_eq!(
            (three.size(), three.get_objects(5, 0, 0)),
            (3, Ok(vec![2, 3]))
        );
        let two = payload_of(&[((5, 0, 0), &[1]), ((5, 0, 0), &[2])]);
        assert_eq!(open(&two).get_objects(5, 0, 0), Ok(vec![1]));
        let unsorted = payload_of(&[((5, 0, 0), &[50]), ((1, 0, 0), &[10]), ((9, 0, 0), &[90])]);
        let unsorted = open(&unsorted);
        assert_eq!(unsorted.get_objects(1, 0, 0), Ok(vec![10]));
        assert_eq!(unsorted.get_objects(9, 0, 0), Ok(vec![90]));
        assert!(!unsorted.has_objects(5, 0, 0));
    }

    #[test]
    fn queries_agree_with_a_plain_model_of_the_map() {
        let mut seed = 0x5EED_u64;
        let mut next = move |bound: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 33) % bound
        };
        let mut model: BTreeMap<i32, (Xyz, Vec<i32>)> = BTreeMap::new();
        for _ in 0..600 {
            let (x, y, z) = (next(64) as i32, next(64) as i32, next(4) as i32);
            let ids = (0..next(5)).map(|_| next(70_000) as i32 - 1).collect();
            model.insert(pack_coordinate(x, y, z), ((x, y, z), ids));
        }
        let tiles: Vec<Tile> = model
            .values()
            .map(|(xyz, ids)| (*xyz, ids.as_slice()))
            .collect();
        let payload = payload_of(&tiles);
        let map = open(&payload);

        assert_eq!(map.size() as usize, model.len());
        let visible = |ids: &Vec<i32>| ids.first().is_some_and(|&first| first != NO_OBJECT);
        for (x, y, z) in (0..64 * 64 * 4).map(|i| (i % 64, i / 64 % 64, i / 4096)) {
            let listed = model.get(&pack_coordinate(x, y, z));
            assert_eq!(map.has_objects(x, y, z), listed.is_some(), "{x} {y} {z}");
            let expected = match listed {
                Some((_, ids)) if visible(ids) => ids.clone(),
                _ => Vec::new(),
            };
            assert_eq!(map.get_objects(x, y, z), Ok(expected), "{x} {y} {z}");
        }
    }

    #[test]
    fn opening_throws_what_the_constructor_throws() {
        let opened = |values: &[i32]| try_open_payload(&le(values)).err();
        let iae = |message: &str| Some(thrown(IAE, Some(message.to_string())));
        // no room for the tile count, or for the last count
        assert_eq!(opened(&[2]), Some(thrown(IOOBE, None)));
        assert_eq!(opened(&[2, 0, 0]), Some(thrown(IOOBE, None)));
        let cases: [(&[i32], &str); 7] = [
            (&[2, 2, 0, 0], "newLimit > capacity: (24 > 16)"),
            (&[2, -1, 0, 0], "newPosition > limit: (16 > 12)"),
            (&[2, 1 << 29, 0, 0], "newLimit < 0: (-2147483632 < 0)"),
            (&[2, (1 << 29) - 1, 0, 0], "newLimit < 0: (-2147483636 < 0)"),
            (
                &[2, 1 << 28, 0, 0],
                "newLimit > capacity: (1073741840 > 16)",
            ),
            (&[2, 0, 1, 0, 9], "newLimit > capacity: (24 > 20)"), // the second section of the extras
            (&[2, 0, 0, -1], "newPosition > limit: (16 > 12)"),   // the last section
        ];
        for (values, message) in cases {
            assert_eq!(opened(values), iae(message), "{values:?}");
        }

        // a count whose bytes wrap past 2^32 opens with the ints that are left: none, or one; the bytes
        // after the last section are not read
        let wrapped = le(&[2, 1 << 30, 0, 0]);
        assert_eq!((open(&wrapped).version(), open(&wrapped).size()), (2, 0));
        let wrapped = [le(&[2, (1 << 30) + 1, 0, 0, 5, 7]), vec![9; 7]].concat();
        assert_eq!(
            (open(&wrapped).size(), open(&wrapped).get_objects(5, 0, 0)),
            (1, Ok(vec![7]))
        );
    }

    #[test]
    fn get_objects_throws_what_the_original_throws_on_tables_that_disagree() {
        // the tile at x = 5, its further ids from `offset` to the end of [1, 2]
        let one = |offset| le(&[2, 1, 1, 2, 5, 7, 0, offset, 1, 2]);
        // the tiles at x = 5 and 6, their further ids from `a` and from `b` to the end of [1, 2]
        let two = |a, b| le(&[2, 2, 2, 2, 5, 6, 7, 8, 0, 1, a, b, 1, 2]);
        let vm_limit = "Requested array size exceeds VM limit";
        let cases = [
            (one(9), 5, IAE, Some("Illegal Capacity: -6")),
            (one(4), 5, IAE, Some("Illegal Capacity: -1")),
            (one(-1), 5, IOOBE, None),
            (one(-3), 5, IOOBE, None),
            (two(0, 5), 5, IOOBE, None),
            (two(0, 5), 6, IAE, Some("Illegal Capacity: -2")),
            (two(0, i32::MAX - 1), 5, OOM, Some(vm_limit)),
            (two(0, i32::MAX - 2), 5, OOM, Some(vm_limit)),
            (
                two(-1, i32::MAX),
                5,
                IAE,
                Some("Illegal Capacity: -2147483647"),
            ),
        ];
        for (payload, x, class, message) in cases {
            let error = open(&payload).get_objects(x, 0, 0).unwrap_err();
            assert_eq!(
                (error.class, error.message()),
                (class, message),
                "{x} {payload:?}"
            );
        }
        // a range of no ids or of one is no error
        for (offset, ids) in [(3, vec![7]), (2, vec![7]), (1, vec![7, 2])] {
            assert_eq!(open(&one(offset)).get_objects(5, 0, 0), Ok(ids));
        }
    }

    #[test]
    fn maps_over_one_buffer_each_read_their_own_bytes_wherever_they_lie() {
        let first = payload_of(&[((3, 0, 0), &[10, 11])]);
        let second = payload_of(&[((3, 0, 0), &[20]), ((4, 0, 0), &[21])]);
        // both payloads in one buffer, at odd offsets, with other bytes around them
        let buffer = [&[0xAA; 3][..], &first, &[0xBB; 6], &second, &[0xCC; 7]].concat();
        let at = 3 + first.len() + 6;
        let a = open(&buffer[3..3 + first.len()]);
        let b = open(&buffer[at..at + second.len()]);
        let answers = |map: ObjectMap| {
            (
                map.size(),
                map.get_objects(3, 0, 0),
                map.get_objects(4, 0, 0),
            )
        };
        assert_eq!(answers(a), (1, Ok(vec![10, 11]), Ok(vec![])));
        assert_eq!(answers(b), (2, Ok(vec![20]), Ok(vec![21])));
    }
}

//! The Rust port of `base-api/src/main/java/com/tonic/seams/PacketMapSeam.java`: the packet definitions of
//! `packets.json` and the two dispatchers over them, `PacketMapReader.createBuffer` (definition and values to a packet)
//! and `PacketMapReader.analyze` / `prettify` (a packet to its values), with the `PacketBuffer` reads and writes they
//! call transliterated statement for statement. `TextUtil`'s two encoders are private here.
//!
//! Production code (`vitalite-jni`, later) calls the typed `pub` items: [`PacketStore::new`], [`PacketStore::find`],
//! [`PacketStore::by_id`], [`read_values`] and [`write_packet`]. The three seam exports at the end are thin adapters
//! that load the embedded `packets.json` and write what the seam writes; formatting names (`StaticIntFinder`) stays Java.
//!
//! A `PacketBuffer` is an `UnpooledHeapByteBuf` over an array of exactly its capacity, so a read or a write past either
//! end is the array's own `ArrayIndexOutOfBoundsException`, whose message JDK 11 stops giving once C2 compiles the
//! access: it has none here. The cursor moves in each method exactly where the Java statement moves `offset`, before
//! the access it guards (`offset++`, `offset += 3`) or after (`offset += 2`).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;
use std::io::Read;
use std::sync::LazyLock;

use flate2::read::GzDecoder;
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// `packets.json` as the original read it. `fixtures/packets.json.gz` is a gzipped copy that
/// `rust/tools/inputs/packet-map.py` refreshes: the gate reads a plain copy as the recording, because the names in it
/// are the names in the answers. Every answer carries the SHA-256 of the text it unpacks to, so a copy that is not the
/// original's cannot match.
const PACKETS_GZ: &[u8] = include_bytes!("../fixtures/packets.json.gz");
/// `PacketBuffer`'s size when a packet's length is -1 (`ByteBufferPool.BUFFER_SIZE`).
const DEFAULT_CAPACITY: usize = 200;
/// The one definition `prettify` never formats: its packets are shown as unknown (`PacketMapReader.java:80`).
const UNFORMATTED: &str = "OP_MOUSE_MOVEMENT"; // recorded-literal: PacketMapReader.java:80 entry.getName().equals("OP_MOUSE_MOVEMENT")

/// A read or write past either end of the buffer's array.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fault;

/// One definition of `packets.json` (`MapEntry` and its `PacketEntry`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub id: i32,
    /// The packet's size, or -1 for a buffer of the default size.
    pub length: i32,
    /// `i32::MIN` when the definition has no `minClientVersion`, which `appliesTo` cannot tell apart.
    pub min_version: i32,
    /// `i32::MAX` when the definition has no `maxClientVersion`.
    pub max_version: i32,
    /// Per read and per write, the name of the value, or the literal number or `true` / `false` it spells.
    pub args: Vec<String>,
    pub reads: Vec<String>,
    pub writes: Vec<String>,
}

/// The definitions, and the first of them by id (`idToEntryMap` merges duplicates with `(e1, e2) -> e1`).
#[derive(Debug)]
pub struct PacketStore {
    entries: Vec<Entry>,
    first_by_id: HashMap<i32, usize>,
}

impl PacketStore {
    /// Refuses what the original would fail on only when it used the entry: an `args` list shorter than `reads` or
    /// `writes`, and a negative length other than -1 (`PacketBuffer` throws for it).
    pub fn new(entries: Vec<Entry>) -> Result<Self, String> {
        let mut first_by_id = HashMap::new();
        for (index, e) in entries.iter().enumerate() {
            if e.args.len() < e.reads.len().max(e.writes.len()) || e.length < -1 {
                return Err(format!(
                    "definition `{}` has too few args or a bad length",
                    e.name
                ));
            }
            first_by_id.entry(e.id).or_insert(index);
        }
        Ok(Self {
            entries,
            first_by_id,
        })
    }

    /// `PacketMapReader.get(String)`, with the client's revision given: the first entry of the name that applies to it.
    pub fn find(&self, name: &str, client_version: i32) -> Option<&Entry> {
        self.entries.iter().find(|e| {
            e.name == name && client_version >= e.min_version && client_version <= e.max_version
        })
    }

    /// The definition at `index`, counting in the order they were given to [`PacketStore::new`] (the order of
    /// `PacketMapReader.defs`): the numbering [`PacketStore::entry_index_by_id`] answers in, and the one a binding
    /// passes across.
    pub fn entry(&self, index: usize) -> Option<&Entry> {
        self.entries.get(index)
    }

    /// The index of the entry `analyze` and `prettify` use for a packet id: the first of its id, whatever its versions.
    pub fn entry_index_by_id(&self, id: i32) -> Option<usize> {
        self.first_by_id.get(&id).copied()
    }

    /// The entry `analyze` and `prettify` use for a packet id: the first of its id, whatever its versions.
    pub fn by_id(&self, id: i32) -> Option<&Entry> {
        self.entry_index_by_id(id)
            .and_then(|index| self.entry(index))
    }
}

/// The value a caller's map holds under the name of one of an entry's writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arg<'a> {
    /// No value (`args.get` is null): the literal the name spells is written, if it spells one.
    Absent,
    Int(i32),
    Long(i64),
    Text(&'a str),
    /// Any other value (a `Boolean`): nothing is written, and the literal is not either.
    Other,
}

/// A packet `createBuffer` made: the whole array of the buffer (the capacity long), its writer cursor, and the length
/// of the packet as `PacketBuffer.trueLength` counts it, which is not the cursor when a write counts what it skips.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    pub id: i32,
    pub bytes: Vec<u8>,
    pub offset: i32,
    pub true_length: i32,
}

/// What `createBuffer` throws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriteError {
    /// A write past the end of the buffer.
    Fault,
    /// A literal name that `Integer.parseInt` rejects: a `NumberFormatException` for this text.
    Literal(String),
}

/// `PacketMapReader.isParsableAsNumber`: an optional `-` and then ASCII digits, at least one.
fn is_literal(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

// ---------------------------------------------------------------------------------------------------------------
// reads: PacketMapReader.doRead over PacketBuffer's read methods

/// A buffer's payload and its cursor, `PacketBuffer.offset`.
struct Reader<'a> {
    bytes: &'a [u8],
    offset: i32,
}

impl Reader<'_> {
    /// `payload.getByte(index)`, unsigned.
    fn at(&self, index: i32) -> Result<i32, Fault> {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.bytes.get(i))
            .map(|&b| i32::from(b))
            .ok_or(Fault)
    }

    /// `payload.getByte(offset++)`, unsigned: the cursor moves before the byte is read.
    fn next(&mut self) -> Result<i32, Fault> {
        let index = self.offset;
        self.offset = index.wrapping_add(1);
        self.at(index)
    }

    /// `readByte`: the signed byte.
    fn byte(&mut self) -> Result<i32, Fault> {
        Ok(i32::from(self.next()? as i8))
    }

    /// `readInt`.
    fn int(&mut self) -> Result<i32, Fault> {
        let (a, b, c, d) = (self.next()?, self.next()?, self.next()?, self.next()?);
        Ok((a << 24) | (b << 16) | (c << 8) | d)
    }

    /// Three bytes at the cursor, which has moved past them first, as `readMedium*` do.
    fn medium(&mut self) -> Result<(i32, i32, i32), Fault> {
        let o = self.offset;
        self.offset = o.wrapping_add(3);
        Ok((
            self.at(o)?,
            self.at(o.wrapping_add(1))?,
            self.at(o.wrapping_add(2))?,
        ))
    }

    /// Two bytes at the cursor, which moves past them only when both are there.
    fn pair(&mut self) -> Result<(i32, i32), Fault> {
        let o = self.offset;
        let pair = (self.at(o)?, self.at(o.wrapping_add(1))?);
        self.offset = o.wrapping_add(2);
        Ok(pair)
    }

    /// The length that `readLengthShort` and `readLengthInt` read from the `width` bytes before the cursor, which
    /// then moves back over it and the data it counts; -1, and no move, with fewer than `width` bytes behind.
    fn trailing_length(&mut self, width: i32) -> Result<i32, Fault> {
        let o = self.offset;
        if o < width {
            return Ok(-1);
        }
        let mut length = 0;
        for back in (1..=width).rev() {
            length = (length << 8) | self.at(o - back)?;
        }
        self.offset = o.wrapping_sub(length.wrapping_add(width));
        Ok(length)
    }

    /// `PacketMapReader.doRead`: the method `method` names, widened to a long; -1 and no move for any other name,
    /// which is where the string reads end up.
    fn read(&mut self, method: &str) -> Result<i64, Fault> {
        Ok(i64::from(match method {
            "readByte" => self.byte()?,
            "readByteAdd" => i32::from((self.byte()? - 128) as i8),
            "readByteNeg" => i32::from((-self.byte()?) as i8),
            "readByteSub" => i32::from((128 - self.byte()?) as i8),
            "readLengthByte" => {
                let peeked = i32::from(self.at(self.offset.wrapping_sub(1))? as i8);
                peeked.max(-1)
            }
            "readBoolean" => i32::from(self.byte()? != 0),
            "readBooleanAdd" => i32::from((self.byte()? - 128) as i8 != 0),
            "readBooleanNeg" => i32::from((-self.byte()?) as i8 != 0),
            "readBooleanSub" => i32::from((128 - self.byte()?) as i8 != 0),
            "readShort" => {
                let (high, low) = self.pair()?;
                (high << 8) | low
            }
            "readShortAdd" => {
                let low = self.next()?;
                let low = if low < 128 { low + 128 } else { low - 128 };
                (self.next()? << 8) | low
            }
            "readShortLE" => {
                let (low, high) = self.pair()?;
                (high << 8) | low
            }
            "readShortAddLE" => {
                let (high, low) = self.pair()?;
                (high << 8) | ((low - 128) & 0xFF)
            }
            "readLengthShort" => self.trailing_length(2)?,
            "readMedium" => {
                let (b1, b2, b3) = self.medium()?;
                (b1 << 16) | (b2 << 8) | b3
            }
            "readMediumHlm" => {
                let (high, low, middle) = self.medium()?;
                (high << 16) | (middle << 8) | low
            }
            "readMediumMhl" => {
                let (middle, high, low) = self.medium()?;
                (high << 16) | (middle << 8) | low
            }
            "readInt" => self.int()?,
            "readIntME" => {
                let (a, b, c, d) = (self.next()?, self.next()?, self.next()?, self.next()?);
                (a << 8) | b | (c << 24) | (d << 16)
            }
            "readIntLE" => {
                let (a, b, c, d) = (self.next()?, self.next()?, self.next()?, self.next()?);
                a | (b << 8) | (c << 16) | (d << 24)
            }
            "readIntIME" => {
                let (a, b, c, d) = (self.next()?, self.next()?, self.next()?, self.next()?);
                (a << 16) | (b << 24) | c | (d << 8)
            }
            "readVarInt" => {
                let (mut value, mut shift) = (0i32, 0u32);
                loop {
                    let b = self.byte()?;
                    value |= (b & 0x7F).wrapping_shl(shift);
                    shift = shift.wrapping_add(7);
                    if b & 0x80 == 0 {
                        break value;
                    }
                }
            }
            "readLengthInt" => self.trailing_length(4)?,
            "readLong" => {
                let high = i64::from(self.int()?) & 0xFFFF_FFFF;
                let low = i64::from(self.int()?) & 0xFFFF_FFFF;
                return Ok(low.wrapping_add(high << 32));
            }
            "readFloat" => f32::from_bits(self.int()? as u32) as i32,
            _ => -1,
        }))
    }
}

/// What `analyze` and `prettify` get out of `payload`: the value of each of the entry's reads, in order, with the
/// cursor starting at `start_offset`. A read that cannot be made gives the cursor where the original's exception left it.
pub fn read_values(entry: &Entry, payload: &[u8], start_offset: i32) -> Result<Vec<i64>, i32> {
    let mut reader = Reader {
        bytes: payload,
        offset: start_offset,
    };
    let mut values = Vec::with_capacity(entry.reads.len());
    for method in &entry.reads {
        match reader.read(method) {
            Ok(value) => values.push(value),
            Err(Fault) => return Err(reader.offset),
        }
    }
    Ok(values)
}

// ---------------------------------------------------------------------------------------------------------------
// writes: PacketMapReader.createBuffer, doWrite and PacketBuffer's write methods

/// A buffer being written: its array (the capacity long, zeroed), `offset` and `trueLength`.
struct Writer {
    bytes: Vec<u8>,
    offset: i32,
    true_length: i32,
}

impl Writer {
    /// `payload.setByte(index, (byte) value)`.
    fn set(&mut self, index: i32, value: i32) -> Result<(), Fault> {
        let slot = usize::try_from(index)
            .ok()
            .and_then(|i| self.bytes.get_mut(i))
            .ok_or(Fault)?;
        *slot = value as u8;
        Ok(())
    }

    /// `payload.setByte(offset++, (byte) value)`.
    fn put(&mut self, value: i32) -> Result<(), Fault> {
        let index = self.offset;
        self.offset = index.wrapping_add(1);
        self.set(index, value)
    }

    /// The bytes of a write that counts each in `trueLength` as it goes.
    fn puts(&mut self, values: &[i32]) -> Result<(), Fault> {
        self.true_length = self.true_length.wrapping_add(values.len() as i32);
        values.iter().try_for_each(|&v| self.put(v))
    }

    /// `writeLengthByte`, `writeLengthShort` and `writeLengthInt`: count the bytes, then, when `fits`, store `v` in
    /// the `bytes.len()` bytes that lie `v` bytes before the cursor.
    fn back_fill(&mut self, v: i32, fits: bool, bytes: &[i32]) -> Result<(), Fault> {
        self.true_length = self.true_length.wrapping_add(bytes.len() as i32);
        if !fits {
            return Ok(());
        }
        let mut index = self.offset.wrapping_sub(v).wrapping_sub(bytes.len() as i32);
        for &b in bytes {
            self.set(index, b)?;
            index = index.wrapping_add(1);
        }
        Ok(())
    }

    /// `writeVarInt`: seven bits at a time, most significant first, each but the last with the top bit set.
    fn var_int(&mut self, v: i32) -> Result<(), Fault> {
        let bits = v as u32;
        for shift in [28, 21, 14, 7] {
            if bits >> shift != 0 {
                self.puts(&[(bits >> shift) as i32 | 0x80])?;
            }
        }
        self.puts(&[v & 0x7F])
    }

    /// `writeLong`: two ints, the high one first.
    fn long(&mut self, v: i64) -> Result<(), Fault> {
        self.write("writeInt", (v >> 32) as i32)?;
        self.write("writeInt", v as i32)
    }

    /// `PacketMapReader.doWrite`: the method `method` names, for an int; nothing for any other name.
    fn write(&mut self, method: &str, v: i32) -> Result<(), Fault> {
        match method {
            "writeByte" => self.puts(&[v]),
            "writeByteAdd" => self.puts(&[v.wrapping_add(128)]),
            "writeByteNeg" => self.puts(&[v.wrapping_neg()]),
            "writeByteSub" => self.puts(&[128i32.wrapping_sub(v)]),
            "writeLengthByte" => self.back_fill(v, (0..=255).contains(&v), &[v]),
            "writeShort" => self.puts(&[v >> 8, v]),
            "writeShortAdd" => self.puts(&[v.wrapping_add(128), v >> 8]),
            "writeShortLE" => self.puts(&[v, v >> 8]),
            "writeShortAddLE" => self.puts(&[v >> 8, v.wrapping_add(128)]),
            "writeLengthShort" => self.back_fill(v, (0..=65535).contains(&v), &[v >> 8, v]),
            "writeMedium" => self.puts(&[v >> 16, v >> 8, v]),
            "writeMediumHlm" => self.puts(&[v >> 16, v, v >> 8]),
            "writeMediumMhl" => self.puts(&[v >> 8, v >> 16, v]),
            "writeInt" => self.puts(&[v >> 24, v >> 16, v >> 8, v]),
            "writeIntME" => self.puts(&[v >> 8, v, v >> 24, v >> 16]),
            "writeIntLE" => self.puts(&[v, v >> 8, v >> 16, v >> 24]),
            "writeIntIME" => self.puts(&[v >> 16, v >> 24, v, v >> 8]),
            "writeVarInt" => self.var_int(v),
            "writeLengthInt" => self.back_fill(v, v >= 0, &[v >> 24, v >> 16, v >> 8, v]),
            "writeLong" => self.long(i64::from(v)),
            "writeFloat" => self.write("writeInt", (v as f32).to_bits() as i32),
            _ => Ok(()),
        }
    }

    /// `PacketMapReader.doWriteStr`: the string writers; nothing for any other name.
    fn write_text(&mut self, method: &str, text: &str) -> Result<(), Fault> {
        let units: Vec<u16> = text.encode_utf16().collect();
        let count = units.len() as i32;
        match method {
            // a string holding a NUL is not written at all
            "writeStringCp1252NullTerminated" | "writeStringCp1252NullCircumfixed"
                if units.contains(&0) =>
            {
                Ok(())
            }
            "writeStringCp1252NullTerminated" => {
                let written = self.store(units.iter().map(|&u| cp1252(u)))?;
                self.true_length = self.true_length.wrapping_add(written + 1);
                self.put(0)
            }
            "writeStringCp1252NullCircumfixed" => {
                self.put(0)?;
                self.store(units.iter().map(|&u| cp1252(u)))?;
                self.put(0)?;
                self.true_length = self.true_length.wrapping_add(count + 2);
                Ok(())
            }
            "writeCESU8" => {
                let encoded = cesu8(&units);
                self.put(0)?;
                self.var_int(encoded.len() as i32)?;
                self.true_length = self.true_length.wrapping_add(4);
                let written = self.store(encoded.into_iter())?;
                self.true_length = self.true_length.wrapping_add(written);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// `TextUtil`'s encoders: `bytes` into the array at the cursor, which then moves past them. Returns how many.
    fn store(&mut self, bytes: impl Iterator<Item = u8>) -> Result<i32, Fault> {
        let mut count = 0i32;
        for b in bytes {
            self.set(self.offset.wrapping_add(count), i32::from(b))?;
            count += 1;
        }
        self.offset = self.offset.wrapping_add(count);
        Ok(count)
    }
}

/// `TextUtil.encodeStringCp1252` for one char: ASCII and Latin-1 as they are, the 27 characters Windows-1252 puts at
/// 0x80..0x9F where it has them, and `?` for the rest, NUL included.
fn cp1252(unit: u16) -> u8 {
    match unit {
        1..=127 | 160..=255 => unit as u8,
        0x20AC => 0x80,
        0x201A => 0x82,
        0x0192 => 0x83,
        0x201E => 0x84,
        0x2026 => 0x85,
        0x2020 => 0x86,
        0x2021 => 0x87,
        0x02C6 => 0x88,
        0x2030 => 0x89,
        0x0160 => 0x8A,
        0x2039 => 0x8B,
        0x0152 => 0x8C,
        0x017D => 0x8E,
        0x2018 => 0x91,
        0x2019 => 0x92,
        0x201C => 0x93,
        0x201D => 0x94,
        0x2022 => 0x95,
        0x2013 => 0x96,
        0x2014 => 0x97,
        0x02DC => 0x98,
        0x2122 => 0x99,
        0x0161 => 0x9A,
        0x203A => 0x9B,
        0x0153 => 0x9C,
        0x017E => 0x9E,
        0x0178 => 0x9F,
        _ => b'?',
    }
}

/// `TextUtil.encodeUtf8`: each UTF-16 unit on its own, one to three bytes, so a surrogate pair is two three-byte forms.
fn cesu8(units: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(units.len());
    for &c in units {
        match c {
            0..=0x7F => out.push(c as u8),
            0x80..=0x7FF => out.extend([0xC0 | (c >> 6) as u8, 0x80 | (c & 0x3F) as u8]),
            _ => out.extend([
                0xE0 | (c >> 12) as u8,
                0x80 | ((c >> 6) & 0x3F) as u8,
                0x80 | (c & 0x3F) as u8,
            ]),
        }
    }
    out
}

/// `PacketMapReader.createBuffer`: a buffer of the entry's size, and for each of its writes, in order, the value
/// that `args` holds for it (`args[i]` for `entry.writes[i]`; a missing one is [`Arg::Absent`]). An int goes to the
/// write as it is, a long to `writeLong` whole and to any other write cut to an int, a string to the string writes;
/// an absent value writes the literal its name spells.
pub fn write_packet(entry: &Entry, args: &[Arg]) -> Result<Packet, WriteError> {
    let capacity = usize::try_from(entry.length).unwrap_or(DEFAULT_CAPACITY);
    let mut w = Writer {
        bytes: vec![0; capacity],
        offset: 0,
        true_length: 0,
    };
    for (i, (method, name)) in entry.writes.iter().zip(&entry.args).enumerate() {
        let written = match args.get(i).copied().unwrap_or(Arg::Absent) {
            Arg::Int(v) => w.write(method, v),
            Arg::Long(v) if method == "writeLong" => w.long(v),
            Arg::Long(v) => w.write(method, v as i32),
            Arg::Text(s) => w.write_text(method, s),
            Arg::Other => Ok(()),
            Arg::Absent if is_literal(name) => {
                let v = name
                    .parse::<i32>()
                    .map_err(|_| WriteError::Literal(name.clone()))?;
                w.write(method, v)
            }
            Arg::Absent if name == "true" || name == "false" => {
                w.write(method, i32::from(name == "true"))
            }
            Arg::Absent => Ok(()),
        };
        written.map_err(|Fault| WriteError::Fault)?;
    }
    Ok(Packet {
        id: entry.id,
        bytes: w.bytes,
        offset: w.offset,
        true_length: w.true_length,
    })
}

// ---------------------------------------------------------------------------------------------------------------
// the seam: what PacketMapSeam answers

/// One definition as `packets.json` spells it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawEntry {
    name: String,
    packet: RawPacket,
    writes: Vec<String>,
    reads: Vec<String>,
    args: Vec<String>,
    min_client_version: Option<i32>,
    max_client_version: Option<i32>,
}

#[derive(Deserialize)]
struct RawPacket {
    id: i32,
    length: i32,
}

/// The embedded definitions, parsed once, and the SHA-256 of their text.
struct Seam {
    store: PacketStore,
    sha256: String,
}

/// The embedded definitions, parsed on first use.
static SEAM: LazyLock<Result<Seam, String>> = LazyLock::new(|| {
    let mut json = Vec::new();
    GzDecoder::new(PACKETS_GZ)
        .read_to_end(&mut json)
        .map_err(|e| e.to_string())?;
    let raw: Vec<RawEntry> = serde_json::from_slice(&json).map_err(|e| e.to_string())?;
    let entries = raw
        .into_iter()
        .map(|r| Entry {
            name: r.name,
            id: r.packet.id,
            length: r.packet.length,
            min_version: r.min_client_version.unwrap_or(i32::MIN),
            max_version: r.max_client_version.unwrap_or(i32::MAX),
            args: r.args,
            reads: r.reads,
            writes: r.writes,
        })
        .collect();
    let sha256 = Sha256::digest(&json)
        .iter()
        .fold(String::with_capacity(64), |mut hex, b| {
            let _ = write!(hex, "{b:02x}");
            hex
        });
    Ok(Seam {
        store: PacketStore::new(entries)?,
        sha256,
    })
});

fn seam() -> Result<&'static Seam, String> {
    SEAM.as_ref().map_err(Clone::clone)
}

/// `SeamJson.escapeString`: ASCII only, `"` and `\` escaped, every other unit outside 0x20..=0x7E as `\uXXXX`.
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

/// The `error` of an answer: an exception the VM raises itself has no message; `NumberFormatException` has one.
fn error(class: &str, message: Option<&str>) -> String {
    let message = message.map_or_else(|| "null".to_owned(), quote);
    format!("{{\"class\":{},\"message\":{message}}}", quote(class))
}

fn out_of_bounds() -> String {
    error("java.lang.ArrayIndexOutOfBoundsException", None)
}

/// An answer: the digest of `packets.json`, the fields, and the lines printed, which a port never does.
fn answer(seam: &Seam, fields: &str) -> Result<String, String> {
    Ok(format!(
        "{{\"store\":{},{fields},\"stdout\":[],\"stderr\":[]}}",
        quote(&seam.sha256)
    ))
}

fn invalid(what: &str) -> Result<String, String> {
    Ok(format!("{{\"invalidInput\":{}}}", quote(what)))
}

fn id_of(packet_id: i64) -> Result<i32, String> {
    i32::try_from(packet_id).map_err(|_| format!("packet id {packet_id} is not an int"))
}

fn bytes_of(payload: &[i64]) -> Vec<u8> {
    payload.iter().map(|&b| b as u8).collect()
}

/// Port of `createBuffer` (`base-api/src/main/java/com/tonic/seams/PacketMapSeam.java:61`).
pub fn create_buffer(
    packet_name: String,
    client_version: i64,
    arg_names: Vec<String>,
    arg_kinds: Vec<String>,
    int_values: Vec<i64>,
    long_values: Vec<i64>,
    string_values: Vec<String>,
) -> Result<String, String> {
    let n = arg_names.len();
    if [
        arg_kinds.len(),
        int_values.len(),
        long_values.len(),
        string_values.len(),
    ] != [n; 4]
    {
        return invalid("lengths");
    }
    let mut map = HashMap::new();
    for (i, name) in arg_names.iter().enumerate() {
        let arg = match arg_kinds[i].as_str() {
            "int" => Arg::Int(int_values[i] as i32),
            "long" => Arg::Long(long_values[i]),
            "string" => Arg::Text(&string_values[i]),
            "boolean" => Arg::Other,
            "absent" => continue,
            _ => return invalid("argKinds"),
        };
        map.insert(name.as_str(), arg);
    }
    let seam = seam()?;
    let version =
        i32::try_from(client_version).map_err(|_| "client version is not an int".to_owned())?;
    let failed = |error: &str| {
        format!(
            "\"packetId\":null,\"trueLength\":null,\"hex\":null,\"offset\":null,\"error\":{error}"
        )
    };
    // an unknown name is `createBuffer(null, args)`: a NullPointerException
    let Some(entry) = seam.store.find(&packet_name, version) else {
        return answer(
            seam,
            &failed(&error("java.lang.NullPointerException", None)),
        );
    };
    let args: Vec<Arg> = entry
        .args
        .iter()
        .map(|name| map.get(name.as_str()).copied().unwrap_or(Arg::Absent))
        .collect();
    let fields = match write_packet(entry, &args) {
        Ok(packet) => {
            // `PacketBuffer.toString`: the first `trueLength` bytes of the array as hex, a read past it a fault
            let hex = usize::try_from(packet.true_length)
                .ok()
                .and_then(|used| packet.bytes.get(..used))
                .map(|used| {
                    used.iter().fold(String::new(), |mut hex, b| {
                        let _ = write!(hex, "{b:02X}");
                        hex
                    })
                });
            match hex {
                Some(hex) => format!(
                    "\"packetId\":{},\"trueLength\":{},\"hex\":{},\"offset\":{},\"error\":null",
                    packet.id,
                    packet.true_length,
                    quote(&hex),
                    packet.offset
                ),
                None => failed(&out_of_bounds()),
            }
        }
        Err(WriteError::Fault) => failed(&out_of_bounds()),
        Err(WriteError::Literal(text)) => failed(&error(
            "java.lang.NumberFormatException",
            Some(&format!("For input string: \"{text}\"")),
        )),
    };
    answer(seam, &fields)
}

/// Port of `analyze` (`base-api/src/main/java/com/tonic/seams/PacketMapSeam.java:115`).
pub fn analyze(packet_id: i64, payload: Vec<i64>) -> Result<String, String> {
    let seam = seam()?;
    let fields = match seam.store.by_id(id_of(packet_id)?) {
        None => "\"name\":null,\"fields\":null,\"offsetAfter\":0,\"error\":null".to_owned(),
        Some(entry) => match read_values(entry, &bytes_of(&payload), 0) {
            Ok(values) => {
                // the map is a HashMap: only the named values, by name, the last of a repeated name
                let named: BTreeMap<&str, i64> = entry
                    .args
                    .iter()
                    .zip(values)
                    .filter(|(arg, _)| !is_literal(arg))
                    .map(|(arg, value)| (arg.as_str(), value))
                    .collect();
                let fields: Vec<String> = named
                    .iter()
                    .map(|(arg, value)| format!("{}:{value}", quote(arg)))
                    .collect();
                format!(
                    "\"name\":{},\"fields\":{{{}}},\"offsetAfter\":0,\"error\":null",
                    quote(&entry.name),
                    fields.join(",")
                )
            }
            Err(cursor) => format!(
                "\"name\":null,\"fields\":null,\"offsetAfter\":{cursor},\"error\":{}",
                out_of_bounds()
            ),
        },
    };
    answer(seam, &fields)
}

/// Port of `prettify` (`base-api/src/main/java/com/tonic/seams/PacketMapSeam.java:143`).
pub fn prettify(packet_id: i64, payload: Vec<i64>) -> Result<String, String> {
    let seam = seam()?;
    let id = id_of(packet_id)?;
    let shown = |text: &str| format!("\"text\":{},\"offsetAfter\":0,\"error\":null", quote(text));
    let fields = match seam.store.by_id(id) {
        // an id with no entry, and the one that is never formatted, are `[UNKNOWN(id)]` and the buffer's (empty) hex
        Some(entry) if entry.name != UNFORMATTED => {
            match read_values(entry, &bytes_of(&payload), 0) {
                Ok(values) => {
                    let mut out = format!("[{}({})] ", entry.name, entry.id);
                    for (arg, value) in entry.args.iter().zip(values) {
                        if !is_literal(arg) {
                            // names are off: a widget id of 65535 is still shown as -1
                            let _ =
                                write!(out, "{arg}={}, ", if value == 65535 { -1 } else { value });
                        }
                    }
                    shown(&out)
                }
                Err(cursor) => format!(
                    "\"text\":null,\"offsetAfter\":{cursor},\"error\":{}",
                    out_of_bounds()
                ),
            }
        }
        _ => shown(&format!("[UNKNOWN({id})] ")),
    };
    answer(seam, &fields)
}

#[cfg(test)]
mod tests {
    use super::*;

    // the answers of `SeamJson.escapeString` and `SeamJson.errorObject`
    #[test]
    fn text_is_quoted_as_the_seam_writes_it() {
        assert_eq!(
            quote("a\"b\\c\n\u{7f}\u{e9}\u{1F600}\0\t ~ \u{2028}\u{ffff}/"),
            r#""a\"b\\c\u000a\u007f\u00e9\ud83d\ude00\u0000\u0009 ~ \u2028\uffff/""#
        );
        assert_eq!(quote(""), r#""""#);
        assert_eq!(
            error(
                "java.lang.NumberFormatException",
                Some("For input string: \"99999999999\"")
            ),
            r#"{"class":"java.lang.NumberFormatException","message":"For input string: \"99999999999\""}"#
        );
    }

    #[test]
    fn literals_are_an_optional_minus_and_ascii_digits() {
        for yes in ["0", "5", "-5", "007", "-0", "99999999999"] {
            assert!(is_literal(yes), "{yes}");
        }
        for no in [
            "", "-", "--5", "+5", "5 ", " 5", "0x10", "1e3", "5.0", "\u{0665}", "true", "-a",
        ] {
            assert!(!is_literal(no), "{no}");
        }
    }
}

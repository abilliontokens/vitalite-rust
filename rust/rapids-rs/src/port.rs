//! The Rust port of `api/src/main/java/com/tonic/seams/RapidsSeam.java`: the rapids a boat may sail over: the reader of
//! the bundled rapids file (`SeaRapids.read`, in `api/.../pathfinder/sailing/`), the tile map the planner looks them up
//! in (`Rapids`) and the stacks a boat holds as it crosses them (`RapidsBoost`), both in `.../sailing/sea/`.
//!
//! Production entry points (typed; `vitalite-jni` binds the plan's `NativeRapids.loadRapidsTsv` to
//! [`parse_tsv_bytes`]; the tile map and the boost are what the planner is to be ported over):
//!
//! * [`parse_tsv_bytes`] and [`parse_tsv_str`] read a rapids file, or fail with the exception `SeaRapids.read` ends in
//!   ([`JavaError`]: its class and message). The annex names the second `parse_tsv`;
//! * [`Rapids::from_patches`], [`Rapids::at`] and [`Rapids::is_empty`] are `new Rapids(patches)` (which is where
//!   `Rapids.Patch` refuses a patch), `at` and `isEmpty`; [`patch_of`], [`stacks_of`] and [`entered_stacks`]
//!   (the annex's `entered`) are the three statics of `Rapids`;
//! * [`next_boost`] (the annex's `boost_next`) is `new RapidsBoost(stacks, clock).after(entered)` as the packed int that
//!   `RapidsBoost.next` makes of it: `stacks << 8 | clock`.
//!
//! The annex's names `parse_tsv`, `entered` and `boost_next` are those of the seam exports the generated dispatcher calls
//! (`parseTsv`, `entered`, `boostNext`), so the entry points that would share them have the names above.
//!
//! Java behavior that shows through and is reproduced: `BufferedReader.readLine` ends a line at `\n`, `\r` or `\r\n` and
//! nothing else (`U+2028`, `U+0085` stay in the line); `String.isBlank` and `Character.isWhitespace` call a character
//! blank by Java's list (the 25 characters of the Unicode separators and the ASCII controls it adds, not the no-break
//! spaces `U+00A0`, `U+2007` and `U+202F`, and not `U+FEFF` or `U+0085`); `#` comments only at column 0; `String.split`
//! drops the empty fields at the end of a line, so four fields and a tab is an `ArrayIndexOutOfBoundsException` at index
//! 4 where five and a tab is a patch, and the fields are read in order, so the first bad one is the one reported;
//! `Integer.parseInt` takes a sign, rejects spaces, and takes the decimal digits of every script of the BMP
//! (`Character.digit`: fullwidth, Arabic-Indic, Devanagari, ...) but nothing else with a numeric value, and says
//! `For input string: "<field>"` of the whole field; the UTF-8 decoder of `InputStreamReader` replaces each malformed
//! sequence with `U+FFFD` as JDK 11 does, which takes a three byte encoding of a surrogate as one and the end of the
//! input inside a sequence as one; the patches of `Rapids` are numbered from 1 in list order and a later patch
//! overwrites the tiles of an earlier one, the tile `x + dx` wraps in 32 bits, and the key keeps `y` out of `x`'s half
//! (`y & 0xFFFFFFFF`); `patchOf` is an unsigned shift; `entered` compares patch numbers, not stacks.
//!
//! Where it differs from Java, nothing recorded can see it: an `ArrayIndexOutOfBoundsException` has no message here
//! where JDK 11 says "Index N out of bounds for length L" until C2 compiles the code that throws it often, which
//! then throws one without a message, so the seam records none; `Rapids::from_patches` builds a map of however many
//! tiles the patches cover where Java runs out of heap on the same (the seam refuses patches that cover more than
//! 65,536 tiles before either builds one); a read that fails with `IOException` (`UncheckedIOException`) cannot happen
//! over bytes in memory; a `String` holding an unpaired surrogate reaches `parse_tsv` through the bridge as `U+FFFD`
//! (`String::from_utf16_lossy` in the generated `lib.rs`) where the seam's `content.getBytes(UTF_8)` hands the original
//! `?`, which only the seam's `parseTsv(String)` can see: no recorded case carries one, and production reads bytes.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt::Write as _;

/// `Rapids.STACK_BITS`: the low bits of a packed patch that are its stacks; the rest is its number.
const STACK_BITS: u32 = 2;
/// `Rapids.STACK_MASK`.
const STACK_MASK: i32 = (1 << STACK_BITS) - 1;
/// `Rapids.MOST_ENTRY_STACKS`: the most stacks a patch gives.
const MOST_ENTRY_STACKS: i32 = STACK_MASK;
/// `Rapids.NOT_ON`: what `at` says of a tile no patch covers.
const NOT_ON: i32 = 0;
/// `RapidsBoost.MOST_STACKS`.
const MOST_STACKS: i32 = 15;
/// `RapidsBoost.HELD_TICKS`, which is also `RapidsBoost.CLOCK_LIMIT`: one past the largest clock.
const HELD_TICKS: i32 = 15;
/// `RapidsBoost.DECAY_TICKS`: the ticks between the times stacks are lost.
const DECAY_TICKS: i32 = 4;
/// `RapidsBoost.DECAY_STACKS`: how many stacks go each time.
const DECAY_STACKS: i32 = 2;
/// The most tiles the patches of one seam call may cover (`RapidsSeam.MOST_TILES`).
const MOST_TILES: i64 = 1 << 16;

const NUMBER_FORMAT: &str = "java.lang.NumberFormatException";
const ARRAY_BOUNDS: &str = "java.lang.ArrayIndexOutOfBoundsException";
const ILLEGAL_ARGUMENT: &str = "java.lang.IllegalArgumentException";

/// The first digit of each of the 37 runs of ten decimal digits (category Nd) in the BMP, which is every char that JDK 11's
/// `Character.digit(c, 10)` takes: ASCII, Arabic-Indic, Devanagari, ..., fullwidth.
const DIGIT_ZEROS: [u32; 37] = [
    0x30, 0x660, 0x6F0, 0x7C0, 0x966, 0x9E6, 0xA66, 0xAE6, 0xB66, 0xBE6, 0xC66, 0xCE6, 0xD66,
    0xDE6, 0xE50, 0xED0, 0xF20, 0x1040, 0x1090, 0x17E0, 0x1810, 0x1946, 0x19D0, 0x1A80, 0x1A90,
    0x1B50, 0x1BB0, 0x1C40, 0x1C50, 0xA620, 0xA8D0, 0xA900, 0xA9D0, 0xA9F0, 0xAA50, 0xABF0, 0xFF10,
];

// ───────────────────────────────── the exception ─────────────────────────────────

/// A Java exception as the original throws it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JavaError {
    /// The dotted class name, such as `java.lang.NumberFormatException`.
    pub class: &'static str,
    /// The exception's `getMessage()`; `None` for a null message.
    pub message: Option<String>,
}

impl JavaError {
    fn new(class: &'static str, message: String) -> Self {
        JavaError {
            class,
            message: Some(message),
        }
    }
}

// ───────────────────────────────── the rapids ─────────────────────────────────

/// `Rapids.Patch`: a patch of rapids and the stacks a boat entering it is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Patch {
    pub x: i32,
    pub y: i32,
    pub size_x: i32,
    pub size_y: i32,
    pub stacks: i32,
}

/// `SeaRapids.Placed`: a patch of rapids where it lies, with its tier (1 gentle, 2 strong, 3 powerful, 4 deadly).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placed {
    pub x: i32,
    pub y: i32,
    pub size_x: i32,
    pub size_y: i32,
    pub tier: i32,
}

/// `Rapids`: the patch on each tile, packed as its number (from 1) and the stacks it gives. The default is
/// `Rapids.NONE`.
#[derive(Clone, Debug, Default)]
pub struct Rapids {
    tiles: HashMap<i64, i32>,
}

/// `Rapids.key`: the tile as one long, with `y` kept out of the half that is `x`.
fn key(x: i32, y: i32) -> i64 {
    (i64::from(x) << 32) | i64::from(y as u32)
}

/// What `Rapids.Patch`'s constructor refuses: sizes that are not positive and stacks outside 1 to 3.
fn validate(patches: &[Patch]) -> Result<(), JavaError> {
    let refused = patches
        .iter()
        .find(|p| p.size_x <= 0 || p.size_y <= 0 || !(1..=MOST_ENTRY_STACKS).contains(&p.stacks));
    match refused {
        Some(p) => Err(JavaError::new(
            ILLEGAL_ARGUMENT,
            format!(
                "sizes must be positive and stacks 1 to {MOST_ENTRY_STACKS}, were {}x{} and {}",
                p.size_x, p.size_y, p.stacks
            ),
        )),
        None => Ok(()),
    }
}

impl Rapids {
    /// `new Rapids(patches)` over `Rapids.Patch`es: the first patch refused ends it, else each tile of each patch
    /// is the patch's number (its place in the list, from 1) and stacks, a later patch over an earlier one.
    pub fn from_patches(patches: &[Patch]) -> Result<Rapids, JavaError> {
        validate(patches)?;
        let mut tiles = HashMap::new();
        for (index, patch) in patches.iter().enumerate() {
            let packed = (index as i32).wrapping_add(1).wrapping_shl(STACK_BITS) | patch.stacks;
            for dx in 0..patch.size_x {
                for dy in 0..patch.size_y {
                    tiles.insert(
                        key(patch.x.wrapping_add(dx), patch.y.wrapping_add(dy)),
                        packed,
                    );
                }
            }
        }
        Ok(Rapids { tiles })
    }

    /// `Rapids.at`: the patch on the tile, packed with the stacks it gives; 0 where there is none.
    pub fn at(&self, x: i32, y: i32) -> i32 {
        self.tiles.get(&key(x, y)).copied().unwrap_or(NOT_ON)
    }

    /// `Rapids.isEmpty`: whether there are no rapids.
    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }
}

/// `Rapids.patchOf`: which patch a packed value is (an unsigned shift).
pub fn patch_of(packed: i32) -> i32 {
    ((packed as u32) >> STACK_BITS) as i32
}

/// `Rapids.stacksOf`: the stacks the patch gives a boat entering it unboosted.
pub fn stacks_of(packed: i32) -> i32 {
    packed & STACK_MASK
}

/// `Rapids.entered`: the stacks of the patch a boat has entered, 0 when it is on none or is still in the patch it was in
/// (patches are told apart by number, not by stacks).
pub fn entered_stacks(here: i32, before: i32) -> i32 {
    if here != NOT_ON && patch_of(here) != patch_of(before) {
        stacks_of(here)
    } else {
        0
    }
}

// ───────────────────────────────── the boost ─────────────────────────────────

/// `RapidsBoost.pack`: stacks above the clock, as `stacksOf` and `clockOf` read them.
fn pack(stacks: i32, clock: i32) -> i32 {
    (stacks << 8) | clock
}

/// `new RapidsBoost(stacks, clock).after(entered)`, packed: the boost a tick on, 0 for none. The constructor refuses
/// stacks outside 0 to 15 and a clock outside 0 to 14; `entered` is any int, and counts when it is above 0.
pub fn next_boost(stacks: i32, clock: i32, entered: i32) -> Result<i32, JavaError> {
    if !(0..=MOST_STACKS).contains(&stacks) || !(0..HELD_TICKS).contains(&clock) {
        return Err(JavaError::new(
            ILLEGAL_ARGUMENT,
            format!(
                "stacks must be 0 to {MOST_STACKS} and clock 0 to {}, were {stacks} and {clock}",
                HELD_TICKS - 1
            ),
        ));
    }
    Ok(if entered > 0 {
        pack(
            (stacks + if stacks == 0 { entered } else { 1 }).min(MOST_STACKS),
            0,
        )
    } else if stacks == 0 {
        0
    } else if clock + 1 < HELD_TICKS {
        pack(stacks, clock + 1)
    } else {
        match (stacks - DECAY_STACKS).max(0) {
            0 => 0,
            left => pack(left, HELD_TICKS - DECAY_TICKS),
        }
    })
}

// ───────────────────────────────── the rapids file ─────────────────────────────────

/// `Character.isWhitespace`, which is what `String.isBlank` calls blank: the Unicode space, line and paragraph
/// separators but not the no-break spaces, and the ASCII controls `\t` to `\r` and `U+001C` to `U+001F`.
fn java_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t'..='\r'
            | '\u{1c}'..=' '
            | '\u{1680}'
            | '\u{2000}'..='\u{2006}'
            | '\u{2008}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{205f}'
            | '\u{3000}'
    )
}

/// `Character.digit(c, 10)`: the value of a decimal digit of any script in the BMP, none for any other char.
fn decimal_digit(c: char) -> Option<i32> {
    let c = u32::from(c);
    DIGIT_ZEROS
        .iter()
        .find(|&&zero| (zero..zero + 10).contains(&c))
        .map(|&zero| (c - zero) as i32)
}

/// `Integer.parseInt(s)` with JDK 11's accumulation (negative, so that `Integer.MIN_VALUE` fits): an optional sign
/// and at least one digit, the whole of `s`; anything else, or a value out of range, is the exception that names `s`.
fn parse_int(s: &str) -> Result<i32, JavaError> {
    let fail = || JavaError::new(NUMBER_FORMAT, format!("For input string: \"{s}\""));
    let (negative, limit, digits) = match s.chars().next() {
        None => return Err(fail()),
        Some('-') => (true, i32::MIN, &s[1..]),
        Some('+') => (false, -i32::MAX, &s[1..]),
        Some(c) if c < '0' => return Err(fail()),
        Some(_) => (false, -i32::MAX, s),
    };
    if digits.is_empty() {
        return Err(fail());
    }
    let most_negative_before_times_ten = limit / 10;
    let mut result = 0i32;
    for c in digits.chars() {
        let digit = decimal_digit(c).ok_or_else(fail)?;
        if result < most_negative_before_times_ten {
            return Err(fail());
        }
        result *= 10;
        if result < limit + digit {
            return Err(fail());
        }
        result -= digit;
    }
    Ok(if negative { result } else { -result })
}

/// What `new InputStreamReader(stream, StandardCharsets.UTF_8)` makes of bytes: JDK 11's UTF-8 decoder, which
/// replaces each malformed sequence with one `U+FFFD`. It takes as one the longest prefix of a sequence that could
/// still have been valid (as `String::from_utf8_lossy` does), but a three byte encoding of a surrogate as one where
/// that makes three, and what is left of a sequence that the input ends in as one where that can make two.
fn decode_utf8(bytes: &[u8]) -> String {
    const REPLACEMENT: char = '\u{FFFD}';
    let cont = |b: u8| b & 0xC0 == 0x80;
    let scalar = |code: u32| char::from_u32(code).unwrap_or(REPLACEMENT);
    let mut text = String::with_capacity(bytes.len());
    let mut rest = bytes;
    while let Some(&b1) = rest.first() {
        let (decoded, used) = match *rest {
            [0x00..=0x7F, ..] => (char::from(b1), 1),
            [0xC2..=0xDF, b2, ..] if cont(b2) => (
                scalar((u32::from(b1 & 0x1F) << 6) | u32::from(b2 & 0x3F)),
                2,
            ),
            [0xE0..=0xEF, ..] => {
                let bad2 = |b2: u8| (b1 == 0xE0 && b2 & 0xE0 == 0x80) || !cont(b2);
                match *rest {
                    [_, b2, ..] if bad2(b2) => (REPLACEMENT, 1),
                    [_, _, b3, ..] if !cont(b3) => (REPLACEMENT, 2),
                    [_, b2, b3, ..] => (
                        scalar(
                            (u32::from(b1 & 0x0F) << 12)
                                | (u32::from(b2 & 0x3F) << 6)
                                | u32::from(b3 & 0x3F),
                        ),
                        3,
                    ),
                    _ => (REPLACEMENT, rest.len()),
                }
            }
            [0xF0..=0xF7, ..] => {
                let bad2 = |b2: u8| {
                    b1 > 0xF4
                        || (b1 == 0xF0 && !(0x90..=0xBF).contains(&b2))
                        || (b1 == 0xF4 && b2 & 0xF0 != 0x80)
                        || !cont(b2)
                };
                match *rest {
                    [_, b2, ..] if bad2(b2) => (REPLACEMENT, 1),
                    [_, _, b3, ..] if !cont(b3) => (REPLACEMENT, 2),
                    [_, b2, b3, b4, ..] if cont(b4) => (
                        scalar(
                            (u32::from(b1 & 0x07) << 18)
                                | (u32::from(b2 & 0x3F) << 12)
                                | (u32::from(b3 & 0x3F) << 6)
                                | u32::from(b4 & 0x3F),
                        ),
                        4,
                    ),
                    [_, _, _, _, ..] => (REPLACEMENT, 3),
                    _ => (REPLACEMENT, rest.len()),
                }
            }
            _ => (REPLACEMENT, 1),
        };
        text.push(decoded);
        rest = &rest[used..];
    }
    text
}

/// `SeaRapids.read` over the text of a rapids file (its bytes as UTF-8): a patch for each line that is not blank and
/// not a comment, from its first five tab separated fields, or the exception the first bad line ends it in.
pub fn parse_tsv_str(content: &str) -> Result<Vec<Placed>, JavaError> {
    let mut placed = Vec::new();
    for line in content.split(['\n', '\r']) {
        if line.chars().all(java_whitespace) || line.starts_with('#') {
            continue;
        }
        // String.split drops the empty fields at the end, which is the tabs that end the line.
        let mut fields = line.trim_end_matches('\t').split('\t');
        let mut next = || -> Result<i32, JavaError> {
            match fields.next() {
                Some(field) => parse_int(field),
                None => Err(JavaError {
                    class: ARRAY_BOUNDS,
                    message: None,
                }),
            }
        };
        let (x, y) = (next()?, next()?);
        let (size_x, size_y, tier) = (next()?, next()?, next()?);
        placed.push(Placed {
            x,
            y,
            size_x,
            size_y,
            tier,
        });
    }
    Ok(placed)
}

/// `SeaRapids.read` over the bytes of a rapids file, which are decoded as `InputStreamReader` decodes UTF-8.
pub fn parse_tsv_bytes(bytes: &[u8]) -> Result<Vec<Placed>, JavaError> {
    parse_tsv_str(&decode_utf8(bytes))
}

// ───────────────────────────────── seam exports ─────────────────────────────────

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
            _ => {
                let _ = write!(out, "\\u{unit:04x}");
            }
        }
    }
    out.push('"');
    out
}

/// `SeamJson.errorObject`.
fn error_json(error: &JavaError) -> String {
    let message = error
        .message
        .as_deref()
        .map_or_else(|| "null".to_owned(), quote);
    format!("{{\"class\":{},\"message\":{message}}}", quote(error.class))
}

fn invalid(what: &str) -> String {
    format!("{{\"invalidInput\":{}}}", quote(what))
}

/// What the seam answers for a read: the patches in file order, or none and the exception.
fn patches_json(result: Result<Vec<Placed>, JavaError>) -> String {
    match result {
        Ok(placed) => {
            let mut out = String::from("{\"patches\":[");
            for (i, p) in placed.iter().enumerate() {
                let comma = if i > 0 { "," } else { "" };
                let _ = write!(
                    out,
                    "{comma}[{},{},{},{},{}]",
                    p.x, p.y, p.size_x, p.size_y, p.tier
                );
            }
            out.push_str("],\"error\":null}");
            out
        }
        Err(error) => format!("{{\"patches\":[],\"error\":{}}}", error_json(&error)),
    }
}

/// Port of `parseTsv` (`api/src/main/java/com/tonic/seams/RapidsSeam.java:64`).
pub fn parse_tsv(content: String) -> Result<String, String> {
    Ok(patches_json(parse_tsv_str(&content)))
}

/// Port of `parseTsvUtf8` (`api/src/main/java/com/tonic/seams/RapidsSeam.java:74`).
pub fn parse_tsv_utf8(tsv: Vec<i64>) -> Result<String, String> {
    let bytes: Vec<u8> = tsv.iter().map(|&b| b as u8).collect();
    Ok(patches_json(parse_tsv_bytes(&bytes)))
}

/// Why the seam makes no tile map of flat patches: the patches are refused, or no case may ask for them.
enum Refusal {
    Java(JavaError),
    Invalid(&'static str),
}

/// The tile map of flat patches (five numbers each, as `RapidsSeam.rapids` has them): refused as `Rapids.Patch`
/// refuses them, else not made for patches that cover more than [`MOST_TILES`] tiles.
fn build(flat: &[[i64; 5]]) -> Result<Rapids, Refusal> {
    let patches: Vec<Patch> = flat
        .iter()
        .map(|&[x, y, size_x, size_y, stacks]| Patch {
            x: x as i32,
            y: y as i32,
            size_x: size_x as i32,
            size_y: size_y as i32,
            stacks: stacks as i32,
        })
        .collect();
    validate(&patches).map_err(Refusal::Java)?;
    let tiles = patches.iter().fold(0i64, |sum, p| {
        (sum + i64::from(p.size_x) * i64::from(p.size_y)).min(MOST_TILES + 1)
    });
    if tiles > MOST_TILES {
        return Err(Refusal::Invalid("tiles"));
    }
    Rapids::from_patches(&patches).map_err(Refusal::Java)
}

/// Port of `lookup` (`api/src/main/java/com/tonic/seams/RapidsSeam.java:87`).
pub fn lookup(flat_patches: Vec<i64>, query_xy: Vec<i64>) -> Result<String, String> {
    let (patches, queries) = (flat_patches.as_chunks::<5>(), query_xy.as_chunks::<2>());
    if !patches.1.is_empty() {
        return Ok(invalid("patches"));
    }
    if !queries.1.is_empty() {
        return Ok(invalid("queries"));
    }
    Ok(match build(patches.0) {
        Err(Refusal::Invalid(what)) => invalid(what),
        Err(Refusal::Java(error)) => format!(
            "{{\"isEmpty\":null,\"queries\":[],\"error\":{}}}",
            error_json(&error)
        ),
        Ok(rapids) => {
            let mut out = format!("{{\"isEmpty\":{},\"queries\":[", rapids.is_empty());
            for (i, &[x, y]) in queries.0.iter().enumerate() {
                let packed = rapids.at(x as i32, y as i32);
                let comma = if i > 0 { "," } else { "" };
                let _ = write!(
                    out,
                    "{comma}[{packed},{},{}]",
                    patch_of(packed),
                    stacks_of(packed)
                );
            }
            out.push_str("],\"error\":null}");
            out
        }
    })
}

/// Port of `entered` (`api/src/main/java/com/tonic/seams/RapidsSeam.java:121`).
pub fn entered(flat_patches: Vec<i64>, query_pairs_xy: Vec<i64>) -> Result<String, String> {
    let (patches, pairs) = (
        flat_patches.as_chunks::<5>(),
        query_pairs_xy.as_chunks::<4>(),
    );
    if !patches.1.is_empty() {
        return Ok(invalid("patches"));
    }
    if !pairs.1.is_empty() {
        return Ok(invalid("pairs"));
    }
    Ok(match build(patches.0) {
        Err(Refusal::Invalid(what)) => invalid(what),
        Err(Refusal::Java(error)) => {
            format!("{{\"entered\":[],\"error\":{}}}", error_json(&error))
        }
        Ok(rapids) => {
            let mut out = String::from("{\"entered\":[");
            for (i, &[hx, hy, bx, by]) in pairs.0.iter().enumerate() {
                let here = rapids.at(hx as i32, hy as i32);
                let before = rapids.at(bx as i32, by as i32);
                let comma = if i > 0 { "," } else { "" };
                let _ = write!(
                    out,
                    "{comma}[{here},{before},{}]",
                    entered_stacks(here, before)
                );
            }
            out.push_str("],\"error\":null}");
            out
        }
    })
}

/// Port of `enteredPacked` (`api/src/main/java/com/tonic/seams/RapidsSeam.java:153`).
pub fn entered_packed(here_before: Vec<i64>) -> Result<String, String> {
    let (pairs, rest) = here_before.as_chunks::<2>();
    if !rest.is_empty() {
        return Ok(invalid("pairs"));
    }
    let mut out = String::from("{\"entered\":[");
    for (i, &[here, before]) in pairs.iter().enumerate() {
        let (here, before) = (here as i32, before as i32);
        let comma = if i > 0 { "," } else { "" };
        let _ = write!(
            out,
            "{comma}[{},{},{},{},{}]",
            patch_of(here),
            stacks_of(here),
            patch_of(before),
            stacks_of(before),
            entered_stacks(here, before)
        );
    }
    out.push_str("]}");
    Ok(out)
}

/// Port of `boostNext` (`api/src/main/java/com/tonic/seams/RapidsSeam.java:183`).
pub fn boost_next(stacks: i64, clock: i64, entered: i64) -> Result<String, String> {
    Ok(
        match next_boost(stacks as i32, clock as i32, entered as i32) {
            Ok(packed) => format!(
                "{{\"packed\":{packed},\"stacks\":{},\"clock\":{},\"error\":null}}",
                packed >> 8,
                packed & 0xFF
            ),
            Err(error) => format!(
                "{{\"packed\":null,\"stacks\":null,\"clock\":null,\"error\":{}}}",
                error_json(&error)
            ),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch(x: i32, y: i32, size_x: i32, size_y: i32, stacks: i32) -> Patch {
        Patch {
            x,
            y,
            size_x,
            size_y,
            stacks,
        }
    }

    fn read(content: &str) -> Vec<(i32, i32, i32, i32, i32)> {
        let placed = parse_tsv_str(content).unwrap();
        let fields = |p: &Placed| (p.x, p.y, p.size_x, p.size_y, p.tier);
        placed.iter().map(fields).collect()
    }

    fn refused(content: &str) -> (&'static str, Option<String>) {
        let error = parse_tsv_str(content).unwrap_err();
        (error.class, error.message)
    }

    fn number_format(field: &str) -> (&'static str, Option<String>) {
        (
            NUMBER_FORMAT,
            Some(format!("For input string: \"{field}\"")),
        )
    }

    #[test]
    fn lines_end_at_lf_cr_and_crlf_and_blank_lines_and_comments_are_skipped() {
        let text =
            "# c\r\n1\t2\t3\t4\t5\r\n\r\n \t\u{3000}\u{b}\u{c}\u{1c}\r# again\n-6\t7\t8\t9\t10";
        assert_eq!(read(text), [(1, 2, 3, 4, 5), (-6, 7, 8, 9, 10)]);
        assert_eq!(read(""), []);
        assert_eq!(read("\r\n\n\r"), []);
        // what looks blank and is not to Java, and a comment is only at column 0
        for line in [
            "\u{a0}", "\u{2007}", "\u{202f}", "\u{feff}", "\u{85}", "\u{200b}", "\u{180e}", " #",
            "\u{0}",
        ] {
            assert_eq!(
                refused(&format!("{line}\n")),
                number_format(line),
                "{line:?}"
            );
        }
        assert_eq!(refused("\t#"), number_format(""));
        // U+2028 does not end a line: it is in the field
        assert_eq!(
            refused("1\t2\t3\t4\t5\u{2028}6"),
            number_format("5\u{2028}6")
        );
        // a byte order mark is a character
        assert_eq!(refused("\u{feff}1\t2\t3\t4\t5"), number_format("\u{feff}1"));
        assert_eq!(refused("\u{feff}# c\n"), number_format("\u{feff}# c"));
    }

    #[test]
    fn fields_are_read_in_order_and_the_tabs_that_end_a_line_are_not_fields() {
        assert_eq!(read("1\t2\t3\t4\t5\t\t\t"), [(1, 2, 3, 4, 5)]);
        assert_eq!(read("1\t2\t3\t4\t5\t6\tx\t"), [(1, 2, 3, 4, 5)]);
        let missing = (ARRAY_BOUNDS, None);
        assert_eq!(refused("1\t2\t3\t4\t"), missing);
        assert_eq!(refused("1\t2\t3\t4\t\t"), missing);
        assert_eq!(refused("7"), missing);
        assert_eq!(refused("1\t2\tx"), number_format("x"));
        assert_eq!(refused("1\t\t3\t4\t5"), number_format(""));
        assert_eq!(refused("\t2\t3\t4\t5"), number_format(""));
        assert_eq!(refused("x\ty"), number_format("x"));
        // a bad line ends the read: nothing before it is returned
        assert_eq!(
            refused("1\t2\t3\t4\t5\n1\t2\t3\t4\t99999999999"),
            number_format("99999999999")
        );
    }

    #[test]
    fn numbers_are_what_integer_parse_int_takes() {
        let numbers = [
            ("0", 0),
            ("+0", 0),
            ("-0", 0),
            ("+5", 5),
            ("-5", -5),
            ("007", 7),
            ("\u{663}", 3),
            ("\u{ff11}\u{ff12}", 12),
        ];
        let limits = [
            ("2147483647", i32::MAX),
            ("+2147483647", i32::MAX),
            ("-2147483648", i32::MIN),
            ("-000000000002147483648", i32::MIN),
        ];
        for (text, value) in numbers.into_iter().chain(limits) {
            assert_eq!(parse_int(text), Ok(value), "{text}");
        }
        let bad = [
            "",
            "+",
            "-",
            "--1",
            "+-1",
            "1-",
            " 1",
            "1 ",
            "1.0",
            "0x1",
            "\u{a0}1",
            "2147483648",
            "-2147483649",
            "99999999999999999999",
            "\u{b2}",
            "\u{2160}",
            "\u{4e00}",
            "\u{1d7ce}",
        ];
        for text in bad {
            assert_eq!(
                parse_int(text),
                Err(JavaError::new(
                    NUMBER_FORMAT,
                    format!("For input string: \"{text}\"")
                )),
                "{text:?}"
            );
        }
        // the decimal digits of every script in the BMP, and the chars either side of each run
        for zero in DIGIT_ZEROS {
            let digits: String = (0..10).filter_map(|i| char::from_u32(zero + i)).collect();
            assert_eq!(parse_int(&digits), Ok(123_456_789), "{zero:x}");
            for outside in [zero - 1, zero + 10] {
                assert_eq!(
                    char::from_u32(outside).and_then(decimal_digit),
                    None,
                    "{outside:x}"
                );
            }
        }
    }

    #[test]
    fn java_whitespace_is_the_25_characters_it_lists() {
        let blank: Vec<u32> = (0..0x10000u32)
            .filter(|&c| char::from_u32(c).is_some_and(java_whitespace))
            .collect();
        let listed = [
            0x9, 0xa, 0xb, 0xc, 0xd, 0x1c, 0x1d, 0x1e, 0x1f, 0x20, 0x1680, 0x2000, 0x2001, 0x2002,
            0x2003, 0x2004, 0x2005, 0x2006, 0x2008, 0x2009, 0x200a, 0x2028, 0x2029, 0x205f, 0x3000,
        ];
        assert_eq!(blank, listed);
    }

    #[test]
    fn utf8_is_decoded_as_jdk_11_decodes_it() {
        let r = 0xFFFD;
        let cases: [(&[u8], &[u32]); 32] = [
            (&[0xC2, 0x80], &[0x80]),
            (&[0xEF, 0xBB, 0xBF], &[0xFEFF]),
            (&[0xF4, 0x8F, 0xBF, 0xBF], &[0x10FFFF]),
            (
                &[0x41, 0xE2, 0x82, 0xAC, 0xF0, 0x9F, 0x98, 0x80],
                &[0x41, 0x20AC, 0x1F600],
            ),
            (&[0xED, 0x9F, 0xBF], &[0xD7FF]),
            // a surrogate is one replacement for its three bytes, or its two at the end
            (&[0xED, 0xA0, 0x80], &[r]),
            (&[0xED, 0xBF, 0xBF], &[r]),
            (&[0xED, 0xA0], &[r]),
            (&[0xED, 0xA0, 0x41], &[r, 0x41]),
            (&[0xED, 0xAF, 0xBF, 0xED, 0xB0, 0x80], &[r, r]),
            // overlong forms and what is out of range are a replacement for each byte
            (&[0xC0, 0x80], &[r, r]),
            (&[0xE0, 0x80, 0x80], &[r, r, r]),
            (&[0xE0, 0x9F, 0xBF], &[r, r, r]),
            (&[0xF0, 0x80, 0x80, 0x80], &[r, r, r, r]),
            (&[0xF4, 0x90, 0x80, 0x80], &[r, r, r, r]),
            (&[0xF8, 0x88, 0x80, 0x80, 0x80], &[r, r, r, r, r]),
            (&[0xFF], &[r]),
            (&[0x80], &[r]),
            // a sequence that is cut short is one replacement, whatever cut it
            (&[0xE2, 0x82, 0x41], &[r, 0x41]),
            (&[0xE2, 0x41, 0x42], &[r, 0x41, 0x42]),
            (&[0xF0, 0x9F, 0x98, 0x41], &[r, 0x41]),
            (&[0xF0, 0x9F, 0x41, 0x42], &[r, 0x41, 0x42]),
            (&[0xF1, 0x80, 0x41, 0x80], &[r, 0x41, r]),
            (&[0xC2, 0x41], &[r, 0x41]),
            // and so is one the input ends in, of any length that was still valid
            (&[0xE2, 0x82], &[r]),
            (&[0xF0, 0x9F, 0x98], &[r]),
            (&[0xF0, 0x9F], &[r]),
            (&[0xC3, 0xA9, 0xC3], &[0xE9, r]),
            (&[0xE0, 0x80], &[r, r]),
            (&[0xF4, 0x90], &[r, r]),
            (&[0xF0, 0x80], &[r, r]),
            (&[0xF8], &[r]),
        ];
        for (bytes, expected) in cases {
            let decoded: Vec<u32> = decode_utf8(bytes).chars().map(u32::from).collect();
            assert_eq!(decoded, expected, "{bytes:x?}");
        }
    }

    #[test]
    fn patches_are_numbered_from_one_and_a_later_patch_covers_an_earlier_one() {
        let rapids = Rapids::from_patches(&[patch(0, 0, 4, 4, 1), patch(2, 2, 4, 4, 2)]).unwrap();
        let at = [
            rapids.at(0, 0),
            rapids.at(1, 3),
            rapids.at(2, 2),
            rapids.at(5, 5),
            rapids.at(6, 6),
            rapids.at(-1, 0),
        ];
        assert_eq!(
            at,
            [(1 << 2) | 1, (1 << 2) | 1, (2 << 2) | 2, (2 << 2) | 2, 0, 0]
        );
        assert!(!rapids.is_empty());
        assert!(Rapids::default().is_empty());
        assert!(Rapids::from_patches(&[]).unwrap().is_empty());
        assert_eq!((patch_of(10), stacks_of(10)), (2, 2));
    }

    #[test]
    fn a_negative_y_stays_out_of_x_and_tiles_wrap_in_32_bits() {
        let patches = [
            patch(1, -1, 1, 1, 1),
            patch(2, -1, 1, 1, 2),
            patch(i32::MAX, 0, 2, 1, 3),
            patch(0, i32::MAX, 1, 2, 1),
        ];
        let rapids = Rapids::from_patches(&patches).unwrap();
        assert_eq!(
            (
                rapids.at(1, -1),
                rapids.at(2, -1),
                rapids.at(3, -1),
                rapids.at(0, -1)
            ),
            ((1 << 2) | 1, (2 << 2) | 2, 0, 0)
        );
        // x = MAX and x = MIN are the two tiles of the third patch, y = MAX and y = MIN of the fourth
        assert_eq!(
            (
                rapids.at(i32::MAX, 0),
                rapids.at(i32::MIN, 0),
                rapids.at(i32::MIN + 1, 0)
            ),
            ((3 << 2) | 3, (3 << 2) | 3, 0)
        );
        assert_eq!(
            (
                rapids.at(0, i32::MAX),
                rapids.at(0, i32::MIN),
                rapids.at(0, i32::MIN + 1)
            ),
            ((4 << 2) | 1, (4 << 2) | 1, 0)
        );
    }

    #[test]
    fn entering_is_a_change_of_patch_not_of_stacks() {
        let (a, b, a_again) = ((1 << 2) | 2, (2 << 2) | 2, (1 << 2) | 3);
        assert_eq!(entered_stacks(a, 0), 2);
        assert_eq!(entered_stacks(0, a), 0);
        assert_eq!(entered_stacks(0, 0), 0);
        assert_eq!(entered_stacks(a, a), 0);
        assert_eq!(entered_stacks(a, a_again), 0);
        assert_eq!(entered_stacks(b, a), 2);
        // patch numbers shift unsigned, whatever the int
        assert_eq!(
            (
                patch_of(-1),
                patch_of(i32::MIN),
                stacks_of(-1),
                stacks_of(i32::MIN)
            ),
            (0x3FFF_FFFF, 0x2000_0000, 3, 0)
        );
        assert_eq!(entered_stacks(-1, 0), 3);
    }

    #[test]
    fn patches_are_refused_as_rapids_patch_refuses_them() {
        let refusal = |size_x: i32, size_y: i32, stacks: i32| JavaError {
            class: ILLEGAL_ARGUMENT,
            message: Some(format!(
                "sizes must be positive and stacks 1 to 3, were {size_x}x{size_y} and {stacks}"
            )),
        };
        for (size_x, size_y, stacks) in [
            (1, 1, 0),
            (1, 1, 4),
            (1, 1, -1),
            (0, 1, 1),
            (1, 0, 1),
            (-1, 1, 1),
            (1, -1, 1),
            (i32::MIN, i32::MAX, i32::MAX),
        ] {
            let patches = [
                patch(0, 0, 1, 1, 1),
                patch(0, 0, size_x, size_y, stacks),
                patch(0, 0, 0, 0, 0),
            ];
            assert_eq!(
                Rapids::from_patches(&patches).err(),
                Some(refusal(size_x, size_y, stacks))
            );
        }
    }

    #[test]
    fn boost_gains_holds_and_decays_as_the_server_does() {
        assert_eq!(next_boost(0, 0, 0), Ok(0));
        assert_eq!(next_boost(0, 0, 2), Ok(pack(2, 0)));
        assert_eq!(next_boost(0, 0, 100), Ok(pack(15, 0)));
        assert_eq!(next_boost(3, 7, 1), Ok(pack(4, 0)));
        assert_eq!(next_boost(15, 7, 3), Ok(pack(15, 0)));
        assert_eq!(next_boost(3, 7, 0), Ok(pack(3, 8)));
        assert_eq!(next_boost(3, 13, 0), Ok(pack(3, 14)));
        assert_eq!(next_boost(3, 14, 0), Ok(pack(1, 11)));
        assert_eq!(next_boost(2, 14, 0), Ok(0));
        assert_eq!(next_boost(1, 14, 0), Ok(0));
        assert_eq!(next_boost(5, 3, -4), Ok(pack(5, 4)));
        assert_eq!(next_boost(0, 14, i32::MIN), Ok(0));
        for (stacks, clock) in [(-1, 0), (16, 0), (0, -1), (0, 15), (i32::MIN, i32::MAX)] {
            let message =
                format!("stacks must be 0 to 15 and clock 0 to 14, were {stacks} and {clock}");
            assert_eq!(
                next_boost(stacks, clock, 1),
                Err(JavaError::new(ILLEGAL_ARGUMENT, message))
            );
        }
    }

    #[test]
    fn the_seam_answers_in_the_json_the_java_seam_writes() {
        assert_eq!(
            quote("a\"b\\c\u{1}\u{7f}\u{e9}\u{1f600}"),
            "\"a\\\"b\\\\c\\u0001\\u007f\\u00e9\\ud83d\\ude00\""
        );
        let patches = vec![10, 20, 2, 2, 1, 11, 21, 3, 3, 2];
        let queries = vec![10, 20, 11, 21, 12, 23, 13, 23, 0, 0];
        assert_eq!(
            lookup(patches.clone(), queries).unwrap(),
            "{\"isEmpty\":false,\"queries\":[[5,1,1],[10,2,2],[10,2,2],[10,2,2],[0,0,0]],\"error\":null}"
        );
        assert_eq!(
            lookup(vec![], vec![0, 0]).unwrap(),
            "{\"isEmpty\":true,\"queries\":[[0,0,0]],\"error\":null}"
        );
        assert_eq!(
            entered(
                vec![0, 0, 2, 2, 1, 5, 5, 2, 2, 3],
                vec![0, 0, 9, 9, 5, 5, 0, 0]
            )
            .unwrap(),
            "{\"entered\":[[5,0,1],[11,5,3]],\"error\":null}"
        );
        assert_eq!(
            lookup(vec![1; 3], vec![]).unwrap(),
            "{\"invalidInput\":\"patches\"}"
        );
        assert_eq!(
            lookup(patches, vec![1]).unwrap(),
            "{\"invalidInput\":\"queries\"}"
        );
        assert_eq!(
            entered(vec![], vec![1, 2, 3]).unwrap(),
            "{\"invalidInput\":\"pairs\"}"
        );
        assert_eq!(
            entered_packed(vec![1]).unwrap(),
            "{\"invalidInput\":\"pairs\"}"
        );
        // the most tiles it builds, a refused patch before that, and the last of a map of them
        assert_eq!(
            lookup(vec![0, 0, 257, 256, 1], vec![]).unwrap(),
            "{\"invalidInput\":\"tiles\"}"
        );
        let huge = i64::from(i32::MAX);
        assert!(
            lookup(vec![0, 0, huge, huge, 1, 0, 0, 0, 1, 1], vec![])
                .unwrap()
                .contains("IllegalArgumentException")
        );
        assert_eq!(
            lookup(vec![0, 0, 256, 256, 1], vec![255, 255, 256, 256]).unwrap(),
            "{\"isEmpty\":false,\"queries\":[[5,1,1],[0,0,0]],\"error\":null}"
        );
        assert_eq!(
            boost_next(16, 0, 0).unwrap(),
            "{\"packed\":null,\"stacks\":null,\"clock\":null,\"error\":{\"class\":\"java.lang.IllegalArgumentException\",\"message\":\"stacks must be 0 to 15 and clock 0 to 14, were 16 and 0\"}}"
        );
        assert_eq!(
            boost_next(15, 14, 0).unwrap(),
            "{\"packed\":3339,\"stacks\":13,\"clock\":11,\"error\":null}"
        );
        assert_eq!(
            parse_tsv("1\t2\t3\t4\t".to_owned()).unwrap(),
            "{\"patches\":[],\"error\":{\"class\":\"java.lang.ArrayIndexOutOfBoundsException\",\"message\":null}}"
        );
        assert_eq!(
            parse_tsv_utf8(vec![49, 9, 50, 9, 51, 9, 52, 9, 53, 9, -1]).unwrap(),
            "{\"patches\":[[1,2,3,4,5]],\"error\":null}"
        );
        assert_eq!(
            parse_tsv_utf8(vec![-1]).unwrap(),
            "{\"patches\":[],\"error\":{\"class\":\"java.lang.NumberFormatException\",\"message\":\"For input string: \\\"\\ufffd\\\"\"}}"
        );
    }
}

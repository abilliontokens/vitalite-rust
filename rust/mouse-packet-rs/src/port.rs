//! The Rust port of `base-api/src/main/java/com/tonic/seams/MousePacketSeam.java`: the OSRS mouse movement packet
//! codec of `MousePacketEncoder` (`encode`) and `MousePacketDecoder` (`decode`, `test`).
//!
//! Production code (`vitalite-jni`, later) calls the typed `pub` items below; the seam exports (`encode_frames`,
//! `decode_mouse`, `test_mouse`) are thin adapters that write what the seam writes. `MousePacketEncoder` keeps its last
//! position and time in statics; here they are an [`EncoderState`] the caller owns. The packet id, which the Java
//! facade looks up in `packets.json`, and the `PacketBuffer` the facade makes of a payload stay Java.
//!
//! Reads run off the end the way `PacketBuffer.readByte` does on an `UnpooledHeapByteBuf`: the array's own
//! `ArrayIndexOutOfBoundsException`, whose message JDK 11 stops giving once C2 compiles the read, so it has none here.

#![forbid(unsafe_code)]

use std::fmt::Write;

/// `MousePacketEncoder.MAX_PACKET_SIZE`: a packet takes no more samples once its data is this long.
const MAX_PACKET_SIZE: usize = 246;
/// `MousePacketEncoder.MAX_SAMPLE_SIZE`: the longest sample, which the limit is not checked inside of.
const MAX_SAMPLE_SIZE: usize = 6;
/// Total length, average and remainder: the three bytes before the samples.
const HEADER: usize = 3;
/// The largest coordinate a packet carries; the smallest is -1, the pointer outside the viewport.
const MAX_COORD: i32 = u16::MAX as i32 - 1;
/// What an xlarge sample adds to its tick count: the first byte of the sample is then 224 or more.
const XLARGE_BASE: i32 = 0b111 << 13; // 57344
/// An xlarge sample keeps 13 bits of its ticks.
const XLARGE_TICKS: i32 = (1 << 13) - 1;
/// The id `packets.json` gives `OP_MOUSE_MOVEMENT`, which the seam's packets are made with.
const PACKET_ID: i32 = 19;

/// What `MousePacketEncoder` keeps between packets, to tell a duplicate from a move and to take time deltas: the
/// last position and time it encoded. A fresh encoder, and `MousePacketEncoder.reset()`, have `(-1, -1, -1)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncoderState {
    pub last_x: i32,
    pub last_y: i32,
    pub last_time: i64,
}

impl EncoderState {
    pub fn new() -> Self {
        Self {
            last_x: -1,
            last_y: -1,
            last_time: -1,
        }
    }
}

impl Default for EncoderState {
    fn default() -> Self {
        Self::new()
    }
}

/// How many samples of each of the four schemes a packet holds (`CompressionStats`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub small: i32,
    pub medium: i32,
    pub large: i32,
    pub xlarge: i32,
}

/// What `MousePacketEncoder.encode` gives: nothing when every sample is a duplicate (the facade returns null), else the
/// payload, how many samples it used up (duplicates count) and its stats.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EncodeOutcome {
    NoPacket,
    Packet {
        payload: Vec<u8>,
        consumed: i32,
        stats: Stats,
    },
}

/// `MousePacketEncoder.encode` over the points `(xs[i], ys[i], ts[i])` (the shortest array sets how many): clamps each
/// coordinate to `-1 ..= 65534`, consumes a point at the last position without encoding it or taking its time, writes
/// the smallest scheme that holds the move, and stops before a point once 246 bytes of samples are written. The state
/// moves on only when a packet is made.
pub fn encode(state: &mut EncoderState, xs: &[i32], ys: &[i32], ts: &[i64]) -> EncodeOutcome {
    let mut payload = Vec::with_capacity(HEADER + MAX_PACKET_SIZE + MAX_SAMPLE_SIZE);
    payload.extend_from_slice(&[0; HEADER]);
    let mut last = *state;
    let (mut encoded, mut consumed, mut total_millis_delta) = (0i32, 0i32, 0i32);
    let mut stats = Stats::default();
    for ((&x, &y), &time) in xs.iter().zip(ys).zip(ts) {
        if payload.len() - HEADER >= MAX_PACKET_SIZE {
            break;
        }
        let (x, y) = (x.clamp(-1, MAX_COORD), y.clamp(-1, MAX_COORD));
        if x == last.last_x && y == last.last_y {
            consumed += 1;
            continue;
        }
        let (dx, dy, dticks) = if last.last_time == -1 {
            (x, y, i32::MAX)
        } else {
            let delta_ms = time.wrapping_sub(last.last_time);
            total_millis_delta = total_millis_delta.wrapping_add((delta_ms % 20) as i32);
            (
                x.wrapping_sub(last.last_x),
                y.wrapping_sub(last.last_y),
                (delta_ms / 20) as i32,
            )
        };
        encode_sample(&mut payload, &mut stats, (dx, dy, dticks), (x, y));
        consumed += 1;
        encoded += 1;
        last = EncoderState {
            last_x: x,
            last_y: y,
            last_time: time,
        };
    }
    if encoded == 0 {
        return EncodeOutcome::NoPacket;
    }
    payload[0] = (payload.len() - HEADER + 2) as u8;
    payload[1] = (total_millis_delta / encoded) as u8;
    payload[2] = (total_millis_delta % encoded) as u8;
    *state = last;
    EncodeOutcome::Packet {
        payload,
        consumed,
        stats,
    }
}

/// `MousePacketEncoder.encodeSample`: small (2 bytes) for under 8 ticks and a step within 32, medium (3) for under 32
/// ticks and a step within 128, large (5) for under 32 ticks, else xlarge (6). Large and xlarge carry the position, as
/// one int, where the viewport exit and `(0, 32768)` both make `Integer.MIN_VALUE`. Ticks below 0 are written as they
/// wrap.
fn encode_sample(
    out: &mut Vec<u8>,
    stats: &mut Stats,
    (dx, dy, dticks): (i32, i32, i32),
    (x, y): (i32, i32),
) {
    let absolute = if x != -1 && y != -1 {
        x | (y << 16)
    } else {
        i32::MIN
    };
    if dticks < 8 && (-32..32).contains(&dx) && (-32..32).contains(&dy) {
        let packed = (dticks << 12)
            .wrapping_add(dy + 32)
            .wrapping_add((dx + 32) << 6);
        out.extend_from_slice(&[(packed >> 8) as u8, packed as u8]);
        stats.small += 1;
    } else if dticks < 32 && (-128..128).contains(&dx) && (-128..128).contains(&dy) {
        let packed = (dy + 128) + ((dx + 128) << 8);
        out.push(dticks.wrapping_add(128) as u8);
        out.extend_from_slice(&[(packed >> 8) as u8, packed as u8]);
        stats.medium += 1;
    } else if dticks < 32 {
        out.push(dticks.wrapping_add(192) as u8);
        out.extend_from_slice(&absolute.to_be_bytes());
        stats.large += 1;
    } else {
        let ticks = (dticks & XLARGE_TICKS) + XLARGE_BASE;
        out.extend_from_slice(&[(ticks >> 8) as u8, ticks as u8]);
        out.extend_from_slice(&absolute.to_be_bytes());
        stats.xlarge += 1;
    }
}

/// One sample of a decoded packet, as `MousePacketDecoder.DecodedSample`. The deltas of a large or xlarge sample are 0:
/// it carries its position, and `(-1, -1)` for `Integer.MIN_VALUE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedSample {
    pub x: i32,
    pub y: i32,
    pub timestamp: i64,
    pub dx: i32,
    pub dy: i32,
    pub dticks: i32,
    pub kind: &'static str,
}

/// A decoded packet (`DecodedMousePacket`): its samples, the stats, the average and remainder of its header, and where
/// the reader stopped (it reads whole samples until it has read the total length or more).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decoded {
    pub samples: Vec<DecodedSample>,
    pub stats: Stats,
    pub avg: i32,
    pub remainder: i32,
    pub end_offset: i32,
}

/// A Java exception as the original throws it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JavaError {
    /// The dotted class name.
    pub class: &'static str,
    /// The exception's `getMessage()`; `None` for a null message.
    pub message: Option<String>,
}

impl JavaError {
    fn out_of_bounds() -> Self {
        Self {
            class: "java.lang.ArrayIndexOutOfBoundsException",
            message: None,
        }
    }
}

/// `PacketBuffer`'s cursor over the bytes of a buffer whose capacity is their number: every read at `offset` moves it
/// on, and a byte outside the array is the array's own exception.
struct Reader<'a> {
    bytes: &'a [u8],
    offset: i32,
}

impl Reader<'_> {
    fn at(&self, index: i32) -> Result<u8, JavaError> {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.bytes.get(i))
            .copied()
            .ok_or_else(JavaError::out_of_bounds)
    }

    fn byte(&mut self) -> Result<u8, JavaError> {
        let index = self.offset;
        self.offset = index.wrapping_add(1);
        self.at(index)
    }

    fn unsigned_short(&mut self) -> Result<i32, JavaError> {
        let high = self.at(self.offset)?;
        let low = self.at(self.offset.wrapping_add(1))?;
        self.offset = self.offset.wrapping_add(2);
        Ok((i32::from(high) << 8) | i32::from(low))
    }

    fn int(&mut self) -> Result<i32, JavaError> {
        Ok(i32::from_be_bytes([
            self.byte()?,
            self.byte()?,
            self.byte()?,
            self.byte()?,
        ]))
    }
}

/// `MousePacketDecoder.decode` of the packet that starts at `start_offset` of `payload`: three header bytes, then
/// samples from `(0, 0)` at time 0, each a step from the one before it (small, medium) or a position (large, xlarge),
/// until the bytes read reach the total length less the header's two. A read past the array, or before it, is the
/// `ArrayIndexOutOfBoundsException` the original throws.
pub fn decode(payload: &[u8], start_offset: i32) -> Result<Decoded, JavaError> {
    let mut reader = Reader {
        bytes: payload,
        offset: start_offset,
    };
    let total_length = i32::from(reader.byte()?);
    let avg = i32::from(reader.byte()?);
    let remainder = i32::from(reader.byte()?);
    let data_length = total_length - 2;
    let (mut x, mut y, mut time) = (0i32, 0i32, 0i64);
    let mut bytes_read = 0;
    let mut samples = Vec::new();
    let mut stats = Stats::default();
    while bytes_read < data_length {
        let (dx, dy, dticks, absolute, kind) = match reader.at(reader.offset)? {
            0..=127 => {
                let packed = reader.unsigned_short()?;
                stats.small += 1;
                bytes_read += 2;
                (
                    ((packed >> 6) & 63) - 32,
                    (packed & 63) - 32,
                    (packed >> 12) & 7,
                    None,
                    "SMALL",
                )
            }
            128..=191 => {
                let dticks = i32::from(reader.byte()?) - 128;
                let packed = reader.unsigned_short()?;
                stats.medium += 1;
                bytes_read += 3;
                (
                    ((packed >> 8) & 255) - 128,
                    (packed & 255) - 128,
                    dticks,
                    None,
                    "MEDIUM",
                )
            }
            192..=223 => {
                let dticks = i32::from(reader.byte()?) - 192;
                let packed = reader.int()?;
                stats.large += 1;
                bytes_read += 5;
                (0, 0, dticks, Some(packed), "LARGE")
            }
            224..=255 => {
                let dticks = (reader.unsigned_short()? - XLARGE_BASE) & XLARGE_TICKS;
                let packed = reader.int()?;
                stats.xlarge += 1;
                bytes_read += 6;
                (0, 0, dticks, Some(packed), "XLARGE")
            }
        };
        match absolute {
            None => {
                x = x.wrapping_add(dx);
                y = y.wrapping_add(dy);
            }
            Some(i32::MIN) => (x, y) = (-1, -1),
            Some(packed) => (x, y) = (packed & 0xFFFF, (packed >> 16) & 0xFFFF),
        }
        time = time.wrapping_add(i64::from(dticks.wrapping_mul(20)));
        samples.push(DecodedSample {
            x,
            y,
            timestamp: time,
            dx,
            dy,
            dticks,
            kind,
        });
    }
    Ok(Decoded {
        samples,
        stats,
        avg,
        remainder,
        end_offset: reader.offset,
    })
}

/// How many bytes a sample takes, by the scheme its first byte says.
fn sample_size(first: u8) -> usize {
    match first {
        0..=127 => 2,
        128..=191 => 3,
        192..=223 => 5,
        224..=255 => 6,
    }
}

/// `MousePacketDecoder.test` of `payload` (the bytes up to the writer index) from `start_offset`: whether it holds a
/// header of a total of 2 to 248, an average of 1 to 100 ms and a remainder of at most 20, then samples that tile
/// exactly the total less two, 1 to 63 of them. Anything it cannot read, or an offset before the array, is no.
pub fn test(payload: &[u8], start_offset: i32) -> bool {
    let size = payload.len() as i32;
    if size.wrapping_sub(start_offset) < 5 {
        return false;
    }
    let Some([total_length, avg, remainder, data @ ..]) = usize::try_from(start_offset)
        .ok()
        .and_then(|start| payload.get(start..))
    else {
        return false;
    };
    if !(2..=248).contains(total_length) || !(1..=100).contains(avg) || *remainder > 20 {
        return false;
    }
    let data_length = usize::from(*total_length) - 2;
    if data.len() < data_length {
        return false;
    }
    if data_length >= 2
        && data
            .first()
            .is_none_or(|&first| data_length < sample_size(first))
    {
        return false;
    }
    let (mut bytes_read, mut samples) = (0, 0);
    while bytes_read < data_length {
        let Some(&first) = data.get(bytes_read) else {
            return false;
        };
        bytes_read += sample_size(first);
        if bytes_read > data_length {
            return false;
        }
        samples += 1;
    }
    (1..=63).contains(&samples)
}

// ───────────────────────────────── seam exports ─────────────────────────────────

/// The text of a JSON string as `SeamJson.escapeString` writes it: quotes and backslashes escaped, and every UTF-16
/// code unit outside 0x20 ..= 0x7E as `\uxxxx`.
fn json_text(text: &str) -> String {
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

fn error_json(class: &str, message: Option<&str>) -> String {
    format!(
        "{{\"class\":{},\"message\":{}}}",
        json_text(class),
        message.map_or("null".to_string(), json_text)
    )
}

fn invalid(what: &str) -> String {
    format!("{{\"invalidInput\":{}}}", json_text(what))
}

fn stats_json(stats: &Stats) -> String {
    format!(
        "[{},{},{},{}]",
        stats.small, stats.medium, stats.large, stats.xlarge
    )
}

/// Port of `encodeFrames` (`base-api/src/main/java/com/tonic/seams/MousePacketSeam.java:47`).
pub fn encode_frames(
    xs: Vec<i64>,
    ys: Vec<i64>,
    ts: Vec<i64>,
    frame_starts: Vec<i64>,
) -> Result<String, String> {
    if xs.len() != ys.len() || xs.len() != ts.len() {
        return Ok(invalid("points"));
    }
    let starts: Vec<usize> = frame_starts
        .iter()
        .map_while(|&s| usize::try_from(s).ok().filter(|&s| s <= xs.len()))
        .collect();
    if starts.len() != frame_starts.len() || starts.windows(2).any(|pair| pair[0] > pair[1]) {
        return Ok(invalid("frameStarts"));
    }
    let (xs, ys): (Vec<i32>, Vec<i32>) = xs
        .iter()
        .zip(&ys)
        .map(|(&x, &y)| (x as i32, y as i32))
        .unzip();
    let mut state = EncoderState::new();
    let mut out = String::from("{\"frames\":[");
    let mut error = "null".to_string();
    for (frame, &start) in starts.iter().enumerate() {
        let end = starts.get(frame + 1).copied().unwrap_or(xs.len());
        if start == end {
            error = error_json(
                "java.lang.IllegalArgumentException",
                Some("Points cannot be null or empty"),
            );
            break;
        }
        if frame > 0 {
            out.push(',');
        }
        match encode(
            &mut state,
            &xs[start..end],
            &ys[start..end],
            &ts[start..end],
        ) {
            EncodeOutcome::NoPacket => out.push_str("null"),
            EncodeOutcome::Packet {
                payload,
                consumed,
                stats,
            } => {
                let hex: String = payload.iter().map(|byte| format!("{byte:02X}")).collect();
                let _ = write!(
                    out,
                    "{{\"packetId\":{PACKET_ID},\"hex\":\"{hex}\",\"size\":{},\"consumed\":{consumed},\"stats\":{}}}",
                    payload.len(),
                    stats_json(&stats)
                );
            }
        }
    }
    let _ = write!(out, "],\"error\":{error}}}");
    Ok(out)
}

/// Port of `decodeMouse` (`base-api/src/main/java/com/tonic/seams/MousePacketSeam.java:94`).
pub fn decode_mouse(payload: Vec<i64>, start_offset: i64) -> Result<String, String> {
    let bytes: Vec<u8> = payload.iter().map(|&byte| byte as u8).collect();
    Ok(match decode(&bytes, start_offset as i32) {
        Ok(decoded) => {
            let mut out = String::from("{\"samples\":[");
            for (i, s) in decoded.samples.iter().enumerate() {
                let _ = write!(
                    out,
                    "{}[{},{},{},{},{},{},\"{}\"]",
                    if i > 0 { "," } else { "" },
                    s.x,
                    s.y,
                    s.timestamp,
                    s.dx,
                    s.dy,
                    s.dticks,
                    s.kind
                );
            }
            let _ = write!(
                out,
                "],\"avg\":{},\"remainder\":{},\"stats\":{},\"offsetAfter\":{},\"error\":null}}",
                decoded.avg,
                decoded.remainder,
                stats_json(&decoded.stats),
                decoded.end_offset
            );
            out
        }
        Err(error) => format!(
            "{{\"samples\":[],\"avg\":null,\"remainder\":null,\"stats\":null,\"offsetAfter\":null,\"error\":{}}}",
            error_json(error.class, error.message.as_deref())
        ),
    })
}

/// Port of `testMouse` (`base-api/src/main/java/com/tonic/seams/MousePacketSeam.java:132`).
pub fn test_mouse(payload: Vec<i64>, start_offset: i64) -> Result<String, String> {
    let bytes: Vec<u8> = payload.iter().map(|&byte| byte as u8).collect();
    let start_offset = start_offset as i32;
    Ok(format!(
        "{{\"result\":{},\"offsetAfter\":{start_offset},\"error\":null}}",
        test(&bytes, start_offset)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(state: &mut EncoderState, points: &[(i32, i32, i64)]) -> EncodeOutcome {
        let xs: Vec<i32> = points.iter().map(|p| p.0).collect();
        let ys: Vec<i32> = points.iter().map(|p| p.1).collect();
        let ts: Vec<i64> = points.iter().map(|p| p.2).collect();
        encode(state, &xs, &ys, &ts)
    }

    fn payload_of(outcome: EncodeOutcome) -> (Vec<u8>, i32, Stats) {
        match outcome {
            EncodeOutcome::Packet {
                payload,
                consumed,
                stats,
            } => (payload, consumed, stats),
            EncodeOutcome::NoPacket => panic!("no packet"),
        }
    }

    #[test]
    fn first_packet_starts_with_an_xlarge_sample_and_the_state_carries_over() {
        let mut state = EncoderState::default();
        let (payload, consumed, stats) =
            payload_of(packet(&mut state, &[(100, 100, 1000), (101, 101, 1020)]));
        assert_eq!(
            payload,
            [0x0A, 0, 0, 0xFF, 0xFF, 0, 0x64, 0, 0x64, 0x18, 0x61]
        );
        assert_eq!(
            (consumed, stats),
            (
                2,
                Stats {
                    small: 1,
                    medium: 0,
                    large: 0,
                    xlarge: 1
                }
            )
        );
        assert_eq!(
            state,
            EncoderState {
                last_x: 101,
                last_y: 101,
                last_time: 1020
            }
        );
        // the duplicate is consumed without taking its time: 80 ms since 1020, 4 ticks
        let (payload, consumed, _) =
            payload_of(packet(&mut state, &[(101, 101, 1030), (5000, 5000, 1100)]));
        assert_eq!(payload, [7, 0, 0, 0xC4, 0x13, 0x88, 0x13, 0x88]);
        assert_eq!(consumed, 2);
    }

    #[test]
    fn duplicates_make_no_packet_and_leave_the_state() {
        let mut state = EncoderState::default();
        assert_eq!(
            packet(&mut state, &[(-1, -1, 5), (-5, i32::MIN, 9)]),
            EncodeOutcome::NoPacket
        );
        assert_eq!(state, EncoderState::new());
    }

    #[test]
    fn negative_time_deltas_wrap_into_the_header_bytes() {
        let mut state = EncoderState {
            last_x: 100,
            last_y: 100,
            last_time: 10_000,
        };
        let (payload, ..) = payload_of(packet(&mut state, &[(101, 100, 9_999)]));
        assert_eq!(payload, [4, 0xFF, 0, 0x08, 0x60]);
    }

    #[test]
    fn a_position_that_packs_to_int_min_decodes_as_the_viewport_exit() {
        let mut state = EncoderState {
            last_x: 0,
            last_y: 5,
            last_time: 0,
        };
        let (payload, ..) = payload_of(packet(&mut state, &[(0, 32768, 800)]));
        assert_eq!(payload[3..], [0xE0, 0x28, 0x80, 0, 0, 0]);
        let decoded = decode(&payload, 0).unwrap();
        assert_eq!(
            (
                decoded.samples[0].x,
                decoded.samples[0].y,
                decoded.samples[0].dticks
            ),
            (-1, -1, 40)
        );
    }

    #[test]
    fn a_packet_stops_before_the_point_that_finds_246_bytes_written() {
        let mut state = EncoderState {
            last_x: 0,
            last_y: 0,
            last_time: 0,
        };
        let xs: Vec<i32> = (0..200).map(|i| 1 + i % 30).collect();
        let ys = vec![0; 200];
        let ts: Vec<i64> = (1..=200).map(|i| i * 20).collect();
        let (payload, consumed, stats) = payload_of(encode(&mut state, &xs, &ys, &ts));
        assert_eq!((payload.len(), consumed, stats.small), (249, 123, 123));
        assert_eq!(payload[0], 248);
    }

    #[test]
    fn decode_reads_whole_samples_and_reports_where_it_stopped() {
        let decoded = decode(&[6, 4, 0, 0x10, 0x41, 0x81, 0x00, 0x10], 0).unwrap();
        let kinds: Vec<_> = decoded
            .samples
            .iter()
            .map(|s| (s.x, s.y, s.timestamp, s.kind))
            .collect();
        assert_eq!(kinds, [(-31, -31, 20, "SMALL"), (-159, -143, 40, "MEDIUM")]);
        assert_eq!(
            (decoded.avg, decoded.remainder, decoded.end_offset),
            (4, 0, 8)
        );
        // a total of 3 wants one data byte; the small sample that holds it takes two
        assert_eq!(
            decode(&[3, 1, 1, 0x10, 0x41, 0x10, 0x41], 0)
                .unwrap()
                .end_offset,
            5
        );
        assert!(decode(&[1, 1, 1], 0).unwrap().samples.is_empty());
    }

    #[test]
    fn decode_fails_on_the_read_that_leaves_the_array() {
        let out_of_bounds = JavaError::out_of_bounds();
        assert_eq!(
            decode(&[6, 4, 0, 0x10, 0x41], 0),
            Err(out_of_bounds.clone())
        );
        assert_eq!(decode(&[], 0), Err(out_of_bounds.clone()));
        assert_eq!(decode(&[2, 1, 1], -1), Err(out_of_bounds.clone()));
        assert_eq!(decode(&[2, 1, 1], 1), Err(out_of_bounds.clone()));
        assert_eq!(decode(&[2, 1, 1], i32::MAX), Err(out_of_bounds));
        assert!(decode(&[2, 1, 1], 0).is_ok());
    }

    #[test]
    fn large_samples_carry_positions_and_the_sentinel_is_the_viewport_exit() {
        let decoded = decode(&[7, 1, 1, 0xC0, 0x80, 0, 0, 0], 0).unwrap();
        assert_eq!(
            (
                decoded.samples[0].x,
                decoded.samples[0].y,
                decoded.stats.large
            ),
            (-1, -1, 1)
        );
        let decoded = decode(&[7, 1, 1, 0xC1, 0xFF, 0xFF, 0xFF, 0xFF], 0).unwrap();
        assert_eq!(
            (
                decoded.samples[0].x,
                decoded.samples[0].y,
                decoded.samples[0].dticks
            ),
            (65535, 65535, 1)
        );
    }

    #[test]
    fn test_accepts_exact_tilings_of_one_to_63_samples() {
        assert!(test(&[4, 5, 3, 0x20, 0x41], 0));
        assert!(test(&[9, 9, 4, 5, 3, 0x20, 0x41], 2));
        assert!(!test(&[4, 5, 3, 0x20, 0x41], -1));
        assert!(!test(&[4, 5, 3, 0x20, 0x41], 1));
        assert!(!test(&[2, 5, 3, 0, 0], 0));
        assert!(!test(&[4, 0, 3, 0x20, 0x41], 0));
        assert!(!test(&[4, 5, 21, 0x20, 0x41], 0));
        assert!(
            !test(&[5, 5, 3, 0x20, 0x41, 0], 0),
            "a tiling that overshoots by a byte"
        );
        assert!(!test(&[], 0));
        let mut sixty_four = vec![130, 5, 3];
        sixty_four.extend([0x20, 0x41].repeat(64));
        assert!(!test(&sixty_four, 0));
        let mut sixty_three = vec![128, 5, 3];
        sixty_three.extend([0x20, 0x41].repeat(63));
        assert!(test(&sixty_three, 0));
    }

    #[test]
    fn seam_json_matches_what_the_original_wrote() {
        let json = encode_frames(
            vec![100, 101, 101, 5000],
            vec![100, 101, 101, 5000],
            vec![1000, 1020, 1030, 1100],
            vec![0, 2],
        )
        .unwrap();
        assert_eq!(
            json,
            r#"{"frames":[{"packetId":19,"hex":"0A0000FFFF006400641861","size":11,"consumed":2,"stats":[1,0,0,1]},{"packetId":19,"hex":"070000C413881388","size":8,"consumed":2,"stats":[0,0,1,0]}],"error":null}"#
        );
        assert_eq!(
            encode_frames(vec![1, 2], vec![1, 2], vec![5, 6], vec![0, 2]).unwrap(),
            r#"{"frames":[{"packetId":19,"hex":"0A0001FFFF000100010861","size":11,"consumed":2,"stats":[1,0,0,1]}],"error":{"class":"java.lang.IllegalArgumentException","message":"Points cannot be null or empty"}}"#
        );
        assert_eq!(
            encode_frames(vec![1, 2], vec![1, 2], vec![5, 6], vec![0, 1, 0]).unwrap(),
            r#"{"invalidInput":"frameStarts"}"#
        );
        assert_eq!(
            encode_frames(vec![1, 2], vec![1], vec![5, 6], vec![0]).unwrap(),
            r#"{"invalidInput":"points"}"#
        );
        assert_eq!(
            encode_frames(vec![-1], vec![-1], vec![5], vec![0]).unwrap(),
            r#"{"frames":[null],"error":null}"#
        );
        assert_eq!(
            test_mouse(vec![4, 5, 3, 0x20, 0x41], -1).unwrap(),
            r#"{"result":false,"offsetAfter":-1,"error":null}"#
        );
        assert_eq!(
            decode_mouse(vec![2, 1, 1], -1).unwrap(),
            r#"{"samples":[],"avg":null,"remainder":null,"stats":null,"offsetAfter":null,"error":{"class":"java.lang.ArrayIndexOutOfBoundsException","message":null}}"#
        );
        assert_eq!(
            json_text("a\"b\\c\u{e9}\n"),
            "\"a\\\"b\\\\c\\u00e9\\u000a\""
        );
    }
}

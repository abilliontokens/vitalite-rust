//! The Rust port of `base-api/src/main/java/com/tonic/seams/TrajectorySeam.java`: the mouse movement generator of
//! `TrajectoryGenerator` with the recorded-trajectory database, the adaptive profile, the similarity retrieval, the dynamic
//! time warping and the noise it stands on.
//!
//! Production code (`vitalite-jni`) calls the typed `pub` items: [`Database`], [`GeneratorState`], [`generate`],
//! [`warp`], [`blend`], [`analyze_database`], [`JavaRandom`], and, for the file the database is kept in, [`save_vt2`]
//! and [`load_vt2`]. The seam exports (`generate_series` and its four siblings) are adapters that write what the seam
//! writes; no export reaches the two `.vt2` entries (the original wrote Java serialization, which the seam does not
//! touch), so they are held by `tests/port.rs` and not by the recorded cases. Time is an argument throughout, as in the
//! seam: where the originals read the wall clock the caller passes it in, and where they print, [`generate`] returns the
//! lines for the caller to print.
//!
//! Arithmetic is Java's: `int` sums and products wrap, a `double` turns into an `int` by saturating, `Math.round` is
//! JDK 11's, and `Math.min` and `Math.max` carry a NaN. `Math.atan2` is fdlibm's, as `libm::atan2` is, bit for bit;
//! `Random.nextGaussian` calls `StrictMath.log`, which is fdlibm's `__ieee754_log`, ported below because no platform
//! `ln` equals it in every bit. `Math.sin` and `Math.cos` are HotSpot's own intrinsics (Intel's LIBM), which round correctly
//! all but one argument in 800, where fdlibm and the platform libms round wrongly one in thirty and differ from one
//! platform to the next: the warp takes both from [`sin_cos`], which rounds them correctly itself. A last bit still
//! differs from Java's where the intrinsic does not round correctly, and shows only where a rotated coordinate lies within an
//! ulp of a half.

#![forbid(unsafe_code)]

use std::f64::consts::PI;

const CLOCK_START: i64 = 1_000;
const IAE: &str = "java.lang.IllegalArgumentException";
const IOOBE: &str = "java.lang.IndexOutOfBoundsException";
const AIOOBE: &str = "java.lang.ArrayIndexOutOfBoundsException";
const NPE: &str = "java.lang.NullPointerException";

/// A Java exception the original throws: its class and, when the JDK keeps one, its message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JavaError {
    pub class: &'static str,
    pub message: Option<String>,
}

impl JavaError {
    fn new(class: &'static str, message: &str) -> Self {
        Self {
            class,
            message: Some(message.to_string()),
        }
    }

    /// An exception whose message JDK 11 does not give deterministically (an index out of range: C2 drops it) or at all.
    fn bare(class: &'static str) -> Self {
        Self {
            class,
            message: None,
        }
    }
}

// ───────────────────────────────────────── java.util.Random ─────────────────────────────────────────

const MULTIPLIER: u64 = 0x5DEECE66D;
const MASK: u64 = (1 << 48) - 1;

/// `java.util.Random`: the 48-bit linear congruential generator and its polar-method Gaussian.
#[derive(Clone, Debug)]
pub struct JavaRandom {
    seed: u64,
    have_gaussian: bool,
    cached_gaussian: f64,
}

impl JavaRandom {
    pub fn new(seed: i64) -> Self {
        Self::from_state((seed as u64 ^ MULTIPLIER) & MASK, false, 0.0)
    }

    /// A generator in a state read off a `Random`: its 48-bit seed, `haveNextNextGaussian` and `nextNextGaussian`.
    pub fn from_state(seed48: u64, have_gaussian: bool, cached_gaussian: f64) -> Self {
        Self {
            seed: seed48 & MASK,
            have_gaussian,
            cached_gaussian,
        }
    }

    pub fn set_seed(&mut self, seed: i64) {
        self.seed = (seed as u64 ^ MULTIPLIER) & MASK;
        self.have_gaussian = false;
    }

    fn next(&mut self, bits: u32) -> i32 {
        self.seed = self.seed.wrapping_mul(MULTIPLIER).wrapping_add(0xB) & MASK;
        (self.seed >> (48 - bits)) as i32
    }

    /// `nextInt(bound)` for a positive bound, the only kind a caller gives (the generator passes 3); Java throws for
    /// the others, which this returns 0 for.
    pub fn next_int_bound(&mut self, bound: i32) -> i32 {
        if bound <= 0 {
            return 0;
        }
        let r = self.next(31);
        let m = bound - 1;
        if bound & m == 0 {
            return ((i64::from(bound) * i64::from(r)) >> 31) as i32;
        }
        let mut u = r;
        loop {
            let r = u % bound;
            if u.wrapping_sub(r).wrapping_add(m) >= 0 {
                return r;
            }
            u = self.next(31);
        }
    }

    pub fn next_double(&mut self) -> f64 {
        let high = i64::from(self.next(26)) << 27;
        (high + i64::from(self.next(27))) as f64 * (1.0 / (1u64 << 53) as f64)
    }

    pub fn next_gaussian(&mut self) -> f64 {
        if self.have_gaussian {
            self.have_gaussian = false;
            return self.cached_gaussian;
        }
        loop {
            let v1 = 2.0 * self.next_double() - 1.0;
            let v2 = 2.0 * self.next_double() - 1.0;
            let s = v1 * v1 + v2 * v2;
            if s < 1.0 && s != 0.0 {
                let multiplier = (-2.0 * log(s) / s).sqrt();
                self.cached_gaussian = v2 * multiplier;
                self.have_gaussian = true;
                return v1 * multiplier;
            }
        }
    }
}

/// fdlibm's `__ieee754_log`, which is what `StrictMath.log` runs.
fn log(x: f64) -> f64 {
    const LN2_HI: f64 = 0.6931471803691238;
    const LN2_LO: f64 = 1.9082149292705877e-10;
    const LG: [f64; 7] = [
        0.6666666666666735,
        0.3999999999940942,
        0.2857142874366239,
        0.22222198432149784,
        0.1818357216161805,
        0.15313837699209373,
        0.14798198605116586,
    ];
    let high_word = |v: f64| (v.to_bits() >> 32) as i32;
    let (mut x, mut hx, mut k) = (x, high_word(x), 0i32);
    if hx < 0x0010_0000 {
        if (hx & 0x7fff_ffff) as u32 | x.to_bits() as u32 == 0 {
            return f64::NEG_INFINITY;
        }
        if hx < 0 {
            return f64::NAN;
        }
        k -= 54;
        x *= f64::from_bits(0x4350000000000000);
        hx = high_word(x);
    }
    if hx >= 0x7ff0_0000 {
        return x + x;
    }
    k += (hx >> 20) - 1023;
    hx &= 0x000f_ffff;
    let i = (hx + 0x95f64) & 0x10_0000;
    x = f64::from_bits(
        u64::from((hx | (i ^ 0x3ff0_0000)) as u32) << 32 | x.to_bits() & 0xffff_ffff,
    );
    k += i >> 20;
    let f = x - 1.0;
    let dk = f64::from(k);
    if (0x000f_ffff & (2 + hx)) < 3 {
        if f == 0.0 {
            return if k == 0 {
                0.0
            } else {
                dk * LN2_HI + dk * LN2_LO
            };
        }
        // fdlibm spells this 0.33333333333333333, the double nearest a third
        let r = f * f * (0.5 - 1.0 / 3.0 * f);
        return if k == 0 {
            f - r
        } else {
            dk * LN2_HI - ((r - dk * LN2_LO) - f)
        };
    }
    let s = f / (2.0 + f);
    let z = s * s;
    let w = z * z;
    let t1 = w * (LG[1] + w * (LG[3] + w * LG[5]));
    let t2 = z * (LG[0] + w * (LG[2] + w * (LG[4] + w * LG[6])));
    let r = t2 + t1;
    if (hx - 0x6147a) | (0x6b851 - hx) > 0 {
        let hfsq = 0.5 * f * f;
        if k == 0 {
            f - (hfsq - s * (hfsq + r))
        } else {
            dk * LN2_HI - ((hfsq - (s * (hfsq + r) + dk * LN2_LO)) - f)
        }
    } else if k == 0 {
        f - s * (f - r)
    } else {
        dk * LN2_HI - ((s * (f - r) - dk * LN2_LO) - f)
    }
}

// ───────────────────────────────────────── Java's arithmetic ─────────────────────────────────────────

/// `Math.round(double)` of JDK 11: `floor(a + 1/2)` in exact arithmetic, saturating, NaN to 0.
fn round(a: f64) -> i64 {
    let bits = a.to_bits() as i64;
    let shift = 1074 - ((bits & 0x7ff0_0000_0000_0000) >> 52);
    if shift & -64 != 0 {
        return a as i64;
    }
    let r = (bits & 0x000f_ffff_ffff_ffff) | 0x0010_0000_0000_0000;
    (((if bits < 0 { -r } else { r }) >> shift) + 1) >> 1
}

/// `Math.min(double, double)`: a NaN wins, and -0.0 is below 0.0.
fn min(a: f64, b: f64) -> f64 {
    if a.is_nan() || (a == 0.0 && b == 0.0 && b.is_sign_negative()) {
        return if a.is_nan() { a } else { b };
    }
    if a <= b { a } else { b }
}

/// `Math.max(double, double)`: a NaN wins, and 0.0 is above -0.0.
fn max(a: f64, b: f64) -> f64 {
    if a.is_nan() || (a == 0.0 && b == 0.0 && a.is_sign_negative()) {
        return if a.is_nan() { a } else { b };
    }
    if a >= b { a } else { b }
}

/// `Math.sqrt(dx * dx + dy * dy)` of ints: the sum wraps as an int before it widens, so past 46340 a square can add
/// up negative and its root be NaN.
fn dist(dx: i32, dy: i32) -> f64 {
    f64::from(dx.wrapping_mul(dx).wrapping_add(dy.wrapping_mul(dy))).sqrt()
}

/// `String.format("%.{precision}f", v)`: Java rounds half up on the shortest decimal digits of the double, where Rust
/// rounds the exact binary value, so 0.125 is 0.13 here and 0.12 there.
fn java_fixed(v: f64, precision: usize) -> String {
    if !v.is_finite() {
        return match (v.is_nan(), v > 0.0) {
            (true, _) => "NaN",
            (_, true) => "Infinity",
            _ => "-Infinity",
        }
        .to_string();
    }
    let sci = format!("{:e}", v.abs());
    let (mantissa, exponent) = sci.split_once('e').unwrap_or((&sci, "0"));
    let point = exponent.parse::<i64>().unwrap_or(0) + 1;
    let keep = (point.max(0) + precision as i64 + 1) as usize;
    let mut kept: Vec<u8> = std::iter::repeat_n(0, usize::try_from(-point).unwrap_or(0))
        .chain(
            mantissa
                .bytes()
                .filter(u8::is_ascii_digit)
                .map(|d| d - b'0'),
        )
        .chain(std::iter::repeat(0))
        .take(keep)
        .collect();
    if kept.pop().is_some_and(|rounding| rounding >= 5) {
        match kept.iter().rposition(|&d| d != 9) {
            Some(at) => {
                kept[at] += 1;
                kept[at + 1..].fill(0);
            }
            None => {
                kept.fill(0);
                kept.insert(0, 1);
            }
        }
    }
    while kept.len() <= precision {
        kept.insert(0, 0);
    }
    let (whole, fraction) = kept.split_at(kept.len() - precision);
    let digits = |ds: &[u8]| ds.iter().map(|d| char::from(b'0' + d)).collect::<String>();
    format!(
        "{}{}{}{}",
        if v.is_sign_negative() { "-" } else { "" },
        digits(whole),
        if precision > 0 { "." } else { "" },
        digits(fraction)
    )
}

// ───────────────────────────────────────── points, metadata, the database ─────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
    pub t: i64,
}

/// `TrajectoryMetadata`: what a path is summed up as, for matching.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metadata {
    pub distance: f64,
    pub angle: f64,
    pub duration: i64,
    pub avg_velocity: f64,
    pub curvature: f64,
}

/// `TrajectoryMetadata.fromPoints`: all zeros for fewer than two points.
pub fn metadata_from_points(points: &[Point]) -> Metadata {
    let [start, .., end] = points else {
        return metadata_create(0, 0, 0, 0, 0);
    };
    let mut meta = metadata_create(start.x, start.y, end.x, end.y, end.t.wrapping_sub(start.t));
    meta.curvature = curvature(points);
    meta
}

/// `TrajectoryMetadata.create`: a movement that has not happened yet, so no curvature.
pub fn metadata_create(sx: i32, sy: i32, ex: i32, ey: i32, duration: i64) -> Metadata {
    let (dx, dy) = (ex.wrapping_sub(sx), ey.wrapping_sub(sy));
    let distance = dist(dx, dy);
    Metadata {
        distance,
        angle: libm::atan2(f64::from(dy), f64::from(dx)),
        duration,
        avg_velocity: if duration > 0 {
            distance / duration as f64
        } else {
            0.0
        },
        curvature: 0.0,
    }
}

/// The mean turn between the segments of a path.
fn curvature(points: &[Point]) -> f64 {
    let angle = |a: &Point, b: &Point| {
        libm::atan2(
            f64::from(b.y.wrapping_sub(a.y)),
            f64::from(b.x.wrapping_sub(a.x)),
        )
    };
    let turns: Vec<f64> = points
        .windows(3)
        .map(|w| normalize_angle(angle(&w[1], &w[2]) - angle(&w[0], &w[1])).abs())
        .collect();
    if turns.is_empty() {
        return 0.0;
    }
    turns.iter().fold(0.0, |sum, turn| sum + turn) / turns.len() as f64
}

fn normalize_angle(mut angle: f64) -> f64 {
    while angle > PI {
        angle -= 2.0 * PI;
    }
    while angle < -PI {
        angle += 2.0 * PI;
    }
    angle
}

/// `TrajectoryMetadata.computeSimilarity`: how alike a recorded path `a` is to a query `b`, from 0 to 1 (NaN for two
/// movements of no length, which the retrieval then drops).
pub fn compute_similarity(a: &Metadata, b: &Metadata) -> f64 {
    let distance_ratio = min(a.distance, b.distance) / max(a.distance, b.distance);
    if distance_ratio < 0.5 {
        return 0.0;
    }
    let angle_score = 1.0 - normalize_angle(a.angle - b.angle).abs() / PI;
    let curvature_score = max(0.0, 1.0 - (a.curvature - b.curvature).abs());
    let velocity_score = if a.avg_velocity > 0.0 && b.avg_velocity > 0.0 {
        min(a.avg_velocity, b.avg_velocity) / max(a.avg_velocity, b.avg_velocity)
    } else {
        0.5
    };
    distance_ratio * 0.4 + angle_score * 0.35 + velocity_score * 0.15 + curvature_score * 0.1
}

/// A recorded path: its points, what it is summed up as, and the clock `Database::add` stamped it with (what
/// `Trajectory.getRecordedTime` answers).
#[derive(Clone, Debug)]
pub struct Record {
    pub points: Vec<Point>,
    pub metadata: Metadata,
    pub recorded_time: i64,
}

/// `TrajectoryDatabase`: the recorded paths and when it last changed.
#[derive(Clone, Debug)]
pub struct Database {
    pub records: Vec<Record>,
    pub last_update_time: i64,
}

impl Database {
    pub fn new(now_ms: i64) -> Self {
        Self {
            records: Vec::new(),
            last_update_time: now_ms,
        }
    }

    /// `addTrajectory`: a path of fewer than two points is dropped and leaves the update time alone.
    pub fn add(&mut self, points: &[Point], now_ms: i64) {
        self.add_owned(points.to_vec(), now_ms);
    }

    /// [`Database::add`] for a path the caller owns, which is kept as it is: what the bindings and `load_vt2` use, so
    /// that a path is not copied twice.
    pub fn add_owned(&mut self, points: Vec<Point>, now_ms: i64) {
        if points.len() >= 2 {
            let metadata = metadata_from_points(&points);
            self.records.push(Record {
                points,
                metadata,
                recorded_time: now_ms,
            });
            self.last_update_time = now_ms;
        }
    }

    /// `findSimilar`: the indices of up to `count` records that score above 0.3 against `query`, best first and, among
    /// equal scores, oldest first. A negative `count` is the `IllegalArgumentException` of `Stream.limit`, once the
    /// database is not empty.
    pub fn find_similar(&self, query: &Metadata, count: i32) -> Result<Vec<usize>, JavaError> {
        if self.records.is_empty() {
            return Ok(Vec::new());
        }
        let limit = usize::try_from(count).map_err(|_| JavaError::new(IAE, &count.to_string()))?;
        let mut scored: Vec<(usize, f64)> = (self.records.iter().enumerate())
            .map(|(i, r)| (i, compute_similarity(&r.metadata, query)))
            .filter(|&(_, score)| score > 0.3)
            .collect();
        scored.sort_by(|a, b| (-a.1).total_cmp(&(-b.1)));
        Ok(scored.into_iter().take(limit).map(|(i, _)| i).collect())
    }
}

// ───────────────────────────────────────── the `.vt2` file ─────────────────────────────────────────

/// The first four bytes of a `.vt2` file: `VT2` and a NUL.
const VT2_MAGIC: [u8; 4] = *b"VT2\0";
const VT2_VERSION: u32 = 1;
/// The bytes of a point in a `.vt2` file: an `i32` x, an `i32` y and an `i64` time.
const VT2_POINT_LEN: usize = 16;

/// The database as a `.vt2` file, which `TrajectoryService` keeps in place of the Java serialization of the original:
/// `VT2\0`, a `u32` version (1) and a `u32` record count, then each record as a `u32` point count and its points as an
/// `i32` x, an `i32` y and an `i64` time, all little-endian. What the records are summed up as and when they were
/// recorded are not kept: reading the file makes them again.
pub fn save_vt2(db: &Database) -> Vec<u8> {
    let points: usize = db.records.iter().map(|r| r.points.len()).sum();
    let mut out = Vec::with_capacity(12 + 4 * db.records.len() + VT2_POINT_LEN * points);
    out.extend_from_slice(&VT2_MAGIC);
    out.extend_from_slice(&VT2_VERSION.to_le_bytes());
    out.extend_from_slice(&(db.records.len() as u32).to_le_bytes());
    for record in &db.records {
        out.extend_from_slice(&(record.points.len() as u32).to_le_bytes());
        for p in &record.points {
            out.extend_from_slice(&p.x.to_le_bytes());
            out.extend_from_slice(&p.y.to_le_bytes());
            out.extend_from_slice(&p.t.to_le_bytes());
        }
    }
    out
}

/// The next `len` bytes of `bytes`, which then move on past them; `None` when fewer are left.
fn take<'a>(bytes: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
    let (head, tail) = bytes.split_at_checked(len)?;
    *bytes = tail;
    Some(head)
}

fn take_u32(bytes: &mut &[u8]) -> Option<u32> {
    take(bytes, 4).map(|head| u32::from_le_bytes(le(head, 0)))
}

/// `N` bytes of `bytes` from `at`, a short stretch padded with zeros: [`take`] and `chunks_exact` never give one.
fn le<const N: usize>(bytes: &[u8], at: usize) -> [u8; N] {
    std::array::from_fn(|i| bytes.get(at + i).copied().unwrap_or_default())
}

/// `TrajectoryService.loadFromFile` over a `.vt2` file: the database takes on what the file holds. Once the header is
/// right (`VT2\0`, version 1, a record count) the database is emptied and stamped `now_ms`, as `clear(nowMillis)` does,
/// and the records are added in file order as `addTrajectory(points, nowMillis)` adds them: one of fewer than two points
/// is dropped and the others are stamped `now_ms`. The answer is the count in the header, whatever was dropped; bytes
/// after the last record are ignored. A wrong magic or version is an error before the database is touched. A file that
/// ends inside a record, or before its count is met, is an error that leaves the complete records before it in the
/// database.
pub fn load_vt2(db: &mut Database, bytes: &[u8], now_ms: i64) -> Result<u32, String> {
    let mut rest = bytes;
    if take(&mut rest, 4) != Some(&VT2_MAGIC[..]) {
        return Err("not a trajectory file: bad magic".to_string());
    }
    let Some(version) = take_u32(&mut rest) else {
        return Err("trajectory file ends inside its header".to_string());
    };
    if version != VT2_VERSION {
        return Err(format!("unsupported trajectory file version {version}"));
    }
    let Some(count) = take_u32(&mut rest) else {
        return Err("trajectory file ends inside its header".to_string());
    };
    db.records.clear();
    db.last_update_time = now_ms;
    for index in 0..count {
        let body = take_u32(&mut rest)
            .and_then(|n| usize::try_from(n).ok()?.checked_mul(VT2_POINT_LEN))
            .and_then(|len| take(&mut rest, len));
        let Some(body) = body else {
            return Err(format!(
                "trajectory file ends inside record {index} of {count}"
            ));
        };
        let (chunks, _) = body.as_chunks::<VT2_POINT_LEN>();
        let points = (chunks.iter())
            .map(|c| Point {
                x: i32::from_le_bytes(le(c, 0)),
                y: i32::from_le_bytes(le(c, 4)),
                t: i64::from_le_bytes(le(c, 8)),
            })
            .collect();
        db.add_owned(points, now_ms);
    }
    Ok(count)
}

// ───────────────────────────────────────── the adaptive profile ─────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bucket {
    pub min: f64,
    pub max: f64,
    pub avg_samples: i32,
    pub avg_duration_ms: i32,
}

/// `AdaptiveMovementProfile`: how many samples and how long, for the distances the database has enough of.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AdaptiveProfile {
    pub buckets: Vec<Bucket>,
    pub analyzed: i32,
}

impl AdaptiveProfile {
    pub fn has_data(&self) -> bool {
        !self.buckets.is_empty() && self.analyzed > 0
    }
}

const DISTANCE_BUCKETS: [f64; 8] = [0.0, 50.0, 100.0, 150.0, 200.0, 300.0, 500.0, f64::MAX];

/// `TrajectoryAnalyzer.analyzeDatabase`: nothing under 20 records; else a bucket for each distance range that 3 or more
/// records of at least 10 ms fall in, with the average sample count (1 to 10) and duration (50 to 800 ms).
pub fn analyze_database(db: &Database) -> AdaptiveProfile {
    let mut profile = AdaptiveProfile::default();
    if db.records.len() < 20 {
        return profile;
    }
    profile.analyzed = db.records.len() as i32;
    let mut sums = [(0i64, 0i64, 0i64); 7];
    for record in &db.records {
        let (samples, duration, distance) = (
            record.points.len() as i64,
            record.metadata.duration,
            record.metadata.distance,
        );
        if samples < 1 || duration < 10 {
            continue;
        }
        if let Some(b) =
            (0..7).find(|&b| distance >= DISTANCE_BUCKETS[b] && distance < DISTANCE_BUCKETS[b + 1])
        {
            sums[b] = (
                sums[b].0 + 1,
                sums[b].1 + samples,
                sums[b].2 + i64::from(duration as i32),
            );
        }
    }
    for (b, &(count, samples, duration)) in sums.iter().enumerate().filter(|(_, s)| s.0 >= 3) {
        profile.buckets.push(Bucket {
            min: DISTANCE_BUCKETS[b],
            max: DISTANCE_BUCKETS[b + 1],
            avg_samples: (round(samples as f64 / count as f64) as i32).clamp(1, 10),
            avg_duration_ms: (round(duration as f64 / count as f64) as i32).clamp(50, 800),
        });
    }
    profile
}

/// `getCharacteristics`: the samples and milliseconds of the bucket that holds `distance`, else what the config says.
pub fn characteristic(profile: &AdaptiveProfile, cfg: &Config, distance: f64) -> (i32, i32) {
    (profile.buckets.iter())
        .find(|b| distance >= b.min && distance < b.max)
        .map_or((cfg.int(MAX_SAMPLES), cfg.int(DURATION)), |b| {
            (b.avg_samples, b.avg_duration_ms)
        })
}

// ───────────────────────────────────────── the config ─────────────────────────────────────────

/// The index of a field in `Config::ints` / `Config::doubles`, the arrays `from_arrays` takes.
pub const RETRIEVAL: usize = 0;
pub const VARIATION: usize = 1;
pub const MAX_SAMPLES: usize = 2;
pub const DURATION: usize = 3;
pub const MIN_DISTANCE: usize = 4;
pub const MAX_JUMP: usize = 5;
pub const RAPID_THRESHOLD: usize = 6;
pub const RAPID_SHORT: usize = 7;
pub const RAPID_MEDIUM: usize = 8;
pub const ADAPTIVE: usize = 9;
pub const RAPID_ENABLED: usize = 10;
pub const WHITE_SIGMA: usize = 0;
pub const CORRELATED_SIGMA: usize = 1;
pub const CORRELATED_CORR: usize = 2;
pub const BLEND: usize = 3;
pub const JUMP_CHANCE: usize = 4;
pub const RAPID_REDUCTION: usize = 5;
pub const RAPID_RANDOM: usize = 6;
/// What `TrajectoryGeneratorConfig` gives the generator.
#[derive(Clone, Debug)]
pub struct Config {
    pub ints: Vec<i32>,
    pub doubles: Vec<f64>,
    pub noise_type: String,
}

impl Config {
    /// From the arrays the seam and the bridge pass. `ints` are `retrievalCount, variationAnalysisCount,
    /// maxSamplesPerMovement, movementDurationMs, minDistanceForTrajectory, maxDistanceForInstantJump,
    /// rapidModeThresholdMs, rapidModeShortDistanceThreshold, rapidModeMediumDistanceThreshold,
    /// useAdaptiveProfiling, rapidModeEnabled`; `doubles` are `whiteNoiseSigma, correlatedNoiseSigma,
    /// correlatedNoiseCorrelation, blendRandomness, instantJumpChance, rapidModeSampleReduction,
    /// rapidModeRandomChance`.
    pub fn from_arrays(ints: &[i32], doubles: &[f64], noise: &str) -> Config {
        Config {
            ints: ints.to_vec(),
            doubles: doubles.to_vec(),
            noise_type: noise.to_string(),
        }
    }

    fn int(&self, index: usize) -> i32 {
        self.ints.get(index).copied().unwrap_or_default()
    }

    fn double(&self, index: usize) -> f64 {
        self.doubles.get(index).copied().unwrap_or_default()
    }
}

// ───────────────────────────────────────── sin and cos ─────────────────────────────────────────

/// An unevaluated sum of two doubles, `hi + lo` with `lo` under half an ulp of `hi`: 106 bits of a number, enough to
/// round a sine or a cosine correctly.
#[derive(Clone, Copy)]
struct Dd {
    hi: f64,
    lo: f64,
}

impl Dd {
    fn of(hi: f64) -> Self {
        Self { hi, lo: 0.0 }
    }

    /// `a + b` without error.
    fn sum(a: f64, b: f64) -> Self {
        let hi = a + b;
        let v = hi - a;
        Self {
            hi,
            lo: (a - (hi - v)) + (b - v),
        }
    }

    /// `a + b` without error, for `|a| >= |b|`.
    fn fast_sum(a: f64, b: f64) -> Self {
        let hi = a + b;
        Self {
            hi,
            lo: b - (hi - a),
        }
    }

    /// `a * b` without error: Dekker's product, each factor split in halves of 26 bits.
    fn product(a: f64, b: f64) -> Self {
        let split = |v: f64| {
            let t = 134_217_729.0 * v;
            let hi = t - (t - v);
            (hi, v - hi)
        };
        let hi = a * b;
        let ((ah, al), (bh, bl)) = (split(a), split(b));
        Self {
            hi,
            lo: ((ah * bh - hi) + ah * bl + al * bh) + al * bl,
        }
    }

    fn add(self, o: Self) -> Self {
        let (s, t) = (Self::sum(self.hi, o.hi), Self::sum(self.lo, o.lo));
        let s = Self::fast_sum(s.hi, s.lo + t.hi);
        Self::fast_sum(s.hi, s.lo + t.lo)
    }

    fn neg(self) -> Self {
        Self {
            hi: -self.hi,
            lo: -self.lo,
        }
    }

    fn mul(self, o: Self) -> Self {
        let p = Self::product(self.hi, o.hi);
        Self::fast_sum(p.hi, p.lo + (self.hi * o.lo + self.lo * o.hi))
    }

    /// Divided by a small whole number.
    fn div(self, d: f64) -> Self {
        let q1 = self.hi / d;
        let r = self.add(Self::product(q1, d).neg());
        let q2 = r.hi / d;
        let r = r.add(Self::product(q2, d).neg());
        Self::fast_sum(q1, q2).add(Self::of(r.hi / d))
    }
}

/// `(sin r, cos r)` for `|r|` up to about pi/4, from their Taylor series.
fn sin_cos_series(r: Dd) -> (Dd, Dd) {
    let r2 = r.mul(r);
    let (mut sin, mut cos) = (r, Dd::of(1.0));
    let (mut sin_term, mut cos_term) = (r, Dd::of(1.0));
    for i in 1..=16 {
        let n = f64::from(2 * i);
        cos_term = cos_term.mul(r2).div(n * (n - 1.0)).neg();
        sin_term = sin_term.mul(r2).div(n * (n + 1.0)).neg();
        cos = cos.add(cos_term);
        sin = sin.add(sin_term);
    }
    (sin, cos)
}

/// `(Math.sin(x), Math.cos(x))`. HotSpot's intrinsics (Intel's LIBM) round correctly all but one argument in 800; fdlibm and
/// the platform libms round wrongly one in thirty, and not the same ones, so a rotated coordinate that lies on a half
/// would round differently from Java's on one platform or another. Both are computed here to 106 bits and rounded once:
/// the argument is cut down by whole quarter turns with pi/2 in four pieces (three of 33 bits, so that the products with
/// a quotient of 17 bits or fewer are exact), and the series of what is left is summed in [`Dd`]. Beyond the
/// intrinsic's range (|x| of 90112 and more) HotSpot calls fdlibm, as `libm` does.
fn sin_cos(x: f64) -> (f64, f64) {
    const PIO2_1: f64 = f64::from_bits(0x3FF9_21FB_5440_0000);
    const PIO2_2: f64 = f64::from_bits(0x3DD0_B461_1A60_0000);
    const PIO2_3: f64 = f64::from_bits(0x3BA3_198A_2E00_0000);
    const PIO2_3T: f64 = f64::from_bits(0x397B_839A_2520_49C1);
    if x.abs() < 1.0 / 134_217_728.0 {
        return (x, 1.0);
    }
    if x.is_nan() || x.abs() >= 90_112.0 {
        return (libm::sin(x), libm::cos(x));
    }
    let quarters = (x * std::f64::consts::FRAC_2_PI).round();
    let r = Dd::of(x)
        .add(Dd::of(-quarters * PIO2_1))
        .add(Dd::of(-quarters * PIO2_2))
        .add(Dd::of(-quarters * PIO2_3))
        .add(Dd::product(-quarters, PIO2_3T));
    let (s, c) = sin_cos_series(r);
    match (quarters as i64).rem_euclid(4) {
        0 => (s.hi, c.hi),
        1 => (c.hi, -s.hi),
        2 => (-s.hi, -c.hi),
        _ => (-c.hi, s.hi),
    }
}

// ───────────────────────────────────────── warping and blending ─────────────────────────────────────────

/// `DynamicTimeWarping.warp`: the path scaled and turned to run from `(sx, sy)` to `(ex, ey)`, starting at `start`,
/// its last point exactly on the target. Fewer than two points give a straight 100 ms path.
pub fn warp(source: &[Point], sx: i32, sy: i32, ex: i32, ey: i32, start: i64) -> Vec<Point> {
    let [first, .., last] = source else {
        return vec![
            Point {
                x: sx,
                y: sy,
                t: start,
            },
            Point {
                x: ex,
                y: ey,
                t: start.wrapping_add(100),
            },
        ];
    };
    let (source_dx, source_dy) = (last.x.wrapping_sub(first.x), last.y.wrapping_sub(first.y));
    let (target_dx, target_dy) = (ex.wrapping_sub(sx), ey.wrapping_sub(sy));
    let source_distance = dist(source_dx, source_dy);
    let scale = if source_distance > 0.0 {
        dist(target_dx, target_dy) / source_distance
    } else {
        1.0
    };
    let rotation = libm::atan2(f64::from(target_dy), f64::from(target_dx))
        - libm::atan2(f64::from(source_dy), f64::from(source_dx));
    let (sin, cos) = sin_cos(rotation);
    let mut warped: Vec<Point> = source
        .iter()
        .map(|p| {
            let (rel_x, rel_y) = (
                f64::from(p.x.wrapping_sub(first.x)),
                f64::from(p.y.wrapping_sub(first.y)),
            );
            Point {
                x: sx.wrapping_add(round((rel_x * cos - rel_y * sin) * scale) as i32),
                y: sy.wrapping_add(round((rel_x * sin + rel_y * cos) * scale) as i32),
                t: start.wrapping_add(p.t.wrapping_sub(first.t) as f64 as i64),
            }
        })
        .collect();
    if let Some(end) = warped.last_mut() {
        *end = Point {
            x: ex,
            y: ey,
            t: end.t,
        };
    }
    warped
}

/// `DynamicTimeWarping.resample`: `points` stretched over `target` points by linear interpolation.
fn resample(points: &[Point], target: usize) -> Result<Vec<Point>, JavaError> {
    if points.len() == target {
        return Ok(points.to_vec());
    }
    let step = (points.len() as f64 - 1.0) / (target as f64 - 1.0);
    (0..target)
        .map(|i| {
            let index = i as f64 * step;
            let lower = index.floor() as i32;
            let upper = lower.wrapping_add(1).min(points.len() as i32 - 1);
            let fraction = index - f64::from(lower);
            let at = |i: i32| {
                usize::try_from(i)
                    .ok()
                    .and_then(|i| points.get(i))
                    .ok_or(JavaError::bare(IOOBE))
            };
            let (p1, p2) = (at(lower)?, at(upper)?);
            Ok(Point {
                x: round(f64::from(p1.x) * (1.0 - fraction) + f64::from(p2.x) * fraction) as i32,
                y: round(f64::from(p1.y) * (1.0 - fraction) + f64::from(p2.y) * fraction) as i32,
                t: (p1.t as f64 * (1.0 - fraction) + p2.t as f64 * fraction) as i64,
            })
        })
        .collect()
}

/// `DynamicTimeWarping.blend`: the paths resampled to the longest and averaged point by point with `weights`. The time
/// of a point is cut to a `long` after each weighted addition, as `time += ts * w` does. An empty path is an
/// `IndexOutOfBoundsException`, a weight missing an `ArrayIndexOutOfBoundsException`.
pub fn blend(paths: &[Vec<Point>], weights: &[f64]) -> Result<Vec<Point>, JavaError> {
    match paths {
        [] => return Ok(Vec::new()),
        [only] => return Ok(only.clone()),
        _ => {}
    }
    let longest = paths.iter().map(Vec::len).max().unwrap_or(0);
    let resampled = paths
        .iter()
        .map(|p| resample(p, longest))
        .collect::<Result<Vec<_>, _>>()?;
    (0..longest)
        .map(|i| {
            let (mut x, mut y, mut t) = (0.0, 0.0, 0i64);
            for (path, weight) in resampled
                .iter()
                .zip(weights.iter().map(Some).chain(std::iter::repeat(None)))
            {
                let (p, w) = (
                    path.get(i).ok_or(JavaError::bare(IOOBE))?,
                    *weight.ok_or(JavaError::bare(AIOOBE))?,
                );
                x += f64::from(p.x) * w;
                y += f64::from(p.y) * w;
                t = (t as f64 + p.t as f64 * w) as i64;
            }
            Ok(Point {
                x: round(x) as i32,
                y: round(y) as i32,
                t,
            })
        })
        .collect()
}

// ───────────────────────────────────────── the generator ─────────────────────────────────────────

/// What a `TrajectoryGenerator` keeps between calls: its random source, its profile and when each was last refreshed.
#[derive(Clone, Debug)]
pub struct GeneratorState {
    pub rng: JavaRandom,
    /// `None` until a profile is made: with profiling on and a database stamped 0 or earlier, the original's field stays
    /// null and its first use throws.
    pub profile: Option<AdaptiveProfile>,
    pub last_profile_update: i64,
    pub last_movement_timestamp: i64,
}

impl GeneratorState {
    /// The constructor, which makes the first profile.
    pub fn new(db: &Database, cfg: &Config, rng: JavaRandom) -> Self {
        let mut state = Self {
            rng,
            profile: None,
            last_profile_update: 0,
            last_movement_timestamp: 0,
        };
        state.update_profile(db, cfg);
        state
    }

    /// `updateAdaptiveProfile`: with profiling on, analyse again only if the database changed since; with it off, an
    /// empty profile, which answers from the config.
    fn update_profile(&mut self, db: &Database, cfg: &Config) {
        if cfg.int(ADAPTIVE) == 0 {
            self.profile = Some(AdaptiveProfile::default());
        } else if db.last_update_time > self.last_profile_update {
            self.profile = Some(analyze_database(db));
            self.last_profile_update = db.last_update_time;
        }
    }

    fn characteristics(&self, cfg: &Config, distance: f64) -> Result<(i32, i32), JavaError> {
        let profile = self.profile.as_ref().ok_or(JavaError::bare(NPE))?;
        Ok(characteristic(profile, cfg, distance))
    }

    /// `calculateRapidModeAdjustments`: the sample cap rapid mode puts on a movement (-1 when it is off) and the
    /// chance of an instant jump, which it never changes. Spends a random number only to give a movement that is not
    /// quick a rapid mode by chance.
    fn rapid_adjustments(&mut self, cfg: &Config, now: i64, distance: f64) -> (i32, f64) {
        let chance = cfg.double(JUMP_CHANCE);
        if cfg.int(RAPID_ENABLED) == 0 || self.last_movement_timestamp == 0 {
            return (-1, chance);
        }
        let quick =
            now.wrapping_sub(self.last_movement_timestamp) <= i64::from(cfg.int(RAPID_THRESHOLD));
        if !quick
            && !(cfg.double(RAPID_RANDOM) > 0.0
                && self.rng.next_double() < cfg.double(RAPID_RANDOM))
        {
            return (-1, chance);
        }
        let reduced = |factor: f64| {
            ((f64::from(cfg.int(MAX_SAMPLES)) * cfg.double(RAPID_REDUCTION) * factor) as i32).max(2)
        };
        let samples = if distance < f64::from(cfg.int(RAPID_SHORT)) {
            1
        } else if distance < f64::from(cfg.int(RAPID_MEDIUM)) {
            reduced(0.7)
        } else {
            reduced(1.0)
        };
        (samples, chance)
    }
}

/// What one generator call gives: the path or the exception, and the lines the original prints on the way.
#[derive(Clone, Debug)]
pub struct GenOutcome {
    pub points: Result<Vec<Point>, JavaError>,
    pub log_lines: Vec<String>,
}

/// `TrajectoryGenerator.generate`: an instant jump for a short move or by chance, else the recorded paths most like
/// the move, warped onto it, blended, noised and cut down to a few samples spread over the profile's duration; and
/// where nothing is recorded or alike, a straight line of a few samples. Draws from the random source in the order the
/// original does.
#[allow(clippy::too_many_arguments)]
pub fn generate(
    db: &Database,
    st: &mut GeneratorState,
    cfg: &Config,
    sx: i32,
    sy: i32,
    ex: i32,
    ey: i32,
    start_ms: i64,
) -> GenOutcome {
    let mut log_lines = Vec::new();
    let points = generate_path(db, st, cfg, (sx, sy, ex, ey), start_ms, &mut log_lines);
    GenOutcome { points, log_lines }
}

fn generate_path(
    db: &Database,
    st: &mut GeneratorState,
    cfg: &Config,
    (sx, sy, ex, ey): (i32, i32, i32, i32),
    start_ms: i64,
    log: &mut Vec<String>,
) -> Result<Vec<Point>, JavaError> {
    st.update_profile(db, cfg);
    let distance = dist(ex.wrapping_sub(sx), ey.wrapping_sub(sy));
    let (adjusted_max, chance) = st.rapid_adjustments(cfg, start_ms, distance);
    let time_delta = if st.last_movement_timestamp == 0 {
        -1
    } else {
        start_ms.wrapping_sub(st.last_movement_timestamp)
    };
    log.push(format!(
        "RAPID MODE: distance={}, timeDelta={time_delta}ms, adjustedMaxSamples={adjusted_max}, adjustedJumpChance={}",
        java_fixed(distance, 1),
        java_fixed(chance, 2)
    ));
    st.last_movement_timestamp = start_ms;
    if distance < f64::from(cfg.int(MIN_DISTANCE))
        || (distance <= f64::from(cfg.int(MAX_JUMP)) && st.rng.next_double() < chance)
    {
        let jump = if st.rng.next_double() < 0.7 {
            vec![Point {
                x: ex,
                y: ey,
                t: start_ms.wrapping_add(50),
            }]
        } else {
            vec![
                Point {
                    x: sx,
                    y: sy,
                    t: start_ms,
                },
                Point {
                    x: ex,
                    y: ey,
                    t: start_ms.wrapping_add(50),
                },
            ]
        };
        log.push(format!("  → Instant jump samples={}", jump.len()));
        return Ok(jump);
    }
    if db.records.is_empty() {
        log.push("FALLBACK: Empty database - no trajectories available".to_string());
        return natural_fallback(st, cfg, (sx, sy, ex, ey), start_ms, distance, log);
    }
    let (_, avg_duration) = st.characteristics(cfg, distance)?;
    let expected = if adjusted_max > 0 {
        (f64::from(avg_duration) * cfg.double(RAPID_REDUCTION)) as i32
    } else {
        avg_duration
    };
    let query = metadata_create(sx, sy, ex, ey, i64::from(expected));
    let similar = db.find_similar(&query, cfg.int(VARIATION))?;
    if similar.is_empty() {
        log.push(format!(
            "FALLBACK: No similar trajectories found for distance={}, from ({sx},{sy}) to ({ex},{ey})",
            java_fixed(distance, 1)
        ));
        return natural_fallback(st, cfg, (sx, sy, ex, ey), start_ms, distance, log);
    }
    let blending = match usize::try_from(cfg.int(RETRIEVAL)) {
        Ok(count) => &similar[..count.min(similar.len())],
        Err(_) => {
            return Err(JavaError::new(
                IAE,
                &format!("fromIndex(0) > toIndex({})", cfg.int(RETRIEVAL)),
            ));
        }
    };
    let warped: Vec<Vec<Point>> = blending
        .iter()
        .map(|&i| warp(&db.records[i].points, sx, sy, ex, ey, start_ms))
        .collect();
    let weights = blend_weights(&mut st.rng, cfg, warped.len());
    let blended = blend(&warped, &weights)?;
    let noisy = apply_noise(&mut st.rng, cfg, blended);
    let target = target_sample_count(st, cfg, db, &similar, distance, adjusted_max)?;
    let path = downsample(st, cfg, noisy, start_ms, distance, target)?;
    log.push(format!("  → Final samples={}", path.len()));
    if path.is_empty() {
        return Err(JavaError::new(IAE, "Points cannot be null or empty"));
    }
    Ok(path)
}

/// `generateBlendWeights`: each path's share, a mix of an even one and a random one by `blendRandomness`, summing to 1.
fn blend_weights(rng: &mut JavaRandom, cfg: &Config, count: usize) -> Vec<f64> {
    if count == 1 {
        return vec![1.0];
    }
    let mut weights: Vec<f64> = (0..count)
        .map(|_| (1.0 - cfg.double(BLEND)) / count as f64 + rng.next_double() * cfg.double(BLEND))
        .collect();
    let sum = weights.iter().fold(0.0, |sum, w| sum + w);
    weights.iter_mut().for_each(|w| *w /= sum);
    weights
}

/// `String.equalsIgnoreCase` against an ASCII word: the dotless and dotted Turkish i fold to `I`, as Java folds them.
fn is_noise(name: &str, word: &str) -> bool {
    let fold = |c: char| {
        if matches!(c, '\u{130}' | '\u{131}') {
            'I'
        } else {
            c.to_ascii_uppercase()
        }
    };
    name.chars().count() == word.len()
        && name
            .chars()
            .zip(word.chars())
            .all(|(a, b)| fold(a) == fold(b))
}

const WHITE: &str = "WHITE"; // recorded-literal: TrajectoryGenerator.applyNoise: "WHITE".equalsIgnoreCase(noiseType)
const CORRELATED: &str = "CORRELATED"; // recorded-literal: TrajectoryGenerator.applyNoise: "CORRELATED".equalsIgnoreCase(noiseType)

/// `applyNoise`: Gaussian noise on every point, independent (WHITE) or each step carrying over the one before by the
/// correlation (CORRELATED); a sigma of 0 or less changes nothing and draws nothing.
fn apply_noise(rng: &mut JavaRandom, cfg: &Config, points: Vec<Point>) -> Vec<Point> {
    let (correlated, sigma) = if is_noise(&cfg.noise_type, WHITE) {
        (false, cfg.double(WHITE_SIGMA))
    } else if is_noise(&cfg.noise_type, CORRELATED) {
        (true, cfg.double(CORRELATED_SIGMA))
    } else {
        return points;
    };
    if sigma <= 0.0 {
        return points;
    }
    let corr = if correlated {
        cfg.double(CORRELATED_CORR)
    } else {
        0.0
    };
    let (mut prev_x, mut prev_y) = (0.0, 0.0);
    points
        .iter()
        .map(|p| {
            let (noise_x, noise_y) = if correlated {
                let x = prev_x * corr + rng.next_gaussian() * sigma * (1.0 - corr * corr).sqrt();
                (
                    x,
                    prev_y * corr + rng.next_gaussian() * sigma * (1.0 - corr * corr).sqrt(),
                )
            } else {
                (rng.next_gaussian() * sigma, rng.next_gaussian() * sigma)
            };
            (prev_x, prev_y) = (noise_x, noise_y);
            Point {
                x: round(f64::from(p.x) + noise_x) as i32,
                y: round(f64::from(p.y) + noise_y) as i32,
                t: p.t,
            }
        })
        .collect()
}

/// `calculateTargetSampleCount`: the profile's sample count, or the mean of the sparse straight paths among the matches
/// (under 0.3 rad of turn and 0.05 points a pixel) when there are any, nudged by one at random, and cut again in rapid mode.
fn target_sample_count(
    st: &mut GeneratorState,
    cfg: &Config,
    db: &Database,
    similar: &[usize],
    distance: f64,
    adjusted_max: i32,
) -> Result<i32, JavaError> {
    let (mut base, _) = st.characteristics(cfg, distance)?;
    let sparse: Vec<usize> = (similar.iter().map(|&i| &db.records[i]))
        .filter(|r| {
            r.metadata.curvature < 0.3
                && (r.points.len() as f64 / max(1.0, r.metadata.distance)) < 0.05
        })
        .map(|r| r.points.len())
        .collect();
    if !sparse.is_empty() {
        base = cfg
            .int(MAX_SAMPLES)
            .min((sparse.iter().sum::<usize>() / sparse.len()) as i32);
    }
    let variation = st.rng.next_int_bound(3) - 1;
    let count = 2.max(cfg.int(MAX_SAMPLES).min(base.wrapping_add(variation)));
    if adjusted_max <= 0 {
        return Ok(count);
    }
    let reduced = 2.max((f64::from(count) * cfg.double(RAPID_REDUCTION)) as i32);
    Ok(2.max(reduced.wrapping_add(st.rng.next_int_bound(3) - 1)))
}

/// `downsampleTrajectory`: at most `target` of the points, by distance along the path, and times spread over the
/// profile's duration for the distance.
fn downsample(
    st: &GeneratorState,
    cfg: &Config,
    points: Vec<Point>,
    start: i64,
    distance: f64,
    target: i32,
) -> Result<Vec<Point>, JavaError> {
    let Some(&last) = points.last() else {
        return Ok(points);
    };
    let (_, duration) = st.characteristics(cfg, distance)?;
    let target_len = usize::try_from(target).unwrap_or(0);
    if points.len() <= target_len {
        return Ok(retime(&points, start, duration));
    }
    let mut arc = vec![0.0f64];
    for pair in points.windows(2) {
        arc.push(
            arc[arc.len() - 1]
                + dist(
                    pair[1].x.wrapping_sub(pair[0].x),
                    pair[1].y.wrapping_sub(pair[0].y),
                ),
        );
    }
    let total = arc[arc.len() - 1];
    let mut picked = vec![points[0]];
    for i in 1..target_len.saturating_sub(1) {
        let index = if total == 0.0 {
            round(i as f64 * ((points.len() - 1) as f64 / (target_len - 1) as f64)) as i32 as usize
        } else {
            let wanted = (i as f64 / (target_len - 1) as f64) * total;
            let mut best = (1, f64::MAX);
            for (j, a) in arc.iter().enumerate().take(points.len() - 1).skip(1) {
                if (a - wanted).abs() < best.1 {
                    best = (j, (a - wanted).abs());
                }
            }
            best.0
        };
        picked.push(points.get(index).copied().unwrap_or(last));
    }
    picked.push(last);
    Ok(retime(&picked, start, duration))
}

/// `retimeTrajectory`: the points keep the shares of the path's time they had, over `duration` from `start`.
fn retime(points: &[Point], start: i64, duration: i32) -> Vec<Point> {
    let [first, .., last] = points else {
        return points.iter().map(|p| Point { t: start, ..*p }).collect();
    };
    let original = last.t.wrapping_sub(first.t);
    points
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let progress = if original == 0 {
                i as f64 / (points.len() - 1) as f64
            } else {
                p.t.wrapping_sub(first.t) as f64 / original as f64
            };
            Point {
                t: start.wrapping_add((progress * f64::from(duration)) as i64),
                ..*p
            }
        })
        .collect()
}

/// `generateNaturalFallback`: a straight line of a few samples, timed by the profile.
fn natural_fallback(
    st: &mut GeneratorState,
    cfg: &Config,
    (sx, sy, ex, ey): (i32, i32, i32, i32),
    start_ms: i64,
    distance: f64,
    log: &mut Vec<String>,
) -> Result<Vec<Point>, JavaError> {
    let (samples, duration) = st.characteristics(cfg, distance)?;
    let (dx, dy) = (ex.wrapping_sub(sx), ey.wrapping_sub(sy));
    let steps = 2.max(
        samples
            .wrapping_sub(1)
            .wrapping_add(st.rng.next_int_bound(3))
            .wrapping_sub(1),
    );
    let line: Vec<Point> = (0..=steps)
        .map(|i| {
            let t = f64::from(i) / f64::from(steps);
            Point {
                x: (f64::from(sx) + f64::from(dx) * t) as i32,
                y: (f64::from(sy) + f64::from(dy) * t) as i32,
                t: 0,
            }
        })
        .collect();
    let path = retime(&line, start_ms, duration);
    log.push(format!("  → Fallback samples={}", path.len()));
    Ok(path)
}

// ───────────────────────────────────────── the seam's exports ─────────────────────────────────────────

/// `SeamJson.escapeString`: quotes and backslashes escaped, every UTF-16 code unit outside 0x20 ..= 0x7E as `\uxxxx`.
fn json_text(text: &str) -> String {
    let mut out = String::from("\"");
    for unit in text.encode_utf16() {
        match unit {
            0x22 => out.push_str("\\\""),
            0x5c => out.push_str("\\\\"),
            0x20..=0x7e => out.push(char::from(unit as u8)),
            _ => out.push_str(&format!("\\u{unit:04x}")),
        }
    }
    out.push('"');
    out
}

fn error_json(e: &JavaError) -> String {
    format!(
        "{{\"class\":{},\"message\":{}}}",
        json_text(e.class),
        e.message.as_deref().map_or("null".to_string(), json_text)
    )
}

/// An exception as the generated bridge takes it: the simple class name, a colon, the message.
fn thrown(e: JavaError) -> String {
    let class = e.class.rsplit('.').next().unwrap_or(e.class);
    e.message
        .map_or(class.to_string(), |message| format!("{class}: {message}"))
}

fn invalid(what: &str) -> String {
    format!("{{\"invalidInput\":{}}}", json_text(what))
}

fn points_json(points: &[Point]) -> String {
    let items: Vec<String> = points
        .iter()
        .map(|p| format!("[{},{},{}]", p.x, p.y, p.t))
        .collect();
    format!("[{}]", items.join(","))
}

/// `records` of the seam: flat arrays cut into records by their counts, or `None` when they do not add up.
fn records(counts: &[i64], xs: &[i64], ys: &[i64], ts: &[i64]) -> Option<Vec<Vec<Point>>> {
    if xs.len() != ys.len()
        || xs.len() != ts.len()
        || counts.iter().any(|&c| c < 0)
        || counts.iter().sum::<i64>() != xs.len() as i64
    {
        return None;
    }
    let mut at = 0;
    Some(
        counts
            .iter()
            .map(|&count| {
                let end = at + count as usize;
                let record = (at..end)
                    .map(|i| Point {
                        x: xs[i] as i32,
                        y: ys[i] as i32,
                        t: ts[i],
                    })
                    .collect();
                at = end;
                record
            })
            .collect(),
    )
}

/// The seam's database: the records added on a clock that starts at 1000 and moves a millisecond for each.
fn database(records: &[Vec<Point>], clock: &mut i64) -> Database {
    let mut db = Database::new(*clock);
    for record in records {
        *clock += 1;
        db.add(record, *clock);
    }
    db
}

fn config(ints: &[i64], doubles: &[f64], noise: &str) -> Option<Config> {
    let ints: Vec<i32> = ints.iter().map(|&v| v as i32).collect();
    (ints.len() == 11 && doubles.len() == 7).then(|| Config::from_arrays(&ints, doubles, noise))
}

/// Port of `generateSeries` (`base-api/src/main/java/com/tonic/seams/TrajectorySeam.java:92`).
#[allow(clippy::too_many_arguments)]
pub fn generate_series(
    db_counts: Vec<i64>,
    db_xs: Vec<i64>,
    db_ys: Vec<i64>,
    db_ts: Vec<i64>,
    call_start_x: Vec<i64>,
    call_start_y: Vec<i64>,
    call_end_x: Vec<i64>,
    call_end_y: Vec<i64>,
    call_start_times: Vec<i64>,
    add_counts_per_call: Vec<i64>,
    add_xs: Vec<i64>,
    add_ys: Vec<i64>,
    add_ts: Vec<i64>,
    seed: i64,
    config_ints: Vec<i64>,
    config_doubles: Vec<f64>,
    noise_type: String,
) -> Result<String, String> {
    let Some(initial) = records(&db_counts, &db_xs, &db_ys, &db_ts) else {
        return Ok(invalid("db"));
    };
    let calls = call_start_x.len();
    if [
        call_start_y.len(),
        call_end_x.len(),
        call_end_y.len(),
        call_start_times.len(),
    ]
    .iter()
    .any(|&n| n != calls)
    {
        return Ok(invalid("calls"));
    }
    let add_counts = if add_counts_per_call.is_empty() {
        vec![0; calls]
    } else {
        add_counts_per_call
    };
    let Some(added) = records(&add_counts, &add_xs, &add_ys, &add_ts).filter(|a| a.len() == calls)
    else {
        return Ok(invalid("adds"));
    };
    let Some(cfg) = config(&config_ints, &config_doubles, &noise_type) else {
        return Ok(invalid("config"));
    };
    let mut clock = CLOCK_START;
    let mut db = database(&initial, &mut clock);
    let mut state = GeneratorState::new(&db, &cfg, JavaRandom::new(seed));
    let mut entries = Vec::new();
    let mut error = "null".to_string();
    for (k, record) in added.iter().enumerate() {
        clock += 1;
        db.add(record, clock);
        let out = generate(
            &db,
            &mut state,
            &cfg,
            call_start_x[k] as i32,
            call_start_y[k] as i32,
            call_end_x[k] as i32,
            call_end_y[k] as i32,
            call_start_times[k],
        );
        let lines: Vec<String> = out.log_lines.iter().map(|l| json_text(l)).collect();
        let points = out
            .points
            .as_ref()
            .map_or("null".to_string(), |p| points_json(p));
        entries.push(format!(
            "{{\"points\":{points},\"stdout\":[{}]}}",
            lines.join(",")
        ));
        if let Err(e) = &out.points {
            error = error_json(e);
            break;
        }
    }
    Ok(format!(
        "{{\"calls\":[{}],\"error\":{error}}}",
        entries.join(",")
    ))
}

/// Port of `findSimilar` (`base-api/src/main/java/com/tonic/seams/TrajectorySeam.java:163`): the ranked records as
/// `[index, score, index, score, ...]`.
#[allow(clippy::too_many_arguments)]
pub fn find_similar(
    db_counts: Vec<i64>,
    db_xs: Vec<i64>,
    db_ys: Vec<i64>,
    db_ts: Vec<i64>,
    q_start_x: i64,
    q_start_y: i64,
    q_end_x: i64,
    q_end_y: i64,
    q_duration: i64,
    limit: i64,
) -> Result<Vec<f64>, String> {
    let Some(initial) = records(&db_counts, &db_xs, &db_ys, &db_ts) else {
        return Err("IllegalArgumentException: bad records".to_string());
    };
    let db = database(&initial, &mut CLOCK_START.clone());
    let query = metadata_create(
        q_start_x as i32,
        q_start_y as i32,
        q_end_x as i32,
        q_end_y as i32,
        q_duration,
    );
    let ranked = db.find_similar(&query, limit as i32).map_err(thrown)?;
    Ok(ranked
        .iter()
        .flat_map(|&i| {
            [
                i as f64,
                compute_similarity(&db.records[i].metadata, &query),
            ]
        })
        .collect())
}

/// Port of `analyzeProfile` (`base-api/src/main/java/com/tonic/seams/TrajectorySeam.java:187`).
#[allow(clippy::too_many_arguments)]
pub fn analyze_profile(
    db_counts: Vec<i64>,
    db_xs: Vec<i64>,
    db_ys: Vec<i64>,
    db_ts: Vec<i64>,
    config_ints: Vec<i64>,
    config_doubles: Vec<f64>,
    noise_type: String,
    probe_distances: Vec<f64>,
) -> Result<String, String> {
    let Some(initial) = records(&db_counts, &db_xs, &db_ys, &db_ts) else {
        return Ok(invalid("db"));
    };
    let Some(cfg) = config(&config_ints, &config_doubles, &noise_type) else {
        return Ok(invalid("config"));
    };
    let profile = analyze_database(&database(&initial, &mut CLOCK_START.clone()));
    let probes: Vec<String> = (probe_distances.iter())
        .map(|&d| characteristic(&profile, &cfg, d))
        .map(|(samples, millis)| format!("[{samples},{millis}]"))
        .collect();
    Ok(format!(
        "{{\"hasData\":{},\"analyzed\":{},\"probes\":[{}]}}",
        profile.has_data(),
        profile.analyzed,
        probes.join(",")
    ))
}

/// Port of `dtwWarp` (`base-api/src/main/java/com/tonic/seams/TrajectorySeam.java:215`).
#[allow(clippy::too_many_arguments)]
pub fn dtw_warp(
    xs: Vec<i64>,
    ys: Vec<i64>,
    ts: Vec<i64>,
    sx: i64,
    sy: i64,
    ex: i64,
    ey: i64,
    t0: i64,
) -> Result<String, String> {
    let Some(source) = records(&[xs.len() as i64], &xs, &ys, &ts).and_then(|mut r| r.pop()) else {
        return Ok(invalid("points"));
    };
    Ok(format!(
        "{{\"points\":{},\"error\":null}}",
        points_json(&warp(
            &source, sx as i32, sy as i32, ex as i32, ey as i32, t0
        ))
    ))
}

/// Port of `dtwBlend` (`base-api/src/main/java/com/tonic/seams/TrajectorySeam.java:234`).
pub fn dtw_blend(
    counts: Vec<i64>,
    xs: Vec<i64>,
    ys: Vec<i64>,
    ts: Vec<i64>,
    weights: Vec<f64>,
) -> Result<String, String> {
    let Some(paths) = records(&counts, &xs, &ys, &ts) else {
        return Ok(invalid("paths"));
    };
    Ok(match blend(&paths, &weights) {
        Ok(points) => format!("{{\"points\":{},\"error\":null}}", points_json(&points)),
        Err(e) => format!("{{\"points\":null,\"error\":{}}}", error_json(&e)),
    })
}

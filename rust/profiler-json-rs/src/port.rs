//! The Rust ports of the profiler HTTP JSON renderers in
//! `base-api/src/main/java/com/tonic/services/profiler/server/ProfilerServer.java`
//! (`methods`, `allocationRows`, the `/jfr`, `/hotspots`, `/native`, `/allocations`,
//! `/locks`, `/exact` and `/method` bodies, `round`, `percent`, `confidence`), plus
//! `HeapSnapshot.readable` which the allocation rows call.
//!
//! Production code (`rust/host/jni`) calls the `render_*` functions below; the seam
//! export [`render_scenario`] parses the scenario JSON and dispatches. Output text
//! matches the server's Gson (`disableHtmlEscaping().serializeNulls()`) byte for byte:
//! same key order, same string escaping, and doubles formatted as Java's
//! `Double.toString` (probed against JDK 11: the port's shortest-digits choice
//! diverges from JDK 11's FloatingDecimal digit generation only at >= 16
//! significant digits — Java `2.1017423291340072E15` vs port
//! `2.1017423291340073E15` — which no `round()` output in production shapes
//! reaches: exact-row totals would need >= 8.8e12 ms, percents are bounded by
//! sample counts). Sorted views are stable sorts over the caller's row order
//! with the Java HashMap tie order as the documented deviation (generator
//! cases avoid ties).

#![forbid(unsafe_code)]

use std::cmp::Reverse;

/// JDK 11 `Math.round(double)`: round half up (toward positive infinity), `NaN` to 0,
/// saturating at the long bounds (truncate, then compare the exact fractional part).
fn java_round(value: f64) -> i64 {
    if value.is_nan() {
        return 0;
    }
    if value >= 9223372036854775808.0 {
        return i64::MAX;
    }
    if value <= -9223372036854775808.0 {
        return i64::MIN;
    }
    let whole = value as i64;
    let fraction = value - whole as f64;
    if fraction >= 0.5 {
        whole.wrapping_add(1)
    } else if fraction < -0.5 {
        whole.wrapping_sub(1)
    } else {
        whole
    }
}

/// `ProfilerServer.round(value, places)`: `Math.round(value * 10^places) / 10^places`.
fn round_places(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    java_round(value * scale) as f64 / scale
}

/// `ProfilerServer.percent(part, total)`.
fn percent(part: i64, total: i64) -> f64 {
    if total == 0 {
        0.0
    } else {
        part as f64 * 100.0 / total as f64
    }
}

/// `MethodStats.getSelfPercent` / `getTotalPercent` / `CallTreeNode` percents: the
/// total<=0 guard returns 0 before any division.
fn percent_of(count: i64, total_samples: i64) -> f64 {
    if total_samples <= 0 {
        0.0
    } else {
        count as f64 * 100.0 / total_samples as f64
    }
}

/// `ProfilerServer.confidence(samples)`.
fn confidence(samples: i64) -> &'static str {
    if samples >= 100 {
        "HIGH"
    } else if samples >= 30 {
        "MEDIUM"
    } else if samples >= 10 {
        "LOW"
    } else {
        "VERY_LOW"
    }
}

/// Java `Double.toString`: shortest round-trip digits (via Rust's `{:e}`), plain
/// decimal for magnitudes in [1e-3, 1e7), scientific (`1.5E-7`) outside it.
fn java_double(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0"
        } else {
            "0.0"
        }
        .to_string();
    }
    let text = format!("{:e}", value);
    let (negative, rest) = match text.strip_prefix('-') {
        Some(stripped) => (true, stripped),
        None => (false, text.as_str()),
    };
    let (mantissa, exponent) = match rest.split_once('e') {
        Some(pair) => pair,
        None => return text,
    };
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let sign = if negative { "-" } else { "" };
    let point = exponent + 1;
    let magnitude = value.abs();
    if (1e-3..1e7).contains(&magnitude) {
        if point <= 0 {
            format!("{sign}0.{}{digits}", "0".repeat((-point) as usize))
        } else if (point as usize) >= digits.len() {
            format!(
                "{sign}{digits}{}.0",
                "0".repeat(point as usize - digits.len())
            )
        } else {
            format!(
                "{sign}{}.{}",
                &digits[..point as usize],
                &digits[point as usize..]
            )
        }
    } else {
        let fraction = if digits.len() > 1 { &digits[1..] } else { "0" };
        format!("{sign}{}.{}E{}", &digits[..1], fraction, exponent)
    }
}

/// Gson string escaping with html escaping disabled: quote/backslash shortcuts, the
/// `\b\f\n\r\t` shortcuts, `\u00xx` for other controls, `\u2028`/`\u2029` always
/// escaped, everything else raw.
fn push_escaped(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

enum Field {
    Num(i64),
    Str(String),
    Bool(bool),
    Double(f64),
    Raw(String),
}

fn object(fields: &[(&str, Field)]) -> String {
    let mut out = String::from("{");
    for (index, (key, field)) in fields.iter().enumerate() {
        out.push_str(if index == 0 { "" } else { "," });
        push_escaped(&mut out, key);
        out.push(':');
        match field {
            Field::Num(value) => out.push_str(&value.to_string()),
            Field::Str(value) => push_escaped(&mut out, value),
            Field::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Field::Double(value) => out.push_str(&java_double(*value)),
            Field::Raw(value) => out.push_str(value),
        }
    }
    out.push('}');
    out
}

fn objects<T, const N: usize>(items: &[T], fields: impl Fn(&T) -> [(&str, Field); N]) -> String {
    let mut out = String::from("[");
    for (index, item) in items.iter().enumerate() {
        out.push_str(if index == 0 { "" } else { "," });
        out.push_str(&object(&fields(item)));
    }
    out.push(']');
    out
}

/// JDK 11 `HashMap` iteration-order simulator (list bins): `touch` mirrors
/// `computeIfAbsent`/`merge` (prepend on new key, entry resize check), `touch_put`
/// mirrors `put` (append at tail, post-insert resize check). Tree bins at
/// capacity 64 and above keep list order — the one remaining deviation, shared
/// with the stack-analyzer port (see its `HashSim` doc).
#[derive(Debug, Clone, Default)]
struct HashSim {
    cap: usize,
    thr: usize,
    buckets: Vec<Vec<usize>>,
    keys: Vec<String>,
    index: std::collections::HashMap<String, usize>,
    hashes: Vec<u32>,
}

impl HashSim {
    fn new() -> Self {
        HashSim {
            cap: 16,
            thr: 12,
            buckets: vec![Vec::new(); 16],
            ..Self::default()
        }
    }

    fn spread(key: &str) -> u32 {
        let h = key
            .encode_utf16()
            .fold(0u32, |h, u| h.wrapping_mul(31).wrapping_add(u32::from(u)));
        h ^ (h >> 16)
    }

    fn order(&self) -> Vec<usize> {
        self.buckets.iter().flatten().copied().collect()
    }

    fn resize(&mut self) {
        let new_cap = self.cap * 2;
        self.thr *= 2;
        let mut new_buckets: Vec<Vec<usize>> = vec![Vec::new(); new_cap];
        for chain in std::mem::take(&mut self.buckets) {
            for &i in &chain {
                let at = (Self::spread(&self.keys[i]) as usize) & (new_cap - 1);
                new_buckets[at].push(i);
            }
        }
        self.buckets = new_buckets;
        self.cap = new_cap;
    }

    fn insert_new(&mut self, key: &str, h: u32) -> usize {
        let idx = self.keys.len();
        self.keys.push(key.to_string());
        self.index.insert(key.to_string(), idx);
        self.hashes.push(h);
        idx
    }

    fn touch(&mut self, key: &str) -> usize {
        if self.keys.len() > self.thr {
            self.resize();
        }
        if let Some(&idx) = self.index.get(key) {
            return idx;
        }
        let h = Self::spread(key);
        let b = (h as usize) & (self.cap - 1);
        let idx = self.insert_new(key, h);
        self.buckets[b].insert(0, idx);
        if self.buckets[b].len() >= 8 && self.cap < 64 {
            self.resize();
        }
        idx
    }

    fn touch_put(&mut self, key: &str) -> usize {
        if let Some(&idx) = self.index.get(key) {
            return idx;
        }
        let h = Self::spread(key);
        let b = (h as usize) & (self.cap - 1);
        let idx = self.insert_new(key, h);
        self.buckets[b].push(idx);
        if self.buckets[b].len() >= 9 && self.cap < 64 {
            self.resize();
        }
        if self.keys.len() > self.thr {
            self.resize();
        }
        idx
    }
}
/// `HeapSnapshot.readable(String)`: leading `[` count is the dimensions; the element
/// maps through the primitive letters or `L…;` stripping, else verbatim.
fn readable(name: &str) -> String {
    let dimensions = name.bytes().take_while(|&b| b == b'[').count();
    if dimensions == 0 {
        return name.to_string();
    }
    let element = &name[dimensions..];
    let base = match element {
        "Z" => "boolean",
        "B" => "byte",
        "C" => "char",
        "S" => "short",
        "I" => "int",
        "J" => "long",
        "F" => "float",
        "D" => "double",
        _ if element.starts_with('L') && element.ends_with(';') => &element[1..element.len() - 1],
        _ => element,
    };
    let mut out = base.to_string();
    for _ in 0..dimensions {
        out.push_str("[]");
    }
    out
}

/// Split a method key the way `MethodStats(String)` does: at the last dot when it is
/// not the first character, else class "" and the whole key as the method.
fn split_key(key: &str) -> (&str, &str) {
    match key.rfind('.') {
        Some(dot) if dot > 0 => (&key[..dot], &key[dot + 1..]),
        _ => ("", key),
    }
}

/// Port of the `/jfr`, `/hotspots` and `/native` bodies (`handleJfr`, `handleHotspots`,
/// `handleNative`): rows arrive pre-sorted and pre-limited as the handlers' getters
/// return them; `method_count` of -1 leaves the key out (the hotspots shape).
#[allow(clippy::too_many_arguments)]
pub fn render_methods_json(
    keys: &[String],
    classes: &[String],
    methods: &[String],
    selfs: &[i64],
    totals: &[i64],
    total_samples: i64,
    period_ms: i64,
    native_mode: bool,
    recording_duration_ms: i64,
    truncated_samples: i64,
    native_samples: i64,
    method_count: i64,
    rows_key: &str,
) -> String {
    let key_index: std::collections::HashMap<&str, usize> = keys
        .iter()
        .enumerate()
        .map(|(i, k)| (k.as_str(), i))
        .collect();
    if native_mode {
        let rows = objects(keys, |key| {
            let index = key_index.get(key.as_str()).copied().unwrap_or(0);
            [
                ("method", Field::Str(key.clone())),
                (
                    "selfSamples",
                    Field::Num(selfs.get(index).copied().unwrap_or(0)),
                ),
                (
                    "sharePercent",
                    Field::Double(round_places(
                        percent(selfs.get(index).copied().unwrap_or(0), native_samples),
                        2,
                    )),
                ),
                (
                    "totalSamples",
                    Field::Num(totals.get(index).copied().unwrap_or(0)),
                ),
            ]
        });
        return object(&[
            ("hasResults", Field::Bool(true)),
            ("nativeSamples", Field::Num(native_samples)),
            (
                "note",
                Field::Str("Threads inside native code, mostly waiting on I/O, locks, the window system or the GPU; not CPU use".to_string()),
            ),
            ("methods", Field::Raw(rows)),
        ]);
    }
    let rows = objects(keys, |key| {
        let index = key_index.get(key.as_str()).copied().unwrap_or(0);
        let self_samples = selfs.get(index).copied().unwrap_or(0);
        let total = totals.get(index).copied().unwrap_or(0);
        [
            ("method", Field::Str(key.clone())),
            (
                "className",
                Field::Str(classes.get(index).cloned().unwrap_or_default()),
            ),
            (
                "methodName",
                Field::Str(methods.get(index).cloned().unwrap_or_default()),
            ),
            ("selfSamples", Field::Num(self_samples)),
            ("totalSamples", Field::Num(total)),
            (
                "selfPercent",
                Field::Double(round_places(percent_of(self_samples, total_samples), 2)),
            ),
            (
                "totalPercent",
                Field::Double(round_places(percent_of(total, total_samples), 2)),
            ),
            (
                "selfTimeMs",
                Field::Num(self_samples.wrapping_mul(period_ms)),
            ),
            ("totalTimeMs", Field::Num(total.wrapping_mul(period_ms))),
            (
                "confidence",
                Field::Str(confidence(self_samples).to_string()),
            ),
        ]
    });
    let mut fields: Vec<(&str, Field)> = vec![
        ("hasResults", Field::Bool(true)),
        ("recordingDurationMs", Field::Num(recording_duration_ms)),
        ("samplePeriodMs", Field::Num(period_ms)),
        ("totalSamples", Field::Num(total_samples)),
        ("truncatedSamples", Field::Num(truncated_samples)),
        ("nativeSamples", Field::Num(native_samples)),
    ];
    if method_count != -1 {
        fields.push(("methodCount", Field::Num(method_count)));
    }
    fields.push((rows_key, Field::Raw(rows)));
    object(&fields)
}

/// Port of `allocationRows` + the `/allocations` body: rows sorted by bytes descending
/// (stable), limited to `top` clamped at 0, names through `readable` for byClass.
pub fn render_alloc_rows_json(
    names: &[String],
    bytes_arr: &[i64],
    events_arr: &[i64],
    total_bytes: i64,
    top: i64,
    use_readable: bool,
    name_key: &str,
) -> String {
    let mut order: Vec<usize> = (0..names.len()).collect();
    order.sort_by_key(|&i| Reverse(bytes_arr.get(i).copied().unwrap_or(0)));
    let count = usize::try_from(top.max(0)).unwrap_or(0).min(order.len());
    let rows: Vec<String> = order[..count]
        .iter()
        .map(|&i| {
            let name = &names[i];
            let shown = if use_readable {
                readable(name)
            } else {
                name.clone()
            };
            let bytes = bytes_arr.get(i).copied().unwrap_or(0);
            object(&[
                (name_key, Field::Str(shown)),
                ("bytes", Field::Num(bytes)),
                (
                    "sharePercent",
                    Field::Double(round_places(percent(bytes, total_bytes), 2)),
                ),
                (
                    "events",
                    Field::Num(events_arr.get(i).copied().unwrap_or(0)),
                ),
            ])
        })
        .collect();
    format!("[{}]", rows.join(","))
}

/// Port of the `/locks` rows (`handleLocks`): sorted by total nanos descending
/// (stable), then thread-filtered, stopping after `top` emitted rows. Keys split
/// Java `split("\0", 3)` style; production keys always have at least two separators.
/// Below two separators Java throws `ArrayIndexOutOfBoundsException` at `parts[2]`;
/// the port renders missing parts as empty (unreachable from `LockWaits.key` keys).
pub fn render_lock_rows_json(
    keys: &[String],
    totals: &[(i64, i64, i64)],
    top: i64,
    thread_filter: &str,
) -> String {
    let mut order: Vec<usize> = (0..keys.len()).collect();
    order.sort_by_key(|&i| Reverse(totals.get(i).map_or(0, |row| row.0)));
    let limit = top.max(0);
    let mut rows: Vec<String> = Vec::new();
    for &i in &order {
        if rows.len() as i64 == limit {
            break;
        }
        let parts: Vec<&str> = keys[i].splitn(3, '\0').collect();
        let thread = parts.first().copied().unwrap_or("");
        if !thread.contains(thread_filter) {
            continue;
        }
        let lock = parts.get(1).copied().unwrap_or("");
        let where_stack = parts.get(2).copied().unwrap_or("");
        let (total_ns, count, max_ns) = totals.get(i).copied().unwrap_or((0, 0, 0));
        rows.push(object(&[
            ("thread", Field::Str(thread.to_string())),
            ("lock", Field::Str(lock.to_string())),
            ("where", Field::Str(where_stack.to_string())),
            (
                "totalMs",
                Field::Double(round_places(total_ns as f64 / 1e6, 2)),
            ),
            ("count", Field::Num(count)),
            ("maxMs", Field::Double(round_places(max_ns as f64 / 1e6, 2))),
        ]));
    }
    format!("[{}]", rows.join(","))
}

/// Port of the `/exact` body (`handleExact`).
#[allow(clippy::too_many_arguments)]
pub fn render_exact_json(
    labels: &[String],
    calls: &[i64],
    total_ms: &[f64],
    avg_ms: &[f64],
    min_ms: &[f64],
    max_ms: &[f64],
    timestamp_ms: i64,
    enabled: bool,
) -> String {
    let label_index: std::collections::HashMap<&str, usize> = labels
        .iter()
        .enumerate()
        .map(|(i, k)| (k.as_str(), i))
        .collect();
    let rows = objects(labels, |label| {
        let index = label_index.get(label.as_str()).copied().unwrap_or(0);
        [
            ("label", Field::Str(label.clone())),
            ("calls", Field::Num(calls.get(index).copied().unwrap_or(0))),
            (
                "totalMs",
                Field::Double(round_places(total_ms.get(index).copied().unwrap_or(0.0), 3)),
            ),
            (
                "avgMs",
                Field::Double(round_places(avg_ms.get(index).copied().unwrap_or(0.0), 6)),
            ),
            (
                "minMs",
                Field::Double(round_places(min_ms.get(index).copied().unwrap_or(0.0), 6)),
            ),
            (
                "maxMs",
                Field::Double(round_places(max_ms.get(index).copied().unwrap_or(0.0), 6)),
            ),
        ]
    });
    object(&[
        ("timestamp", Field::Num(timestamp_ms)),
        ("enabled", Field::Bool(enabled)),
        ("methods", Field::Raw(rows)),
    ])
}

/// Port of the found case of the `/method` body (`handleMethod`): callers and callees
/// arrive in the order `getCallersSorted`/`getCalleesSorted` return them.
#[allow(clippy::too_many_arguments)]
pub fn render_method_json(
    method_key: &str,
    class_name: &str,
    method_name: &str,
    self_samples: i64,
    node_total_samples: i64,
    total_samples: i64,
    caller_keys: &[String],
    caller_counts: &[i64],
    callee_keys: &[String],
    callee_counts: &[i64],
) -> String {
    let pairs = |keys: &[String], counts: &[i64]| {
        let index_of: std::collections::HashMap<&str, usize> = keys
            .iter()
            .enumerate()
            .map(|(i, k)| (k.as_str(), i))
            .collect();
        objects(keys, |key| {
            let index = index_of.get(key.as_str()).copied().unwrap_or(0);
            [
                ("method", Field::Str(key.clone())),
                ("count", Field::Num(counts.get(index).copied().unwrap_or(0))),
            ]
        })
    };
    object(&[
        ("found", Field::Bool(true)),
        ("method", Field::Str(method_key.to_string())),
        ("className", Field::Str(class_name.to_string())),
        ("methodName", Field::Str(method_name.to_string())),
        ("selfSamples", Field::Num(self_samples)),
        ("totalSamples", Field::Num(node_total_samples)),
        (
            "selfPercent",
            Field::Double(round_places(percent_of(self_samples, total_samples), 2)),
        ),
        (
            "totalPercent",
            Field::Double(round_places(
                percent_of(node_total_samples, total_samples),
                2,
            )),
        ),
        ("callers", Field::Raw(pairs(caller_keys, caller_counts))),
        ("callees", Field::Raw(pairs(callee_keys, callee_counts))),
    ])
}

fn scenario_error() -> String {
    "JsonSyntaxException: malformed scenario".to_string()
}

/// The three parallel allocation arrays of one scenario section.
type AllocRows = (Vec<String>, Vec<i64>, Vec<i64>);
/// Port of `renderScenario` (`base-api/src/main/java/com/tonic/seams/ProfilerJsonSeam.java`).
pub fn render_scenario(scenario_json: String) -> Result<String, String> {
    let root: serde_json::Value =
        serde_json::from_str(&scenario_json).map_err(|_| scenario_error())?;
    fn as_text(value: &serde_json::Value) -> Result<&str, String> {
        value.as_str().ok_or_else(scenario_error)
    }
    fn as_num(value: &serde_json::Value) -> Result<i64, String> {
        value.as_i64().ok_or_else(scenario_error)
    }
    fn as_double(value: &serde_json::Value) -> Result<f64, String> {
        value.as_f64().ok_or_else(scenario_error)
    }
    fn as_flag(value: &serde_json::Value) -> Result<bool, String> {
        value.as_bool().ok_or_else(scenario_error)
    }
    let need = |key: &str| root.get(key).ok_or_else(scenario_error);
    let kind = as_text(need("kind")?)?;
    let out = match kind {
        "methods" | "hotspots" => {
            let rows = need("rows")?.as_array().ok_or_else(scenario_error)?;
            let mut keys = Vec::new();
            let mut classes = Vec::new();
            let mut method_names = Vec::new();
            let mut selfs = Vec::new();
            let mut totals = Vec::new();
            for row in rows {
                let key = as_text(row.get("key").ok_or_else(scenario_error)?)?.to_string();
                let (class_name, method_name) = split_key(&key);
                let class_name = class_name.to_string();
                let method_name = method_name.to_string();
                keys.push(key);
                classes.push(class_name.to_string());
                method_names.push(method_name.to_string());
                selfs.push(as_num(row.get("self").ok_or_else(scenario_error)?)?);
                totals.push(as_num(row.get("total").ok_or_else(scenario_error)?)?);
            }
            let mut sim = HashSim::new();
            for key in &keys {
                sim.touch_put(key);
            }
            let mut order = sim.order();
            order.sort_by_key(|&i| Reverse(selfs[i]));
            let pick_str =
                |values: &[String]| order.iter().map(|&i| values[i].clone()).collect::<Vec<_>>();
            let mut keys = pick_str(&keys);
            let mut classes = pick_str(&classes);
            let mut method_names = pick_str(&method_names);
            let mut selfs: Vec<i64> = order.iter().map(|&i| selfs[i]).collect();
            let mut totals: Vec<i64> = order.iter().map(|&i| totals[i]).collect();
            let hotspots = kind == "hotspots";
            let (method_count, rows_key) = if hotspots {
                let top = usize::try_from((as_num(need("top")?)?).max(0))
                    .unwrap_or(0)
                    .min(keys.len());
                keys.truncate(top);
                classes.truncate(top);
                method_names.truncate(top);
                selfs.truncate(top);
                totals.truncate(top);
                (-1, "hotspots")
            } else {
                (keys.len() as i64, "methods")
            };
            render_methods_json(
                &keys,
                &classes,
                &method_names,
                &selfs,
                &totals,
                as_num(need("totalSamples")?)?,
                as_num(need("samplePeriodMs")?)?,
                false,
                as_num(need("recordingDurationMs")?)?,
                as_num(need("truncatedSamples")?)?,
                as_num(need("nativeSamples")?)?,
                method_count,
                rows_key,
            )
        }
        "native" => {
            let rows = need("rows")?.as_array().ok_or_else(scenario_error)?;
            let top = usize::try_from((as_num(need("top")?)?).max(0)).unwrap_or(0);
            let mut keys = Vec::new();
            let mut selfs = Vec::new();
            let mut totals = Vec::new();
            for row in rows {
                keys.push(as_text(row.get("key").ok_or_else(scenario_error)?)?.to_string());
                selfs.push(as_num(row.get("self").ok_or_else(scenario_error)?)?);
                totals.push(as_num(row.get("total").ok_or_else(scenario_error)?)?);
            }
            let mut sim = HashSim::new();
            for key in &keys {
                sim.touch_put(key);
            }
            let mut order = sim.order();
            order.sort_by_key(|&i| Reverse(selfs[i]));
            order.truncate(top);
            keys = order.iter().map(|&i| keys[i].clone()).collect();
            selfs = order.iter().map(|&i| selfs[i]).collect();
            totals = order.iter().map(|&i| totals[i]).collect();
            render_methods_json(
                &keys,
                &[],
                &[],
                &selfs,
                &totals,
                0,
                as_num(need("samplePeriodMs")?)?,
                true,
                0,
                0,
                as_num(need("nativeSamples")?)?,
                -1,
                "methods",
            )
        }
        "allocations" => {
            let rows_of = |key: &str| -> Result<AllocRows, String> {
                let mut names = Vec::new();
                let mut bytes = Vec::new();
                let mut events = Vec::new();
                for row in need(key)?.as_array().ok_or_else(scenario_error)? {
                    names.push(as_text(row.get("name").ok_or_else(scenario_error)?)?.to_string());
                    bytes.push(as_num(row.get("bytes").ok_or_else(scenario_error)?)?);
                    events.push(as_num(row.get("events").ok_or_else(scenario_error)?)?);
                }
                Ok((names, bytes, events))
            };
            let total_bytes = as_num(need("totalBytes")?)?;
            let top = as_num(need("top")?)?;
            let reorder = |names: &mut Vec<String>, bytes: &mut Vec<i64>, events: &mut Vec<i64>| {
                let mut sim = HashSim::new();
                for name in names.iter() {
                    sim.touch_put(name);
                }
                let order = sim.order();
                *names = order.iter().map(|&i| names[i].clone()).collect();
                *bytes = order.iter().map(|&i| bytes[i]).collect();
                *events = order.iter().map(|&i| events[i]).collect();
            };
            let (mut class_names, mut class_bytes, mut class_events) = rows_of("byClass")?;
            let (mut site_names, mut site_bytes, mut site_events) = rows_of("bySite")?;
            reorder(&mut class_names, &mut class_bytes, &mut class_events);
            reorder(&mut site_names, &mut site_bytes, &mut site_events);
            object(&[
                ("hasResults", Field::Bool(true)),
                ("totalBytes", Field::Num(total_bytes)),
                (
                    "note",
                    Field::Str(
                        "JFR samples allocations by TLAB, so bytes are estimates".to_string(),
                    ),
                ),
                (
                    "byClass",
                    Field::Raw(render_alloc_rows_json(
                        &class_names,
                        &class_bytes,
                        &class_events,
                        total_bytes,
                        top,
                        true,
                        "className",
                    )),
                ),
                (
                    "byMethod",
                    Field::Raw(render_alloc_rows_json(
                        &site_names,
                        &site_bytes,
                        &site_events,
                        total_bytes,
                        top,
                        false,
                        "method",
                    )),
                ),
            ])
        }
        "locks" => {
            let mut keys = Vec::new();
            let mut totals = Vec::new();
            for row in need("waits")?.as_array().ok_or_else(scenario_error)? {
                keys.push(as_text(row.get("key").ok_or_else(scenario_error)?)?.to_string());
                totals.push((
                    as_num(row.get("total").ok_or_else(scenario_error)?)?,
                    as_num(row.get("count").ok_or_else(scenario_error)?)?,
                    as_num(row.get("max").ok_or_else(scenario_error)?)?,
                ));
            }
            let mut sim = HashSim::new();
            for key in &keys {
                sim.touch_put(key);
            }
            let order = sim.order();
            keys = order.iter().map(|&i| keys[i].clone()).collect();
            totals = order.iter().map(|&i| totals[i]).collect();
            object(&[
                ("hasResults", Field::Bool(true)),
                (
                    "note",
                    Field::Str(
                        "Waits of 1 ms or more to park or enter a monitor; idle pool threads park too, so filter with ?thread=".to_string(),
                    ),
                ),
                (
                    "waits",
                    Field::Raw(render_lock_rows_json(
                        &keys,
                        &totals,
                        as_num(need("top")?)?,
                        as_text(need("thread")?)?,
                    )),
                ),
            ])
        }
        "exact" => {
            let mut labels = Vec::new();
            let mut calls = Vec::new();
            let mut total_ms = Vec::new();
            let mut avg_ms = Vec::new();
            let mut min_ms = Vec::new();
            let mut max_ms = Vec::new();
            for row in need("rows")?.as_array().ok_or_else(scenario_error)? {
                labels.push(as_text(row.get("label").ok_or_else(scenario_error)?)?.to_string());
                calls.push(as_num(row.get("calls").ok_or_else(scenario_error)?)?);
                total_ms.push(as_double(row.get("totalMs").ok_or_else(scenario_error)?)?);
                avg_ms.push(as_double(row.get("avgMs").ok_or_else(scenario_error)?)?);
                min_ms.push(as_double(row.get("minMs").ok_or_else(scenario_error)?)?);
                max_ms.push(as_double(row.get("maxMs").ok_or_else(scenario_error)?)?);
            }
            render_exact_json(
                &labels,
                &calls,
                &total_ms,
                &avg_ms,
                &min_ms,
                &max_ms,
                as_num(need("timestamp")?)?,
                as_flag(need("enabled")?)?,
            )
        }
        _ => {
            let pairs = |key: &str| -> Result<(Vec<String>, Vec<i64>), String> {
                let mut sim = HashSim::new();
                let mut keys = Vec::new();
                let mut counts = Vec::new();
                for pair in need(key)?.as_array().ok_or_else(scenario_error)? {
                    let pair = pair.as_array().ok_or_else(scenario_error)?;
                    if pair.len() != 2 {
                        return Err(scenario_error());
                    }
                    let name = as_text(&pair[0])?.to_string();
                    let count = as_num(&pair[1])?;
                    for _ in 0..count {
                        sim.touch(&name);
                    }
                    keys.push(name);
                    counts.push(count);
                }
                let mut order = sim.order();
                order.sort_by_key(|&i| Reverse(counts[i]));
                Ok((
                    order.iter().map(|&i| keys[i].clone()).collect(),
                    order.iter().map(|&i| counts[i]).collect(),
                ))
            };
            let (caller_keys, caller_counts) = pairs("callers")?;
            let (callee_keys, callee_counts) = pairs("callees")?;
            render_method_json(
                as_text(need("key")?)?,
                as_text(need("className")?)?,
                as_text(need("methodName")?)?,
                as_num(need("self")?)?,
                as_num(need("nodeTotal")?)?,
                as_num(need("totalSamples")?)?,
                &caller_keys,
                &caller_counts,
                &callee_keys,
                &callee_counts,
            )
        }
    };
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{java_double, percent, readable, round_places};

    #[test]
    fn hand_cases() {
        assert_eq!(java_double(1e7), "1.0E7");
        assert_eq!(java_double(0.001), "0.001");
        assert_eq!(java_double(33.33), "33.33");
        assert_eq!(round_places(percent(1, 3), 2), 33.33);
        assert_eq!(readable("[[Ljava.lang.Object;"), "java.lang.Object[][]");
    }
}

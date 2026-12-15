//! The Rust port of the heap histogram diff:
//! `base-api/src/main/java/com/tonic/services/profiler/heap/HeapSnapshot.java` (`parse` at
//! :78, `readable` at :107) and `HeapDiff.java` (`between`, factored into
//! `diffOf(List, List)` over class lists).
//!
//! Production code (`rust/host/jni`) calls [`parse_histogram`], [`heap_diff`] and
//! [`readable`]; the seam exports ([`parse_scenario`], [`diff_scenario`],
//! [`readable_class_name`]) adapt them to the JSON shapes the seam writes with
//! `SeamJson`. The capture (`HeapSnapshot.capture()`, the diagnostic-command MXBean
//! invoke) stays Java. All `long` arithmetic wraps as Java's does.

#![forbid(unsafe_code)]

use std::collections::HashMap;

/// One class's live count (`HeapSnapshot.ClassCount`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassCount {
    pub name: String,
    pub module: String,
    pub instances: i64,
    pub bytes: i64,
}

/// A parsed class histogram (`HeapSnapshot`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub time: i64,
    pub classes: Vec<ClassCount>,
    pub total_instances: i64,
    pub total_bytes: i64,
}

/// One class's change between two snapshots (`HeapDiff.Row`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub name: String,
    pub module: String,
    pub instances_before: i64,
    pub instances_after: i64,
    pub bytes_before: i64,
    pub bytes_after: i64,
}

impl Row {
    /// `instancesAfter - instancesBefore`, wrapping.
    pub fn instance_delta(&self) -> i64 {
        self.instances_after.wrapping_sub(self.instances_before)
    }

    /// `bytesAfter - bytesBefore`, wrapping.
    pub fn byte_delta(&self) -> i64 {
        self.bytes_after.wrapping_sub(self.bytes_before)
    }
}

/// Java's `\s`: `[ \t\n\x0B\f\r]` (ASCII only; a no-break space is not whitespace).
fn is_java_ws(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// `String.split("\\R")` with limit 0: split on the Java line terminators (`\r\n`, or one
/// of `\n`, `\x0B`, `\x0C`, `\r`, `\u0085`, `\u2028`, `\u2029`), trailing empty strings
/// dropped; a text with no terminator stays one piece.
fn split_lines(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    let mut i = 0;
    let mut found = false;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            parts.push(&text[start..i]);
            i += 2;
            start = i;
            found = true;
        } else if matches!(bytes[i], b'\n' | 0x0b | 0x0c | b'\r')
            || text[i..].starts_with('\u{85}')
            || text[i..].starts_with('\u{2028}')
            || text[i..].starts_with('\u{2029}')
        {
            parts.push(&text[start..i]);
            i += text[i..].chars().next().map_or(1, char::len_utf8);
            start = i;
            found = true;
        } else {
            i += text[i..].chars().next().map_or(1, char::len_utf8);
        }
    }
    if !found {
        return vec![text];
    }
    parts.push(&text[start..]);
    while parts.last().is_some_and(|part| part.is_empty()) {
        parts.pop();
    }
    parts
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && is_java_ws(bytes[i]) {
        i += 1;
    }
    i
}

fn skip_digits(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    i
}

/// Skip at least one Java whitespace; `None` when there is none.
fn skip_ws1(bytes: &[u8], i: usize) -> Option<usize> {
    let j = skip_ws(bytes, i);
    (j > i).then_some(j)
}

/// `^\s*\d+:\s+(\d+)\s+(\d+)\s+(\S+)(?:\s+\((.*)\))?\s*$` matched by hand (the line has
/// no terminators left after the split, so `.` and `$` see plain text). Returns the two
/// digit runs as written, the name, and the module inside the final parenthesised group.
fn match_row(line: &str) -> Option<(&str, &str, &str, Option<&str>)> {
    let bytes = line.as_bytes();
    let i = skip_digits(bytes, skip_ws(bytes, 0));
    if i == skip_ws(bytes, 0) || i >= bytes.len() || bytes[i] != b':' {
        return None;
    }
    let i = skip_ws1(bytes, i + 1)?;
    let instances_start = i;
    let i = skip_digits(bytes, i);
    if i == instances_start {
        return None;
    }
    let instances = &line[instances_start..i];
    let i = skip_ws1(bytes, i)?;
    let bytes_start = i;
    let i = skip_digits(bytes, i);
    if i == bytes_start {
        return None;
    }
    let byte_count = &line[bytes_start..i];
    let i = skip_ws1(bytes, i)?;
    let name_start = i;
    let mut i = i;
    while i < bytes.len() && !is_java_ws(bytes[i]) {
        i += 1;
    }
    if i == name_start {
        return None;
    }
    let name = &line[name_start..i];
    if i == bytes.len() {
        return Some((instances, byte_count, name, None));
    }
    let j = skip_ws(bytes, i);
    if j == bytes.len() {
        return Some((instances, byte_count, name, None));
    }
    if bytes[j] != b'(' {
        return None;
    }
    // `(.*)` is greedy: the module ends at the last ')' followed only by whitespace.
    let mut k = bytes.len();
    while k > j + 1 {
        k -= 1;
        if bytes[k] == b')' && bytes[k + 1..].iter().all(|&b| is_java_ws(b)) {
            return Some((instances, byte_count, name, Some(&line[j + 1..k])));
        }
    }
    None
}

/// `^\s*Total\s+(\d+)\s+(\d+)\s*$` matched by hand.
fn match_total(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    let i = skip_ws(bytes, 0);
    if !line[i..].starts_with("Total") {
        return None;
    }
    let i = skip_ws1(bytes, i + 5)?;
    let start = i;
    let i = skip_digits(bytes, i);
    if i == start {
        return None;
    }
    let first = &line[start..i];
    let i = skip_ws1(bytes, i)?;
    let start = i;
    let i = skip_digits(bytes, i);
    if i == start || skip_ws(bytes, i) != bytes.len() {
        return None;
    }
    Some((first, &line[start..i]))
}

/// `Long.parseLong` on an all-digits string: overflow is the JDK's
/// `NumberFormatException: For input string: "<s>"`.
fn parse_long(digits: &str) -> Result<i64, String> {
    let mut value: u128 = 0;
    for byte in digits.bytes() {
        value = value * 10 + u128::from(byte - b'0');
        if value > i64::MAX as u128 {
            return Err(format!(
                "NumberFormatException: For input string: \"{digits}\""
            ));
        }
    }
    Ok(value as i64)
}

/// Port of `HeapSnapshot.parse(String, long)`: rows in order, totals from the Total line
/// when one matched, else summed (wrapping).
pub fn parse_histogram(output: &str, time: i64) -> Result<Snapshot, String> {
    let mut classes = Vec::new();
    let mut instances: i64 = 0;
    let mut bytes: i64 = 0;
    let mut total_instances: i64 = -1;
    let mut total_bytes: i64 = -1;
    for line in split_lines(output) {
        if let Some((digit_instances, digit_bytes, name, module)) = match_row(line) {
            let count = ClassCount {
                name: name.to_string(),
                module: module.unwrap_or("").to_string(),
                instances: parse_long(digit_instances)?,
                bytes: parse_long(digit_bytes)?,
            };
            instances = instances.wrapping_add(count.instances);
            bytes = bytes.wrapping_add(count.bytes);
            classes.push(count);
            continue;
        }
        if let Some((digit_instances, digit_bytes)) = match_total(line) {
            total_instances = parse_long(digit_instances)?;
            total_bytes = parse_long(digit_bytes)?;
        }
    }
    Ok(Snapshot {
        time,
        classes,
        total_instances: if total_instances >= 0 {
            total_instances
        } else {
            instances
        },
        total_bytes: if total_bytes >= 0 { total_bytes } else { bytes },
    })
}

/// `HeapDiff.totals`: sums keyed `name\0module`, in first-seen order.
fn totals(classes: &[ClassCount]) -> (Vec<String>, HashMap<String, (i64, i64)>) {
    let mut order = Vec::new();
    let mut sums: HashMap<String, (i64, i64)> = HashMap::new();
    for count in classes {
        let key = format!("{}\u{0}{}", count.name, count.module);
        let sum = sums.entry(key.clone()).or_insert_with(|| {
            order.push(key);
            (0, 0)
        });
        sum.0 = sum.0.wrapping_add(count.instances);
        sum.1 = sum.1.wrapping_add(count.bytes);
    }
    (order, sums)
}

fn row_from_key(
    key: &str,
    instances_before: i64,
    instances_after: i64,
    bytes_before: i64,
    bytes_after: i64,
) -> Row {
    let (name, module) = match key.find('\u{0}') {
        Some(split) => (&key[..split], &key[split + 1..]),
        None => (key, ""),
    };
    Row {
        name: name.to_string(),
        module: module.to_string(),
        instances_before,
        instances_after,
        bytes_before,
        bytes_after,
    }
}

/// `String.compareTo`: UTF-16 code-unit order.
fn utf16_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// Port of `HeapDiff.diffOf(List, List)` (what `between` delegates to): after-map rows
/// first, then the gone leftovers, then a stable sort by byte delta descending, then
/// name ascending.
pub fn heap_diff(before: Option<&[ClassCount]>, after: &[ClassCount]) -> Vec<Row> {
    let (before_order, mut earlier) = match before {
        Some(classes) => totals(classes),
        None => (Vec::new(), HashMap::new()),
    };
    let (after_order, after_sums) = totals(after);
    let mut rows = Vec::new();
    for key in &after_order {
        let now = after_sums[key];
        let old = earlier.remove(key);
        rows.push(row_from_key(
            key,
            old.map_or(0, |(instances, _)| instances),
            now.0,
            old.map_or(0, |(_, bytes)| bytes),
            now.1,
        ));
    }
    for key in &before_order {
        if let Some(old) = earlier.get(key) {
            rows.push(row_from_key(key, old.0, 0, old.1, 0));
        }
    }
    rows.sort_by(|a, b| {
        b.byte_delta()
            .cmp(&a.byte_delta())
            .then_with(|| utf16_cmp(&a.name, &b.name))
    });
    rows
}

/// Port of `HeapSnapshot.readable(String)`: leading `[` count is the dimensions; the
/// element maps through the primitive letters or `L…;` stripping, else verbatim.
pub fn readable(name: &str) -> String {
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

/// `SeamJson.escapeString`: quote, backslash, and every UTF-16 code unit below 0x20 or
/// above 0x7E as a lowercase `\uXXXX` escape.
fn push_escaped(out: &mut String, value: &str) {
    out.push('"');
    for unit in value.encode_utf16() {
        match unit {
            0x22 => out.push_str("\\\""),
            0x5c => out.push_str("\\\\"),
            0x20..=0x7e => out.push(unit as u8 as char),
            _ => out.push_str(&format!("\\u{unit:04x}")),
        }
    }
    out.push('"');
}

fn classes_from_json(json: &str) -> Result<Vec<ClassCount>, String> {
    let root: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("JsonSyntaxException: {e}"))?;
    let array = root
        .get("classes")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "NullPointerException".to_string())?;
    let mut classes = Vec::with_capacity(array.len());
    for entry in array {
        let field = |key: &str| entry.get(key);
        let name = field("name")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "NullPointerException".to_string())?
            .to_string();
        let module = field("module")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "NullPointerException".to_string())?
            .to_string();
        let instances = field("instances")
            .and_then(serde_json::Value::as_i64)
            .ok_or_else(|| "NullPointerException".to_string())?;
        let bytes = field("bytes")
            .and_then(serde_json::Value::as_i64)
            .ok_or_else(|| "NullPointerException".to_string())?;
        classes.push(ClassCount {
            name,
            module,
            instances,
            bytes,
        });
    }
    Ok(classes)
}

/// Port of `parseScenario` (`base-api/src/main/java/com/tonic/seams/HeapSeam.java`).
pub fn parse_scenario(text: String, time_ms: i64) -> Result<String, String> {
    let snapshot = parse_histogram(&text, time_ms)?;
    let mut out = String::new();
    out.push_str("{\"time\":");
    out.push_str(&snapshot.time.to_string());
    out.push_str(",\"totalInstances\":");
    out.push_str(&snapshot.total_instances.to_string());
    out.push_str(",\"totalBytes\":");
    out.push_str(&snapshot.total_bytes.to_string());
    out.push_str(",\"classes\":[");
    for (index, count) in snapshot.classes.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str("{\"name\":");
        push_escaped(&mut out, &count.name);
        out.push_str(",\"module\":");
        push_escaped(&mut out, &count.module);
        out.push_str(",\"instances\":");
        out.push_str(&count.instances.to_string());
        out.push_str(",\"bytes\":");
        out.push_str(&count.bytes.to_string());
        out.push('}');
    }
    out.push_str("]}");
    Ok(out)
}

/// Port of `diffScenario` (`base-api/src/main/java/com/tonic/seams/HeapSeam.java`); an
/// empty before document means no earlier snapshot, as a null HeapSnapshot does in Java.
pub fn diff_scenario(before_json_or_null: String, after_json: String) -> Result<String, String> {
    let before = if before_json_or_null.is_empty() {
        None
    } else {
        Some(classes_from_json(&before_json_or_null)?)
    };
    let after = classes_from_json(&after_json)?;
    let rows = heap_diff(before.as_deref(), &after);
    let mut out = String::from("{\"rows\":[");
    for (index, row) in rows.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str("{\"name\":");
        push_escaped(&mut out, &row.name);
        out.push_str(",\"module\":");
        push_escaped(&mut out, &row.module);
        out.push_str(",\"instancesBefore\":");
        out.push_str(&row.instances_before.to_string());
        out.push_str(",\"instancesAfter\":");
        out.push_str(&row.instances_after.to_string());
        out.push_str(",\"bytesBefore\":");
        out.push_str(&row.bytes_before.to_string());
        out.push_str(",\"bytesAfter\":");
        out.push_str(&row.bytes_after.to_string());
        out.push('}');
    }
    out.push_str("]}");
    Ok(out)
}

/// Port of `readableClassName` (`base-api/src/main/java/com/tonic/seams/HeapSeam.java`).
pub fn readable_class_name(jvm_name: String) -> Result<String, String> {
    Ok(readable(&jvm_name))
}

#[cfg(test)]
mod tests {
    use super::{ClassCount, heap_diff, parse_histogram, readable};

    fn count(name: &str, module: &str, instances: i64, bytes: i64) -> ClassCount {
        ClassCount {
            name: name.to_string(),
            module: module.to_string(),
            instances,
            bytes,
        }
    }

    #[test]
    fn hand_cases() {
        let snapshot =
            parse_histogram("1: 5 80 [B (java.base)\n2: 3 48 a.S\nTotal 8 128\n", 7).expect("fits");
        assert_eq!(snapshot.classes.len(), 2);
        assert_eq!(snapshot.classes[0].module, "java.base");
        assert_eq!(snapshot.classes[1].module, "");
        assert_eq!((snapshot.total_instances, snapshot.total_bytes), (8, 128));
        let no_total = parse_histogram("1: 5 80 [B (java.base)\n", 0).expect("fits");
        assert_eq!((no_total.total_instances, no_total.total_bytes), (5, 80));
        assert_eq!(
            parse_histogram("1: 9223372036854775808 5 X\n", 0),
            Err("NumberFormatException: For input string: \"9223372036854775808\"".to_string())
        );
        let rows = heap_diff(
            Some(&[count("a.S", "", 1, 10), count("gone.C", "m", 2, 20)]),
            &[count("a.S", "", 3, 90)],
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "a.S");
        assert_eq!(rows[0].byte_delta(), 80);
        assert_eq!(rows[1].name, "gone.C");
        assert_eq!(readable("[[Ljava.lang.Object;"), "java.lang.Object[][]");
        assert_eq!(readable("[B"), "byte[]");
        assert_eq!(readable("["), "[]");
        assert_eq!(readable("java.lang.String"), "java.lang.String");
    }
}

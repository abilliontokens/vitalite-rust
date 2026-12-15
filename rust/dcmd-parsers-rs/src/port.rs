//! The Rust ports of the diagnostic-command output parsers:
//! `base-api/src/main/java/com/tonic/services/profiler/jit/CodeList.java` (`parse` at
//! :79), `jit/CodeCache.java` (`parse` at :54) and `jvm/VmFlags.java` (`parse` at :57).
//!
//! Production code (`rust/host/jni`) calls [`parse_code_list`], [`parse_code_cache`]
//! and [`parse_vm_flags`]; the seam exports ([`code_list`], [`code_cache`],
//! [`vm_flags`]) adapt them to the JSON shapes the seam writes with `SeamJson`.
//!
//! The Java regexes are hand-matched, not transplanted to a regex crate: Java's `\d`
//! and `\s` are ASCII classes (a no-break space is `\S`), `.` never sees a line
//! terminator (the `\\R` split took them), and the lazy groups and `find` resumption
//! below follow the patterns' backtracking outcomes exactly, as probed against JDK 11.

#![forbid(unsafe_code)]

/// One compiled method (`CodeList.Method`): compileId, tier, state, name, signature, codeSize.
pub struct CodeMethod(pub i64, pub i64, pub i64, pub String, pub String, pub i64);

/// One code heap (`CodeCache.Segment`), sizes in Kb: name, sizeKb, usedKb, maxUsedKb, freeKb.
pub struct CodeSegment(pub String, pub i64, pub i64, pub i64, pub i64);

/// The code-cache summary (`CodeCache`): counts are -1 where the output lacks them.
pub struct CodeCacheData {
    pub segments: Vec<CodeSegment>,
    pub blobs: i64,
    pub nmethods: i64,
    pub adapters: i64,
    pub compilation: String,
}

/// One JVM flag (`VmFlags.Flag`): type, name, value, kinds, origin.
pub struct Flag(pub String, pub String, pub String, pub String, pub String);

/// Java's `\s`: `[ \t\n\x0B\f\r]` (ASCII only).
fn is_java_ws(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

fn skip_while(bytes: &[u8], mut i: usize, pred: impl Fn(u8) -> bool) -> usize {
    while i < bytes.len() && pred(bytes[i]) {
        i += 1;
    }
    i
}

fn skip_ws(bytes: &[u8], i: usize) -> usize {
    skip_while(bytes, i, is_java_ws)
}

fn skip_ws1(bytes: &[u8], i: usize) -> Option<usize> {
    let j = skip_ws(bytes, i);
    (j > i).then_some(j)
}

fn skip_digits(bytes: &[u8], i: usize) -> usize {
    skip_while(bytes, i, |byte| byte.is_ascii_digit())
}

/// `String.split("\\R")` with limit 0: trailing empty strings dropped, and a text with
/// no terminator stays one piece.
fn split_lines(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    let mut i = 0;
    let mut found = false;
    while i < bytes.len() {
        let ch = text[i..].chars().next().unwrap_or('\0');
        let terminator = match ch {
            '\r' if text[i..].starts_with("\r\n") => 2,
            '\n' | '\u{b}' | '\u{c}' | '\r' => 1,
            '\u{85}' => 2,
            '\u{2028}' | '\u{2029}' => 3,
            _ => 0,
        };
        if terminator > 0 {
            parts.push(&text[start..i]);
            i += terminator;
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

fn parse_digits_bounded(text: &str, digits: &str, limit: u128) -> Result<u64, String> {
    let mut value: u128 = 0;
    for byte in digits.bytes() {
        value = value * 10 + u128::from(byte - b'0');
        if value > limit {
            return Err("NumberFormatException: For input string: \"".to_string() + text + "\"");
        }
    }
    Ok(value as u64)
}

/// `Long.parseLong` on an all-digits string.
fn parse_long(text: &str) -> Result<i64, String> {
    Ok(parse_digits_bounded(text, text, i64::MAX as u128)? as i64)
}

/// `Integer.parseInt`: signed 32-bit overflow is the same NumberFormatException.
fn parse_int(text: &str) -> Result<i64, String> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let limit = [2_147_483_647, 2_147_483_648][negative as usize];
    let value = parse_digits_bounded(text, digits, limit)?;
    Ok([value as i64, -(value as i64)][negative as usize])
}

/// `Long.parseUnsignedLong(text, 16)` as the signed long Java returns.
fn parse_unsigned_hex(text: &str) -> Result<i64, String> {
    let mut value: u64 = 0;
    for byte in text.bytes() {
        let digit = u64::from((byte as char).to_digit(16).unwrap_or(0));
        value = match value.checked_mul(16).and_then(|v| v.checked_add(digit)) {
            Some(v) => v,
            None => {
                return Err(format!(
                    "NumberFormatException: String value {text} exceeds range of unsigned long."
                ));
            }
        };
    }
    Ok(value as i64)
}

/// ` \[0x(hex), 0x(hex) - 0x(hex)]\s*$` at `start` (the space), if it matches to the end.
fn match_bracket(line: &str, start: usize) -> Option<(&str, &str, &str)> {
    let bytes = line.as_bytes();
    let mut i = start + 1;
    let mut hexes = [""; 3];
    for (slot, literal) in hexes.iter_mut().zip(["[0x", ", 0x", " - 0x"]) {
        if !line[i..].starts_with(literal) {
            return None;
        }
        i += literal.len();
        let hex_start = i;
        i = skip_while(bytes, i, |byte| byte.is_ascii_hexdigit());
        if i == hex_start {
            return None;
        }
        *slot = &line[hex_start..i];
    }
    (i < bytes.len() && bytes[i] == b']' && skip_ws(bytes, i + 1) == bytes.len())
        .then_some((hexes[0], hexes[1], hexes[2]))
}

/// `^(\d+) (-?\d+) (\d+) (\S.*?) \[0x(hex), 0x(hex) - 0x(hex)]\s*$` by hand: single
/// literal spaces up front, then the lazy name group ends at the earliest space whose
/// bracket suffix matches to the end of the line.
fn match_code_list_line(line: &str) -> Option<(&str, &str, &str, &str, &str, &str, &str)> {
    let bytes = line.as_bytes();
    let mut groups = [""; 3];
    let mut i = 0;
    for (slot, signed) in groups.iter_mut().zip([false, true, false]) {
        let start = i;
        i += usize::from(signed && i < bytes.len() && bytes[i] == b'-');
        let digits_start = i;
        i = skip_digits(bytes, i);
        if i == digits_start || i >= bytes.len() || bytes[i] != b' ' {
            return None;
        }
        *slot = &line[start..i];
        i += 1;
    }
    let name_start = i;
    if name_start >= bytes.len() || is_java_ws(bytes[name_start]) {
        return None;
    }
    for (offset, _) in line[name_start + 1..].match_indices(' ') {
        let p = name_start + 1 + offset;
        if let Some((hex1, hex2, hex3)) = match_bracket(line, p) {
            return Some((
                groups[0],
                groups[1],
                groups[2],
                &line[name_start..p],
                hex1,
                hex2,
                hex3,
            ));
        }
    }
    None
}

/// Port of `CodeList.parse(String)`.
pub fn parse_code_list(output: &str) -> Result<Vec<CodeMethod>, String> {
    let mut methods = Vec::new();
    for line in split_lines(output) {
        if let Some((g1, g2, g3, group4, _hex1, hex2, hex3)) = match_code_list_line(line) {
            let (name, signature) = match group4.find('(') {
                Some(paren) => (&group4[..paren], &group4[paren..]),
                None => (group4, ""),
            };
            let code_size = parse_unsigned_hex(hex3)?.wrapping_sub(parse_unsigned_hex(hex2)?);
            methods.push(CodeMethod(
                parse_int(g1)?,
                parse_int(g2)?,
                parse_int(g3)?,
                name.to_string(),
                signature.to_string(),
                code_size,
            ));
        }
    }
    Ok(methods)
}

/// One segment match: the quoted name (or `None` for the `CodeCache:` form), the four
/// digit runs as written, and the match end.
type SegmentMatch<'a> = (Option<&'a str>, &'a str, &'a str, &'a str, &'a str, usize);

/// `literal` then a non-empty digit run at `i`: the digits and the next index.
fn literal_digits<'a>(
    text: &'a str,
    bytes: &[u8],
    i: usize,
    literal: &str,
) -> Option<(&'a str, usize)> {
    if !text[i..].starts_with(literal) {
        return None;
    }
    let start = i + literal.len();
    let end = skip_digits(bytes, start);
    (end > start).then_some((&text[start..end], end))
}
/// Try one segment match at byte `pos` of the whole output. `(?:CodeHeap '([^']+)'|CodeCache):\s*size=…`
fn match_segment_at<'a>(text: &'a str, pos: usize) -> Option<SegmentMatch<'a>> {
    let bytes = text.as_bytes();
    let (name, mut i) = if let Some(rest) = text[pos..].strip_prefix("CodeHeap '") {
        let quote = rest.find('\'')?;
        if quote == 0 || !rest[quote + 1..].starts_with(':') {
            return None;
        }
        (Some(&rest[..quote]), pos + 12 + quote)
    } else if text[pos..].starts_with("CodeCache:") {
        (None, pos + 10)
    } else {
        return None;
    };
    i = skip_ws(bytes, i);
    let mut digits = [""; 4];
    let literals = ["size=", "Kb used=", "Kb max_used=", "Kb free="];
    for (slot, literal) in digits.iter_mut().zip(literals) {
        let (digits_text, next) = literal_digits(text, bytes, i, literal)?;
        *slot = digits_text;
        i = next;
    }
    if !text[i..].starts_with("Kb") {
        return None;
    }
    Some((name, digits[0], digits[1], digits[2], digits[3], i + 2))
}

/// Port of `CodeCache.parse(String)`: segments by `find` over the whole output, then
/// the first totals triple, then the first `compilation: \S+`.
pub fn parse_code_cache(output: &str) -> Result<CodeCacheData, String> {
    let mut starts: Vec<usize> = output.match_indices("CodeHeap '").map(|(i, _)| i).collect();
    starts.extend(output.match_indices("CodeCache:").map(|(i, _)| i));
    starts.sort_unstable();
    let mut segments = Vec::new();
    let mut covered_until = 0;
    for start in starts {
        if start < covered_until {
            continue;
        }
        if let Some((name, d1, d2, d3, d4, end)) = match_segment_at(output, start) {
            segments.push(CodeSegment(
                name.unwrap_or("CodeCache").to_string(),
                parse_long(d1)?,
                parse_long(d2)?,
                parse_long(d3)?,
                parse_long(d4)?,
            ));
            covered_until = end;
        }
    }
    let (blobs, nmethods, adapters) =
        match find_triple(output, ["total_blobs=", " nmethods=", " adapters="]) {
            Some((d1, d2, d3)) => (parse_int(d1)?, parse_int(d2)?, parse_int(d3)?),
            None => (-1, -1, -1),
        };
    let compilation = output
        .match_indices("compilation: ")
        .find_map(|(pos, _)| {
            let start = pos + 13;
            let end = skip_while(output.as_bytes(), start, |byte| !is_java_ws(byte));
            (end > start).then(|| output[start..end].to_string())
        })
        .unwrap_or_else(|| "unknown".to_string());
    Ok(CodeCacheData {
        segments,
        blobs,
        nmethods,
        adapters,
        compilation,
    })
}

/// The totals pattern by `find`: `total_blobs=(\d+) nmethods=(\d+) adapters=(\d+)`.
/// `match_indices` suffices: `total_blobs=` cannot overlap itself.
fn find_triple<'a>(text: &'a str, literals: [&str; 3]) -> Option<(&'a str, &'a str, &'a str)> {
    let bytes = text.as_bytes();
    'outer: for (pos, _) in text.match_indices(literals[0]) {
        let mut i = pos;
        let mut parts = [""; 3];
        for (slot, literal) in parts.iter_mut().zip(literals.iter()) {
            let Some((part, next)) = literal_digits(text, bytes, i, literal) else {
                continue 'outer;
            };
            *slot = part;
            i = next;
        }
        return Some((parts[0], parts[1], parts[2]));
    }
    None
}

/// `String.trim()`: code units up to U+0020 off both ends.
fn java_trim(text: &str) -> &str {
    text.trim_matches(|c: char| (c as u32) <= 0x20)
}

/// The `{…}` group at `open`: its content and the index just past `}`.
fn brace_group(line: &str, open: usize) -> Option<(&str, usize)> {
    let close = line[open + 1..].find('}')?;
    Some((&line[open + 1..open + 1 + close], open + 2 + close))
}

/// `^\s*(\S+)\s+(\S+)\s+:?=\s*(.*?)\s*\{([^}]*)\}\s*(?:\{([^}]*)\})?\s*$` by hand: the
/// lazy value ends at the first `{` whose kinds group and optional origin group let the
/// rest of the line match; the `\s*` before `{` eats the value's trailing whitespace.
fn match_vm_flag_line(line: &str) -> Option<(&str, &str, &str, &str, &str)> {
    let bytes = line.as_bytes();
    let take_word = |start: usize| -> Option<(&str, usize)> {
        let end = skip_while(bytes, start, |byte| !is_java_ws(byte));
        (end > start).then_some((&line[start..end], end))
    };
    let (flag_type, next) = take_word(skip_ws(bytes, 0))?;
    let (name, next) = take_word(skip_ws1(bytes, next)?)?;
    let mut i = skip_ws1(bytes, next)?;
    i += usize::from(i < bytes.len() && bytes[i] == b':');
    if i >= bytes.len() || bytes[i] != b'=' {
        return None;
    }
    i = skip_ws(bytes, i + 1);
    let value_start = i;
    let mut k = value_start;
    while k < bytes.len() {
        if bytes[k] == b'{'
            && let Some((kinds, after_close)) = brace_group(line, k)
        {
            let after = skip_ws(bytes, after_close);
            let mut value_end = k;
            while value_end > value_start && is_java_ws(bytes[value_end - 1]) {
                value_end -= 1;
            }
            let value = &line[value_start..value_end];
            if after == bytes.len() {
                return Some((flag_type, name, value, java_trim(kinds), ""));
            }
            if bytes[after] == b'{'
                && let Some((origin_raw, origin_after)) = brace_group(line, after)
                && skip_ws(bytes, origin_after) == bytes.len()
            {
                let found = (
                    flag_type,
                    name,
                    value,
                    java_trim(kinds),
                    java_trim(origin_raw),
                );
                return Some(found);
            }
        }
        k += 1;
    }
    None
}

/// Port of `VmFlags.parse(String)`.
pub fn parse_vm_flags(output: &str) -> Result<Vec<Flag>, String> {
    Ok(split_lines(output)
        .into_iter()
        .filter_map(|line| match_vm_flag_line(line))
        .map(|(flag_type, name, value, kinds, origin)| {
            Flag(
                flag_type.to_string(),
                name.to_string(),
                value.to_string(),
                kinds.to_string(),
                origin.to_string(),
            )
        })
        .collect())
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

enum Field<'a> {
    Num(i64),
    Str(&'a str),
    Raw(String),
}

fn object(fields: &[(&str, Field<'_>)]) -> String {
    let mut out = String::from("{");
    for (index, (key, field)) in fields.iter().enumerate() {
        out.push_str(if index == 0 { "" } else { "," });
        push_escaped(&mut out, key);
        out.push(':');
        match field {
            Field::Num(value) => out.push_str(&value.to_string()),
            Field::Str(value) => push_escaped(&mut out, value),
            Field::Raw(value) => out.push_str(value),
        }
    }
    out.push('}');
    out
}

fn objects<T, const N: usize>(
    items: &[T],
    fields: impl Fn(&T) -> [(&str, Field<'_>); N],
) -> String {
    let mut out = String::from("[");
    for (index, item) in items.iter().enumerate() {
        out.push_str(if index == 0 { "" } else { "," });
        out.push_str(&object(&fields(item)));
    }
    out.push(']');
    out
}

/// Port of `codeList` (`base-api/src/main/java/com/tonic/seams/DcmdParsersSeam.java`).
pub fn code_list(output: String) -> Result<String, String> {
    let methods = parse_code_list(&output)?;
    let entries = objects(&methods, |m| {
        [
            ("compileId", Field::Num(m.0)),
            ("tier", Field::Num(m.1)),
            ("state", Field::Num(m.2)),
            ("name", Field::Str(&m.3)),
            ("signature", Field::Str(&m.4)),
            ("codeSize", Field::Num(m.5)),
        ]
    });
    Ok(object(&[("methods", Field::Raw(entries))]))
}

/// Port of `codeCache` (`base-api/src/main/java/com/tonic/seams/DcmdParsersSeam.java`).
pub fn code_cache(output: String) -> Result<String, String> {
    let cache = parse_code_cache(&output)?;
    let entries = objects(&cache.segments, |s| {
        [
            ("name", Field::Str(&s.0)),
            ("sizeKb", Field::Num(s.1)),
            ("usedKb", Field::Num(s.2)),
            ("maxUsedKb", Field::Num(s.3)),
            ("freeKb", Field::Num(s.4)),
        ]
    });
    Ok(object(&[
        ("segments", Field::Raw(entries)),
        ("blobs", Field::Num(cache.blobs)),
        ("nmethods", Field::Num(cache.nmethods)),
        ("adapters", Field::Num(cache.adapters)),
        ("compilation", Field::Str(&cache.compilation)),
    ]))
}

/// Port of `vmFlags` (`base-api/src/main/java/com/tonic/seams/DcmdParsersSeam.java`).
pub fn vm_flags(output: String) -> Result<String, String> {
    let flags = parse_vm_flags(&output)?;
    let entries = objects(&flags, |flag| {
        [
            ("type", Field::Str(&flag.0)),
            ("name", Field::Str(&flag.1)),
            ("value", Field::Str(&flag.2)),
            ("kinds", Field::Str(&flag.3)),
            ("origin", Field::Str(&flag.4)),
        ]
    });
    Ok(object(&[("flags", Field::Raw(entries))]))
}

#[cfg(test)]
mod tests {
    use super::parse_code_list;

    #[test]
    fn hand_cases() {
        assert_eq!(
            parse_code_list("7 4 0 a(b) [0x0, 0x1 - 0x2]\n").expect("fits")[0].5,
            1
        );
    }
}

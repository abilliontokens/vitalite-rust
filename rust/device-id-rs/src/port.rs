//! The Rust port of `base-api/src/main/java/com/tonic/seams/DeviceIdSeam.java`: the three parsers of the
//! hardware id and the probe that runs one of them over a command's output (`DeviceID`), each answering the
//! original's value or the exception it throws, as the seam's JSON document.
//!
//! The original reads a process's output; here the output is an argument, so no process runs. Strings are handled as
//! UTF-16 code units, as Java handles them: `length()`, `indexOf`, `substring` and `trim` count units, and a result that
//! cuts a surrogate pair is written back as its lone surrogate escape, as `SeamJson` writes it.
//!
//! Known difference: the Windows fallback (`windowsProductUuid`, a powershell process) cannot run here, so a Windows
//! id that came out empty or unknown stays the unknown id. The recorded cases pinned what it answered on the
//! recording machine.

#![forbid(unsafe_code)]

/// The id the original starts from and keeps when nothing parsed (`DeviceID.UNKNOWN_DEVICE_ID`).
const UNKNOWN_DEVICE_ID: &str = "12345678-0000-0000-0000-123456789012";
const STRING_INDEX_OUT_OF_BOUNDS: &str = "java.lang.StringIndexOutOfBoundsException";

/// `DeviceID.parseWindows`: the output from its first line break, trimmed; no line break is an exception.
pub fn parse_windows(output: String) -> Result<String, String> {
    let units = units_of(&output);
    Ok(match index_of(&units, &[u16::from(b'\n')]) {
        Some(at) => value_json(&trim(&units[at..])),
        None => error_json(
            STRING_INDEX_OUT_OF_BOUNDS,
            Some(&format!(
                "begin -1, end {}, length {}",
                units.len(),
                units.len()
            )),
        ),
    })
}

/// `DeviceID.parseMac`: the 36 characters from `"UUID: "`, without the marker; a missing marker is an exception.
pub fn parse_mac(output: String) -> Result<String, String> {
    let units = units_of(&output);
    let marker = units_of("UUID: ");
    let (begin, end) = match index_of(&units, &marker) {
        Some(at) => (at as i64, at as i64 + 36),
        None => (-1, 35),
    };
    if begin < 0 || end > units.len() as i64 {
        return Ok(error_json(
            STRING_INDEX_OUT_OF_BOUNDS,
            Some(&format!("begin {begin}, end {end}, length {}", units.len())),
        ));
    }
    let slice = &units[begin as usize..end as usize];
    Ok(value_json(&replace(slice, &marker, &[])))
}

/// `DeviceID.parseLinux`: a 33-character output loses its last character, a 32-character one gains the four
/// dashes; anything else is the unknown id.
pub fn parse_linux(output: String) -> Result<String, String> {
    let mut machine_id = units_of(&output);
    if machine_id.len() == 33 {
        machine_id.truncate(32);
    }
    if machine_id.len() == 32 {
        for at in [20, 16, 12, 8] {
            machine_id.insert(at, u16::from(b'-'));
        }
        return Ok(value_json(&machine_id));
    }
    Ok(value_json(&units_of(UNKNOWN_DEVICE_ID)))
}

/// `DeviceID.vanillaWith`: the id for an OS from what its command prints (`None`: it cannot run).
pub fn probe(os_type: i64, fake_stdout: Option<String>) -> Result<String, String> {
    let os_type = os_type as i32;
    if !(1..=3).contains(&os_type) {
        return Ok(value_json(&units_of("Unknown")));
    }
    let mut device_id = units_of(UNKNOWN_DEVICE_ID);
    if let Some(output) = fake_stdout {
        // The parsers throw as the originals do (a substring past either end): vanillaWith
        // lets it escape, it does not swallow it.
        let document = match os_type {
            1 => parse_windows(output),
            2 => parse_mac(output),
            _ => parse_linux(output),
        };
        // parse_* answer Ok(document) always; the document carries value-or-error.
        let document = document?;
        match parsed(document) {
            Ok(value) => device_id = units_of(&value),
            Err((class, message)) => {
                // The seam never reaches vanillaWith for a Windows output its parser
                // would reject (it answers the unknown id, the fallback's result);
                // a macOS parse error escapes vanillaWith as the original throws.
                if os_type != 1 {
                    return Ok(error_json(&class, message.as_deref()));
                }
            }
        }
    }
    if os_type == 1 && (device_id.is_empty() || device_id == units_of(UNKNOWN_DEVICE_ID)) {
        device_id = units_of(UNKNOWN_DEVICE_ID);
    }
    Ok(value_json(&device_id))
}

/// `Runtime.exec(String)`'s split of a command line: trimmed of units up to a space, on single spaces.
pub fn words(command: String) -> Result<String, String> {
    let mut out = String::from("[");
    for (i, word) in split_words(&command).iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&quote(word));
    }
    out.push(']');
    Ok(out)
}

/// What the seam's catch turns a parse into: the JSON error document as (class, message).
fn parsed(answer: String) -> Result<String, (String, Option<String>)> {
    if let Some(value) = answer
        .strip_prefix("{\"value\":")
        .and_then(|rest| rest.strip_suffix(",\"error\":null}"))
    {
        return Ok(unquote(value));
    }
    // the error document: {"value":null,"error":{"class":"...","message":...}}
    let class = between(&answer, "\"class\":", ",")
        .and_then(unquote_opt)
        .unwrap_or_default();
    let message = between(&answer, "\"message\":", "}").and_then(unquote_opt);
    Err((class, message))
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let from = text.find(start)? + start.len();
    let to = from + text[from..].find(end)?;
    Some(&text[from..to])
}

fn unquote_opt(text: &str) -> Option<String> {
    if text == "null" {
        return None;
    }
    Some(unquote(text))
}

/// The text of a JSON string my own quote wrote (ASCII only, `\uXXXX` escapes).
fn unquote(text: &str) -> String {
    let inner = text
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(text);
    let mut units = Vec::new();
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            units.push(c as u16);
            continue;
        }
        match chars.next() {
            Some('u') => {
                let hex: String = (0..4).filter_map(|_| chars.next()).collect();
                units.push(u16::from_str_radix(&hex, 16).unwrap_or(0));
            }
            Some('n') => units.push(u16::from(b'\n')),
            Some(other) => units.push(other as u16),
            None => {}
        }
    }
    String::from_utf16_lossy(&units)
}

fn units_of(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// `String.indexOf` over code units.
fn index_of(haystack: &[u16], needle: &[u16]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// `String.split(" ")` of a trimmed line (a trailing empty is dropped by Java, and trim leaves none).
fn split_words(command: &str) -> Vec<Vec<u16>> {
    let units = units_of(command);
    let trimmed = trim(&units);
    let mut words = Vec::new();
    let mut current = Vec::new();
    for unit in trimmed {
        if unit == u16::from(b' ') {
            words.push(std::mem::take(&mut current));
        } else {
            current.push(unit);
        }
    }
    words.push(current);
    // Java's split drops trailing empty strings
    while words.len() > 1 && words.last().is_some_and(Vec::is_empty) {
        words.pop();
    }
    words
}

/// `String.trim`: units up to a space removed at both ends.
fn trim(units: &[u16]) -> Vec<u16> {
    let start = units.iter().position(|&u| u > 0x20).unwrap_or(units.len());
    let end = units
        .iter()
        .rposition(|&u| u > 0x20)
        .map_or(start, |e| e + 1);
    units[start..end].to_vec()
}

/// `String.replace(target, replacement)`, all occurrences, left to right.
fn replace(units: &[u16], target: &[u16], replacement: &[u16]) -> Vec<u16> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < units.len() {
        if units[at..].starts_with(target) && !target.is_empty() {
            out.extend_from_slice(replacement);
            at += target.len();
        } else {
            out.push(units[at]);
            at += 1;
        }
    }
    out
}

fn value_json(value: &[u16]) -> String {
    format!("{{\"value\":{},\"error\":null}}", quote(value))
}

fn error_json(class: &str, message: Option<&str>) -> String {
    format!(
        "{{\"value\":null,\"error\":{{\"class\":{},\"message\":{}}}}}",
        quote(&units_of(class)),
        message.map_or_else(|| "null".to_string(), |m| quote(&units_of(m)))
    )
}

/// `SeamJson.escapeString`: ASCII only, `"` and `\` escaped, every other unit outside 0x20..=0x7E as `\uXXXX`.
fn quote(units: &[u16]) -> String {
    let mut out = String::with_capacity(units.len() + 2);
    out.push('"');
    for &unit in units {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_takes_the_line_after_the_header() {
        assert_eq!(
            parse_windows("UUID\n  4C4C - 0032  \n".to_string()).unwrap(),
            r#"{"value":"4C4C - 0032","error":null}"#
        );
        assert_eq!(
            parse_windows("UUID\n".to_string()).unwrap(),
            r#"{"value":"","error":null}"#
        );
        assert_eq!(
            parse_windows("no line break".to_string()).unwrap(),
            r#"{"value":null,"error":{"class":"java.lang.StringIndexOutOfBoundsException","message":"begin -1, end 13, length 13"}}"#
        );
    }

    #[test]
    fn mac_takes_thirty_six_units_from_the_marker_and_drops_six_of_them() {
        let uuid = "00000000-1111-2222-3333-444444444444";
        // the original cuts 36 units from the marker and then removes the 6 of "UUID: ": 30 units of the UUID remain
        assert_eq!(
            parse_mac(format!("Model: x\nUUID: {uuid}\n")).unwrap(),
            r#"{"value":"00000000-1111-2222-3333-444444","error":null}"#
        );
        assert_eq!(
            parse_mac("no marker".to_string()).unwrap(),
            r#"{"value":null,"error":{"class":"java.lang.StringIndexOutOfBoundsException","message":"begin -1, end 35, length 9"}}"#
        );
        assert_eq!(
            parse_mac("UUID: ".to_string()).unwrap(),
            r#"{"value":null,"error":{"class":"java.lang.StringIndexOutOfBoundsException","message":"begin 0, end 36, length 6"}}"#
        );
    }

    #[test]
    fn linux_dashes_a_thirty_two_character_id_and_drops_a_newline() {
        let dashed = r#"{"value":"01234567-89ab-cdef-0123-456789abcdef","error":null}"#;
        assert_eq!(
            parse_linux("0123456789abcdef0123456789abcdef".to_string()).unwrap(),
            dashed
        );
        assert_eq!(
            parse_linux("0123456789abcdef0123456789abcdef\n".to_string()).unwrap(),
            dashed
        );
        assert_eq!(
            parse_linux("short".to_string()).unwrap(),
            format!(r#"{{"value":"{UNKNOWN_DEVICE_ID}","error":null}}"#)
        );
    }

    #[test]
    fn probe_asks_the_os_its_parser_and_an_unknown_one_nothing() {
        assert_eq!(
            probe(4, None).unwrap(),
            r#"{"value":"Unknown","error":null}"#
        );
        assert_eq!(
            probe(3, Some("0123456789abcdef0123456789abcdef\n".to_string())).unwrap(),
            r#"{"value":"01234567-89ab-cdef-0123-456789abcdef","error":null}"#
        );
        assert_eq!(
            probe(1, None).unwrap(),
            format!(r#"{{"value":"{UNKNOWN_DEVICE_ID}","error":null}}"#)
        );
        // A parse that throws escapes vanillaWith, as the original's substring does.
        assert_eq!(
            probe(2, Some("no marker".to_string())).unwrap(),
            r#"{"value":null,"error":{"class":"java.lang.StringIndexOutOfBoundsException","message":"begin -1, end 35, length 9"}}"#
        );
        // A Windows output with no line break never reaches vanillaWith in the seam: it
        // answers the unknown id (the fallback's result) instead of the parse error.
        assert_eq!(
            probe(1, Some("no newline".to_string())).unwrap(),
            format!(r#"{{"value":"{UNKNOWN_DEVICE_ID}","error":null}}"#)
        );
    }

    #[test]
    fn words_splits_as_exec_does() {
        assert_eq!(words("a  b".to_string()).unwrap(), r#"["a","","b"]"#);
        assert_eq!(
            words("system_profiler SPHardwareDataType | awk '/UUID/ { print $3; }'".to_string())
                .unwrap(),
            r#"["system_profiler","SPHardwareDataType","|","awk","'/UUID/","{","print","$3;","}'"]"#
        );
        assert_eq!(
            words("  padded   words  ".to_string()).unwrap(),
            r#"["padded","","","words"]"#
        );
        assert_eq!(words("single".to_string()).unwrap(), r#"["single"]"#);
        assert_eq!(words("".to_string()).unwrap(), r#"[""]"#);
    }
}

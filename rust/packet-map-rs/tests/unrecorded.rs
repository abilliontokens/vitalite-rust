//! What the recorded cases cannot ask, because `packets.json` never does: the reads and writes none of its 50
//! definitions use, a cursor that does not start at 0 (or starts at the end of the `int` range), literals the file does
//! not spell, and definitions that share an id or a name.
//!
//! `vectors.json` holds what the real `PacketMapReader.doRead` and `createBuffer` answered for each of them (JDK 11,
//! Netty 5.0.0.Alpha2's `UnpooledHeapByteBuf`): for a read, the value of each method in a row or the cursor an
//! `ArrayIndexOutOfBoundsException` left; for a write, the whole array of the buffer (trailing zeros left out), its
//! cursor and `trueLength`, or the failure. A throwaway Java program made it by calling the original's private
//! `doRead` through reflection and its public `createBuffer` with a `MapEntry` built by hand.

use std::collections::HashMap;

use packet_map_rs::port::{Arg, Entry, PacketStore, WriteError, read_values, write_packet};
use serde_json::Value;

fn vectors() -> Vec<Value> {
    serde_json::from_str(include_str!("vectors.json")).expect("vectors.json is JSON")
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .expect("an array")
        .iter()
        .map(|s| s.as_str().expect("a string").to_owned())
        .collect()
}

fn entry(length: i32, args: Vec<String>, reads: Vec<String>, writes: Vec<String>) -> Entry {
    Entry {
        name: "X".to_owned(),
        id: 7,
        length,
        min_version: i32::MIN,
        max_version: i32::MAX,
        args,
        reads,
        writes,
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

/// A value of the caller's map, owned.
enum Held {
    Absent,
    Int(i32),
    Long(i64),
    Text(String),
    Other,
}

impl Held {
    fn arg(&self) -> Arg<'_> {
        match self {
            Held::Absent => Arg::Absent,
            Held::Int(n) => Arg::Int(*n),
            Held::Long(n) => Arg::Long(*n),
            Held::Text(s) => Arg::Text(s),
            Held::Other => Arg::Other,
        }
    }
}

#[test]
fn reads_leave_the_values_and_the_cursor_the_original_does() {
    let mut checked = 0;
    for v in vectors().iter().filter(|v| v.get("reads").is_some()) {
        let reads = strings(&v["reads"]);
        let args = (0..reads.len()).map(|i| format!("a{i}")).collect();
        let payload: Vec<u8> = v["payload"]
            .as_array()
            .expect("a payload")
            .iter()
            .map(|b| b.as_u64().expect("a byte") as u8)
            .collect();
        let start = v["start"].as_i64().expect("a start") as i32;
        let got = read_values(&entry(-1, args, reads, vec![]), &payload, start);
        let expected = match (v["result"].get("ok"), v["result"].get("err")) {
            (Some(values), _) => Ok(values
                .as_array()
                .expect("values")
                .iter()
                .map(|n| n.as_i64().expect("a value"))
                .collect()),
            (_, Some(cursor)) => Err(cursor.as_i64().expect("a cursor") as i32),
            _ => unreachable!("a result is ok or err"),
        };
        assert_eq!(got, expected, "{v}");
        checked += 1;
    }
    assert!(checked > 100, "{checked} read vectors");
}

#[test]
fn writes_leave_the_bytes_the_cursor_and_the_length_the_original_does() {
    let mut checked = 0;
    for v in vectors().iter().filter(|v| v.get("writes").is_some()) {
        let names = strings(&v["args"]);
        let writes = strings(&v["writes"]);
        // what the caller's map holds, by name: a later value of a name replaces an earlier one, an absent one adds none
        let held: Vec<Held> = v["values"]
            .as_array()
            .expect("values")
            .iter()
            .map(
                |a| match (a.get("int"), a.get("long"), a.get("text"), a.get("other")) {
                    (Some(n), ..) => Held::Int(n.as_i64().expect("an int") as i32),
                    (_, Some(n), ..) => Held::Long(n.as_i64().expect("a long")),
                    (_, _, Some(s), _) => Held::Text(s.as_str().expect("text").to_owned()),
                    (.., Some(_)) => Held::Other,
                    _ => Held::Absent,
                },
            )
            .collect();
        let mut map = HashMap::new();
        for (name, value) in names.iter().zip(&held) {
            if !matches!(value, Held::Absent) {
                map.insert(name.as_str(), value.arg());
            }
        }
        let args: Vec<Arg> = names
            .iter()
            .map(|name| map.get(name.as_str()).copied().unwrap_or(Arg::Absent))
            .collect();
        let length = v["length"].as_i64().expect("a length") as i32;
        let got = write_packet(&entry(length, names, vec![], writes), &args);
        let result = &v["result"];
        if let Some(ok) = result.get("ok") {
            let packet = got.unwrap_or_else(|e| panic!("{e:?} for {v}"));
            assert_eq!(
                packet.bytes.len() as i64,
                ok["capacity"].as_i64().expect("capacity"),
                "{v}"
            );
            let used = packet
                .bytes
                .iter()
                .rposition(|&b| b != 0)
                .map_or(0, |i| i + 1);
            assert_eq!(
                hex(&packet.bytes[..used]),
                ok["bytes"].as_str().expect("bytes"),
                "{v}"
            );
            assert_eq!(
                i64::from(packet.offset),
                ok["offset"].as_i64().expect("offset"),
                "{v}"
            );
            assert_eq!(
                i64::from(packet.true_length),
                ok["trueLength"].as_i64().expect("length"),
                "{v}"
            );
        } else if result["err"] == "fault" {
            assert_eq!(got, Err(WriteError::Fault), "{v}");
        } else {
            // `Integer.parseInt`'s message names the text it could not parse
            let message = result["message"].as_str().expect("a message");
            let text = message
                .strip_prefix("For input string: \"")
                .and_then(|m| m.strip_suffix('"'))
                .expect("a NumberFormatException message");
            assert_eq!(got, Err(WriteError::Literal(text.to_owned())), "{v}");
        }
        checked += 1;
    }
    assert!(checked > 200, "{checked} write vectors");
}

#[test]
fn the_first_definition_of_an_id_and_of_a_name_that_applies_is_the_one_used() {
    let e = |name: &str, id: i32, min: i32, max: i32| Entry {
        name: name.to_owned(),
        id,
        length: 1,
        min_version: min,
        max_version: max,
        args: vec![],
        reads: vec![],
        writes: vec![],
    };
    let store = PacketStore::new(vec![
        e("A", 1, i32::MIN, 241),
        e("A", 1, 242, i32::MAX),
        e("B", 2, 10, 10),
    ])
    .expect("a store");
    // the id takes the first, whatever its versions; the name takes the first that applies
    assert_eq!(store.by_id(1).map(|e| e.max_version), Some(241));
    assert_eq!(store.find("A", 241).map(|e| e.max_version), Some(241));
    assert_eq!(store.find("A", 242).map(|e| e.min_version), Some(242));
    assert_eq!(store.find("A", i32::MIN).map(|e| e.max_version), Some(241));
    assert_eq!(store.find("A", i32::MAX).map(|e| e.min_version), Some(242));
    assert_eq!(store.find("B", 9), None);
    assert_eq!(store.find("B", 10).map(|e| e.id), Some(2));
    assert_eq!(store.find("B", 11), None);
    assert_eq!(store.find("C", 10), None);
    assert_eq!(store.by_id(3), None);
}

#[test]
fn a_definition_whose_args_do_not_cover_its_reads_and_writes_is_refused() {
    let short = entry(
        1,
        vec!["a".to_owned()],
        vec!["readByte".to_owned(); 2],
        vec![],
    );
    assert!(PacketStore::new(vec![short]).is_err());
    let short = entry(1, vec![], vec![], vec!["writeByte".to_owned()]);
    assert!(PacketStore::new(vec![short]).is_err());
    let negative = entry(-2, vec![], vec![], vec![]);
    assert!(PacketStore::new(vec![negative]).is_err());
}

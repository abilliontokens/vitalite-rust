#!/usr/bin/env python3
"""Deterministic input generator for the `heap-diff` unit (HeapSeam).

Covers (`HeapSnapshot.parse`, `HeapDiff.diffOf`, `HeapSnapshot.readable`): the row and
Total regexes line by line, duplicate name+module rows, gone classes, tie byteDeltas
(name order, then insertion order across modules), array class names, a missing Total
line (totals summed, wrapping), `Long.parseLong` overflow (the case throws), every Java
line terminator (`\\R`: \\r\\n, \\n, \\r, \\x0b, \\x0c, \\u0085, \\u2028, \\u2029),
no-break spaces (not Java `\\s`), UTF-16 name ordering with astral names, and one real
`GC.class_histogram` output captured on this machine (`heap-histogram.txt` beside this
file, fixed order, no clock).

The mirror below recomputes parse/diff/readable in Python (ASCII regex classes, wrapping
i64) for self-checks and to build the fixture-derived diff case; the recording against
the real Java original is the authority every port is judged by.
"""

from __future__ import annotations

import json
import re
import struct
from pathlib import Path

LONG_MIN = -(2**63)
LONG_MAX = 2**63 - 1

ROW_RE = re.compile(r"^\s*\d+:\s+(\d+)\s+(\d+)\s+(\S+)(?:\s+\((.*)\))?\s*$", re.ASCII)
TOTAL_RE = re.compile(r"^\s*Total\s+(\d+)\s+(\d+)\s*$", re.ASCII)
TERMINATORS = ["\r\n", "\n", "\r", "\x0b", "\x0c", "\u0085", "\u2028", "\u2029"]


def wrap(value: int) -> int:
    return (value + 2**63) % 2**64 - 2**63


def split_lines(text: str) -> list[str]:
    """Java `String.split("\\\\R")` with limit 0: trailing empty strings dropped."""
    parts: list[str] = []
    start = 0
    i = 0
    found = False
    while i < len(text):
        if text[i] == "\r" and i + 1 < len(text) and text[i + 1] == "\n":
            parts.append(text[start:i])
            i += 2
            start = i
            found = True
        elif text[i] in "\n\x0b\x0c\r\u0085\u2028\u2029":
            parts.append(text[start:i])
            i += 1
            start = i
            found = True
        else:
            i += 1
    if not found:
        return [text]
    parts.append(text[start:])
    while parts and parts[-1] == "":
        parts.pop()
    return parts


def parse_long(digits: str) -> int:
    value = int(digits)
    if value > LONG_MAX:
        raise ValueError(f'NumberFormatException: For input string: "{digits}"')
    return value


def mirror_parse(text: str, time_ms: int) -> dict:
    classes = []
    instances = 0
    total_bytes = 0
    total_instances = -1
    total_total = -1
    for line in split_lines(text):
        row = ROW_RE.match(line)
        if row:
            count = {
                "name": row.group(3),
                "module": row.group(4) or "",
                "instances": parse_long(row.group(1)),
                "bytes": parse_long(row.group(2)),
            }
            classes.append(count)
            instances = wrap(instances + count["instances"])
            total_bytes = wrap(total_bytes + count["bytes"])
            continue
        total = TOTAL_RE.match(line)
        if total:
            total_instances = parse_long(total.group(1))
            total_total = parse_long(total.group(2))
    return {
        "time": time_ms,
        "totalInstances": total_instances if total_instances >= 0 else instances,
        "totalBytes": total_total if total_total >= 0 else total_bytes,
        "classes": classes,
    }


def utf16_key(name: str) -> list[int]:
    raw = name.encode("utf-16-le", "surrogatepass")
    return list(struct.unpack(f"<{len(raw) // 2}H", raw))


def mirror_diff(before: list[dict] | None, after: list[dict]) -> list[dict]:
    def totals(classes: list[dict]) -> tuple[list[str], dict[str, list[int]]]:
        order: list[str] = []
        sums: dict[str, list[int]] = {}
        for count in classes:
            key = count["name"] + "\x00" + count["module"]
            if key not in sums:
                sums[key] = [0, 0]
                order.append(key)
            sums[key][0] = wrap(sums[key][0] + count["instances"])
            sums[key][1] = wrap(sums[key][1] + count["bytes"])
        return order, sums

    before_order, before_sums = totals(before or [])
    rows = []

    def row(key: str, ib: int, ia: int, bb: int, ba: int) -> None:
        name, _, module = key.partition("\x00")
        rows.append({
            "name": name, "module": module,
            "instancesBefore": ib, "instancesAfter": ia,
            "bytesBefore": bb, "bytesAfter": ba,
        })

    after_order, after_sums = totals(after)
    remaining = dict(before_sums)
    for key in after_order:
        now = after_sums[key]
        old = remaining.pop(key, None)
        row(key, old[0] if old else 0, now[0], old[1] if old else 0, now[1])
    for key in before_order:
        if key in remaining:
            old = remaining[key]
            row(key, old[0], 0, old[1], 0)
    rows.sort(key=lambda r: (-(wrap(r["bytesAfter"] - r["bytesBefore"])), utf16_key(r["name"])))
    return rows


def mirror_readable(name: str) -> str:
    dims = 0
    while dims < len(name) and name[dims] == "[":
        dims += 1
    if dims == 0:
        return name
    element = name[dims:]
    primitives = {"Z": "boolean", "B": "byte", "C": "char", "S": "short",
                  "I": "int", "J": "long", "F": "float", "D": "double"}
    if element in primitives:
        base = primitives[element]
    elif element.startswith("L") and element.endswith(";"):
        base = element[1:-1]
    else:
        base = element
    return base + "[]" * dims


def self_check() -> None:
    text = "  1: 5 80 [B (java.base@11)\n  2: 3 48 java.lang.String\nTotal 8 128\n"
    snap = mirror_parse(text, 7)
    assert snap["classes"][0] == {"name": "[B", "module": "java.base@11", "instances": 5, "bytes": 80}
    assert snap["classes"][1]["module"] == ""
    assert (snap["totalInstances"], snap["totalBytes"]) == (8, 128)
    assert mirror_parse("  1: 5 80 X\n", 0)["totalBytes"] == 80
    assert mirror_readable("[[Ljava.lang.Object;") == "java.lang.Object[][]"
    assert mirror_readable("[B") == "byte[]"
    assert mirror_readable("java.lang.String") == "java.lang.String"
    assert split_lines("a\r\nb\rc\u2028") == ["a", "b", "c"]
    assert split_lines("") == [""]
    assert split_lines("\n") == []
    try:
        parse_long("9223372036854775808")
        raise AssertionError("overflow must throw")
    except ValueError:
        pass
    rows = mirror_diff(
        [{"name": "A", "module": "", "instances": 1, "bytes": 10}],
        [{"name": "A", "module": "", "instances": 2, "bytes": 30},
         {"name": "B", "module": "m", "instances": 1, "bytes": 5}],
    )
    assert [r["name"] for r in rows] == ["A", "B"]


def parse_cases(fixture: str) -> list[list]:
    rows = [
        " num     #instances         #bytes  class name (module)",
        "-------------------------------------------------------",
        "   1:         20005        4241104  [J (java.base@11.0.32.1)",
        "   2:             5             80  java.lang.String",
        "3: 1 16 [B (java.base)",
        "\t4:\t2\t32\t[[Ljava.lang.Object; (java.base)\t",
        "   5: 0007 0009 x.Y",
        "   6: 1 2 a.b(C",
        "   7: 1 2 a.B (mod (nested)) ",
        "   8: 1 2 a.C ((mod))",
        "   9: 1 2 a.D ()",
        "  10: 1 2 a.E (mod)tail",
        "  11: 1 2 a.F (mod",
        "  12: 1 2 a.G(mod)",
        "  13: 1 2 a.H  (spaced)",
        "  14: 1 2 a.I (mod) (other)",
        "  15: 1 2 Total",
        "  16: 1 2 dup.Name (m)",
        "  17: 3 4 dup.Name (m)",
        # Lines that must not match.
        "1:5 5 X",
        "1 : 5 5 X",
        "1: 5 X",
        "1: -5 5 X",
        ": 5 5 X",
        "1: 5 5",
        "1: 5 5 ",
        "abc: 5 5 X",
        "1: 5 5 X Y",
        "1: 5 5 X (mod) junk",
        "Total 1",
        "Total 1 2 3",
        "Total -1 2",
        "total 1 2",
        "Total1 2 3",
    ]
    cases: list[list] = []
    cases.append(["\n".join(rows) + "\nTotal 20017 4241280\n", 1_700_000_000_000])
    cases.append(["\n".join(rows) + "\n", 0])  # no Total line: sums, wrapping
    cases.append(["\n".join(rows), -1])
    # Summed totals wrap around Long.MAX_VALUE.
    wrap_rows = [f"{i + 1}: {LONG_MAX} {LONG_MAX} c.C{i}" for i in range(3)]
    cases.append(["\n".join(wrap_rows) + "\n", LONG_MAX])
    cases.append(["\n".join(wrap_rows) + "\nTotal 4 5\n", LONG_MIN])
    # Multiple Total lines: the last one wins; Total may precede the rows.
    cases.append(["Total 1 1\n  1: 5 5 X\nTotal 2 2\n", 3])
    cases.append(["Total 0 0\n  1: 5 5 X\n", 3])
    # No-break space is not Java whitespace.
    cases.append(["1:\u00a05 5 X\n2: 5 5 A\u00a0B (m\u00a0n)\n", 5])
    # Overflow: Long.parseLong throws and the whole parse fails.
    cases.append(["1: 9223372036854775808 5 X\n", 0])
    cases.append(["1: 5 9223372036854775808 X\n", 0])
    cases.append(["1: 5 5 X\n2: 99999999999999999999999 5 Y\n", 0])
    cases.append(["Total 9223372036854775808 5\n", 0])
    cases.append(["Total 5 99999999999999999999999\n", 0])
    cases.append(["Total 1 2\n1: 9223372036854775808 5 X\n", 0])
    # Leading zeros do not overflow.
    cases.append(["1: 0009223372036854775807 0005 X\n", 0])
    # Empty and terminator-only texts.
    cases.append(["", 0])
    cases.append(["\n", 0])
    cases.append(["   ", 0])
    cases.append(["\r\n", 9])
    # Every Java line terminator, mixed, with a trailing terminator.
    lines = ["1: 5 80 [B (m)", "2: 3 48 java.lang.String", "Total 8 128"]
    mixed = ""
    for i, line in enumerate(lines):
        mixed += line + TERMINATORS[i % len(TERMINATORS)]
    cases.append([mixed, 42])
    for terminator in TERMINATORS:
        cases.append([terminator.join(lines) + terminator, 43])
        cases.append([terminator.join(lines), 44])
    # The real captured histogram, whole and sampled.
    cases.append([fixture, 1_700_000_000_000])
    fixture_lines = fixture.split("\n")
    cases.append(["\n".join(fixture_lines[:30] + ["Total 1 2"]), 7])
    cases.append(["\n".join(fixture_lines[:30]), 8])
    return cases


def doc(classes: list[dict], time_ms: int = 0) -> str:
    return json.dumps(
        {"time": time_ms, "totalInstances": 0, "totalBytes": 0, "classes": classes},
        ensure_ascii=True, separators=(",", ":"),
    )


def diff_cases(fixture: str) -> list[list]:
    def c(name: str, module: str, instances: int, bytes_: int) -> dict:
        return {"name": name, "module": module, "instances": instances, "bytes": bytes_}

    cases: list[list] = [
        ["", doc([])],
        ["", doc([c("[B", "java.base", 5, 80), c("a.S", "", 1, 16)])],
        [doc([c("a.S", "", 1, 16)]), doc([])],
        [doc([c("a.S", "m1", 1, 100), c("a.S", "m2", 2, 50)]),
         doc([c("a.S", "m2", 5, 60), c("a.S", "m1", 1, 300)])],
        # Duplicate name+module rows sum inside the diff.
        [doc([c("d.D", "m", 1, 10), c("d.D", "m", 2, 20)]),
         doc([c("d.D", "m", 6, 70), c("d.D", "m", 1, 5)])],
        # Ties: byteDelta descending, then name ascending; same name across
        # modules keeps the after-map insertion order.
        [doc([c("b.B", "", 0, 0), c("a.A", "", 0, 0)]),
         doc([c("b.B", "", 0, 100), c("a.A", "", 0, 100), c("a.A", "mod", 0, 100)])],
        [doc([]), doc([c("a.A", "zmod", 0, 100), c("a.A", "amod", 0, 100)])],
        # Wrapping sums and deltas.
        [doc([c("w.W", "", LONG_MAX, LONG_MAX), c("w.W", "", 1, 1)]),
         doc([c("w.W", "", LONG_MIN, 5)])],
        [doc([c("v.V", "", 0, LONG_MAX)]), doc([c("v.V", "", 0, LONG_MIN)])],
        # Negative counts ride through the sums.
        [doc([c("n.N", "", -5, -80)]), doc([c("n.N", "", 5, 80)])],
        # A NUL inside a name splits the totals key at the first NUL.
        [doc([c("a\x00b", "m", 1, 10)]), doc([c("a\x00b", "m", 2, 40)])],
        # UTF-16 code-unit name order: 'z' (0x7A) < emoji (0xD83D) < U+E000.
        [doc([]), doc([c("\U0001F600x", "", 0, 10), c("\ue000x", "", 0, 10), c("zx", "", 0, 10)])],
        # Case-sensitive name order: 'Z' < 'a'.
        [doc([]), doc([c("apple", "", 0, 10), c("Zebra", "", 0, 10)])],
        # Real classes gone and new, array names included.
        [doc([c("[B", "java.base", 10, 100), c("gone.C", "m", 3, 48)]),
         doc([c("[B", "java.base", 20, 300), c("[Ljava.lang.Object;", "java.base", 1, 16)])],
    ]
    cases += [
        # Identical snapshots: every delta is 0, rows fall back to name order.
        [doc([c("b.B", "m", 1, 10), c("a.A", "m", 2, 20)]),
         doc([c("a.A", "m", 2, 20), c("b.B", "m", 1, 10)])],
        # Negative byte deltas sort below positive ones.
        [doc([c("down.D", "", 0, 500), c("up.U", "", 0, 0), c("flat.F", "", 0, 100)]),
         doc([c("down.D", "", 0, 100), c("up.U", "", 0, 900), c("flat.F", "", 0, 100)])],
        # Both modules of one name gone; insertion order of the leftovers.
        [doc([c("x.X", "second", 1, 10), c("x.X", "first", 2, 20), c("y.Y", "", 3, 30)]),
         doc([c("y.Y", "", 3, 30)])],
        # Duplicates only on the after side.
        [doc([]), doc([c("d.D", "m", 1, 10), c("d.D", "m", 2, 20), c("d.D", "other", 5, 50)])],
        # Unicode module names ride along untouched.
        [doc([c("u.U", "mod\u00fc\u0142e", 1, 10)]),
         doc([c("u.U", "mod\u00fc\u0142e", 4, 90), c("u.U", "\U0001F600mod", 1, 5)])],
        # Pretty-printed JSON with whitespace is accepted by both parsers.
        ['{\n  "time": 1,\n  "classes": [{"name": "p.P", "module": "", "instances": 1, "bytes": 10}]\n}',
         '{"time":2,"classes":[{"name":"p.P","module":"","instances":9,"bytes":99}]}'],
        # Unknown extra fields are ignored by both parsers.
        ['{"time":0,"extra":[1,2],"classes":[{"name":"e.E","module":"","instances":1,"bytes":10,"note":"x"}]}',
         doc([c("e.E", "", 2, 30)])],
        # Extreme counts on both sides at once.
        [doc([c("m.M", "", LONG_MIN, LONG_MAX)]), doc([c("m.M", "", LONG_MAX, LONG_MIN)])],
    ]
    # One diff built from the real fixture: some classes removed, some grown, some new.
    snapshot = mirror_parse(fixture, 0)
    classes = snapshot["classes"]
    after = []
    for i, entry in enumerate(classes):
        if i % 97 == 0:
            continue  # dropped entirely
        grown = dict(entry)
        if i % 13 == 0:
            grown["bytes"] = wrap(grown["bytes"] + 1000)
            grown["instances"] = wrap(grown["instances"] + 3)
        after.append(grown)
    after.append(c("brand.New", "new.module", 42, 4096))
    after.append(c("[B", "java.base", 7, 7000))
    cases.append([doc(classes), doc(after)])
    cases.append(["", doc(classes)])
    return cases


def readable_cases() -> list[list]:
    names = [
        "", "java.lang.String", "B", "Lfoo;", "[B", "[Z", "[C", "[S", "[I", "[J", "[F", "[D",
        "[[Ljava.lang.Object;", "[Ljava.lang.String;", "[L;", "[", "[[", "[Q", "[Lfoo", "[foo];",
        "Lfoo;", "[[[I", "[B[]", "[[L;", "[Lfoo;extra", "[[B", "[\\u00e9", "a[b", "[]",
        "[[Ljava.lang.String;", "[L\u00e9;", "[\U0001F600", "[\U0001F600;", "L;", ";", "LL;;",
        "[LL;", "[[Z", "[V",
    ]
    return [[name] for name in names]


def dedupe(cases: list[list]) -> list[list]:
    seen: set[str] = set()
    out: list[list] = []
    for case in cases:
        key = json.dumps(case, ensure_ascii=True, sort_keys=True)
        if key not in seen:
            seen.add(key)
            out.append(case)
    return out


def main() -> None:
    self_check()
    repo_root = Path(__file__).resolve().parents[3]
    fixture_path = Path(__file__).resolve().parent / "heap-histogram.txt"
    fixture = fixture_path.read_text(encoding="utf-8")
    mirror_parse(fixture, 0)  # the fixture must parse cleanly in the mirror

    out_path = repo_root / "rust" / "inputs" / "heap-diff.jsonl"
    out_path.parent.mkdir(parents=True, exist_ok=True)
    groups = [
        ("parseScenario", dedupe(parse_cases(fixture))),
        ("diffScenario", dedupe(diff_cases(fixture))),
        ("readableClassName", dedupe(readable_cases())),
    ]
    total = 0
    with out_path.open("w", encoding="utf-8", newline="\n") as fh:
        for name, cases in groups:
            assert len(cases) >= 20, (name, len(cases))
            for args in cases:
                fh.write(json.dumps({"fn": name, "args": args}, ensure_ascii=True) + "\n")
            total += len(cases)
            print(f"{name}: {len(cases)} cases")
    print(f"Wrote {total} cases to {out_path} ({out_path.stat().st_size} bytes)")


if __name__ == "__main__":
    main()

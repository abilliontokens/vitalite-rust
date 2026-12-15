#!/usr/bin/env python3
"""Deterministic input generator for the `profiler-json` unit (ProfilerJsonSeam).

One scenario per endpoint body kind (`methods`, `hotspots`, `native`, `allocations`,
`locks`, `exact`, `method`). Covers: zero totals (the percent guard returns 0), top=0
and negative top (clamped to no rows), thread filtering, huge doubles through
`round`/`Double.toString` shapes, confidence thresholds (100/30/10), unicode and
`</script>` in names (Gson html-escaping is off), allocation class names through
`HeapSnapshot.readable`, lock keys whose `where` itself contains NULs, and method
callers/callees with distinct counts (equal counts would expose the Java HashMap
tie order, the documented deviation; the gate compares byte-for-byte).

The mirror recomputes `round`/`percent`/`confidence`/`readable` for self-checks;
the recording against the real handlers (via the seam's reflected calls and the
server's own Gson) is the authority.
"""

from __future__ import annotations

import json
import math
import random
from pathlib import Path

LONG_MIN = -(2**63)
LONG_MAX = 2**63 - 1


def java_round_raw(value: float) -> int:
    """JDK 11 `Math.round(double)` (validated against the real JDK)."""
    if math.isnan(value):
        return 0
    if value >= 9223372036854775808.0:
        return LONG_MAX
    if value <= -9223372036854775808.0:
        return LONG_MIN
    whole = int(value)
    fraction = value - whole
    if fraction >= 0.5:
        return whole + 1
    if fraction < -0.5:
        return whole - 1
    return whole


def round_places(value: float, places: int) -> float:
    scale = 10.0**places
    return java_round_raw(value * scale) / scale


def percent(part: int, total: int) -> float:
    return 0.0 if total == 0 else part * 100.0 / total


def confidence(samples: int) -> str:
    if samples >= 100:
        return "HIGH"
    if samples >= 30:
        return "MEDIUM"
    if samples >= 10:
        return "LOW"
    return "VERY_LOW"


def readable(name: str) -> str:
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
    assert round_places(percent(1, 3), 2) == 33.33
    assert round_places(percent(5, 0), 2) == 0.0
    assert round_places(1.005, 3) == 1.005
    assert round_places(0.0000004, 6) == 0.0
    assert round_places(float("inf"), 2) == 9223372036854775807 / 100.0
    assert confidence(100) == "HIGH" and confidence(99) == "MEDIUM"
    assert confidence(30) == "MEDIUM" and confidence(29) == "LOW"
    assert confidence(10) == "LOW" and confidence(9) == "VERY_LOW"
    assert readable("[[Ljava.lang.Object;") == "java.lang.Object[][]"
    assert readable("[B") == "byte[]"
    assert readable("java.lang.String") == "java.lang.String"


def methods_cases() -> list[dict]:
    base = {"totalSamples": 200, "samplePeriodMs": 10, "recordingDurationMs": 5000,
            "truncatedSamples": 2, "nativeSamples": 7, "methodCount": 4}
    rows = [
        {"key": "com.example.Alpha.run", "self": 120, "total": 150},
        {"key": "com.example.Beta.work", "self": 45, "total": 90},
        {"key": "com.example.Gamma.main", "self": 9, "total": 60},
        {"key": "com.example.Delta.idle", "self": 3, "total": 3},
    ]
    cases = [
        {"kind": "methods", **base, "rows": rows},
        {"kind": "hotspots", **base, "top": 2, "rows": rows},
        {"kind": "hotspots", **base, "top": 0, "rows": rows},
        {"kind": "hotspots", **base, "top": -3, "rows": rows},
        {"kind": "hotspots", **base, "top": 99, "rows": rows},
        # Confidence boundaries 100 / 30 / 10 / 9, distinct self counts.
        {"kind": "methods", **base, "rows": [
            {"key": "c.A100", "self": 100, "total": 100},
            {"key": "c.B30", "self": 30, "total": 31},
            {"key": "c.C10", "self": 10, "total": 12},
            {"key": "c.D9", "self": 9, "total": 200},
        ]},
        # Zero totals drive the percent guard to 0.
        {"kind": "methods", "totalSamples": 0, "samplePeriodMs": 5, "recordingDurationMs": 0,
         "truncatedSamples": 0, "nativeSamples": 0, "methodCount": 2,
         "rows": [{"key": "c.One", "self": 1, "total": 1}, {"key": "c.Zero", "self": 0, "total": 0}]},
        {"kind": "methods", **base, "rows": []},
        # Leading-dot and dotless keys: class/method derivation by lastDot > 0.
        {"kind": "methods", **base, "rows": [
            {"key": ".foo", "self": 50, "total": 50},
            {"key": "nodot", "self": 40, "total": 40},
            {"key": ".foo.bar", "self": 30, "total": 30},
            {"key": "com.example.Foo$$Lambda$1234.run", "self": 20, "total": 20},
        ]},
        # Unicode keys and a large count (selfTimeMs overflow-free but big).
        {"kind": "methods", "totalSamples": 300000, "samplePeriodMs": 1000,
         "recordingDurationMs": 2000000000, "truncatedSamples": 0, "nativeSamples": 0, "methodCount": 2,
         "rows": [
             {"key": "com.example.Caf\u00e9.m\u00e9thode", "self": 200000, "total": 250000},
             {"key": "com.example.Emoji\U0001F600.run\U0001F525", "self": 100, "total": 100},
         ]},
        # Tied self counts: order is the Java HashMap iteration order.
        {"kind": "methods", **base, "rows": [
            {"key": "com.example.TieA.a", "self": 50, "total": 50},
            {"key": "com.example.TieB.b", "self": 50, "total": 60},
            {"key": "com.example.TieC.c", "self": 50, "total": 40},
        ]},
        {"kind": "hotspots", **base, "top": 2, "rows": [
            {"key": "com.example.TieA.a", "self": 50, "total": 50},
            {"key": "com.example.TieB.b", "self": 50, "total": 60},
            {"key": "com.example.TieC.c", "self": 50, "total": 40},
        ]},
    ]
    return cases


def native_cases() -> list[dict]:
    rows = [
        {"key": "java.io.FileInputStream.read", "self": 80, "total": 80},
        {"key": "java.net.SocketInputStream.socketRead0", "self": 25, "total": 30},
        {"key": "sun.nio.ch.FileChannelImpl.read", "self": 2, "total": 9},
    ]
    return [
        {"kind": "native", "rows": rows, "nativeSamples": 107, "samplePeriodMs": 10, "top": 20},
        {"kind": "native", "rows": rows, "nativeSamples": 107, "samplePeriodMs": 10, "top": 1},
        {"kind": "native", "rows": rows, "nativeSamples": 107, "samplePeriodMs": 10, "top": 0},
        {"kind": "native", "rows": rows, "nativeSamples": 107, "samplePeriodMs": 10, "top": -2},
        {"kind": "native", "rows": rows, "nativeSamples": 0, "samplePeriodMs": 10, "top": 20},
        {"kind": "native", "rows": [], "nativeSamples": 0, "samplePeriodMs": 10, "top": 20},
        {"kind": "native", "rows": [{"key": "n.A", "self": 40, "total": 40}, {"key": "n.B", "self": 40, "total": 41}, {"key": "n.C", "self": 40, "total": 42}],
         "nativeSamples": 120, "samplePeriodMs": 10, "top": 20},
    ]


def allocations_cases() -> list[dict]:
    by_class = [
        {"name": "java.lang.String", "bytes": 9_000_000, "events": 50000},
        {"name": "[B", "bytes": 4_000_000, "events": 9000},
        {"name": "[[Ljava.lang.Object;", "bytes": 500_000, "events": 300},
        {"name": "[Lcom.example.Foo$$Lambda$1;", "bytes": 7000, "events": 9},
        {"name": "com.example.Caf\u00e9", "bytes": 60, "events": 2},
    ]
    by_site = [
        {"name": "com.example.Alpha.run", "bytes": 8_000_000, "events": 40000},
        {"name": "com.example.Beta.work", "bytes": 5_500_000, "events": 20000},
    ]
    return [
        {"kind": "allocations", "byClass": by_class, "bySite": by_site, "totalBytes": 13_507_060, "top": 20},
        {"kind": "allocations", "byClass": by_class, "bySite": by_site, "totalBytes": 13_507_060, "top": 2},
        {"kind": "allocations", "byClass": by_class, "bySite": by_site, "totalBytes": 13_507_060, "top": 0},
        {"kind": "allocations", "byClass": by_class, "bySite": by_site, "totalBytes": 13_507_060, "top": -1},
        {"kind": "allocations", "byClass": [], "bySite": [], "totalBytes": 0, "top": 20},
        {"kind": "allocations", "byClass": [{"name": "neg.Cls", "bytes": -50, "events": 1},
                                            {"name": "pos.Cls", "bytes": 50, "events": 1}],
         "bySite": [], "totalBytes": 0, "top": 20},
        {"kind": "allocations", "byClass": [{"name": "big.Cls", "bytes": LONG_MAX, "events": 3}],
         "bySite": [{"name": "m.M", "bytes": LONG_MAX, "events": 3}], "totalBytes": LONG_MAX, "top": 20},
        {"kind": "allocations",
         "byClass": [{"name": "t.A", "bytes": 1000, "events": 3}, {"name": "t.B", "bytes": 1000, "events": 2}, {"name": "t.C", "bytes": 1000, "events": 1}],
         "bySite": [{"name": "s.A", "bytes": 1000, "events": 1}, {"name": "s.B", "bytes": 1000, "events": 1}],
         "totalBytes": 3000, "top": 20},
    ]


def locks_cases() -> list[dict]:
    waits = [
        {"key": "main\x00java.lang.Object\x00com.example.A.a < com.example.B.b", "total": 5_000_000_000, "count": 40, "max": 900_000_000},
        {"key": "worker-1\x00java.util.concurrent.locks.ReentrantLock\x00com.example.C.c", "total": 250_000_000, "count": 3, "max": 100_000_000},
        {"key": "main\x00java.lang.Object\x00com.example.D.d\x00extra", "total": 1_000_000, "count": 1, "max": 1_000_000},
    ]
    return [
        {"kind": "locks", "waits": waits, "top": 20, "thread": ""},
        {"kind": "locks", "waits": waits, "top": 1, "thread": ""},
        {"kind": "locks", "waits": waits, "top": 0, "thread": ""},
        {"kind": "locks", "waits": waits, "top": -5, "thread": ""},
        {"kind": "locks", "waits": waits, "top": 20, "thread": "main"},
        {"kind": "locks", "waits": waits, "top": 20, "thread": "worker"},
        {"kind": "locks", "waits": waits, "top": 20, "thread": "nomatch"},
        {"kind": "locks", "waits": [], "top": 20, "thread": ""},
        {"kind": "locks", "waits": [{"key": "t\x00l.L\x00w", "total": -5, "count": 0, "max": -9}],
         "top": 20, "thread": ""},
        {"kind": "locks", "waits": [
            {"key": "t1\x00l.L\x00w1", "total": 1000, "count": 2, "max": 700},
            {"key": "t2\x00l.L\x00w2", "total": 1000, "count": 1, "max": 1000},
            {"key": "t3\x00l.L\x00w3", "total": 1000, "count": 3, "max": 400}],
         "top": 20, "thread": ""},
    ]


def exact_cases() -> list[dict]:
    rows = [
        {"label": "com.example.Alpha.run", "calls": 12000, "totalMs": 1234.5678,
         "avgMs": 0.10288065, "minMs": 0.0004, "maxMs": 9999999.5},
        {"label": "com.example.Beta</script>", "calls": 0, "totalMs": 0.0,
         "avgMs": 0.0, "minMs": 0.0, "maxMs": 0.0},
        {"label": "com.example.Caf\u00e9", "calls": 3, "totalMs": 10000000.25,
         "avgMs": 3333333.4166667, "minMs": 0.0000004, "maxMs": 5e-7},
    ]
    return [
        {"kind": "exact", "timestamp": 1700000000000, "enabled": True, "rows": rows},
        {"kind": "exact", "timestamp": 0, "enabled": False, "rows": []},
        {"kind": "exact", "timestamp": -5, "enabled": True, "rows": rows[:1]},
    ]


def method_cases() -> list[dict]:
    return [
        {"kind": "method", "key": "com.example.Beta.work", "className": "com.example.Beta",
         "methodName": "work", "packageName": "com.example", "self": 45, "nodeTotal": 90,
         "totalSamples": 200,
         "callers": [["com.example.Gamma.main", 40], ["com.example.Alpha.run", 30], ["com.example.Delta.idle", 7]],
         "callees": [["com.example.Alpha.run", 35], ["java.lang.String.length", 3]]},
        # Percent guard: totalSamples <= 0 yields 0.0 percents.
        {"kind": "method", "key": "com.example.Beta.work", "className": "com.example.Beta",
         "methodName": "work", "packageName": "com.example", "self": 45, "nodeTotal": 90,
         "totalSamples": 0, "callers": [], "callees": []},
        {"kind": "method", "key": "com.example.Beta.work", "className": "com.example.Beta",
         "methodName": "work", "packageName": "com.example", "self": 45, "nodeTotal": 90,
         "totalSamples": -5, "callers": [["a.B", 1]], "callees": []},
        # Self above the recording total: percents over 100.
        {"kind": "method", "key": "x.Y", "className": "x", "methodName": "Y", "packageName": "",
         "self": 5000, "nodeTotal": 6000, "totalSamples": 4000,
         "callers": [["a.B", 5000]], "callees": [["c.D", 4999], ["e.F", 1]]},
        {"kind": "method", "key": ".foo", "className": "", "methodName": "foo", "packageName": "",
         "self": 1, "nodeTotal": 1, "totalSamples": 1, "callers": [], "callees": []},
        {"kind": "method", "key": "com.example.Beta.work", "className": "com.example.Beta",
         "methodName": "work", "packageName": "com.example", "self": 45, "nodeTotal": 90,
         "totalSamples": 200,
         "callers": [["a.B", 5], ["c.D", 5], ["e.F", 5]],
         "callees": [["g.H", 3], ["i.J", 3]]},
    ]


def main() -> None:
    self_check()
    repo_root = Path(__file__).resolve().parents[3]
    out_path = repo_root / "rust" / "inputs" / "profiler-json.jsonl"
    out_path.parent.mkdir(parents=True, exist_ok=True)
    cases = methods_cases() + native_cases() + allocations_cases() + locks_cases() + exact_cases() + method_cases()
    with out_path.open("w", encoding="utf-8", newline="\n") as fh:
        for item in cases:
            text = json.dumps(item, ensure_ascii=True, separators=(",", ":"))
            fh.write(json.dumps({"fn": "renderScenario", "args": [text]}, ensure_ascii=True) + "\n")
    print(f"renderScenario: {len(cases)} cases")
    print(f"Wrote {len(cases)} cases to {out_path} ({out_path.stat().st_size} bytes)")


if __name__ == "__main__":
    main()

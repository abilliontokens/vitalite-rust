#!/usr/bin/env python3
"""Deterministic input generator for the `stack-analyzer` unit (StackAnalyzerSeam).

Covers (`StackAnalyzer`): recursion (adjacent and non-adjacent), top-filtered CPU
(no self anywhere), all-filtered (roots untouched), empty frame lists per kind,
truncated flags, native with a filtered head (index 0 still counted), alloc outside
the filter, lockwait stacks over and under 6 frames, duplicate adjacent caller/callee
pairs (deduped per sample over original indices), a class with a leading dot, an
empty class name (key `.foo`, MethodStats split by lastDot > 0), `$Lambda` class
names, wrapping i64 sums near Long.MAX_VALUE, PACKAGE/CLASS filter edges (empty
filter, prefix trap), unicode names, tied self counts, mid-size adversarial cases
(hundreds of events: duplicate pairs, deep recursion, filtered heads with wrapping
sums), and one large synthetic recording of 7,000 events in a single batched case
(frames as pool indices over a small template set, so the recording stays compact).
The 200k-event scale check lives in the crate as an unrecorded cargo test instead.
Coverage cases (25-key colliding maps with/without a trailing hit, 49-key
caller/callee maps, tied counts across resize boundaries, and a 3,000-method
case) pin the HashMap-order simulation: dropping the trailing hit changes
capacity and order, so those cases fail on a build without it. The 37+9
treeify construction is deliberately not recorded (inside a tree bin the
port's order is list order — the documented residual; the shipped rebuild
replays it, verified separately).

The mirror recomputes the counts (insertion-ordered) for self-checks on the small
hand cases; the recording against the real analyzer is the authority.
"""

from __future__ import annotations

import json
import random
from pathlib import Path

LONG_MIN = -(2**63)
LONG_MAX = 2**63 - 1


def wrap(value: int) -> int:
    return (value + 2**63) % 2**64 - 2**63


def wrap32(value: int) -> int:
    return (value + 2**31) % 2**32 - 2**31

def java_spread(text: str) -> int:
    h = 0
    raw = text.encode("utf-16-le", "surrogatepass")
    for i in range(0, len(raw), 2):
        h = (31 * h + (raw[i] | (raw[i + 1] << 8))) & 0xFFFFFFFF
    return h ^ (h >> 16)


def key_of(frame: tuple[str, str]) -> str:
    return frame[0] + "." + frame[1]


def included(mode: str, filt: str, cls: str) -> bool:
    if mode == "PACKAGE":
        return filt == "" or cls.startswith(filt)
    if mode == "CLASS":
        return filt == "" or cls == filt
    return True


def mirror(scenario: dict) -> dict:
    pool = [tuple(pair) for pair in scenario["framesPool"]]
    mode, filt = scenario["filterMode"], scenario["filter"]
    stats: dict[str, list[int]] = {}
    order: list[str] = []
    nodes: dict[str, dict] = {}
    native_stats: dict[str, list[int]] = {}
    native_order: list[str] = []
    samples = truncated = native_samples = 0
    flame_root_samples = call_root_total = callers_root_total = 0
    allocated = 0
    by_class: dict[str, list[int]] = {}
    by_site: dict[str, list[int]] = {}
    waits: dict[str, list[int]] = {}

    def node_for(frame):
        key = key_of(frame)
        if key not in nodes:
            last = frame[0].rfind(".")
            nodes[key] = {
                "key": key, "className": frame[0], "methodName": frame[1],
                "packageName": frame[0][:last] if last > 0 else "",
                "self": 0, "total": 0, "callers": {}, "callees": {},
            }
        return nodes[key]

    for event in scenario["events"]:
        frames = [pool[i] for i in event["f"]]
        kind = event["k"]
        if kind == 0:
            samples += 1
            if event.get("t"):
                truncated += 1
            shown = []
            counted = set()
            for index, frame in enumerate(frames):
                if not included(mode, filt, frame[0]):
                    continue
                shown.append(frame)
                key = key_of(frame)
                if key not in stats:
                    stats[key] = [0, 0]
                    order.append(key)
                node = node_for(frame)
                if index == 0:
                    stats[key][0] = wrap32(stats[key][0] + 1)
                    node["self"] += 1
                if key not in counted:
                    counted.add(key)
                    stats[key][1] = wrap32(stats[key][1] + 1)
                    node["total"] += 1
            pairs = set()
            for index in range(len(frames) - 1):
                callee, caller = frames[index], frames[index + 1]
                if included(mode, filt, callee[0]) and included(mode, filt, caller[0]):
                    pair = (key_of(caller), key_of(callee))
                    if pair not in pairs:
                        pairs.add(pair)
                        ck, uk = key_of(caller), key_of(callee)
                        nodes[uk]["callers"][ck] = wrap32(nodes[uk]["callers"].get(ck, 0) + 1)
                        nodes[ck]["callees"][uk] = wrap32(nodes[ck]["callees"].get(uk, 0) + 1)
            if shown:
                flame_root_samples += 1
                call_root_total += 1
                callers_root_total += 1
        elif kind == 1:
            native_samples += 1
            counted = set()
            for index, frame in enumerate(frames):
                if index > 0 and not included(mode, filt, frame[0]):
                    continue
                key = key_of(frame)
                if key not in native_stats:
                    native_stats[key] = [0, 0]
                    native_order.append(key)
                if index == 0:
                    native_stats[key][0] = wrap32(native_stats[key][0] + 1)
                if key not in counted:
                    counted.add(key)
                    native_stats[key][1] = wrap32(native_stats[key][1] + 1)
        elif kind == 2:
            amount = event["b"]
            allocated = wrap(allocated + amount)
            entry = by_class.setdefault(event["o"], [0, 0])
            entry[0] = wrap(entry[0] + amount)
            entry[1] = wrap(entry[1] + 1)
            site = "(outside the filter)"
            for frame in frames:
                if included(mode, filt, frame[0]):
                    site = key_of(frame)
                    break
            entry = by_site.setdefault(site, [0, 0])
            entry[0] = wrap(entry[0] + amount)
            entry[1] = wrap(entry[1] + 1)
        else:
            where = " < ".join(key_of(frame) for frame in frames[:6])
            wkey = event["th"] + "\x00" + event["l"] + "\x00" + where
            entry = waits.setdefault(wkey, [0, 0, 0])
            entry[0] = wrap(entry[0] + event["n"])
            entry[1] = wrap(entry[1] + 1)
            entry[2] = max(entry[2], event["n"])

    return {
        "totalSamples": samples, "truncatedSamples": truncated, "nativeSamples": native_samples,
        "statsOrder": order, "stats": stats, "nativeOrder": native_order, "nativeStats": native_stats,
        "nodes": nodes, "flameRootSamples": flame_root_samples,
        "callRootTotal": call_root_total, "callersRootTotal": callers_root_total,
        "allocatedBytes": allocated, "byClass": by_class, "bySite": by_site, "waits": waits,
    }


def scenario(pool, events, mode="ALL", filt="", period=10, start=1000, end=61000,
             alloc=True, locks=True) -> dict:
    return {
        "filterMode": mode, "filter": filt, "samplePeriodMs": period,
        "startMs": start, "endMs": end, "allocationsRecorded": alloc,
        "locksRecorded": locks, "framesPool": [list(p) for p in pool], "events": events,
    }


def cpu(*indices, truncated=False):
    event = {"k": 0, "f": list(indices)}
    if truncated:
        event["t"] = True
    return event


def native(*indices):
    return {"k": 1, "f": list(indices)}


def alloc(obj, amount, *indices):
    return {"k": 2, "o": obj, "b": amount, "f": list(indices)}


def lockwait(thread, lock, nanos, *indices):
    return {"k": 3, "th": thread, "l": lock, "n": nanos, "f": list(indices)}


def hand_cases() -> list[dict]:
    cases: list[dict] = []
    pool = [("com.example.Alpha", "run"), ("com.example.Beta", "work"), ("com.example.Gamma", "main")]
    cases.append(scenario(pool, [cpu(0, 1, 2), cpu(0, 1, 2), cpu(1, 2)]))
    # Recursion: adjacent repeats and non-adjacent repeats.
    cases.append(scenario(pool, [cpu(0, 0, 0, 1), cpu(0, 1, 0, 1, 0)]))
    # Top-filtered: innermost excluded, outer shown; no self anywhere.
    pool_top = [("com.skip.Top", "leaf"), ("com.keep.Mid", "mid"), ("com.keep.Outer", "outer")]
    cases.append(scenario(pool_top, [cpu(0, 1, 2), cpu(0, 1, 2)], mode="PACKAGE", filt="com.keep"))
    # All filtered out: samples counted, roots untouched.
    cases.append(scenario(pool, [cpu(0, 1, 2), cpu(0, 1)], mode="CLASS", filt="nope.Nope"))
    # Empty frame lists of every kind, plus truncated flags.
    cases.append(scenario(pool, [cpu(), native(), alloc("java.lang.String", 100), lockwait("t1", "java.lang.Object", 50),
                                  cpu(0, truncated=True), cpu(1, truncated=True)]))
    # Native with filtered head and filtered tail.
    pool_nat = [("com.skip.Blocked", "await"), ("com.keep.Worker", "run"), ("com.skip.Helper", "help")]
    cases.append(scenario(pool_nat, [native(0, 1, 2), native(1, 0)], mode="PACKAGE", filt="com.keep"))
    # Alloc outside the filter; site is the first included frame.
    cases.append(scenario(pool_top, [alloc("[B", 4096, 0, 1, 2), alloc("java.lang.Object", 16, 0)],
                          mode="PACKAGE", filt="com.keep"))
    # Results gate: allocations/locks not recorded drop their sections.
    cases.append(scenario(pool, [cpu(0, 1), alloc("x.Y", 10, 0), lockwait("t", "l.L", 5, 0, 1)],
                          alloc=False, locks=False))
    cases.append(scenario(pool, [alloc("x.Y", 10, 0)], alloc=True, locks=False))
    # Lockwait stacks: exactly 6, more than 6, and repeated waits.
    pool6 = [(f"com.example.F{i}", f"m{i}") for i in range(9)]
    cases.append(scenario(pool6, [lockwait("main", "java.lang.Object", 100, 0, 1, 2, 3, 4, 5, 6, 7, 8),
                                  lockwait("main", "java.lang.Object", 250, 0, 1, 2, 3, 4, 5),
                                  lockwait("other", "java.util.concurrent.locks.Lock", 30, 8)]))
    # Duplicate adjacent pairs across one sample (dedup) and across samples (accumulate).
    cases.append(scenario(pool, [cpu(0, 1, 0, 1), cpu(0, 1, 0, 1), cpu(0, 1)]))
    # Leading-dot class, empty class (key ".foo"), $Lambda class.
    pool_dot = [(".foo", "bar"), ("", "foo"), ("com.example.Foo$$Lambda$1234", "run"), ("com.example.Normal", "call")]
    cases.append(scenario(pool_dot, [cpu(0, 3), cpu(1, 3), cpu(2, 3)]))
    # Wrapping i64 sums: allocation bytes and lock nanos near Long.MAX_VALUE.
    cases.append(scenario(pool, [alloc("big.Cls", LONG_MAX, 0), alloc("big.Cls", LONG_MAX, 0), alloc("big.Cls", 5, 1),
                                  lockwait("t", "l.L", LONG_MAX, 0), lockwait("t", "l.L", 7, 0)]))
    # Filter edges: empty PACKAGE/CLASS filters include all; prefix trap for PACKAGE.
    cases.append(scenario(pool, [cpu(0, 1)], mode="PACKAGE", filt=""))
    cases.append(scenario(pool, [cpu(0, 1)], mode="CLASS", filt=""))
    pool_prefix = [("com.exampleFoo", "run"), ("com.example.Bar", "run"), ("other.Cls", "run")]
    cases.append(scenario(pool_prefix, [cpu(0), cpu(1), cpu(2)], mode="PACKAGE", filt="com.example"))
    # Separator effect: an excluded frame between two included ones invents no pair.
    pool_sep = [("com.keep.A", "a"), ("com.skip.B", "b"), ("com.keep.C", "c")]
    cases.append(scenario(pool_sep, [cpu(0, 1, 2)], mode="PACKAGE", filt="com.keep"))
    # No events at all.
    cases.append(scenario(pool, []))
    # Unicode frame names.
    pool_u = [("com.example.Caf\u00e9", "m\u00e9thode"), ("com.example.Emoji\U0001F600", "run\U0001F525")]
    cases.append(scenario(pool_u, [cpu(0, 1), cpu(1)]))
    # Tied self counts (sorted-view tie behaviour is the recorder's to judge).
    pool_tie = [("com.example.A", "a"), ("com.example.B", "b"), ("com.example.C", "c")]
    cases.append(scenario(pool_tie, [cpu(0), cpu(1), cpu(2), cpu(0), cpu(1), cpu(2)]))
    # Negative lock nanos: max stays at the initial 0.
    cases.append(scenario(pool, [lockwait("t", "l.L", -50, 0), lockwait("t", "l.L", -10, 0)]))
    # Gson numeric widths: the recorder setters trim the filter; getAsInt wraps a
    # JSON number into int range; getAsLong accepts numeric strings and truncates floats.
    cases.append(scenario(pool_top, [cpu(0, 1, 2)], mode="PACKAGE", filt="  com.keep  "))
    wrapped = scenario(pool, [cpu(0, 1)], period=3_000_000_000)
    cases.append(wrapped)
    odd_nums = scenario(pool, [alloc("n.N", "12345", 0), alloc("n.N", 1.5, 1),
                               lockwait("t", "l.L", "678", 0)])
    odd_nums["startMs"] = 1.5
    odd_nums["endMs"] = 2.9
    cases.append(odd_nums)
    cases.append(scenario(pool, [alloc("n.N", "9999999999999999999", 0)]))
    tied = scenario(pool, [cpu(0), cpu(1), cpu(2), cpu(0), cpu(1), cpu(2),
                           alloc("t.A", 100, 0), alloc("t.B", 100, 1), alloc("t.C", 100, 2),
                           lockwait("t1", "l.L", 50, 0), lockwait("t2", "l.L", 50, 1)])
    cases.append(tied)
    return cases


def mid_cases() -> list[dict]:
    pool = [("com.mid.A", "a"), ("com.mid.B", "b"), ("com.mid.C", "c"), ("com.skip.D", "d")]
    dup_pairs = scenario(pool, [cpu(0, 1, 0, 1)] * 200 + [cpu(0, 0, 1)] * 150 + [cpu(1, 0, 1, 0)] * 100)
    deep = scenario(pool, [cpu(*([0] * 39 + [1]))] * 300)
    wrap_filter = scenario(pool, [cpu(3, 0, 1)] * 150 + [alloc("big.C", LONG_MAX, 3, 0)] * 100
                           + [lockwait("t", "l.L", LONG_MAX, 0, 1)] * 120,
                           mode="PACKAGE", filt="com.mid")
    alloc_heavy_events = ([alloc(f"alloc.C{i % 500}", 1000 + (i % 7), 0) for i in range(3000)]
                          + [lockwait(f"th{i % 50}", f"lk{i % 10}", 100 + (i % 5), 0) for i in range(3000)])
    alloc_heavy = scenario(pool, alloc_heavy_events)
    return [dup_pairs, deep, wrap_filter, alloc_heavy]

def coverage_cases() -> list[dict]:
    def colliding_pool(count: int) -> list[tuple[str, str]]:
        names = []
        i = 0
        while len(names) < count:
            cand = f"com.w2.K{i}"
            if java_spread(cand) & 63 == 21:
                names.append(cand)
            i += 1
        return [(name, f"m{j}") for j, name in enumerate(names)]

    pool25 = colliding_pool(25)
    cases = [
        scenario(pool25, [cpu(i) for i in range(25)]),
        scenario(pool25, [cpu(i) for i in range(25)] + [cpu(0)]),
        scenario(pool25, [native(i) for i in range(25)]),
        scenario(pool25, [native(i) for i in range(25)] + [native(0)]),
    ]
    pool_callers = [("com.w2.Center", "center")] + [(f"com.w2.Caller{i}", "call") for i in range(49)]
    caller_events = [cpu(0, i) for i in range(1, 50)]
    cases.append(scenario(pool_callers, caller_events))
    cases.append(scenario(pool_callers, caller_events + [cpu(0, 1)]))
    pool_callees = [("com.w2.Hub", "hub")] + [(f"com.w2.Callee{i}", "call") for i in range(49)]
    callee_events = [cpu(i, 0) for i in range(1, 50)]
    cases.append(scenario(pool_callees, callee_events))
    cases.append(scenario(pool_callees, callee_events + [cpu(1, 0)]))
    tie_pool = [(f"com.tie.K{i}", "m") for i in range(64)]
    tie_events = []
    for index in range(64):
        count = 13 if index < 12 else 25 if index < 24 else 49 if index < 36 else 7
        tie_events += [cpu(index)] * count
    cases.append(scenario(tie_pool, tie_events))
    rng = random.Random(99)
    # Names chosen (by offline replay) so no bin treeifies at capacity >= 64: the
    # port keeps list order inside tree bins (documented residual), and this case
    # must stay on the exact side of that line.
    many_pool = [(f"com.many.Class{i}", f"run{i}") for i in range(3000)]
    many_events = [cpu(rng.randrange(3000)) for _ in range(30000)]
    many_events += [alloc(f"alloc.C{j % 500}", 1000 + j, j % 3000) for j in range(500)]
    many_events += [lockwait(f"th{j % 50}", f"lk{j % 10}", 100 + j, j % 3000) for j in range(500)]
    cases.append(scenario(many_pool, many_events))
    return cases


def large_case() -> dict:
    rng = random.Random(20261214)
    pool = [(f"com.gen.Mod{i % 23}.Class{i}", f"method{i % 89}") for i in range(48)]
    templates = [[rng.randrange(48) for _ in range(rng.randint(3, 8))] for _ in range(12)]
    events = []
    for _ in range(6000):
        frames = list(rng.choice(templates))
        if rng.random() < 0.3:
            frames[rng.randrange(len(frames))] = rng.randrange(48)
        if len(frames) > 2 and rng.random() < 0.3:
            frames[1] = frames[0]
        events.append(cpu(*frames, truncated=rng.random() < 0.02))
    for _ in range(400):
        events.append(native(*[rng.randrange(48) for _ in range(rng.randint(1, 5))]))
    for _ in range(400):
        events.append(alloc(f"com.gen.Alloc{rng.randrange(40)}", rng.randint(1, 1_000_000),
                            *[rng.randrange(48) for _ in range(rng.randint(0, 4))]))
    for _ in range(200):
        events.append(lockwait(f"thread-{rng.randrange(30)}", f"com.gen.Lock{rng.randrange(12)}",
                               rng.randint(0, 10_000_000),
                               *[rng.randrange(48) for _ in range(rng.randint(0, 9))]))
    rng.shuffle(events)
    return scenario(pool, events, mode="PACKAGE", filt="com.gen", period=5,
                    start=1_700_000_000_000, end=1_700_000_900_000)


def self_check() -> None:
    pool = [("com.example.Alpha", "run"), ("com.example.Beta", "work"), ("com.example.Gamma", "main")]
    result = mirror(scenario(pool, [cpu(0, 1, 2), cpu(0, 1, 2), cpu(1, 2)]))
    assert result["totalSamples"] == 3
    assert result["stats"]["com.example.Alpha.run"] == [2, 2]
    assert result["stats"]["com.example.Beta.work"] == [1, 3]
    assert result["nodes"]["com.example.Beta.work"]["callers"] == {"com.example.Gamma.main": 3}
    assert result["nodes"]["com.example.Alpha.run"]["callers"] == {"com.example.Beta.work": 2}
    assert result["nodes"]["com.example.Beta.work"]["callees"] == {"com.example.Alpha.run": 2}
    filtered = mirror(scenario(pool, [cpu(0, 1, 2)], mode="PACKAGE", filt="com.example.Beta"))
    assert filtered["stats"] == {"com.example.Beta.work": [0, 1]}
    assert filtered["flameRootSamples"] == 1
    native_head = mirror(scenario(pool, [native(0, 1)], mode="CLASS", filt="com.example.Beta"))
    assert native_head["nativeStats"]["com.example.Alpha.run"] == [1, 1]
    assert native_head["nativeStats"]["com.example.Beta.work"] == [0, 1]
    dot = mirror(scenario([("", "foo"), ("com.example.X", "x")], [cpu(0, 1)]))
    assert dot["nodes"][".foo"]["methodName"] == "foo"
    assert dot["nodes"][".foo"]["className"] == ""


def main() -> None:
    self_check()
    repo_root = Path(__file__).resolve().parents[3]
    out_path = repo_root / "rust" / "inputs" / "stack-analyzer.jsonl"
    out_path.parent.mkdir(parents=True, exist_ok=True)
    cases = hand_cases() + mid_cases() + coverage_cases() + [large_case()]
    total = 0
    with out_path.open("w", encoding="utf-8", newline="\n") as fh:
        for item in cases:
            text = json.dumps(item, ensure_ascii=True, separators=(",", ":"))
            fh.write(json.dumps({"fn": "scenario", "args": [text]}, ensure_ascii=True) + "\n")
            total += 1
    print(f"scenario: {total} cases")
    print(f"Wrote {total} cases to {out_path} ({out_path.stat().st_size} bytes)")


if __name__ == "__main__":
    main()

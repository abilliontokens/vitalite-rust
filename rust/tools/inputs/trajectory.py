#!/usr/bin/env python3
"""Deterministic input generator for the `trajectory` unit (TrajectorySeam).

Writes rust/inputs/trajectory.jsonl, one `{"fn": ..., "args": [...]}` per line, for the five bridged seam exports
`generateSeries`, `findSimilar`, `analyzeProfile`, `dtwWarp` and `dtwBlend`. (`generateFromLegacyFile` stays Java, because
the legacy trajectories.dat is a Java serialization: it has no cases here, but its walk feeds the real-data cases
below.) Run it before `record`. Seeded, so the same run gives the same file; floats are only ever added, multiplied and
floored here, never run through libm, so the integers it writes do not depend on the machine.

generateSeries  synthetic databases (about 80 records: straight, quadratic-curve, eased and jittered paths over the distance
                buckets 10-600 px, 2-60 points each, 50-900 ms, equal-timestamp, reversed-time, zero-length and one-point
                records), 20/19/1/0-record databases (profile and fallback paths), duplicates, high and wrapping timestamps;
                calls at the distances 0, 49, 50, 119, 120, 121 and 400, calls in rapid mode, in the same millisecond,
                backwards in time, from time 0 and 5 s later, start == end; every config case (defaults, WHITE and
                CORRELATED noise with their edges, BOGUS and case-folded noise names, sigma 0, blendRandomness 0 and 1,
                instantJumpChance 0 and 1, rapidModeRandomChance, maxSamples 2, variationAnalysisCount 1, retrievalCount
                0 and below, a profile off); records added between calls; coordinates whose squares wrap an int; seeds
findSimilar     small databases, queries at every distance ratio and angle (wrap-around at +-pi), curvature, velocity
                (zero and negative durations), ties between copies of a record, limits (0, 1, huge, negative), empty and
                one-record databases, zero-distance queries
analyzeProfile  databases of 0, 1, 19, 20 and 80 records, buckets of 2, 3 and 4 records, durations around 10 ms, sample
                counts and durations beyond the clamps, probes on every bucket edge, NaN, infinities, negative zero
dtwWarp         every source length (0-60 points), axis, diagonal and reversed targets, zero-length source and target,
                rotations 0, +-pi/2 and pi, scales, coordinates that wrap
dtwBlend        0 to 6 paths of unequal lengths, normalised and wild weights, too few weights, an empty path, timestamps
                that lose bits as doubles, weights that make the per-step truncation of the time visible
real data       when ~/.runelite/vitalite/data/trajectories.dat exists it is read (never written) and a sample of its
                records feeds a few generateSeries and findSimilar cases; on a machine without it nothing is added. That
                file is user data: do not commit a recording made from it

shadow          `--shadow N [--out PATH]` writes, instead of the recorded inputs, N generateSeries scenarios for the façade
                replay's shadow run (`FacadeReplay.java rust/trajectory-rs shadow PATH`, which plays every line through the
                Java original and through the native route and requires the same answers). Ten kinds in turn, each with
                its own seed (scenario i is the same whatever N is): what the click manager does, rapid-mode runs, the
                boundary distances, records added between calls, every noise type, databases that fall back, the instant
                jump, a fuzzed config, databases around the profile thresholds, and the biggest databases (at most 80
                records, mostly a few dozen). PATH defaults to $TMP/trajectory-shadow.jsonl, which is a temporary file:
                delete it after the run. The recorded inputs the default mode writes are not touched by it.

`record` also draws its own cases from the declared types; these are the ones that carry the unit.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import random
import struct
import tempfile
from pathlib import Path

SEED = 20261214
REPO = Path(__file__).resolve().parents[3]
OUT = REPO / "rust/inputs/trajectory.jsonl"
REAL_DAT = Path(os.path.expanduser("~")) / ".runelite" / "vitalite" / "data" / "trajectories.dat"

INT_MIN = -(2**31)
INT_MAX = 2**31 - 1
LONG_MIN = -(2**63)
LONG_MAX = 2**63 - 1
EPOCH = 1_700_000_000_000  # a recorded timestamp is the wall clock of when the path was played

INT_NAMES = ["retrieval", "variation", "maxSamples", "duration", "minDist", "maxJump", "rapidThreshold", "rapidShort",
             "rapidMedium", "adaptive", "rapidEnabled"]
DBL_NAMES = ["white", "corrSigma", "corr", "blend", "jumpChance", "rapidReduction", "rapidRandom"]
DEFAULT_INTS = [3, 5, 5, 250, 50, 120, 1800, 100, 200, 1, 1]
DEFAULT_DOUBLES = [1.5, 2.0, 0.7, 0.3, 0.15, 0.6, 0.0]

Rec = list  # [(x, y, t), ...]
Case = tuple


def wrap32(v: int) -> int:
    return (v + 2**31) % 2**32 - 2**31


def rnd(v: float) -> int:
    """Java's Math.round for the finite values a path is made of."""
    return math.floor(v + 0.5)


def num(v):
    """One Java double as JSON: NaN, the infinities and -0 are markers."""
    v = float(v)
    if v != v:
        return {"$num": "NaN"}
    if v in (math.inf, -math.inf):
        return {"$num": "Infinity" if v > 0 else "-Infinity"}
    if v == 0.0 and math.copysign(1.0, v) < 0:
        return {"$num": "-0"}
    return v


def nums(vs) -> list:
    return [num(v) for v in vs]


def flat(recs: list[Rec]):
    counts = [len(r) for r in recs]
    xs = [p[0] for r in recs for p in r]
    ys = [p[1] for r in recs for p in r]
    ts = [p[2] for r in recs for p in r]
    return counts, xs, ys, ts


def cfg(**kw):
    """(ints, doubles) of a config: the defaults with the named fields replaced."""
    ints, dbls = list(DEFAULT_INTS), list(DEFAULT_DOUBLES)
    for k, v in kw.items():
        if k in INT_NAMES:
            ints[INT_NAMES.index(k)] = int(v)
        else:
            dbls[DBL_NAMES.index(k)] = float(v)
    return ints, dbls


# ───────────────────────────── paths and databases ─────────────────────────────


def mk_path(rng: random.Random, kind: str, sx: int, sy: int, ex: int, ey: int, n: int, t0: int, dur: int) -> Rec:
    n = max(n, 1)
    cx = cy = 0.0
    if kind == "curve":
        k = rng.choice([-0.45, -0.3, -0.15, 0.15, 0.3, 0.45])
        cx = (sx + ex) / 2 + k * (-(ey - sy))
        cy = (sy + ey) / 2 + k * (ex - sx)
    pts = []
    for i in range(n):
        f = i / (n - 1) if n > 1 else 0.0
        g = f * f * (3 - 2 * f) if kind == "ease" else f
        if kind == "curve":
            a, b, c = (1 - g) * (1 - g), 2 * (1 - g) * g, g * g
            x, y = a * sx + b * cx + c * ex, a * sy + b * cy + c * ey
        else:
            x, y = sx + (ex - sx) * g, sy + (ey - sy) * g
        if kind == "jitter" and 0 < i < n - 1:
            x += rng.randint(-3, 3)
            y += rng.randint(-3, 3)
        if kind == "dupes" and 0 < i < n - 1 and rng.random() < 0.4:
            x, y = pts[-1][0], pts[-1][1]  # stood still
        pts.append((rnd(x), rnd(y), t0 + int(dur * f)))
    return pts


def vec_at(rng: random.Random, dist: int) -> tuple[int, int]:
    """An integer step of about `dist` pixels: Pythagorean where the boundary distances need it."""
    exact = {50: [(30, 40), (0, 50), (50, 0)], 120: [(72, 96), (0, 120), (120, 0)], 400: [(240, 320), (0, 400)],
             100: [(60, 80), (100, 0)], 200: [(120, 160), (0, 200)], 150: [(90, 120), (150, 0)], 300: [(180, 240), (300, 0)],
             500: [(300, 400), (500, 0)], 130: [(50, 120), (130, 0)], 250: [(150, 200), (0, 250)]}
    if dist in exact and rng.random() < 0.7:
        dx, dy = rng.choice(exact[dist])
    else:
        dx = rng.randint(-dist, dist)
        dy = math.isqrt(max(0, dist * dist - dx * dx))
    if dx and rng.random() < 0.5:
        dx = -dx
    if dy and rng.random() < 0.5:
        dy = -dy
    return dx, dy


BUCKET_EDGES = [10, 50, 100, 150, 200, 300, 500, 650]


def npoints(rng: random.Random) -> int:
    """2-60 points a path, mostly short ones."""
    roll = rng.random()
    return rng.randint(3, 12) if roll < 0.55 else rng.randint(13, 30) if roll < 0.85 else rng.randint(31, 60)


def make_db(rng: random.Random, n: int, mix: str = "mixed", t0: int | None = None, hazards: bool = True) -> list[Rec]:
    """`n` records. mix: mixed, sparse (few points per pixel: the low-complexity subset), dense, straight, curvy,
    near200 (every record 180-240 px, so retrieval always finds some), equalts (timestamps all equal), plain (no
    hazards: no equal, reversed or one-point records). A quarter of the databases carry wall-clock timestamps; the others
    small ones, which keeps the file small (only differences of times matter to the unit, except in the blend)."""
    recs: list[Rec] = []
    if t0 is None:
        t0 = EPOCH if rng.random() < 0.25 else rng.randint(0, 10**6)
    t = t0
    for i in range(n):
        if mix == "near200":
            dist = rng.randint(180, 240)
        else:
            b = rng.randrange(len(BUCKET_EDGES) - 1)
            dist = rng.randint(BUCKET_EDGES[b], BUCKET_EDGES[b + 1] - 1)
        npts = {"sparse": rng.randint(3, 9), "dense": rng.randint(20, 60)}.get(mix) or (
            rng.randint(3, 9) if rng.random() < 0.4 else npoints(rng))
        kind = {"straight": "line", "curvy": "curve"}.get(mix) or rng.choice(["line", "curve", "curve", "jitter", "ease", "dupes"])
        dur = rng.randint(50, 900)
        sx, sy = rng.randint(0, 764), rng.randint(0, 502)
        dx, dy = vec_at(rng, dist)
        if mix == "equalts":
            dur = 0
        if hazards and mix != "plain":
            roll = rng.random()
            if roll < 0.04:
                npts = 1  # dropped by the database
            elif roll < 0.08:
                dx, dy = 0, 0  # started and ended on the same pixel
            elif roll < 0.12:
                dur = 0  # one timestamp
            elif roll < 0.15:
                dur = -dur  # time runs backwards
        path = mk_path(rng, kind, sx, sy, sx + dx, sy + dy, npts, t, abs(dur) if dur >= 0 else 0)
        if dur < 0:
            path = [(x, y, path[0][2] - (tt - path[0][2])) for x, y, tt in path]
        recs.append(path)
        t += rng.randint(500, 4000)
    return recs


def home(rng: random.Random) -> tuple[int, int]:
    return rng.randint(0, 764), rng.randint(0, 502)


def calls_at(rng: random.Random, dists, t0: int = EPOCH + 10**8, gap: int = 5000):
    """One call per distance, each `gap` ms after the one before; (sx, sy, ex, ey, t)."""
    out, t = [], t0
    for d in dists:
        sx, sy = home(rng)
        dx, dy = vec_at(rng, d) if d else (0, 0)
        out.append((sx, sy, sx + dx, sy + dy, t))
        t += gap
    return out


def calls_rapid(rng: random.Random, t0: int = EPOCH + 10**8):
    """Rapid mode, same-millisecond calls, backwards time, a far gap, from time 0, start == end."""
    steps = [(0, 150), (0, 80), (0, 40), (50, 300), (1700, 120), (1800, 90), (1801, 260), (0, 600), (-40, 150), (5000, 220),
             (0, 400), (7, 30), (2000, 130), (0, 0)]
    out, t = [], t0
    for dt, d in steps:
        t += dt
        sx, sy = home(rng)
        dx, dy = vec_at(rng, d) if d else (0, 0)
        out.append((sx, sy, sx + dx, sy + dy, t))
    return out


def calls_from_zero(rng: random.Random):
    out = []
    for t, d in [(0, 220), (0, 130), (900, 90), (900, 400), (3000, 55), (0, 210), (10_000, 160)]:
        sx, sy = home(rng)
        dx, dy = vec_at(rng, d)
        out.append((sx, sy, sx + dx, sy + dy, t))
    return out


def calls_rand(rng: random.Random, n: int, t0: int = EPOCH + 10**8):
    out, t = [], t0
    for _ in range(n):
        d = rng.choice([0, 1, 20, 49, 50, 51, 99, 100, 119, 120, 121, 199, 200, 201, 260, 300, 400, 499, 500, 650, 900])
        t += rng.choice([0, 0, 1, 10, 100, 900, 1799, 1800, 1801, 5000, 60_000, -500])
        sx, sy = home(rng)
        dx, dy = vec_at(rng, d) if d else (0, 0)
        out.append((sx, sy, sx + dx, sy + dy, t))
    return out


def series_args(db, calls, ints, dbls, noise, seed, adds=None):
    """The 17 arguments of generateSeries. `adds`: one record (or None) per call, added just before it."""
    counts, xs, ys, ts = flat(db)
    adds = adds or []
    a_counts = [len(r) if r else 0 for r in adds]
    a_flat = flat([r for r in adds if r])
    return [counts, xs, ys, ts,
            [c[0] for c in calls], [c[1] for c in calls], [c[2] for c in calls], [c[3] for c in calls], [c[4] for c in calls],
            a_counts, a_flat[1], a_flat[2], a_flat[3],
            seed, list(ints), nums(dbls), noise]


def series_case(db, calls, ints, dbls, noise, seed, adds=None) -> Case:
    return ("generateSeries", series_args(db, calls, ints, dbls, noise, seed, adds))


# ───────────────────────────── real data (read-only) ─────────────────────────────


def read_legacy(path: Path):
    """The records of a legacy trajectories.dat: an int count, then one serialized ArrayList of MouseDataPoint (int x,
    int y, long timestampMillis) per record. Just enough of Java's serialization protocol for that."""
    data = path.read_bytes()
    pos = 0
    handles: list = []

    def take(n):
        nonlocal pos
        b = data[pos:pos + n]
        pos += n
        return b

    def u1():
        return take(1)[0]

    def utf():
        return take(struct.unpack(">H", take(2))[0]).decode("utf-8", "replace")

    def class_desc():
        tc = u1()
        if tc == 0x70:
            return None
        if tc == 0x71:
            return handles[struct.unpack(">i", take(4))[0] - 0x7E0000]
        assert tc == 0x72, f"classDesc {tc:#x}"
        name = utf()
        take(8)
        slot = {"name": name}
        handles.append(slot)
        flags = u1()
        fields = []
        for _ in range(struct.unpack(">H", take(2))[0]):
            tcode = chr(u1())
            fname = utf()
            if tcode in "[L":
                content()  # the type name string
            fields.append((tcode, fname))
        while True:  # class annotations
            tc = data[pos]
            if tc == 0x78:
                take(1)
                break
            content()
        slot["flags"], slot["fields"], slot["super"] = flags, fields, class_desc()
        return slot

    def values(desc):
        out = {}
        chain = []
        while desc:
            chain.append(desc)
            desc = desc["super"]
        for d in reversed(chain):
            for tcode, fname in d["fields"]:
                if tcode == "I":
                    out[fname] = struct.unpack(">i", take(4))[0]
                elif tcode == "J":
                    out[fname] = struct.unpack(">q", take(8))[0]
                else:
                    raise ValueError(f"field type {tcode}")
            if d["flags"] & 0x01:  # writeObject: annotation data until TC_ENDBLOCKDATA
                items = []
                while data[pos] != 0x78:
                    items.append(content())
                take(1)
                out.setdefault("_items", []).extend(items)
        return out

    def content():
        tc = u1()
        if tc == 0x73:
            desc = class_desc()
            slot = {"desc": desc}
            handles.append(slot)
            slot["values"] = values(desc)
            return slot
        if tc == 0x77:
            return ("block", take(u1()))
        if tc == 0x70:
            return None
        raise ValueError(f"content {tc:#x}")

    assert take(4) == b"\xac\xed\x00\x05"
    tc = u1()
    assert tc == 0x77
    blk = take(u1())
    count = struct.unpack(">i", blk)[0]
    records: list[Rec] = []
    for _ in range(count):
        lst = content()
        points = [(o["values"]["x"], o["values"]["y"], o["values"]["timestampMillis"])
                  for o in lst["values"]["_items"] if isinstance(o, dict)]
        records.append(points)
    return records


def real_cases(rng: random.Random) -> list[Case]:
    if not REAL_DAT.is_file():
        return []
    recs = read_legacy(REAL_DAT)
    out: list[Case] = []
    if not recs:
        return out
    for i in range(3):
        db = rng.sample(recs, min(40, len(recs)))
        calls = calls_at(rng, [60, 130, 220, 330, 480], gap=4000)
        out.append(series_case(db, calls, *cfg(), "NONE", rng.getrandbits(63)))
    for _ in range(12):
        db = rng.sample(recs, min(12, len(recs)))
        q = home(rng)
        dx, dy = vec_at(rng, rng.choice([60, 130, 220, 330]))
        out.append(("findSimilar", find_args(db, q[0], q[1], q[0] + dx, q[1] + dy, rng.choice([0, 200, 250]), 5)))
    return out


# ───────────────────────────── generateSeries ─────────────────────────────

NOISES = ["NONE", "WHITE", "CORRELATED", "BOGUS", "white", "WhItE", "correlated", "", "WH\u0130TE", "wh\u0131te", "CORRELATED ",
          "none", "Correlated", "WHITE\n"]


def series_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []
    seeds = lambda: rng.getrandbits(63) if rng.random() < 0.9 else rng.choice([0, 1, -1, 42, LONG_MAX, LONG_MIN])

    # A: databases x call scripts under the defaults
    dbs = {
        "big": make_db(rng, 80),
        "mid": make_db(rng, 30),
        "near": make_db(rng, 25, "near200"),
        "sparse": make_db(rng, 28, "sparse"),
        "dense": make_db(rng, 24, "dense"),
        "curvy": make_db(rng, 26, "curvy"),
        "straight": make_db(rng, 26, "straight"),
        "equalts": make_db(rng, 22, "equalts"),
        "plain": make_db(rng, 30, "plain"),
        "n20": make_db(rng, 20, "plain"),
        "n21": make_db(rng, 21, "plain"),
        "n19": make_db(rng, 19, "plain"),
        "n8": make_db(rng, 8, "plain"),
        "n3": make_db(rng, 3, "plain"),
        "n1": make_db(rng, 1, "plain"),
        "n0": [],
    }
    dists = [0, 49, 50, 119, 120, 121, 400]
    scripts = {
        "dist": lambda: calls_at(rng, dists),
        "rapid": lambda: calls_rapid(rng),
        "zero": lambda: calls_from_zero(rng),
        "far": lambda: calls_at(rng, [150, 220, 310, 90, 480], gap=300_000),
    }
    for name, db in dbs.items():
        for sname, mk in scripts.items():
            for _ in range(2 if name in ("big", "mid", "near", "plain") else 1):
                cases.append(series_case(db, mk(), *cfg(), "NONE", seeds()))

    # B: every config case, on three databases
    base = [dbs["near"], dbs["mid"], make_db(rng, 24, "plain")]
    variants = []
    for noise, kw in [("WHITE", {}), ("WHITE", {"white": 0.0}), ("WHITE", {"white": -2.0}), ("WHITE", {"white": 15.0}),
                      ("WHITE", {"white": 1e9}), ("WHITE", {"white": math.nan}), ("CORRELATED", {}),
                      ("CORRELATED", {"corrSigma": 2.0, "corr": 0.7}), ("CORRELATED", {"corr": 0.0}),
                      ("CORRELATED", {"corr": 1.0}), ("CORRELATED", {"corr": 1.5}), ("CORRELATED", {"corr": -0.9}),
                      ("CORRELATED", {"corrSigma": 0.0}), ("CORRELATED", {"corrSigma": -1.0}),
                      ("CORRELATED", {"corr": math.nan}), ("CORRELATED", {"corrSigma": 40.0, "corr": 0.95})]:
        variants.append((noise, cfg(**kw)))
    for noise in NOISES:
        variants.append((noise, cfg(white=3.0, corrSigma=3.0)))
    for kw in [{"blend": 0.0}, {"blend": 1.0}, {"blend": 0.5}, {"blend": 2.0}, {"blend": -0.5}, {"blend": math.nan},
               {"jumpChance": 0.0}, {"jumpChance": 1.0}, {"jumpChance": 0.5}, {"jumpChance": -1.0}, {"jumpChance": 0.125},
               {"rapidRandom": 0.5}, {"rapidRandom": 1.0}, {"rapidRandom": 0.01}, {"rapidRandom": -0.5},
               {"maxSamples": 2}, {"maxSamples": 1}, {"maxSamples": 0}, {"maxSamples": 3}, {"maxSamples": 10},
               {"maxSamples": 60}, {"maxSamples": -4},
               {"variation": 1}, {"variation": 0}, {"variation": 2}, {"variation": 100}, {"variation": INT_MAX},
               {"variation": -1}, {"retrieval": 0}, {"retrieval": 1}, {"retrieval": 2}, {"retrieval": 50},
               {"retrieval": -1}, {"retrieval": INT_MAX},
               {"adaptive": 0}, {"rapidEnabled": 0}, {"adaptive": 0, "rapidEnabled": 0},
               {"minDist": 0}, {"minDist": 200}, {"minDist": -5}, {"minDist": INT_MAX}, {"maxJump": 0}, {"maxJump": 1000},
               {"maxJump": -1}, {"maxJump": INT_MAX},
               {"duration": 0}, {"duration": 5000}, {"duration": -250}, {"rapidThreshold": 0}, {"rapidThreshold": 100000},
               {"rapidThreshold": -1}, {"rapidShort": 0}, {"rapidShort": 300, "rapidMedium": 200},
               {"rapidMedium": 100}, {"rapidShort": 100, "rapidMedium": 100}, {"rapidShort": INT_MAX},
               {"rapidReduction": 0.0}, {"rapidReduction": 1.0}, {"rapidReduction": 2.5}, {"rapidReduction": -1.0},
               {"rapidReduction": math.nan}, {"rapidReduction": 0.3, "maxSamples": 40},
               {"white": 1.5, "blend": 0.0, "jumpChance": 0.0}, {"retrieval": 5, "variation": 5, "blend": 1.0}]:
        variants.append((rng.choice(["NONE", "NONE", "WHITE", "CORRELATED"]), cfg(**kw)))
    for noise, (ints, dbls) in variants:
        for db in rng.sample(base, 2):
            script = rng.choice([lambda: calls_rapid(rng), lambda: calls_at(rng, dists), lambda: calls_rand(rng, 8)])
            cases.append(series_case(db, script(), ints, dbls, noise, seeds()))

    # C: records added between the calls (a profile that has to be rebuilt, a dropped one-point record)
    for i in range(48):
        db = rng.choice([dbs["n19"], dbs["n20"], dbs["mid"], dbs["n3"], dbs["n0"], dbs["n8"]])
        calls = calls_at(rng, [rng.choice([60, 130, 220, 330, 480]) for _ in range(rng.randint(3, 7))], gap=rng.choice([900, 5000]))
        adds = []
        for _ in calls:
            roll = rng.random()
            if roll < 0.4:
                adds.append(None)
            elif roll < 0.5:
                adds.append(make_db(rng, 1, "plain")[0][:1])  # one point: dropped
            else:
                adds.append(make_db(rng, 1, "plain" if roll < 0.9 else "mixed")[0])
        noise = rng.choice(["NONE", "WHITE"])
        cases.append(series_case(db, calls, *cfg(), noise, seeds(), adds))

    # D: databases that are all hazards: duplicates, one-point records, zero-length and reversed ones
    dup = make_db(rng, 6, "plain")
    cases.append(series_case(dup * 5, calls_at(rng, [120, 220, 330]), *cfg(), "NONE", seeds()))
    onepts = [[(5, 5, EPOCH)] for _ in range(30)]
    cases.append(series_case(onepts, calls_at(rng, [120, 220]), *cfg(), "NONE", seeds()))
    cases.append(series_case(onepts + dbs["plain"], calls_at(rng, [120, 220, 300]), *cfg(), "NONE", seeds()))
    zero_len = [mk_path(rng, "line", 100, 100, 100, 100, rng.randint(2, 8), EPOCH + i, 100) for i in range(25)]
    cases.append(series_case(zero_len, calls_at(rng, [0, 50, 120, 220]), *cfg(), "NONE", seeds()))
    cases.append(series_case(zero_len, calls_at(rng, [0, 50, 120, 220]), *cfg(minDist=0, maxJump=0), "NONE", seeds()))
    reversed_t = [[(x, y, -t) for x, y, t in r] for r in make_db(rng, 24, "plain")]
    cases.append(series_case(reversed_t, calls_at(rng, [90, 140, 220, 330]), *cfg(), "NONE", seeds()))
    for _ in range(4):  # nothing similar: every record points the other way
        sx = 300
        db = [mk_path(rng, "line", sx, 300, sx + 150 + i, 300, 6, EPOCH + 5000 * i, 300) for i in range(22)]
        cases.append(series_case(db, [(400, 400, 150, 380, EPOCH), (500, 100, 250, 150, EPOCH + 9000)], *cfg(), "NONE", seeds()))

    # E: high and wrapping timestamps, absurd coordinates, seeds
    for ts_shift in [2**53, 2**53 + 1, 2**62, LONG_MAX - 10**6, -(2**60), 0, 1]:
        db = [[(x, y, max(LONG_MIN, min(LONG_MAX, t + ts_shift))) for x, y, t in r] for r in dbs["near"]]
        calls = calls_at(rng, [150, 220, 310], t0=ts_shift if ts_shift else 0)
        cases.append(series_case(db, calls, *cfg(), "NONE", seeds()))
    for start in [LONG_MAX, LONG_MAX - 5, LONG_MIN, LONG_MIN + 3, 2**53, -1, 1]:
        calls = [(10, 10, 300, 200, start), (20, 20, 320, 240, start), (30, 30, 340, 260, wrap64(start + 1000)),
                 (40, 40, 100, 80, wrap64(start + 5000))]
        cases.append(series_case(dbs["near"], calls, *cfg(), "NONE", seeds()))
    big = [(0, 0, 60000, 60000), (0, 0, 46341, 0), (0, 0, 46340, 46340), (0, 0, 0, 46341), (-40000, -40000, 40000, 40000),
           (0, 0, 70000, 1), (0, 0, INT_MAX, 0), (INT_MIN, INT_MIN, INT_MAX, INT_MAX), (5, 5, INT_MAX, INT_MAX),
           (100, 100, -3_000_000, 7), (-1, -1, -1, -1), (0, 0, 65535, 65535)]
    for sx, sy, ex, ey in big:
        for db in (dbs["near"], dbs["n0"]):
            cases.append(series_case(db, [(sx, sy, ex, ey, EPOCH), (ex, ey, sx, sy, EPOCH + 4000)], *cfg(), "NONE", seeds()))
        cases.append(series_case(dbs["near"], [(sx, sy, ex, ey, EPOCH), (ex, ey, sx, sy, EPOCH + 100)],
                                 *cfg(minDist=0, maxJump=0, jumpChance=0.0, retrieval=3), "WHITE", seeds()))
    # a database with wild coordinates (squares that wrap) for the similarity, the warp and the downsample
    wild = [mk_path(rng, "line", rng.randint(-50000, 50000), rng.randint(-50000, 50000), rng.randint(-50000, 50000),
                    rng.randint(-50000, 50000), rng.randint(2, 12), EPOCH + 1000 * i, 400) for i in range(24)]
    cases.append(series_case(wild, [(0, 0, 40000, 41000, EPOCH), (10, 10, 30000, 0, EPOCH + 5000), (0, 0, 220, 0, EPOCH + 9000)],
                             *cfg(minDist=0, maxJump=0, jumpChance=0.0), "NONE", seeds()))

    # F: fuzz: random database, config and calls
    for _ in range(190):
        db = make_db(rng, rng.choice([0, 1, 2, 5, 12, 19, 20, 24, 30, 40]), rng.choice(["mixed", "mixed", "near200", "sparse", "plain", "curvy"]))
        kw: dict = {}
        for name in rng.sample(INT_NAMES + DBL_NAMES, rng.randint(0, 6)):
            kw[name] = {
                "retrieval": lambda: rng.choice([0, 1, 2, 3, 4, 7, -2]),
                "variation": lambda: rng.choice([0, 1, 2, 3, 5, 9, 30]),
                "maxSamples": lambda: rng.choice([0, 1, 2, 3, 4, 5, 7, 12, 40]),
                "duration": lambda: rng.choice([0, 100, 250, 800, -100, 3000]),
                "minDist": lambda: rng.choice([0, 20, 50, 100, 300]),
                "maxJump": lambda: rng.choice([0, 60, 120, 250, 700]),
                "rapidThreshold": lambda: rng.choice([0, 500, 1800, 5000]),
                "rapidShort": lambda: rng.choice([0, 50, 100, 150, 400]),
                "rapidMedium": lambda: rng.choice([0, 100, 200, 300, 600]),
                "adaptive": lambda: rng.randint(0, 1),
                "rapidEnabled": lambda: rng.randint(0, 1),
                "white": lambda: rng.choice([0.0, 0.5, 1.5, 4.0]),
                "corrSigma": lambda: rng.choice([0.0, 1.0, 2.0, 5.0]),
                "corr": lambda: rng.choice([0.0, 0.3, 0.7, 0.99, -0.5]),
                "blend": lambda: rng.choice([0.0, 0.1, 0.3, 0.9, 1.0]),
                "jumpChance": lambda: rng.choice([0.0, 0.05, 0.15, 0.4, 1.0]),
                "rapidReduction": lambda: rng.choice([0.2, 0.6, 0.9, 1.0]),
                "rapidRandom": lambda: rng.choice([0.0, 0.0, 0.2, 0.7]),
            }[name]()
        n_adds = rng.random() < 0.3
        calls = calls_rand(rng, rng.randint(1, 9))
        adds = [rng.choice([None, make_db(rng, 1, "plain")[0]]) for _ in calls] if n_adds else None
        cases.append(series_case(db, calls, *cfg(**kw), rng.choice(NOISES[:6] + ["NONE"]), seeds(), adds))
    # G: shapes that do not add up are refused, and in the order db, calls, adds, config
    good = dbs["n3"]
    c0, x0, y0, t0 = flat(good)
    ok_calls = [[10], [10], [200], [150], [EPOCH]]
    ints, dbls = cfg()
    ok = [c0, x0, y0, t0, *ok_calls, [], [], [], [], 42, ints, nums(dbls), "NONE"]
    cases.append(("generateSeries", ok))
    def with_(**kw):
        a = [list(v) if isinstance(v, list) else v for v in ok]
        names = ["dbCounts", "dbXs", "dbYs", "dbTs", "csx", "csy", "cex", "cey", "ct", "ac", "ax", "ay", "at", "seed", "ci", "cd", "noise"]
        for k, v in kw.items():
            a[names.index(k)] = v
        return a
    for kw in [{"dbCounts": [c0[0] + 1] + c0[1:]}, {"dbXs": x0[:-1]}, {"dbTs": t0 + [1]}, {"dbCounts": [-1] + c0[1:]},
               {"csy": [10, 10]}, {"cex": []}, {"ct": [1, 2]}, {"ac": [3, 3]}, {"ac": [2], "ax": [1], "ay": [1, 2], "at": [1, 2]},
               {"ac": [2], "ax": [1, 2], "ay": [1, 2], "at": [1]}, {"ac": [-2], "ax": [], "ay": [], "at": []}, {"ci": ints[:10]},
               {"cd": nums(dbls)[:6]}, {"ci": []}, {"cd": []},
               {"dbCounts": [c0[0] + 1] + c0[1:], "csy": []}, {"csy": [10, 10], "ac": [1, 1]}, {"ac": [4], "ci": []},
               {"csx": [], "csy": [], "cex": [], "cey": [], "ct": []},
               {"csx": [], "csy": [], "cex": [], "cey": [], "ct": [], "ac": [0]}]:
        cases.append(("generateSeries", with_(**kw)))
    return cases


def wrap64(v: int) -> int:
    return (v + 2**63) % 2**64 - 2**63


# ───────────────────────────── findSimilar ─────────────────────────────


def find_args(db, qsx, qsy, qex, qey, qdur, limit):
    counts, xs, ys, ts = flat(db)
    return [counts, xs, ys, ts, qsx, qsy, qex, qey, qdur, limit]


def find_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []

    def query(dist=None):
        sx, sy = home(rng)
        d = dist if dist is not None else rng.choice([20, 49, 60, 100, 130, 180, 220, 260, 330, 420, 520])
        dx, dy = vec_at(rng, d) if d else (0, 0)
        return sx, sy, sx + dx, sy + dy

    for i in range(1150):  # random small databases, random queries
        db = make_db(rng, rng.choice([1, 2, 3, 5, 8, 12, 15]), rng.choice(["mixed", "mixed", "near200", "sparse", "curvy", "plain", "straight"]),
                     hazards=i % 3 != 0)
        sx, sy, ex, ey = query(rng.choice([None, None, 0, 200, 210]))
        dur = rng.choice([0, 0, 50, 120, 250, 400, 900, -100])
        cases.append(("findSimilar", find_args(db, sx, sy, ex, ey, dur, rng.choice([5, 5, 3, 1, 2, 10, 100]))))
    # limits, on a database that has several matches
    near = make_db(rng, 18, "near200", hazards=False)
    for limit in [0, 1, 2, 3, 5, 17, 18, 19, 100, INT_MAX, -1, -5, INT_MIN]:
        sx, sy, ex, ey = query(210)
        cases.append(("findSimilar", find_args(near, sx, sy, ex, ey, 250, limit)))
    # ties: copies of the same record keep their order
    rec = make_db(rng, 1, "plain")[0]
    for copies in [2, 3, 6]:
        near_rec = mk_path(rng, "line", 100, 100, 300, 100, 5, EPOCH, 300)
        for r in (rec, near_rec):
            cases.append(("findSimilar", find_args([r] * copies + make_db(rng, 3, "near200", hazards=False), 50, 50, 50 + (r[-1][0] - r[0][0]), 50 + (r[-1][1] - r[0][1]), 200, 10)))
    # angle wrap-around: a query pointing at +-pi against records pointing the other way round
    for base_y in (0, 1, -1):
        left = [mk_path(rng, "line", 500, 300, 300 + k, 300 + base_y * k % 7, 6, EPOCH + 3000 * k, 300) for k in range(8)]
        left_down = [mk_path(rng, "line", 500, 300, 300 + k, 300 - 1 - k % 3, 6, EPOCH + 3000 * k, 300) for k in range(8)]
        for db in (left, left_down, left + left_down):
            for qd in [(500, 300, 300, 300), (500, 300, 300, 299), (500, 300, 300, 301), (500, 300, 301, 300)]:
                cases.append(("findSimilar", find_args(db, *qd, 250, 5)))
    # distance ratios on both sides of one half
    for d in [100, 150, 199, 200, 201, 399, 400, 401]:
        rec = mk_path(rng, "line", 0, 0, 200, 0, 6, EPOCH, 200)
        cases.append(("findSimilar", find_args([rec], 0, 0, d, 0, 200, 3)))
    # zero-distance queries and records, empty and one-record databases
    still = [mk_path(rng, "line", 100, 100, 100, 100, 4, EPOCH, 100)]
    for db in (still, still + make_db(rng, 4, "near200", hazards=False), [], make_db(rng, 1, "plain")):
        cases.append(("findSimilar", find_args(db, 10, 10, 10, 10, 100, 3)))
        cases.append(("findSimilar", find_args(db, 10, 10, 210, 10, 100, 3)))
    # wild coordinates
    wild = [mk_path(rng, "line", rng.randint(-50000, 50000), rng.randint(-50000, 50000), rng.randint(-50000, 50000),
                    rng.randint(-50000, 50000), rng.randint(2, 6), EPOCH, 400) for _ in range(10)]
    for q in [(0, 0, 60000, 60000), (INT_MIN, INT_MIN, INT_MAX, INT_MAX), (0, 0, 40000, 41000)]:
        cases.append(("findSimilar", find_args(wild, *q, 100, 5)))
    # the arrays that do not add up are refused
    cases.append(("findSimilar", [[3], [1, 2], [1, 2, 3], [1, 2, 3], 0, 0, 10, 10, 100, 3]))
    cases.append(("findSimilar", [[2, -2], [1, 2], [1, 2], [1, 2], 0, 0, 10, 10, 100, 3]))
    return cases


# ───────────────────────────── analyzeProfile ─────────────────────────────

PROBES = [0.0, 1.0, 49.0, 49.999999, 50.0, 50.000001, 99.99, 100.0, 120.0, 149.5, 150.0, 199.9, 200.0, 250.0, 299.999, 300.0,
          400.0, 499.99, 500.0, 600.0, 1e6, 1.7976931348623157e308, math.inf, -math.inf, math.nan, -1.0, -0.0, 5e-324]


def bucket_db(rng, counts_per_bucket, dur=(60, 700), npts=(2, 12), t0=EPOCH):
    """Records placed in the analyzer's buckets: counts_per_bucket[i] records of a distance within bucket i."""
    lo = [0, 50, 100, 150, 200, 300, 500]
    hi = [49, 99, 149, 199, 299, 499, 800]
    recs = []
    t = t0
    for b, c in enumerate(counts_per_bucket):
        for _ in range(c):
            d = rng.randint(max(lo[b], 1), hi[b])
            sx, sy = home(rng)
            dx, dy = vec_at(rng, d)
            recs.append(mk_path(rng, "line", sx, sy, sx + dx, sy + dy, rng.randint(*npts), t, rng.randint(*dur)))
            t += 1000
    rng.shuffle(recs)
    return recs


def analyze_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []

    def case(db, ints=None, dbls=None, noise="NONE", probes=None):
        i, d = (ints, dbls) if ints is not None else cfg()
        counts, xs, ys, ts = flat(db)
        cases.append(("analyzeProfile", [counts, xs, ys, ts, i, nums(d), noise, nums(probes or PROBES)]))

    for n in [0, 1, 2, 18, 19, 20, 21, 25, 40, 80]:
        for _ in range(3):
            case(make_db(rng, n, rng.choice(["mixed", "plain", "near200"])))
    # buckets around the three-record threshold
    for per in [[2, 2, 2, 2, 2, 2, 2], [3, 3, 3, 3, 3, 3, 3], [4, 3, 2, 5, 3, 2, 4], [0, 0, 0, 20, 0, 0, 0], [20, 0, 0, 0, 0, 0, 0],
                [0, 0, 0, 0, 0, 0, 20], [1, 1, 1, 1, 1, 1, 14], [10, 10, 0, 0, 0, 0, 0], [7, 0, 6, 0, 7, 0, 0]]:
        for _ in range(3):
            case(bucket_db(rng, per))
    # durations at the 10 ms cut, sample counts and durations past the clamps
    for dur in [(1, 9), (9, 10), (10, 10), (10, 11), (0, 0), (5, 15), (800, 801), (799, 900), (801, 5000), (1000, 100000), (49, 50), (50, 51),
                (20, 49), (-50, -10)]:
        case(bucket_db(rng, [4, 4, 4, 4, 4, 4, 4], dur=dur))
    for npts in [(1, 1), (2, 2), (10, 10), (11, 11), (30, 60), (1, 3)]:
        case(bucket_db(rng, [4, 4, 4, 4, 4, 4, 4], npts=npts))
    # the fallback reads the config
    for kw in [{"maxSamples": 1, "duration": 100}, {"maxSamples": 9, "duration": 900}, {"maxSamples": 0, "duration": 0}, {"maxSamples": -3, "duration": -9}]:
        case(make_db(rng, 12, "plain"), *cfg(**kw))
        case(bucket_db(rng, [3, 3, 3, 0, 0, 0, 0]), *cfg(**kw))
    # a record with a timestamp that makes the duration wrap an int
    case([[(0, 0, 0), (100, 0, 2**32 + 100)] for _ in range(24)])
    case([[(0, 0, 0), (100, 0, 2**31 + 5)] for _ in range(24)])
    case([[(0, 0, 0), (100, 0, 2**40)] for _ in range(24)])
    cases.append(("analyzeProfile", [[3], [1, 2], [1, 2, 3], [1, 2, 3], list(DEFAULT_INTS), list(DEFAULT_DOUBLES), "NONE", [1.0]]))
    cases.append(("analyzeProfile", [[], [], [], [], [1, 2, 3], [1.0], "NONE", [1.0]]))
    return cases


# ───────────────────────────── dtwWarp ─────────────────────────────


def warp_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []

    def case(rec, sx, sy, ex, ey, t0):
        xs, ys, ts = [p[0] for p in rec], [p[1] for p in rec], [p[2] for p in rec]
        cases.append(("dtwWarp", [xs, ys, ts, sx, sy, ex, ey, t0]))

    for n in [0, 1, 2, 3, 4, 5, 8, 13, 30, 60]:
        for _ in range(8):
            sx, sy = home(rng)
            d = rng.choice([40, 120, 250, 480])
            a = home(rng)
            vx, vy = vec_at(rng, rng.choice([30, 90, 200, 400]))
            rec = mk_path(rng, rng.choice(["line", "curve", "jitter", "ease", "dupes"]), a[0], a[1], a[0] + vx, a[1] + vy, n, EPOCH + rng.randint(0, 10**6), rng.randint(50, 900))
            tx, ty = vec_at(rng, d)
            case(rec, sx, sy, sx + tx, sy + ty, rng.choice([EPOCH, 0, 5, -5, 2**53, LONG_MAX - 1000]))
    # axis, diagonal and reversed targets against an axis, diagonal and curved source
    src_line = [(0, 0, 0), (10, 0, 50), (20, 0, 100), (50, 0, 160), (100, 0, 220)]
    src_diag = [(0, 0, 0), (10, 10, 50), (20, 20, 100), (50, 50, 160)]
    src_curve = mk_path(rng, "curve", 0, 0, 200, 0, 9, 0, 400)
    for src in (src_line, src_diag, src_curve):
        for (tx, ty) in [(100, 0), (0, 100), (-100, 0), (0, -100), (70, 70), (-70, 70), (70, -70), (-70, -70), (1, 0), (0, 1),
                         (3, 4), (-3, 4), (0, 0), (1000, 1), (1, 1000), (-17, -230), (99999, 0), (46341, 0), (60000, 60000)]:
            case(src, 50, 50, 50 + tx, 50 + ty, EPOCH)
    # a source with no length, or with its end where its start is
    for src in ([(5, 5, 0)] * 4, [(5, 5, 0), (5, 5, 50)], [(5, 5, 0), (9, 9, 50), (5, 5, 100)], [(5, 5, 7), (5, 5, 7)]):
        for tx, ty in [(100, 0), (0, 0), (-40, 30)]:
            case(src, 10, 10, 10 + tx, 10 + ty, EPOCH)
    # equal, backwards and wrapping timestamps
    for ts in ([0, 0, 0], [100, 50, 0], [0, 2**53, 2**53 + 3], [0, 2**62, LONG_MAX], [LONG_MIN, 0, LONG_MAX], [5, 5, 6], [0, 1, 2**31]):
        case([(0, 0, ts[0]), (5, 9, ts[1]), (30, 20, ts[2])], 100, 100, 200, 60, 1000)
        case([(0, 0, ts[0]), (5, 9, ts[1]), (30, 20, ts[2])], 100, 100, 200, 60, LONG_MAX - 5)
    # coordinates that wrap
    for pts in ([(0, 0, 0), (60000, 60000, 5)], [(INT_MAX, INT_MAX, 0), (INT_MIN, INT_MIN, 100)], [(0, 0, 0), (46341, 0, 1), (46341, 46341, 2)],
                [(-2**31, 0, 0), (2**31 - 1, 0, 40), (0, 0, 80)]):
        for tgt in [(0, 0, 100, 100), (0, 0, 60000, 60000), (INT_MIN, INT_MIN, INT_MAX, INT_MAX), (0, 0, 46341, 46341), (5, 5, INT_MAX, 5)]:
            case(pts, *tgt, 100)
    cases.append(("dtwWarp", [[1, 2], [1], [1, 2], 0, 0, 10, 10, 0]))
    cases.append(("dtwWarp", [[1], [1, 2], [1], 0, 0, 10, 10, 0]))
    return cases


# ───────────────────────────── dtwBlend ─────────────────────────────


def blend_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []

    def case(paths, weights):
        counts, xs, ys, ts = flat(paths)
        cases.append(("dtwBlend", [counts, xs, ys, ts, nums(weights)]))

    def path(n, t0=EPOCH, dur=None):
        a = home(rng)
        vx, vy = vec_at(rng, rng.choice([30, 120, 300]))
        return mk_path(rng, rng.choice(["line", "curve", "jitter", "ease"]), a[0], a[1], a[0] + vx, a[1] + vy, n, t0, dur if dur is not None else rng.randint(50, 900))

    def weights(n):
        w = [rng.random() + 0.05 for _ in range(n)]
        s = sum(w)
        return [x / s for x in w]

    for count in [0, 1, 2, 3, 4, 6]:
        for _ in range(14):
            lens = [rng.choice([2, 3, 5, 8, 12, 20, 33, 60]) for _ in range(count)]
            paths = [path(n, EPOCH + rng.randint(0, 10**9)) for n in lens]
            case(paths, weights(count))
    for _ in range(40):  # same lengths
        n = rng.choice([2, 5, 9])
        k = rng.randint(2, 5)
        case([path(n) for _ in range(k)], weights(k))
    for w in ([0.5, 0.5], [1.0, 0.0], [0.0, 1.0], [0.0, 0.0], [1.0, 1.0], [2.0, -1.0], [-1.0, -1.0], [0.3, 0.3], [math.nan, 0.5],
              [math.inf, 0.5], [1e300, 1e300], [0.1, 0.9], [1 / 3, 2 / 3], [0.7, 0.3], [-0.0, 0.5], [1e-300, 1.0]):
        case([path(6), path(9)], w)
    # per-step truncation of the time: the weighted times are cut after each addition
    for t_a, t_b, w in [(1001, 1001, [0.5, 0.5]), (1001, 1002, [0.5, 0.5]), (3, 3, [1 / 3, 2 / 3]), (7, 9, [0.25, 0.75]), (1001, 1001, [0.3, 0.7]),
                        (999, 1001, [0.5, 0.5]), (1, 1, [0.9, 0.9]), (2**53, 2**53 + 1, [0.5, 0.5]), (EPOCH, EPOCH + 1, [0.5, 0.5]),
                        (EPOCH + 3, EPOCH + 5, [0.37, 0.63]), (-1001, -1001, [0.5, 0.5]), (-3, -3, [0.5, 0.5])]:
        a = [(0, 0, t_a), (10, 10, t_a + 40)]
        b = [(2, 3, t_b), (12, 11, t_b + 40)]
        case([a, b], w)
    for t_a, w in [(LONG_MAX, [0.5, 0.5]), (LONG_MIN, [0.5, 0.5]), (2**62, [1.0, 1.0]), (LONG_MAX - 1, [2.0, 2.0]), (2**63 - 1024, [1.0, 1.0])]:
        a = [(0, 0, t_a), (10, 10, t_a)]
        case([a, a], w)
    # rounding of the coordinates: weights that land on x.5
    for xs_a, xs_b, w in [((0, 1), (1, 2), [0.5, 0.5]), ((0, 3), (1, 4), [0.5, 0.5]), ((-1, 0), (0, 1), [0.5, 0.5]), ((0, 10), (5, 15), [0.25, 0.75]),
                          ((0, 1), (0, 0), [0.5, 0.5]), ((-1, -2), (0, -1), [0.5, 0.5])]:
        a = [(xs_a[0], xs_a[1], 0), (xs_a[1], xs_a[0], 10)]
        b = [(xs_b[0], xs_b[1], 0), (xs_b[1], xs_b[0], 10)]
        case([a, b], w)
    # an empty path, one-point paths, too few weights
    case([[], path(5)], [0.5, 0.5])
    case([path(5), []], [0.5, 0.5])
    case([[], []], [0.5, 0.5])
    case([[], []], [0.5])
    case([[(1, 1, 5)], path(5)], [0.5, 0.5])
    case([[(1, 1, 5)], [(2, 2, 6)]], [0.5, 0.5])
    case([[(1, 1, 5)], [(2, 2, 6)], [(3, 3, 7)]], [0.2, 0.3, 0.5])
    case([path(4), path(7)], [1.0])
    case([path(4), path(7), path(3)], [0.5, 0.5])
    case([path(4), path(7)], [])
    case([path(4)], [])
    case([path(3)], [0.0])
    case([], [0.5])
    case([[], path(4)], [])
    # coordinates that wrap or saturate
    case([[(INT_MAX, INT_MAX, 0), (INT_MIN, INT_MIN, 5)], [(INT_MIN, INT_MIN, 0), (INT_MAX, INT_MAX, 5)]], [0.5, 0.5])
    case([[(INT_MAX, 0, 0), (INT_MAX, 0, 5)], [(INT_MAX, 0, 0), (INT_MAX, 0, 5)]], [1.0, 1.0])
    case([[(INT_MAX, 0, 0), (INT_MAX, 0, 5)], [(INT_MAX, 0, 0), (INT_MAX, 0, 5)]], [3.0, 3.0])
    case([[(INT_MIN, 0, 0), (INT_MIN, 0, 5)], [(INT_MIN, 0, 0), (INT_MIN, 0, 5)]], [-3.0, 3.0])
    cases.append(("dtwBlend", [[2], [1, 2, 3], [1, 2, 3], [1, 2, 3], [0.5]]))
    cases.append(("dtwBlend", [[2, -2], [1, 2], [1, 2], [1, 2], [0.5]]))
    return cases


# ───────────────────────────── shadow run ─────────────────────────────

SHADOW_SEED = 20261215
SHADOW_KINDS = ["typical", "rapid", "distances", "adds", "noise", "fallback", "jump", "config", "profile", "big"]
SHADOW_DISTANCES = [0, 20, 49, 50, 119, 120, 121, 150, 200, 260, 330, 400, 520, 650]
SHADOW_MIXES = ["mixed", "mixed", "plain", "near200", "curvy", "sparse"]
SHADOW_NOISES = ["NONE", "WHITE", "CORRELATED", "white", "correlated", "BOGUS", "WhItE", "", "none"]
# what each config field is drawn from; the defaults are the ones that matter most, so they are the most often drawn
SHADOW_PICKS = {
    "retrieval": [0, 1, 2, 3, 3, 3, 4, 7, -2],
    "variation": [0, 1, 2, 3, 5, 5, 5, 9, 30],
    "maxSamples": [0, 1, 2, 3, 4, 5, 5, 5, 7, 12, 40],
    "duration": [0, 100, 250, 250, 250, 800, -100, 3000],
    "minDist": [0, 20, 50, 50, 50, 100, 300],
    "maxJump": [0, 60, 120, 120, 120, 250, 700],
    "rapidThreshold": [0, 500, 1800, 1800, 1800, 5000],
    "rapidShort": [0, 50, 100, 100, 100, 150, 400],
    "rapidMedium": [0, 100, 200, 200, 200, 300, 600],
    "adaptive": [0, 1, 1, 1],
    "rapidEnabled": [0, 1, 1, 1],
    "white": [0.0, 0.5, 1.5, 1.5, 4.0],
    "corrSigma": [0.0, 1.0, 2.0, 2.0, 5.0],
    "corr": [0.0, 0.3, 0.7, 0.7, 0.99, -0.5],
    "blend": [0.0, 0.1, 0.3, 0.3, 0.9, 1.0],
    "jumpChance": [0.0, 0.05, 0.15, 0.15, 0.4, 1.0],
    "rapidReduction": [0.2, 0.6, 0.6, 0.9, 1.0],
    "rapidRandom": [0.0, 0.0, 0.0, 0.2, 0.7],
}


def shadow_db_size(rng: random.Random) -> int:
    """How many records a scenario's database starts with: at most 80, and most often a few dozen."""
    roll = rng.random()
    if roll < 0.03:
        return 0
    if roll < 0.10:
        return rng.randint(1, 3)
    if roll < 0.30:
        return rng.randint(4, 19)
    if roll < 0.65:
        return rng.randint(20, 30)
    if roll < 0.90:
        return rng.randint(31, 50)
    return rng.randint(51, 80)


def shadow_config(rng: random.Random, **fixed):
    """(ints, doubles) of a config with up to six random fields drawn from SHADOW_PICKS and `fixed` on top."""
    names = rng.sample(INT_NAMES + DBL_NAMES, rng.randint(0, 6))
    drawn = {name: rng.choice(SHADOW_PICKS[name]) for name in names}
    drawn.update(fixed)
    return cfg(**drawn)


def shadow_adds(rng: random.Random, calls) -> list:
    """One record added just before each call: most often none, sometimes one point (which the database drops)."""
    adds = []
    for _ in calls:
        roll = rng.random()
        if roll < 0.4:
            adds.append(None)
        elif roll < 0.5:
            adds.append(make_db(rng, 1, "plain")[0][:1])
        else:
            adds.append(make_db(rng, 1, "plain" if roll < 0.9 else "mixed")[0])
    return adds


def shadow_scenario(i: int) -> tuple[str, list]:
    """Scenario `i`: (kind, the 17 arguments of generateSeries). Seeded by `i` alone."""
    rng = random.Random(SHADOW_SEED * 1_000_003 + i)
    kind = SHADOW_KINDS[i % len(SHADOW_KINDS)]
    seed = rng.getrandbits(63) if rng.random() < 0.95 else rng.choice([0, 1, -1, 42, LONG_MAX, LONG_MIN])
    ints, dbls = cfg()
    noise = "NONE"
    adds = None
    if kind == "typical":  # a few dozen records, a few clicks seconds apart, the config as shipped
        db = make_db(rng, rng.randint(20, 45), rng.choice(SHADOW_MIXES))
        calls = calls_rand(rng, rng.randint(2, 6))
    elif kind == "rapid":  # clicks in the same millisecond, inside the threshold, and a long gap
        db = make_db(rng, rng.randint(20, 50), rng.choice(SHADOW_MIXES))
        calls = calls_rapid(rng)
        if rng.random() < 0.5:
            ints, dbls = cfg(rapidThreshold=rng.choice(SHADOW_PICKS["rapidThreshold"]),
                             rapidRandom=rng.choice([0.0, 0.2, 0.5, 1.0]))
    elif kind == "distances":  # the distances either side of every threshold, in order
        db = make_db(rng, rng.randint(20, 80), rng.choice(SHADOW_MIXES))
        dists = [0, 49, 50, 119, 120, 121, 400] + [rng.choice(SHADOW_DISTANCES) for _ in range(rng.randint(0, 2))]
        calls = calls_at(rng, dists, gap=rng.choice([300, 900, 5000, 300_000]))
    elif kind == "adds":  # a database that grows between the calls, across the profile's threshold
        db = make_db(rng, rng.choice([0, 3, 12, 18, 19, 20, 24]), "plain")
        calls = calls_at(rng, [rng.choice([60, 130, 220, 330, 480]) for _ in range(rng.randint(3, 7))],
                         gap=rng.choice([900, 5000]))
        adds = shadow_adds(rng, calls)
        noise = rng.choice(["NONE", "WHITE"])
    elif kind == "noise":  # noise types and sigmas, the names in every case
        db = make_db(rng, rng.randint(20, 60), rng.choice(["mixed", "near200", "plain"]))
        calls = calls_rand(rng, rng.randint(3, 6))
        noise = rng.choice(SHADOW_NOISES)
        ints, dbls = cfg(white=rng.choice(SHADOW_PICKS["white"] + [-2.0, 15.0]),
                         corrSigma=rng.choice(SHADOW_PICKS["corrSigma"] + [-1.0, 40.0]),
                         corr=rng.choice(SHADOW_PICKS["corr"] + [1.0, 1.5]),
                         blend=rng.choice(SHADOW_PICKS["blend"]))
    elif kind == "fallback":  # nothing recorded, one record, or nothing like the movement
        shape = rng.choice(["empty", "one", "few", "eight", "nineteen", "opposite"])
        if shape == "opposite":
            db = [mk_path(rng, "line", 300, 300, 450 + k, 300, 6, EPOCH + 5000 * k, 300) for k in range(rng.randint(20, 30))]
            calls = [(400, 400, 150, 380, EPOCH), (500, 100, 250, 150, EPOCH + 9000), (300, 300, 600, 300, EPOCH + 20_000)]
        else:
            size = {"empty": 0, "one": 1, "few": rng.randint(2, 3), "eight": 8, "nineteen": 19}[shape]
            db = make_db(rng, size, "plain")
            calls = calls_at(rng, [rng.choice([60, 130, 220, 330, 480, 650]) for _ in range(rng.randint(2, 5))])
        ints, dbls = shadow_config(rng) if rng.random() < 0.5 else cfg()
    elif kind == "jump":  # the instant jump: short moves, a chance of 0 and 1, thresholds that move
        db = make_db(rng, rng.randint(20, 40), rng.choice(SHADOW_MIXES))
        calls = calls_rand(rng, rng.randint(3, 6)) + calls_at(rng, [rng.choice([20, 49, 50, 100, 119, 120, 121, 200]) for _ in range(3)],
                                                              t0=EPOCH + 10**9)
        ints, dbls = cfg(jumpChance=rng.choice([0.0, 0.15, 0.5, 1.0]), maxJump=rng.choice(SHADOW_PICKS["maxJump"]),
                         minDist=rng.choice(SHADOW_PICKS["minDist"]))
    elif kind == "config":  # every field of the config at once, with a few calls and sometimes records added
        db = make_db(rng, rng.randint(0, 40), rng.choice(SHADOW_MIXES))
        calls = calls_rand(rng, rng.randint(1, 9))
        ints, dbls = shadow_config(rng)
        noise = rng.choice(SHADOW_NOISES)
        if rng.random() < 0.3:
            adds = shadow_adds(rng, calls)
    elif kind == "profile":  # a database at, under and over the twenty records and three to a bucket the profile needs
        if rng.random() < 0.5:
            per = [rng.choice([2, 3, 3, 4]) for _ in range(7)]
            db = bucket_db(rng, per)
        else:
            db = make_db(rng, rng.choice([18, 19, 20, 21, 22]), "plain")
        calls = calls_at(rng, [rng.choice([30, 80, 130, 180, 250, 400, 600]) for _ in range(rng.randint(4, 8))],
                         gap=rng.choice([900, 5000]))
        adds = shadow_adds(rng, calls) if rng.random() < 0.6 else None
        ints, dbls = cfg(adaptive=rng.choice([1, 1, 1, 0]))
    else:  # big: the largest databases and the longest moves
        db = make_db(rng, rng.randint(55, 80), rng.choice(["dense", "curvy", "sparse", "straight", "equalts", "mixed"]))
        calls = calls_at(rng, [rng.choice([200, 260, 330, 400, 520, 650]) for _ in range(rng.randint(1, 3))])
        noise = rng.choice(["NONE", "NONE", "WHITE", "CORRELATED"])
    return kind, series_args(db, calls, ints, dbls, noise, seed, adds)


def shadow(n: int, out: Path) -> None:
    """Writes scenarios 0 .. n-1 to `out`, one `{"fn", "kind", "args"}` per line."""
    out.parent.mkdir(parents=True, exist_ok=True)
    kinds: dict[str, int] = {}
    movements = 0
    with out.open("w", encoding="utf-8", newline="\n") as fh:
        for i in range(n):
            kind, args = shadow_scenario(i)
            kinds[kind] = kinds.get(kind, 0) + 1
            movements += len(args[4])
            fh.write(json.dumps({"fn": "generateSeries", "kind": kind, "args": args}, separators=(",", ":")) + "\n")
    size = out.stat().st_size
    print(f"Wrote {n} generateSeries scenarios with {movements} movements ({size / 1024 / 1024:.1f} MiB) to {out}: "
          + ", ".join(f"{kind} {count}" for kind, count in kinds.items()))


# ───────────────────────────── main ─────────────────────────────


def all_cases() -> list[Case]:
    rng = random.Random(SEED)
    cases = series_cases(rng) + find_cases(rng) + analyze_cases(rng) + warp_cases(rng) + blend_cases(rng) + real_cases(rng)
    return cases


def main() -> None:
    cases = all_cases()
    OUT.parent.mkdir(parents=True, exist_ok=True)
    with OUT.open("w", encoding="utf-8", newline="\n") as fh:
        for fn, args in cases:
            fh.write(json.dumps({"fn": fn, "args": args}, separators=(",", ":")) + "\n")
    counts: dict[str, int] = {}
    for fn, _ in cases:
        counts[fn] = counts.get(fn, 0) + 1
    size = OUT.stat().st_size
    print(f"Wrote {len(cases)} cases ({size / 1024 / 1024:.2f} MiB) to {OUT}: " + ", ".join(f"{fn} {n}" for fn, n in counts.items()))
    print("real data: " + ("read from " + str(REAL_DAT) if REAL_DAT.is_file() else "none present"))


def cli() -> None:
    parser = argparse.ArgumentParser(description="Inputs of the trajectory unit.")
    parser.add_argument("--shadow", type=int, metavar="N", help="write N generateSeries scenarios for the shadow run, "
                        "instead of the recorded inputs")
    parser.add_argument("--out", type=Path, metavar="PATH", help="where --shadow writes (default: "
                        "$TMP/trajectory-shadow.jsonl)")
    args = parser.parse_args()
    if args.shadow is None:
        if args.out is not None:
            parser.error("--out goes with --shadow")
        main()
    else:
        shadow(args.shadow, args.out or Path(tempfile.gettempdir()) / "trajectory-shadow.jsonl")


if __name__ == "__main__":
    cli()

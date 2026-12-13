#!/usr/bin/env python3
"""Deterministic input generator for the `mouse-packet` unit (MousePacketSeam).

Writes rust/inputs/mouse-packet.jsonl, one `{"fn": ..., "args": [...]}` per line, for the three seam exports
`encodeFrames(xs, ys, ts, frameStarts)`, `decodeMouse(payload, startOffset)` and `testMouse(payload, startOffset)`.
Run it before `record`.

encodeFrames  priming frame + follow-up frames (what one frame leaves in the encoder, the duplicate the next frame
              starts with); one point, all duplicates, a first point at (-1, -1); coordinates below, on and above the
              clamp (-5, 0, 65534, 65535, 70000, Integer.MIN_VALUE and MAX_VALUE) on both axes; the time deltas
              -40 .. 1,000,000 ms; the whole boundary grid of the four schemes (dx and dy -33 .. 128 against dticks 0 ..
              8192, 729 cases); the abs sentinel (-1, 500), (500, -1), (-1, -1) after a point that is not one, and the
              abs pair that packs to Integer.MIN_VALUE without being one; times that wrap a long and a time of -1; ramps
              of 200 points per scheme and mixes that stop at the 246 byte limit, each followed by the frames that
              carry the unconsumed tail until it is drained; empty frames; invalid frame starts and array lengths;
              seeded hand-like trajectories split the way the movement buffer flushes (40 samples, a drag's 8, and
              random sizes, the tail of a short packet kept for the next frame); seeded random frames of every range
decodeMouse   packets the model of the encoder makes (every scheme, mixed, the sentinel), the bit patterns on the
              edge of each scheme, the sentinel and its look-alikes, a total of 0, 1 and 2, headers cut at 0, 1 and 2
              bytes, every scheme and a mixed packet cut at every byte, negative and past the end offsets, an
              offset into the middle of a payload with junk before and after, tilings that overshoot the total, the
              longest packet (a total of 255), and seeded random, valid and mutated bytes
testMouse     valid packets of every scheme and mixed (1 .. 63 samples), too few bytes, every total, avg and remainder
              at its edge, the packet cut short, a first sample larger than the data, a tiling that overshoots by one
              byte, 0, 63 and 64 samples, an empty payload, offsets (negative, in the middle, past the end), and seeded
              valid and near-miss mutated packets
"""

from __future__ import annotations

import json
import random
from pathlib import Path

SEED = 20261213
REPO = Path(__file__).resolve().parents[3]
OUT = REPO / "rust/inputs/mouse-packet.jsonl"

INT_MIN = -(2**31)
INT_MAX = 2**31 - 1
LONG_MIN = -(2**63)
LONG_MAX = 2**63 - 1
MAX_PACKET = 246
SENTINEL = 0x80000000  # Integer.MIN_VALUE as the four bytes of an abs pair

Point = tuple[int, int, int]
Case = tuple[str, list]


def wrap32(value: int) -> int:
    return (value + 2**31) % 2**32 - 2**31


def wrap64(value: int) -> int:
    return (value + 2**63) % 2**64 - 2**63


def jdiv(a: int, b: int) -> int:
    """Java's integer division by a positive number: truncates toward zero."""
    q = abs(a) // b
    return q if a >= 0 else -q


def jrem(a: int, b: int) -> int:
    return a - jdiv(a, b) * b


def signed(data) -> list[int]:
    return [b - 256 if b > 127 else b for b in data]


def be16(v: int) -> list[int]:
    return [(v >> 8) & 255, v & 255]


def be32(v: int) -> list[int]:
    return [(v >> 24) & 255, (v >> 16) & 255, (v >> 8) & 255, v & 255]


# ───────────────────────── a model of the encoder, for where frames split ─────────────────────────


def clamp(v: int) -> int:
    return -1 if v < -1 else 65534 if v > 65534 else v


def abs_pair(x: int, y: int) -> int:
    """What the encoder writes for an absolute position: x | y << 16, or Integer.MIN_VALUE for the viewport exit."""
    return SENTINEL if x == -1 or y == -1 else (x | (y << 16)) & 0xFFFFFFFF


def encode_sample(dx: int, dy: int, dt: int, x: int, y: int) -> tuple[list[int], int]:
    if dt < 8 and -32 <= dx <= 31 and -32 <= dy <= 31:
        return be16(wrap32(wrap32(dt << 12) + (dy + 32) + ((dx + 32) << 6))), 0
    if dt < 32 and -128 <= dx <= 127 and -128 <= dy <= 127:
        return [(dt + 128) & 255] + be16((dy + 128) + ((dx + 128) << 8)), 1
    if dt < 32:
        return [(dt + 192) & 255] + be32(abs_pair(x, y)), 2
    return be16((dt & 8191) + 57344) + be32(abs_pair(x, y)), 3


class Encoder:
    """MousePacketEncoder as Python, only to decide where the next frame starts and to pack decode inputs: what
    the cases record is what Java answers."""

    def __init__(self) -> None:
        self.reset()

    def reset(self) -> None:
        self.x, self.y, self.t = -1, -1, -1

    def encode(self, points: list[Point]):
        out = [0, 0, 0]
        encoded = consumed = total_ms = 0
        stats = [0, 0, 0, 0]
        lx, ly, lt = self.x, self.y, self.t
        for px, py, time in points:
            if len(out) - 3 >= MAX_PACKET:
                break
            x, y = clamp(px), clamp(py)
            if x == lx and y == ly:
                consumed += 1
                continue
            if lt == -1:
                dx, dy, dt = x, y, INT_MAX
            else:
                dx, dy = x - lx, y - ly
                delta_ms = wrap64(time - lt)
                dt = wrap32(jdiv(delta_ms, 20))
                total_ms = wrap32(total_ms + jrem(delta_ms, 20))
            data, scheme = encode_sample(dx, dy, dt, x, y)
            out += data
            stats[scheme] += 1
            consumed += 1
            encoded += 1
            lx, ly, lt = x, y, time
        if encoded == 0:
            return None
        out[0] = (2 + len(out) - 3) & 255
        out[1] = jdiv(total_ms, encoded) & 255
        out[2] = jrem(total_ms, encoded) & 255
        self.x, self.y, self.t = lx, ly, lt
        return out, consumed, stats


def drain(encoder: Encoder, batches: list[list[Point]]) -> list[list[Point]]:
    """The frames the movement buffer would send for batches of new samples: what a packet leaves unconsumed is
    kept and goes first into the next frame, and what is left at the end is flushed until none is."""
    pending: list[Point] = []
    frames: list[list[Point]] = []

    def flush() -> None:
        nonlocal pending
        frames.append(list(pending))
        result = encoder.encode(pending)
        pending = [] if result is None or result[1] >= len(pending) else pending[result[1]:]

    for batch in batches:
        pending = pending + batch
        if pending:
            flush()
    while pending:
        flush()
    return frames


def encode_case(frames: list[list[Point]]) -> Case:
    xs: list[int] = []
    ys: list[int] = []
    ts: list[int] = []
    starts: list[int] = []
    for frame in frames:
        starts.append(len(xs))
        for x, y, t in frame:
            xs.append(x)
            ys.append(y)
            ts.append(t)
    return "encodeFrames", [xs, ys, ts, starts]


def ramp_case(points: list[Point], prime: Point | None = (0, 0, 0)) -> Case:
    """A priming frame, then the points as one frame and the frames that drain what a packet leaves."""
    encoder = Encoder()
    frames = [[prime]] if prime else []
    if prime:
        encoder.encode([prime])
    return encode_case(frames + drain(encoder, [points]))


# ───────────────────────── packing, for decode and test ─────────────────────────


def pack_small(dt: int, ox: int, oy: int) -> list[int]:
    return be16(((dt & 7) << 12) | ((ox & 63) << 6) | (oy & 63))


def pack_medium(dt: int, ox: int, oy: int) -> list[int]:
    return [128 + (dt & 63), ox & 255, oy & 255]


def pack_large(dt: int, packed: int) -> list[int]:
    return [192 + (dt & 31)] + be32(packed)


def pack_xlarge(dt: int, packed: int) -> list[int]:
    return be16(57344 + (dt & 8191)) + be32(packed)


def rand_packed(rng: random.Random) -> int:
    if rng.random() < 0.15:
        return SENTINEL
    return rng.randrange(0, 65535) | (rng.randrange(0, 65535) << 16)


def rand_sample(rng: random.Random, kind: str | None = None) -> list[int]:
    kind = kind or rng.choice("SMLX")
    if kind == "S":
        return pack_small(rng.randrange(8), rng.randrange(64), rng.randrange(64))
    if kind == "M":
        return pack_medium(rng.randrange(64), rng.randrange(256), rng.randrange(256))
    if kind == "L":
        return pack_large(rng.randrange(32), rand_packed(rng))
    return pack_xlarge(rng.randrange(8192), rand_packed(rng))


def size_of(first: int) -> int:
    return 2 if first < 128 else 3 if first < 192 else 5 if first < 224 else 6


def packet(samples: list[list[int]], avg: int = 5, rem: int = 3, total: int | None = None) -> list[int]:
    body = [b for s in samples for b in s]
    return [(2 + len(body)) if total is None else total, avg, rem] + body


def model_test(p: list[int], start: int) -> bool:
    """MousePacketDecoder.test as Python: asserts that what is made as valid is."""
    size = len(p)
    if wrap32(size - start) < 5 or start < 0 or start + 2 >= size:
        return False
    total, avg, rem = p[start], p[start + 1], p[start + 2]
    if total < 2 or total > 248 or avg < 1 or avg > 100 or rem > 20:
        return False
    data_len, pos = total - 2, start + 3
    if size - pos < data_len or (data_len >= 2 and data_len < size_of(p[pos])):
        return False
    read = count = 0
    while read < data_len:
        n = size_of(p[pos + read])
        if read + n > data_len:
            return False
        read += n
        count += 1
    return 1 <= count <= 63


def valid_packet(rng: random.Random, kinds: str | None = None, count: int | None = None) -> list[int]:
    """A packet the test accepts: 1 .. 63 samples that tile at most 246 bytes, avg 1 .. 100, remainder 0 .. 20."""
    while True:
        n = count or rng.choice([1, 1, 2, 3, 4, 5, 8, 10, 20, 40, 63, rng.randrange(1, 64)])
        samples = [rand_sample(rng, rng.choice(kinds) if kinds else None) for _ in range(n)]
        p = packet(samples, rng.randrange(1, 101), rng.randrange(0, 21))
        if model_test(p, 0):
            return p
        if count:
            count = max(1, count - 1)


# ───────────────────────── hand-like trajectories ─────────────────────────


def trajectory(rng: random.Random, n: int, t0: int, width: int = 1920, height: int = 1080) -> list[Point]:
    """A movement the way a hand makes it: cubic curves between waypoints with a tremor, 4 .. 14 ms between
    samples, pauses that repeat a position, now and then a long gap, a jump, or the pointer leaving the window."""
    points: list[Point] = []
    t = t0
    x, y = rng.randrange(width), rng.randrange(height)
    while len(points) < n:
        roll = rng.random()
        if roll < 0.04:
            for _ in range(rng.randrange(1, 4)):
                t += rng.randrange(4, 15)
                points.append((-1, -1, t))
            x, y = rng.randrange(width), rng.randrange(height)
        if roll > 0.96:
            t += rng.randrange(100, 3000)
            x, y = rng.randrange(width), rng.randrange(height)
        tx = min(max(x + rng.randrange(-700, 700), 0), width - 1)
        ty = min(max(y + rng.randrange(-500, 500), 0), height - 1)
        c1 = (x + rng.randrange(-200, 200), y + rng.randrange(-200, 200))
        c2 = (tx + rng.randrange(-200, 200), ty + rng.randrange(-200, 200))
        steps = rng.randrange(6, 40)
        for i in range(1, steps + 1):
            u = i / steps
            a, b, c, d = (1 - u) ** 3, 3 * u * (1 - u) ** 2, 3 * u * u * (1 - u), u**3
            px = round(a * x + b * c1[0] + c * c2[0] + d * tx) + rng.randrange(-1, 2)
            py = round(a * y + b * c1[1] + c * c2[1] + d * ty) + rng.randrange(-1, 2)
            t += rng.randrange(4, 15) if rng.random() < 0.97 else rng.randrange(15, 80)
            points.append((px, py, t))
            if rng.random() < 0.08:
                for _ in range(rng.randrange(1, 6)):
                    t += rng.randrange(4, 15)
                    points.append((px, py, t))
        x, y = tx, ty
    return points[:n]


def split(rng: random.Random, points: list[Point], size: int | None) -> list[list[Point]]:
    """Batches of new samples: a fixed size (the movement buffer flushes at 40), or random sizes."""
    batches, i = [], 0
    while i < len(points):
        step = size or rng.choice([1, 2, 3, 5, 8, 13, 21, 40, 41, 64, 90, 130])
        batches.append(points[i : i + step])
        i += step
    return batches


# ───────────────────────── encodeFrames ─────────────────────────

DX = [-33, -32, 0, 31, 32, -129, -128, 127, 128]
DY = DX
DTICKS = [0, 7, 8, 31, 32, 63, 64, 8191, 8192]
TIME_DELTAS = [-40, -1, 0, 19, 20, 21, 39, 40, 140, 160, 1000, 1260, 1280, 163820, 163840, 1_000_000]
COORDS = [-5, 0, 65534, 65535, 70000, INT_MIN, INT_MAX]


def encode_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []
    t0 = 1_700_000_000_000

    # the boundary grid: a priming frame, then one point at (dx, dy) and dticks ticks (plus the sub-tick part)
    for dx in DX:
        for dy in DY:
            for dticks in DTICKS:
                delta = dticks * 20 + dticks % 20
                cases.append(encode_case([[(1000, 1000, t0)], [(1000 + dx, 1000 + dy, t0 + delta)]]))

    # time deltas, small and large steps, and a first point on the same frame as its follower
    for delta in TIME_DELTAS:
        for step in [(1, 1), (100, -100), (-300, 700), (30000, 5)]:
            cases.append(encode_case([[(500, 500, t0)], [(500 + step[0], 500 + step[1], t0 + delta)]]))
        cases.append(encode_case([[(10, 10, t0), (11, 12, t0 + delta), (400, 300, t0 + 2 * delta)]]))
        cases.append(encode_case([[(10, 10, 5)], [(20, 20, 5 + delta)], [(21, 20, 5 + 2 * delta)]]))

    # coordinates on, below and above the clamp, on both axes, as first points and after a priming frame
    for x in COORDS:
        for y in COORDS:
            cases.append(encode_case([[(x, y, 100)]]))
            cases.append(encode_case([[(7, 9, 100)], [(x, y, 160)]]))
    cases.append(encode_case([[(70000, 5, 100)], [(65534, 5, 120)]]))  # both clamp to the same x: a duplicate
    cases.append(encode_case([[(-5, 5, 100)], [(-1, 5, 120)], [(INT_MIN, 5, 140)]]))
    cases.append(encode_case([[(5, INT_MAX, 100), (5, 65534, 120), (5, 65535, 140), (6, 65534, 160)]]))

    # the first point of a fresh encoder, a duplicate of its (-1, -1), and what follows it
    cases.append(encode_case([[(-1, -1, 100)]]))
    cases.append(encode_case([[(-1, -1, 100), (-1, -1, 120), (-1, -1, 140)]]))
    cases.append(encode_case([[(-1, -1, 100), (5, 5, 120), (-1, -1, 140)]]))
    cases.append(encode_case([[(-1, -1, 100)], [(5, 5, 120)], [(5, 5, 140)], [(6, 5, 160)]]))
    cases.append(encode_case([[(-1, 7, 100)], [(7, -1, 120)], [(-1, -1, 140)]]))
    cases.append(encode_case([[(100, 100, 1000), (-1, -1, 1000 + 20 * 40)]]))
    cases.append(encode_case([[(100, 100, 1000), (-1, 500, 1100)], [(500, -1, 1200)], [(-1, -1, 1300)]]))
    cases.append(encode_case([[(100, 100, 1000), (-1, 500, 1000 + 20 * 40), (500, -1, 3000), (-1, -1, 4000)]]))
    cases.append(encode_case([[(100, 100, 1000), (-1, -1, 1000 + 20 * 50)]]))
    cases.append(encode_case([[(30000, 30000, 1000), (-1, -1, 1020), (30000, 30000, 1040)]]))
    cases.append(encode_case([[(0, 5, 1000), (0, 32768, 1000 + 20 * 40)]]))  # packs to Integer.MIN_VALUE without being the exit
    cases.append(encode_case([[(5, 5, 1000), (0, 32768, 2000), (0, 32768, 3000), (65534, 32768, 4000)]]))

    # a single point, whole frames of duplicates, and what the second frame has in common with the first
    for point in [(0, 0, 0), (1, 1, 1), (65534, 65534, 5), (300, 200, -1), (300, 200, LONG_MAX), (300, 200, LONG_MIN)]:
        cases.append(encode_case([[point]]))
        cases.append(encode_case([[point], [point]]))
        cases.append(encode_case([[point, point, point]]))
        cases.append(encode_case([[point, (point[0] + 1, point[1], wrap64(point[2] + 20)), point], [point]]))
    cases.append(encode_case([[(10, 10, 100), (20, 20, 120)], [(20, 20, 140), (30, 30, 160)], [(30, 30, 180)]]))
    cases.append(encode_case([[(10, 10, 100), (20, 20, 120)], [(20, 20, 140), (20, 20, 150), (20, 20, 160)]]))
    cases.append(encode_case([[(10, 10, 100)], [(20, 20, 120), (20, 20, 125), (21, 20, 130)]]))

    # a time of -1 is the first-ever marker again, and times that wrap a long
    cases.append(encode_case([[(10, 10, -1)], [(20, 20, 100)], [(30, 30, 200)]]))
    cases.append(encode_case([[(10, 10, -1), (20, 20, 100), (30, 30, 200)]]))
    cases.append(encode_case([[(10, 10, 100), (20, 20, -1), (30, 30, 200), (40, 40, 300)]]))
    for first, second in [(LONG_MAX, LONG_MIN), (LONG_MIN, LONG_MAX), (LONG_MAX - 1, -3), (-3, LONG_MAX), (0, LONG_MIN),
                          (LONG_MIN, 0), (LONG_MIN, LONG_MIN + 19), (LONG_MAX, LONG_MAX - 21), (5, 5 + 20 * 2**32 + 7),
                          (5, 5 + 20 * 2**31), (5, 5 + 20 * (2**31 - 1)), (5, 5 + 20 * 2**32), (5, 5 - 20 * 2**31 - 19)]:
        cases.append(encode_case([[(10, 10, first)], [(12, 12, second)]]))
        cases.append(encode_case([[(10, 10, first), (12, 12, second), (14, 14, first)]]))

    # negative sub-tick remainders make a negative avg and remainder byte
    for deltas in [[-1], [-19, -19], [-20, -39, -21], [19, -19], [-1, -1, -1, 5], [-40, 40, -41, 41, 3], [7, 13, 19, 3, 11]]:
        t = 10_000
        points = [(100, 100, t)]
        for i, d in enumerate(deltas):
            t += d
            points.append((101 + i, 100 + (i % 2), t))
        cases.append(encode_case([points]))
        cases.append(encode_case([points[:1], points[1:]]))

    # ramps of 200 points: every scheme to the 246 byte limit and the frames that carry its tail
    for first_frame_primed in (True, False):
        prime = (0, 0, 0) if first_frame_primed else None
        small = [(i % 30, 0, 20 * (i + 1)) for i in range(200)]  # dx 1, 1 tick: 2 bytes
        medium = [(100 if i % 2 else 0, 0, 20 * (i + 1)) for i in range(200)]  # dx 100: 3 bytes
        large = [(1000 if i % 2 else 0, 0, 20 * (i + 1)) for i in range(200)]  # dx 1000, 1 tick: 5 bytes
        xlarge = [(i % 50, 0, 1000 * (i + 1)) for i in range(200)]  # 50 ticks: 6 bytes
        for ramp in (small, medium, large, xlarge):
            cases.append(ramp_case(ramp, prime))
            cases.append(ramp_case(ramp[:124], prime))
            cases.append(ramp_case(ramp[:123], prime))
            cases.append(ramp_case(ramp[:122], prime))
    # what two samples in a row do at 244, 245 and 246 bytes: the limit is tested before a sample, never inside it
    for sizes in [[2] * 122 + [6, 6], [2] * 121 + [3] + [6, 6], [6] * 40 + [5, 6, 6], [6] * 40 + [3, 2, 6], [5] * 49 + [6, 6],
                  [3] * 81 + [2, 6], [3] * 81 + [3, 6], [2] * 122 + [2, 6], [6] * 41 + [2], [6] * 40 + [2, 2, 2, 2]]:
        points, t, x = [], 20, 0
        for n in sizes:
            dt, step = {2: (1, 1), 3: (1, 100), 5: (1, 1000), 6: (50, 1)}[n]
            x = (x + step) % 65000 if n != 3 and n != 5 else (0 if x else step)
            t += dt * 20
            points.append((x, 0, t))
        cases.append(ramp_case(points, (0, 0, 0)))
        cases.append(ramp_case(points, None))
    for _ in range(8):  # duplicates in a long frame count as consumed until the limit, not after it
        points, t = [(0, 0, 0)], 0
        for i in range(260):
            t += 20 if rng.random() < 0.7 else 1000
            points.append(points[-1][:2] + (t,) if rng.random() < 0.25 else (rng.randrange(0, 2000), rng.randrange(0, 2000), t))
        cases.append(ramp_case(points, (3, 3, 3)))

    # seeded hand-like trajectories, split the way the movement buffer flushes
    for i in range(230):
        n = rng.choice([8, 20, 40, 41, 80, 120, 200, 320])
        points = trajectory(rng, n, t0 + rng.randrange(10**6))
        mode = i % 5
        batches = split(rng, points, [40, 8, None, 40, None][mode])
        if mode == 4:
            batches = [[]] + batches + [[]]
        encoder = Encoder()
        frames = drain(encoder, batches)
        cases.append(encode_case(frames))

    # seeded random frames of every range
    pools = [list(range(-3, 6)), [-1, 0, 1, 2, 65533, 65534, 65535, 65536], list(range(-300, 300)),
             [INT_MIN, INT_MIN + 1, -1, 0, 65534, 65535, INT_MAX - 1, INT_MAX], list(range(0, 70000, 997))]
    for i in range(190):
        pool = pools[i % len(pools)]
        n = rng.randrange(1, 30) if i % 7 else rng.randrange(60, 200)
        t, frames_n = rng.choice([0, 10**9, t0, -50, LONG_MAX - 400, LONG_MIN + 50]), rng.randrange(1, 5)
        xs, ys, ts = [], [], []
        for _ in range(n):
            xs.append(rng.choice(pool))
            ys.append(rng.choice(pool))
            t = wrap64(t + rng.choice([0, 1, 19, 20, 21, 40, 160, 1000, 163840, -20, -1, 20_000_000]))
            ts.append(t)
        starts = sorted(rng.randrange(0, n + 1) for _ in range(frames_n))
        starts[0] = 0 if i % 3 else starts[0]
        cases.append(("encodeFrames", [xs, ys, ts, starts]))

    # empty frames and frame starts the seam refuses
    cases += [
        ("encodeFrames", [[], [], [], [0]]),
        ("encodeFrames", [[], [], [], []]),
        ("encodeFrames", [[5], [5], [5], [0, 0]]),
        ("encodeFrames", [[5, 6], [5, 6], [5, 6], [0, 1, 1]]),
        ("encodeFrames", [[5, 6], [5, 6], [5, 6], [0, 2]]),
        ("encodeFrames", [[5, 6], [5, 6], [5, 6], [2]]),
        ("encodeFrames", [[5, 6], [5, 6], [5, 6], [1]]),
        ("encodeFrames", [[5, 6], [5, 6], [5, 6], [0, 1, 2]]),
        ("encodeFrames", [[5, 6], [5, 6], [5, 6], [1, 2]]),
        ("encodeFrames", [[5, 6], [5, 6], [5, 6], [-1, 1]]),
        ("encodeFrames", [[5, 6], [5, 6], [5, 6], [0, 3]]),
        ("encodeFrames", [[5, 6], [5, 6], [5, 6], [1, 0]]),
        ("encodeFrames", [[5, 6], [5, 6], [5, 6], [0, INT_MAX]]),
        ("encodeFrames", [[5, 6], [5, 6], [5, 6], [INT_MIN]]),
        ("encodeFrames", [[5, 6], [5, 6], [5], [0]]),
        ("encodeFrames", [[5, 6], [5], [5, 6], [0]]),
        ("encodeFrames", [[5], [5, 6], [5, 6], [0]]),
        ("encodeFrames", [[], [5], [], [0]]),
        ("encodeFrames", [[5], [], [], [0]]),
        ("encodeFrames", [[5, 6, 7], [5, 6, 7], [5, 6, 7], [0, 1, 1, 2]]),
    ]
    return cases


# ───────────────────────── decodeMouse ─────────────────────────


def decode_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []

    def add(p: list[int], start: int = 0) -> None:
        cases.append(("decodeMouse", [signed(p), start]))

    # packets the encoder's model makes, from hand-like movement and from mixes of every scheme
    t0 = 1_700_000_000_000
    for i in range(90):
        enc = Encoder()
        points = trajectory(rng, rng.choice([2, 5, 12, 30, 60]), t0)
        if i % 2:  # primed: the packet starts with delta samples, not with the first-ever one
            enc.encode(points[:1])
            points = points[1:]
        result = enc.encode(points)
        if result:
            add(result[0])
    for kinds in ["S", "M", "L", "X", "SM", "LX", "SMLX"]:
        for n in (1, 2, 3, 7, 20, 40):
            for _ in range(2):
                add([b for b in valid_packet(rng, kinds, n)])
    for dx, dy, dticks in [(0, 0, 0), (31, 31, 7), (-32, -32, 0), (-33, 0, 0), (32, 0, 0), (0, 0, 8), (127, 127, 31), (-128, -128, 31),
                           (128, 0, 31), (0, -129, 0), (500, 500, 1), (500, 500, 32), (-1000, 7, 64), (0, 0, 8191), (0, 0, 8192)]:
        enc = Encoder()
        enc.encode([(1000, 1000, 0)])
        result = enc.encode([(1000 + dx, 1000 + dy, dticks * 20)])
        if result:
            add(result[0])

    # the edge of every scheme: first byte 0x00, 0x7F, 0x80, 0xBF, 0xC0, 0xDF, 0xE0, 0xFF and the fields at their ends
    for dt in (0, 1, 7):
        for ox in (0, 1, 31, 32, 63):
            for oy in (0, 32, 63):
                add(packet([pack_small(dt, ox, oy)]))
    add(packet([[0x7F, 0xFF]]))
    add(packet([[0x00, 0x00]]))
    for dt in (0, 1, 31, 63):
        for ox, oy in [(0, 0), (128, 128), (255, 255), (0, 255), (255, 0), (127, 129)]:
            add(packet([pack_medium(dt, ox, oy)]))
    add(packet([[0xBF, 0xFF, 0xFF]]))
    for dt in (0, 1, 31):
        for packed in (0, 1, 0x0001FFFF, 0xFFFE0000, 0x7FFFFFFF, 0x80000001, 0xFFFFFFFF, 0xFFFEFFFE, 0x00640064, 0x40000000, SENTINEL):
            add(packet([pack_large(dt, packed)]))
    for dt in (0, 1, 31, 32, 63, 4095, 8190, 8191):
        for packed in (0, 0x0001FFFF, 0xFFFE0000, 0x7FFFFFFF, 0x80000001, 0xFFFFFFFF, 0xFFFEFFFE, SENTINEL):
            add(packet([pack_xlarge(dt, packed)]))
    add(packet([[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]]))
    add(packet([[0xE0, 0x00, 0x00, 0x00, 0x00, 0x00]]))
    add(packet([[0xDF, 0x00, 0x00, 0x00, 0x00]]))
    add(packet([[0xC0, 0xFF, 0xFF, 0xFF, 0xFF]]))
    # the sentinel in the middle of a packet: what follows is relative to (-1, -1)
    add(packet([pack_small(1, 40, 40), pack_large(2, SENTINEL), pack_small(1, 33, 33), pack_xlarge(3, SENTINEL), pack_medium(1, 130, 120)]))

    # headers: totals of 0, 1 and 2, a cut header, a total with no data
    for total in (0, 1, 2):
        add([total, 5, 3])
        add([total, 5, 3, 0x10, 0x41])
        add([total, 0, 0])
    for cut in range(0, 3):
        add([5, 4, 3][:cut])
    for avg, rem in [(0, 0), (1, 20), (100, 21), (101, 255), (255, 255), (255, 0)]:
        add(packet([pack_small(1, 33, 33), pack_medium(2, 130, 130)], avg, rem))

    # every cut of every scheme and of a mixed packet: the read that runs off the end throws
    for sample in (pack_small(3, 40, 20), pack_medium(5, 150, 100), pack_large(7, 0x01F401F4), pack_xlarge(9, 0x01F401F4), pack_xlarge(9, SENTINEL)):
        whole = packet([sample])
        for cut in range(len(whole)):
            add(whole[:cut])
        add(whole + [0, 0, 0])
    mixed = packet([pack_small(1, 40, 40), pack_medium(2, 130, 120), pack_large(3, 0x00640064), pack_xlarge(4, SENTINEL),
                    pack_small(0, 31, 33), pack_xlarge(8191, 0x3FFF3FFF)])
    for cut in range(len(mixed)):
        add(mixed[:cut])
    for lie in (mixed[0] - 3, mixed[0] - 1, mixed[0] + 1, mixed[0] + 2, mixed[0] + 5, 255, 3, 4, 5):
        add([lie] + mixed[1:])
        add([lie] + mixed[1:] + [0x00] * 12)

    # offsets: negative, at and past the end, in the middle with junk before and after
    base = packet([pack_small(1, 40, 40), pack_medium(2, 130, 120), pack_large(3, 0x00640064)])
    for start in (-1, -3, -len(base), INT_MIN, INT_MIN + 1, len(base) - 1, len(base) - 2, len(base), len(base) + 1, INT_MAX, INT_MAX - 1):
        add(base, start)
    for _ in range(40):
        before = [rng.randrange(256) for _ in range(rng.randrange(0, 12))]
        after = [rng.randrange(256) for _ in range(rng.randrange(0, 12))]
        shaped = packet([rand_sample(rng) for _ in range(rng.randrange(1, 8))])
        add(before + shaped + after, len(before))
        add(before + shaped + after, len(before) + rng.choice([-1, 1, 2]))
    add(base + [9, 9, 9, 9, 9], 0)  # trailing bytes are never read

    # tilings that overshoot the total: the decoder reads whole samples until it has read the total or more
    add([5, 1, 1, 0x10, 0x41, 0x10, 0x41, 0x00])
    add([3, 1, 1, 0x10, 0x41, 0x10, 0x41])
    add([4, 1, 1, 0xC0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0])
    add([6, 1, 1, 0xC0, 0x00, 0x64, 0x00, 0x64, 0xE0, 0x00, 0x00, 0x00, 0x00, 0x00])
    add([6, 1, 1, 0xC0, 0x00, 0x64, 0x00, 0x64])

    # the longest packet: a total of 255 (253 data bytes) tiled by 125 small and one medium sample, and what is off by one
    longest = [pack_small(i % 8, i % 64, (i * 7) % 64) for i in range(125)] + [pack_medium(5, 150, 110)]
    add(packet(longest, 4, 2, 255))
    add(packet(longest[:-1] + [pack_xlarge(3, 0x00640064)], 4, 2, 255))
    add(packet(longest, 4, 2, 255)[:-1])
    add(packet(longest, 4, 2, 255)[:-2])
    add(packet(longest, 4, 2, 254))
    add(packet(longest[:-1], 4, 2, 255))
    add(packet([pack_xlarge(i % 8192, rand_packed(rng)) for i in range(42)], 4, 2, 255))
    add(packet([pack_xlarge(i % 8192, rand_packed(rng)) for i in range(42)], 4, 2, 254))
    add(packet([pack_large(i % 32, rand_packed(rng)) for i in range(51)], 4, 2, 255))
    add(packet([pack_large(i % 32, rand_packed(rng)) for i in range(51)] + [[1, 2, 3, 4, 5]], 4, 2, 255))

    # seeded random bytes, valid packets, valid packets with a byte changed, and random offsets
    for _ in range(80):
        add([rng.randrange(256) for _ in range(rng.randrange(0, 40))], rng.choice([0, 0, 0, 1, -1, 2, 5]))
    for _ in range(40):
        add([rng.choice([0, 1, 2, 3, 6, 7, 40, 100, 200, 255])] + [rng.randrange(256) for _ in range(rng.randrange(0, 260))])
    for _ in range(70):
        shaped = packet([rand_sample(rng) for _ in range(rng.randrange(1, 30))], rng.randrange(0, 256), rng.randrange(0, 256))
        add(shaped, rng.choice([0, 0, 0, 0, 1, -2, len(shaped), len(shaped) - 3]))
    for _ in range(110):
        shaped = packet([rand_sample(rng) for _ in range(rng.randrange(1, 40))])
        kind = rng.randrange(6)
        if kind == 0:
            shaped[rng.randrange(len(shaped))] = rng.randrange(256)
        elif kind == 1:
            shaped = shaped[: rng.randrange(len(shaped))]
        elif kind == 2:
            shaped[0] = (shaped[0] + rng.choice([-2, -1, 1, 2, 3, 9])) & 255
        elif kind == 3:
            shaped += [rng.randrange(256) for _ in range(rng.randrange(1, 8))]
        elif kind == 4:
            i = rng.randrange(3, len(shaped))
            shaped[i] = rng.choice([0x00, 0x7F, 0x80, 0xBF, 0xC0, 0xDF, 0xE0, 0xFF])
        else:
            shaped[1:3] = [rng.choice([0, 1, 100, 101, 255]), rng.choice([0, 20, 21, 255])]
        add(shaped)
    return cases


# ───────────────────────── testMouse ─────────────────────────


def test_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []

    def add(p: list[int], start: int = 0) -> None:
        cases.append(("testMouse", [signed(p), start]))

    # valid packets of every scheme and mixed, 1 .. 63 samples (a test that rejects them is a bug in the generator)
    for kinds in ["S", "M", "L", "X", "SM", "LX", "SMLX"]:
        for n in (1, 2, 3, 5, 8, 15, 30, 41, 49, 62, 63):
            for _ in range(2):
                add(valid_packet(rng, kinds, n))
    for n in (1, 2, 62, 63):
        add(packet([pack_small(1, 33, 33)] * n, 7, 5))
    add(packet([pack_medium(1, 130, 130)] * 63, 100, 20))
    add(packet([pack_small(1, 33, 33)] * 50 + [pack_medium(1, 130, 130)] * 10 + [pack_large(1, 0x00640064)] * 3, 1, 0))
    add(packet([pack_xlarge(1, SENTINEL)] * 41, 9, 9))  # 246 bytes: a total of 248
    add(packet([pack_small(0, 32, 32), pack_xlarge(2, 0x00640064)], 1, 0))

    # 0 samples, 63, 64: and 123 small samples, which fill 246 bytes but are too many
    add(packet([]))
    add(packet([pack_small(1, 33, 33)] * 64))
    add(packet([pack_small(1, 33, 33)] * 65))
    add(packet([pack_small(1, 33, 33)] * 123))
    add(packet([pack_medium(1, 130, 130)] * 64))
    add(packet([pack_small(1, 33, 33)] * 63 + [pack_medium(1, 130, 130)]))

    # fewer than 5 bytes, and 5 bytes that hold the header and nothing
    for length in range(0, 7):
        add(packet([pack_small(1, 33, 33)], 5, 3)[:length])
    for start in (-1, 0, 1, 2, 3, 4, 5, 6):
        add([9, 9, 4, 5, 3, 0x10, 0x41, 0x00], start)
        add([4, 5, 3, 0x10, 0x41], start)
    add([2, 5, 3, 0, 0])
    add([3, 5, 3, 0, 0])

    # every total, avg and remainder on its edge, with data that tiles: total of 248 and below hold the tiling
    tiling = {
        0: [], 1: [], 2: [], 3: [pack_small(1, 33, 33)], 4: [pack_small(1, 33, 33)], 5: [pack_small(1, 33, 33)] * 2,
        248: [pack_xlarge(1, 0x00640064)] * 41, 249: [pack_xlarge(1, 0x00640064)] * 40 + [pack_large(1, 0x00640064), pack_small(1, 33, 33)],
        255: [pack_xlarge(1, 0x00640064)] * 41 + [pack_medium(1, 130, 130), pack_small(1, 33, 33), pack_small(1, 33, 33)],
    }
    for total, samples in tiling.items():
        body = [b for s in samples for b in s]
        add([total, 7, 5] + body)
        add([total, 7, 5] + body + [0x10, 0x41, 0x10, 0x41])
        add([total, 7, 5] + body[:-1])
    for avg in (0, 1, 2, 99, 100, 101, 128, 255):
        for rem in (0, 1, 19, 20, 21, 128, 255):
            add(packet([pack_small(1, 33, 33), pack_medium(1, 130, 130)], avg, rem))

    # the packet cut short, a first sample larger than the data, tilings that overshoot by one byte
    whole = packet([pack_small(1, 33, 33), pack_medium(1, 130, 130), pack_large(1, 0x00640064), pack_xlarge(1, 0x00640064)], 8, 4)
    for cut in range(1, 6):
        add(whole[:-cut])
    for first, sizes in [(0x80, 2), (0xC0, 2), (0xC0, 3), (0xC0, 4), (0xE0, 2), (0xE0, 5), (0x80, 3), (0xC0, 5), (0xE0, 6), (0x7F, 2)]:
        add([2 + sizes, 8, 4, first] + [0] * (sizes - 1))
        add([2 + sizes, 8, 4, first] + [0] * (sizes + 6))
    for data_len, samples in [
        (11, [pack_xlarge(1, 1), pack_large(1, 1)]), (12, [pack_xlarge(1, 1), pack_xlarge(1, 1)]), (13, [pack_xlarge(1, 1), pack_xlarge(1, 1)]),
        (5, [pack_small(1, 33, 33), pack_medium(1, 130, 130)]), (4, [pack_small(1, 33, 33), pack_medium(1, 130, 130)]),
        (6, [pack_small(1, 33, 33), pack_large(1, 1)]), (7, [pack_small(1, 33, 33), pack_large(1, 1)]), (3, [pack_small(1, 33, 33), pack_small(1, 33, 33)]),
        (9, [pack_medium(1, 1, 1)] * 3), (8, [pack_medium(1, 1, 1)] * 3), (10, [pack_medium(1, 1, 1)] * 3),
    ]:
        body = [b for s in samples for b in s]
        add([2 + data_len, 8, 4] + body)
        add([2 + data_len, 8, 4] + body + [0x10, 0x41, 0, 0, 0, 0, 0])

    # an empty payload, offsets into the middle and past the end, junk before and after
    add([])
    add([], 1)
    add([], -1)
    good = packet([pack_small(1, 33, 33), pack_medium(2, 130, 130)], 6, 2)
    for start in (-3, -1, 1, len(good) - 4, len(good) - 5, len(good) - 1, len(good), len(good) + 1, INT_MIN, INT_MAX):
        add(good, start)
    for _ in range(40):
        before = [rng.randrange(256) for _ in range(rng.randrange(0, 10))]
        after = [rng.randrange(256) for _ in range(rng.randrange(0, 10))]
        shaped = valid_packet(rng)
        add(before + shaped + after, len(before))
        add(before + shaped + after, len(before) + rng.choice([-1, 1]))
        add(before + shaped + after, 0)
    add(good + [1, 2, 3], 0)

    # seeded valid packets, near misses that change one thing, and random bytes
    for _ in range(130):
        add(valid_packet(rng))
    for _ in range(190):
        shaped = valid_packet(rng)
        kind = rng.randrange(10)
        if kind == 0:
            shaped[0] += rng.choice([-2, -1, 1, 2])
        elif kind == 1:
            shaped[1] = rng.choice([0, 101, 255])
        elif kind == 2:
            shaped[2] = rng.choice([21, 22, 255])
        elif kind == 3:
            shaped = shaped[: rng.randrange(1, len(shaped))]
        elif kind == 4:
            shaped[rng.randrange(3, len(shaped))] = rng.choice([0x00, 0x7F, 0x80, 0xBF, 0xC0, 0xDF, 0xE0, 0xFF])
        elif kind == 5:
            shaped = shaped + [rng.randrange(256) for _ in range(rng.randrange(1, 9))]
        elif kind == 6:
            shaped[0] = rng.choice([0, 1, 2, 3, 248, 249, 255])
        elif kind == 7:
            shaped[rng.randrange(len(shaped))] ^= 1 << rng.randrange(8)
        elif kind == 8:
            shaped.insert(rng.randrange(3, len(shaped) + 1), rng.randrange(256))
        else:
            del shaped[rng.randrange(3, len(shaped))]
        shaped[0] &= 255
        add(shaped)
    for _ in range(50):
        add([rng.randrange(256) for _ in range(rng.randrange(0, 30))], rng.choice([0, 0, 0, 1, -1]))
    return cases


def main() -> None:
    rng = random.Random(SEED)
    cases = encode_cases(rng) + decode_cases(rng) + test_cases(rng)
    OUT.parent.mkdir(parents=True, exist_ok=True)
    with OUT.open("w", encoding="utf-8", newline="\n") as fh:
        for fn, args in cases:
            fh.write(json.dumps({"fn": fn, "args": args}, separators=(",", ":")) + "\n")
    counts: dict[str, int] = {}
    for fn, _ in cases:
        counts[fn] = counts.get(fn, 0) + 1
    print(f"Wrote {len(cases)} cases to {OUT}: " + ", ".join(f"{fn} {n}" for fn, n in counts.items()))


if __name__ == "__main__":
    main()

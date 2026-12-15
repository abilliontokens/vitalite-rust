#!/usr/bin/env python3
"""Deterministic input generator for the `frame-stats` unit (FrameStatsSeam).

Covers (`FrameStats.frameTimes`): window lengths 0, 1, 2, 3, 100, 101 and 1,000 and two of
65,536 (the ring capacity); equal stamps (the slowest sum is 0, so onePercentLowFps rounds
an infinity); decreasing and non-monotonic stamps; `now` before, inside and after the last
second, on the exact one-second boundary, and far enough away for `now - stamp` to wrap;
intervals and sums that wrap around Long.MAX_VALUE; the onePercent boundaries at interval
counts 99, 100, 101, 199, 200 and 201; and seeded random walks.
"""

from __future__ import annotations

import json
import math
import random
import struct
from pathlib import Path

LONG_MIN = -(2**63)
LONG_MAX = 2**63 - 1
SECOND = 1_000_000_000
STEP = 16_666_666  # ~60 fps, in nanoseconds


def wrap(value: int) -> int:
    """Wrap to a signed 64-bit long, as Java arithmetic does."""
    return (value + 2**63) % 2**64 - 2**63


def java_round(value: float) -> float:
    """`round(v) = Math.round(v * 100) / 100.0` with JDK 11's `Math.round(double)`."""
    scaled = value * 100.0
    if math.isnan(scaled):
        rounded = 0
    elif scaled >= 9223372036854775808.0:
        rounded = LONG_MAX
    elif scaled <= -9223372036854775808.0:
        rounded = LONG_MIN
    else:
        whole = int(scaled)  # truncates toward zero, as Java's cast does
        fraction = scaled - whole
        if fraction >= 0.5:
            rounded = wrap(whole + 1)
        elif fraction < -0.5:
            rounded = wrap(whole - 1)
        else:
            rounded = whole
    return float(rounded) / 100.0


def mirror(window: list[int], now: int) -> list[float]:
    """`FrameStats.frameTimes` recomputed in Python floats (same IEEE doubles)."""
    count = 0
    for stamp in reversed(window):
        if wrap(now - stamp) <= SECOND:
            count += 1
        else:
            break
    result = [float(count)]
    if len(window) < 2:
        return result
    intervals = [wrap(window[i] - window[i - 1]) for i in range(1, len(window))]
    total = 0
    for interval in intervals:
        total = wrap(total + interval)
    intervals.sort()
    one_percent = max(1, len(intervals) // 100)
    slowest = 0
    for interval in intervals[len(intervals) - one_percent:]:
        slowest = wrap(slowest + interval)

    def percentile(fraction: float) -> float:
        index = min(len(intervals) - 1, int(java_round_raw(fraction * (len(intervals) - 1))))
        return java_round(intervals[index] / 1e6)

    result.append(java_round(total / 1e6 / len(intervals)))
    for fraction in (0.50, 0.90, 0.95, 0.99):
        result.append(percentile(fraction))
    result.append(java_round(intervals[-1] / 1e6))
    numerator = float(one_percent) * 1e9
    quotient = math.inf if slowest == 0 else numerator / float(slowest)
    result.append(java_round(quotient))
    return result


def java_round_raw(value: float) -> int:
    """JDK 11 `Math.round(double)` as an integer (validated against the real JDK)."""
    if math.isnan(value):
        return 0
    if value >= 9223372036854775808.0:
        return LONG_MAX
    if value <= -9223372036854775808.0:
        return LONG_MIN
    whole = int(value)
    fraction = value - whole
    if fraction >= 0.5:
        return wrap(whole + 1)
    if fraction < -0.5:
        return wrap(whole - 1)
    return whole


def bits(values: list[float]) -> list[int]:
    return [struct.unpack("<q", struct.pack("<d", value))[0] for value in values]


def self_check() -> None:
    # Hand-computed: intervals 1ms and 2ms, both stamps inside the last second.
    assert mirror([0, 1_000_000, 3_000_000], 3_000_000) == [3.0, 1.5, 2.0, 2.0, 2.0, 2.0, 2.0, 500.0]
    # Equal stamps: slowest is 0, so onePercentLowFps is round(+infinity).
    assert mirror([5, 5], 5) == [2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 9223372036854775808.0 / 100.0]
    assert mirror([], 0) == [0.0]
    assert mirror([100], 100 + SECOND) == [1.0]
    assert mirror([100], 100 + SECOND + 1) == [0.0]
    # now - stamp wraps: LONG_MIN - LONG_MAX wraps to 1, inside the last second.
    assert mirror([LONG_MAX], LONG_MIN) == [1.0]


def hand_cases() -> list[tuple[list[int], int]]:
    cases: list[tuple[list[int], int]] = [
        ([], 0),
        ([], LONG_MAX),
        ([], LONG_MIN),
        ([100], 0),
        ([100], 100),
        ([100], 100 + SECOND),
        ([100], 100 + SECOND + 1),
        ([100], LONG_MIN),
        ([LONG_MAX], LONG_MIN),
        ([LONG_MIN], LONG_MAX),
        ([0, STEP], STEP),
        ([0, STEP], 0),
        ([0, STEP], STEP + SECOND),
        ([0, STEP], STEP + SECOND + 1),
        ([500, 500], 500),
        ([1000, 0], 1000),
        ([0, 1_000_000, 3_000_000], 3_000_000),
        ([0, 1_000_000, 3_000_000], 3_000_000 + SECOND),
        # One stamp old, one new, one newer still: the scan stops at the old one.
        ([0, 5 * SECOND, 5 * SECOND + 5], 5 * SECOND + 5),
        ([5 * SECOND + 5, 0, 5 * SECOND], 5 * SECOND + 5),
        # All stamps equal, long window: every interval is 0.
        ([42] * 100, 42),
        ([42] * 100, 42 + SECOND),
        # Strictly decreasing stamps: every interval is negative.
        ([1000 - i for i in range(50)], 1000),
        ([10**12 - i * STEP for i in range(100)], 10**12),
        # Stamps wrapping past Long.MAX_VALUE: small positive intervals.
        ([LONG_MAX - 100, LONG_MIN + 50, LONG_MIN + 100, LONG_MIN + 150], LONG_MIN + 150),
        ([LONG_MAX - 5, LONG_MAX, LONG_MIN, LONG_MIN + 5], LONG_MIN + 5),
        # Enormous intervals and wrapping sums.
        ([0, LONG_MAX], LONG_MAX),
        ([0, 10**15, 2 * 10**15], 2 * 10**15),
        ([LONG_MIN, LONG_MAX], LONG_MAX),
        ([0, LONG_MAX - 10, 20, LONG_MAX - 20, 40], 40),
        ([LONG_MAX, LONG_MAX - 1, LONG_MAX - 2, LONG_MAX - 3], LONG_MAX),
        ([-LONG_MAX, 0, LONG_MAX], LONG_MAX),
    ]
    # Lengths 100, 101 and 1,000 at a steady cadence, with `now` in each position.
    for length in (2, 3, 100, 101, 1000):
        window = [i * STEP for i in range(length)]
        for now in (0, window[-1] // 2, window[-1], window[-1] + SECOND, window[-1] + SECOND + 1, window[-1] + 5 * SECOND):
            cases.append((window, now))
    # onePercent boundaries: distinct increasing intervals, counts 99..201.
    for count in (1, 2, 99, 100, 101, 199, 200, 201, 999):
        window = [0]
        for i in range(count):
            window.append(window[-1] + (i + 1) * 1_000_003)
        cases.append((window, window[-1]))
        cases.append((window, window[-1] + SECOND + 1))
    # The ring capacity, twice: steady cadence and jittered cadence.
    steady = [i * STEP for i in range(65536)]
    cases.append((steady, steady[-1]))
    rng = random.Random(7)
    jittered = [10**12]
    for _ in range(65535):
        jittered.append(jittered[-1] + rng.randint(0, 33_333_332))
    cases.append((jittered, jittered[-1] + SECOND // 2))
    return cases


def random_cases(rng: random.Random) -> list[tuple[list[int], int]]:
    cases: list[tuple[list[int], int]] = []
    for _ in range(80):
        length = rng.choice([0, 1, 2, 3, 4, 17, 63, 100, 101, 250, 300])
        start = rng.choice([0, -10**12, 10**12, LONG_MIN + 10**6, LONG_MAX - 10**9])
        window = [wrap(start)]
        for _ in range(length - 1):
            kind = rng.randrange(5)
            if kind == 0:
                step = rng.randint(0, 33_333_332)
            elif kind == 1:
                step = rng.randint(-1_000_000, 50_000_000)
            elif kind == 2:
                step = rng.choice([0, 1, -1])
            elif kind == 3:
                step = rng.randint(-10**15, 10**15)
            else:
                step = rng.getrandbits(63) * rng.choice([1, -1])
            window.append(wrap(window[-1] + step))
        if not window:
            window = []
        pick = rng.randrange(5)
        if not window:
            now = rng.choice([0, LONG_MAX, LONG_MIN])
        elif pick == 0:
            now = window[-1]
        elif pick == 1:
            now = wrap(window[-1] + rng.randint(0, 2 * SECOND))
        elif pick == 2:
            now = wrap(window[0] - rng.randint(0, 2 * SECOND))
        elif pick == 3:
            now = rng.choice([0, LONG_MAX, LONG_MIN, window[len(window) // 2]])
        else:
            now = wrap(window[-1] + rng.choice([SECOND - 1, SECOND, SECOND + 1]))
        cases.append((window, now))
    return cases


def dedupe(cases: list[tuple[list[int], int]]) -> list[tuple[list[int], int]]:
    seen: set[tuple[tuple[int, ...], int]] = set()
    out: list[tuple[list[int], int]] = []
    for window, now in cases:
        key = (tuple(window), now)
        if key not in seen:
            seen.add(key)
            out.append((window, now))
    return out


def main() -> None:
    self_check()
    repo_root = Path(__file__).resolve().parents[3]
    out_path = repo_root / "rust" / "inputs" / "frame-stats.jsonl"
    out_path.parent.mkdir(parents=True, exist_ok=True)

    rng = random.Random(20261212)
    cases = dedupe(hand_cases() + random_cases(rng))
    assert len(cases) >= 40, len(cases)
    for window, now in cases:
        assert all(LONG_MIN <= value <= LONG_MAX for value in window)
        assert LONG_MIN <= now <= LONG_MAX
        mirror(window, now)  # the mirror must not raise on any generated case
    with out_path.open("w", encoding="utf-8", newline="\n") as fh:
        for window, now in cases:
            fh.write(json.dumps({"fn": "frameTimes", "args": [window, now]}) + "\n")
    print(f"frameTimes: {len(cases)} cases")
    print(f"Wrote {len(cases)} cases to {out_path} ({out_path.stat().st_size} bytes)")


if __name__ == "__main__":
    main()

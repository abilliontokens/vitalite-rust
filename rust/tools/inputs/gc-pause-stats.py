#!/usr/bin/env python3
"""Deterministic input generator for the `gc-pause-stats` unit (GcStatsSeam).

Covers (`GCPauseAnalyzer.statisticsOf`): the empty array, a single pause, ties for the
longest pause (the first index wins), unsorted input, a wrapping total (i64 overflow in
both directions), truncating division of a negative total, negative durations, and the
percentile boundaries at lengths 1, 19, 20, 21, 99, 100 and 101, plus seeded random
arrays in several value ranges.
"""

from __future__ import annotations

import json
import math
import random
from pathlib import Path

LONG_MIN = -(2**63)
LONG_MAX = 2**63 - 1


def wrap(value: int) -> int:
    """Wrap to a signed 64-bit long, as Java arithmetic does."""
    return (value + 2**63) % 2**64 - 2**63


def mirror(durations: list[int]) -> list[int]:
    """The Java kernel recomputed in Python floats (same IEEE doubles)."""
    if not durations:
        return [0, 0, 0, 0, 0, -1]
    total = 0
    longest_index = 0
    for index, value in enumerate(durations):
        total = wrap(total + value)
        if value > durations[longest_index]:
            longest_index = index
    ordered = sorted(durations)

    def percentile(fraction: float) -> int:
        index = math.ceil(fraction * len(ordered)) - 1
        return ordered[max(0, min(index, len(ordered) - 1))]

    # Java long division truncates toward zero; lengths are positive here.
    average = abs(total) // len(durations)
    if total < 0:
        average = -average
    return [len(durations), total, average, percentile(0.95), percentile(0.99), longest_index]


def self_check() -> None:
    assert mirror([]) == [0, 0, 0, 0, 0, -1]
    assert mirror([7]) == [1, 7, 7, 7, 7, 0]
    assert mirror([1, 9, 9, 5]) == [4, 24, 6, 9, 9, 1]
    assert mirror([LONG_MAX, 1]) == [2, LONG_MIN, LONG_MIN // 2, LONG_MAX, LONG_MAX, 0]
    assert mirror([-5, 0]) == [2, -5, -2, 0, 0, 1]
    assert mirror(list(range(20)))[3] == 18  # ceil(0.95 * 20) - 1 = 18
    assert mirror(list(range(100))) == [100, 4950, 49, 94, 98, 99]


def hand_cases() -> list[list[int]]:
    cases: list[list[int]] = [
        [],
        [0],
        [7],
        [-1],
        [LONG_MAX],
        [LONG_MIN],
        [3, 1, 2],
        [1, 2, 3, 4, 5],
        [5, 4, 3, 2, 1],
        # Ties for the longest pause: the first index wins.
        [1, 9, 9, 5],
        [9, 1, 9],
        [7, 7, 7],
        [1, 2, 9, 9, 9, 3],
        # Wrapping totals.
        [LONG_MAX, 1],
        [LONG_MAX, LONG_MAX],
        [LONG_MAX, LONG_MAX, LONG_MAX],
        [LONG_MIN, -1],
        [LONG_MIN, LONG_MIN],
        [LONG_MIN, LONG_MAX],
        [LONG_MAX, LONG_MIN, 5],
        [2**62, 2**62, 2**62, 2**62],
        # Negatives and truncating averages.
        [-5, -1, -9],
        [-10, 3, -2, 8],
        [-5, 0],
        [5, 0],
        [-1, 0],
        [1, 0],
        [-7, 7],
        [0, 0, 0, 0],
        # Realistic pause durations, duplicated values.
        [12, 12, 3, 250, 250, 41, 3, 900, 12],
        [500, 0, 500, 0, 500],
    ]
    # Percentile boundaries: every length the ceil formula straddles, in three orders.
    for length in list(range(0, 26)) + [99, 100, 101, 199, 200, 201]:
        cases.append(list(range(length)))
        cases.append(list(range(length - 1, -1, -1)))
        cases.append([index * 10 for index in range(length)])
        cases.append([(index * 37) % 101 for index in range(length)])
    return cases


def random_cases(rng: random.Random) -> list[list[int]]:
    cases: list[list[int]] = []
    for _ in range(70):
        length = rng.choice([0, 1, 2, 3, 5, 17, 20, 50, 100, 250, 300])
        kind = rng.randrange(4)
        if kind == 0:
            values = [rng.randint(0, 10) for _ in range(length)]
        elif kind == 1:
            values = [rng.randint(0, 5000) for _ in range(length)]
        elif kind == 2:
            values = [rng.randint(-10**6, 10**6) for _ in range(length)]
        else:
            values = [rng.getrandbits(64) - 2**63 for _ in range(length)]
        cases.append(values)
    # One long array, many duplicate pauses.
    cases.append([rng.choice([0, 1, 2, 3, 500]) for _ in range(1000)])
    cases.append([rng.randint(0, 2**62) for _ in range(999)])
    return cases


def dedupe(cases: list[list[int]]) -> list[list[int]]:
    seen: set[tuple[int, ...]] = set()
    out: list[list[int]] = []
    for case in cases:
        key = tuple(case)
        if key not in seen:
            seen.add(key)
            out.append(case)
    return out


def main() -> None:
    self_check()
    repo_root = Path(__file__).resolve().parents[3]
    out_path = repo_root / "rust" / "inputs" / "gc-pause-stats.jsonl"
    out_path.parent.mkdir(parents=True, exist_ok=True)

    rng = random.Random(20261212)
    cases = dedupe(hand_cases() + random_cases(rng))
    assert len(cases) >= 40, len(cases)
    for case in cases:
        assert all(LONG_MIN <= value <= LONG_MAX for value in case)
        mirror(case)  # the mirror must not raise on any generated case
    with out_path.open("w", encoding="utf-8", newline="\n") as fh:
        for durations in cases:
            fh.write(json.dumps({"fn": "statsScenario", "args": [durations]}) + "\n")
    print(f"statsScenario: {len(cases)} cases")
    print(f"Wrote {len(cases)} cases to {out_path}")


if __name__ == "__main__":
    main()

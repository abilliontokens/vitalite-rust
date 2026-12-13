#!/usr/bin/env python3
"""Deterministic input generator for the `log-tee` unit (LogTeeSeam).

Writes rust/inputs/log-tee.jsonl, one `{"fn": ..., "args": [...]}` per line, for the three
exports `fileName(long, int)`, `timestamp(long)` and `rotateNeeded(long, long, long)`.

All instants are built with a private proleptic-Gregorian day count (checked against `datetime`
where that supports the year), so the file does not depend on the host's time zone or locale.
"""

from __future__ import annotations

import datetime
import json
import random
from pathlib import Path

MAX_FILE_SIZE = 10 * 1024 * 1024
LONG_MIN = -(2**63)
LONG_MAX = 2**63 - 1
INT_MIN = -(2**31)
INT_MAX = 2**31 - 1
DAY_MS = 86_400_000


def days_from_civil(y: int, m: int, d: int) -> int:
    """Days since 1970-01-01 of the proleptic Gregorian date (Hinnant)."""
    y -= m <= 2
    era = y // 400
    yoe = y - era * 400
    doy = (153 * (m + (-3 if m > 2 else 9)) + 2) // 5 + d - 1
    doe = yoe * 365 + yoe // 4 - yoe // 100 + doy
    return era * 146097 + doe - 719468


def is_leap(y: int) -> bool:
    return y % 4 == 0 and (y % 100 != 0 or y % 400 == 0)


def days_in_month(y: int, m: int) -> int:
    if m == 2:
        return 29 if is_leap(y) else 28
    return 30 if m in (4, 6, 9, 11) else 31


def ms(y: int, mo: int, d: int, h: int = 0, mi: int = 0, s: int = 0, milli: int = 0) -> int:
    """Epoch milliseconds (UTC) of a civil date and time."""
    return (
        days_from_civil(y, mo, d) * DAY_MS
        + h * 3_600_000
        + mi * 60_000
        + s * 1000
        + milli
    )


def self_check() -> None:
    epoch = datetime.date(1970, 1, 1).toordinal()
    for y in (1, 4, 100, 400, 1600, 1900, 1969, 1970, 2000, 2024, 2025, 2100, 2500, 9999):
        for m in range(1, 13):
            for d in (1, days_in_month(y, m)):
                assert days_from_civil(y, m, d) == datetime.date(y, m, d).toordinal() - epoch
    assert ms(1970, 1, 1) == 0
    assert ms(1969, 12, 31, 23, 59, 59, 999) == -1


# Calendar and clock edges. Every entry is epoch milliseconds.
EDGE_INSTANTS: list[int] = [
    # epoch and its neighbourhood, including negative sub-second values
    0,
    1,
    500,
    999,
    1000,
    1001,
    59_999,
    60_000,
    3_599_999,
    3_600_000,
    86_399_999,
    86_400_000,
    86_400_001,
    -1,
    -2,
    -500,
    -999,
    -1000,
    -1001,
    -86_399_999,
    -86_400_000,
    -86_400_001,
    ms(1969, 12, 31, 23, 59, 59, 999),
    ms(1969, 12, 31, 23, 59, 59, 0),
    ms(1969, 12, 31, 23, 59, 58, 999),
    ms(1969, 12, 31, 12, 0, 0, 0),
    ms(1969, 12, 31, 0, 0, 0, 0),
    ms(1969, 12, 30, 23, 59, 59, 999),
    ms(1969, 1, 1),
    ms(1900, 1, 1),
    # leap day 2024 and the days around it
    ms(2024, 2, 28, 23, 59, 59, 999),
    ms(2024, 2, 29, 0, 0, 0, 0),
    ms(2024, 2, 29, 12, 34, 56, 789),
    ms(2024, 2, 29, 23, 59, 59, 999),
    ms(2024, 3, 1, 0, 0, 0, 0),
    # non-leap 2025
    ms(2025, 2, 28, 0, 0, 0, 0),
    ms(2025, 2, 28, 23, 59, 59, 999),
    ms(2025, 3, 1, 0, 0, 0, 0),
    ms(2025, 3, 1, 0, 0, 0, 1),
    # century non-leap 2100 and 1900 (negative epoch)
    ms(2100, 2, 28, 0, 0, 0, 0),
    ms(2100, 2, 28, 23, 59, 59, 999),
    ms(2100, 3, 1, 0, 0, 0, 0),
    ms(1900, 2, 28, 23, 59, 59, 999),
    ms(1900, 3, 1, 0, 0, 0, 0),
    # 400-year leap 2000 and 1600
    ms(2000, 2, 28, 23, 59, 59, 999),
    ms(2000, 2, 29, 0, 0, 0, 0),
    ms(2000, 2, 29, 23, 59, 59, 999),
    ms(2000, 3, 1, 0, 0, 0, 0),
    ms(1600, 2, 29, 12, 0, 0, 0),
    ms(2400, 2, 29, 12, 0, 0, 0),
    ms(2200, 3, 1, 0, 0, 0, 0),
    ms(2300, 2, 28, 23, 59, 59, 999),
    # year boundaries
    ms(1970, 12, 31, 23, 59, 59, 999),
    ms(1971, 1, 1, 0, 0, 0, 0),
    ms(1972, 2, 29, 0, 0, 0, 0),
    ms(1972, 12, 31, 23, 59, 59, 999),
    ms(1973, 1, 1, 0, 0, 0, 0),
    ms(1999, 12, 31, 23, 59, 59, 999),
    ms(2000, 1, 1, 0, 0, 0, 0),
    ms(2023, 12, 31, 23, 59, 59, 999),
    ms(2024, 1, 1, 0, 0, 0, 0),
    ms(2024, 12, 31, 23, 59, 59, 999),
    ms(2025, 1, 1, 0, 0, 0, 0),
    ms(2099, 12, 31, 23, 59, 59, 999),
    ms(2100, 1, 1, 0, 0, 0, 0),
    ms(2499, 12, 31, 23, 59, 59, 999),
    ms(2500, 1, 1, 0, 0, 0, 0),
    ms(2500, 12, 31, 23, 59, 59, 999),
    # month ends
    ms(2024, 1, 31, 23, 59, 59, 999),
    ms(2024, 2, 1, 0, 0, 0, 0),
    ms(2024, 4, 30, 23, 59, 59, 999),
    ms(2024, 5, 1, 0, 0, 0, 0),
    ms(2024, 10, 31, 23, 59, 59, 999),
    ms(2024, 11, 1, 0, 0, 0, 0),
    ms(2024, 12, 1, 0, 0, 0, 0),
    # times of day
    ms(2024, 6, 15, 0, 0, 0, 0),
    ms(2024, 6, 15, 0, 0, 0, 1),
    ms(2024, 6, 15, 0, 0, 1, 0),
    ms(2024, 6, 15, 0, 59, 59, 999),
    ms(2024, 6, 15, 1, 0, 0, 0),
    ms(2024, 6, 15, 9, 5, 7, 3),
    ms(2024, 6, 15, 12, 0, 0, 0),
    ms(2024, 6, 15, 12, 0, 0, 1),
    ms(2024, 6, 15, 12, 0, 0, 500),
    ms(2024, 6, 15, 12, 0, 0, 999),
    ms(2024, 6, 15, 12, 0, 59, 999),
    ms(2024, 6, 15, 12, 59, 0, 0),
    ms(2024, 6, 15, 23, 0, 0, 0),
    ms(2024, 6, 15, 23, 59, 59, 0),
    ms(2024, 6, 15, 23, 59, 59, 1),
    ms(2024, 6, 15, 23, 59, 59, 500),
    ms(2024, 6, 15, 23, 59, 59, 999),
    # negative-epoch times of day (floor toward -infinity)
    ms(1969, 7, 20, 20, 17, 40, 1),
    ms(1969, 7, 20, 20, 17, 40, 500),
    ms(1969, 7, 20, 20, 17, 40, 999),
    ms(1969, 12, 31, 23, 59, 59, 1),
    ms(1969, 12, 31, 0, 0, 0, 1),
    ms(1969, 12, 31, 0, 0, 0, 999),
    # int32 / int64 seconds landmarks
    ms(2038, 1, 19, 3, 14, 7, 0),
    ms(2038, 1, 19, 3, 14, 7, 999),
    ms(2038, 1, 19, 3, 14, 8, 0),
    ms(2106, 2, 7, 6, 28, 15, 0),
    ms(2106, 2, 7, 6, 28, 16, 0),
    1_700_000_000_000,
    4_102_444_800_000,
    # years whose 4-digit pattern letter `yyyy` (year-of-era) differs from the ISO year
    ms(1, 1, 1, 0, 0, 0, 0),
    ms(0, 12, 31, 23, 59, 59, 999),
    ms(0, 2, 29, 0, 0, 0, 0),
    ms(0, 1, 1, 0, 0, 0, 0),
    ms(-1, 12, 31, 23, 59, 59, 999),
    ms(-4, 2, 29, 6, 30, 0, 0),
    ms(-99, 7, 4, 0, 0, 0, 0),
    ms(-1000, 5, 17, 13, 45, 30, 250),
    # more than four year digits: `yyyy` prints an explicit sign
    ms(9999, 12, 31, 23, 59, 59, 999),
    ms(10000, 1, 1, 0, 0, 0, 0),
    ms(12345, 6, 7, 8, 9, 10, 11),
    ms(-10000, 1, 1, 0, 0, 0, 0),
    # far values
    10**15,
    -(10**15),
    10**17,
    -(10**17),
    2**53,
    -(2**53),
    LONG_MAX,
    LONG_MIN,
    LONG_MAX - 1,
    LONG_MIN + 1,
]

ROTATIONS: list[int] = [
    0,
    1,
    2,
    3,
    9,
    10,
    11,
    99,
    100,
    12345,
    INT_MAX,
    -1,
    -2,
    -5,
    -100,
    INT_MIN,
]

FILE_DATES: list[int] = [
    0,
    -1,
    ms(1969, 12, 31, 0, 0, 0, 0),
    ms(1969, 12, 31, 23, 59, 59, 999),
    ms(2024, 2, 29, 0, 0, 0, 0),
    ms(2024, 2, 29, 23, 59, 59, 999),
    ms(2025, 2, 28, 12, 0, 0, 0),
    ms(2025, 3, 1, 0, 0, 0, 0),
    ms(2100, 2, 28, 23, 59, 59, 999),
    ms(2100, 3, 1, 0, 0, 0, 0),
    ms(2000, 2, 29, 12, 0, 0, 0),
    ms(1999, 12, 31, 23, 59, 59, 999),
    ms(2000, 1, 1, 0, 0, 0, 0),
    ms(2500, 12, 31, 23, 59, 59, 999),
]


def random_instant(rng: random.Random, lo_year: int = 1970, hi_year: int = 2500) -> int:
    y = rng.randint(lo_year, hi_year)
    m = rng.randint(1, 12)
    d = rng.randint(1, days_in_month(y, m))
    return ms(y, m, d, rng.randint(0, 23), rng.randint(0, 59), rng.randint(0, 59), rng.randint(0, 999))


def file_name_cases(rng: random.Random) -> list[list[int]]:
    cases: list[list[int]] = []
    # every calendar date with the rotations that matter (none, 1, 2, 10, negative)
    for epoch in FILE_DATES:
        for rotation in (0, 1, 2, 10, -1, -5):
            cases.append([epoch, rotation])
    # every edge instant with rotation 0 and 1
    for epoch in EDGE_INSTANTS:
        cases.append([epoch, 0])
        cases.append([epoch, 1])
    # all rotations on two dates
    for epoch in (ms(2024, 2, 29), ms(1969, 12, 31, 23, 59, 59, 999)):
        for rotation in ROTATIONS:
            cases.append([epoch, rotation])
    # random normal dates
    for _ in range(80):
        cases.append([random_instant(rng), rng.choice(ROTATIONS + [rng.randint(0, 50), rng.randint(-50, -1)])])
    for _ in range(20):
        cases.append([random_instant(rng, 1800, 1969), rng.choice(ROTATIONS)])
    return dedupe(cases)


def timestamp_cases(rng: random.Random) -> list[list[int]]:
    cases: list[list[int]] = [[epoch] for epoch in EDGE_INSTANTS]
    for _ in range(100):
        cases.append([random_instant(rng)])
    for _ in range(30):
        cases.append([random_instant(rng, 1800, 1969)])
    # sub-second sweeps around a full second on both sides of the epoch
    for base in (ms(2024, 6, 15, 12, 0, 0), ms(1969, 12, 31, 23, 59, 58)):
        for milli in (0, 1, 9, 10, 99, 100, 500, 998, 999):
            cases.append([base + milli])
    for milli in range(-12, 13):
        cases.append([milli])
    return dedupe(cases)


def rotate_cases(rng: random.Random) -> list[list[int]]:
    cases: list[list[int]] = []
    same_day = ms(2024, 6, 15, 12, 0, 0, 0)
    sizes = [
        0,
        1,
        1023,
        MAX_FILE_SIZE - 2,
        MAX_FILE_SIZE - 1,
        MAX_FILE_SIZE,
        MAX_FILE_SIZE + 1,
        MAX_FILE_SIZE + 2,
        2 * MAX_FILE_SIZE,
        INT_MAX,
        2**32,
        LONG_MAX,
        -1,
        -MAX_FILE_SIZE,
        -(MAX_FILE_SIZE + 1),
        INT_MIN,
        LONG_MIN,
    ]
    # size thresholds on the same day (never rotates until strictly above 10 MiB)
    for size in sizes:
        cases.append([size, same_day, same_day])
        cases.append([size, same_day, same_day + 1])
    # size thresholds at the very start and the very end of one day
    day_start = ms(2024, 6, 15)
    day_end = ms(2024, 6, 15, 23, 59, 59, 999)
    for size in (0, MAX_FILE_SIZE, MAX_FILE_SIZE + 1):
        cases.append([size, day_start, day_end])
        cases.append([size, day_end, day_start])
        cases.append([size, day_start, day_start])
        cases.append([size, day_end, day_end])
    # forward day changes (always reset the index, whatever the size)
    forward = [
        (ms(2024, 6, 15, 23, 59, 59, 999), ms(2024, 6, 16, 0, 0, 0, 0)),
        (ms(2024, 6, 15, 23, 59, 59, 999), ms(2024, 6, 16, 0, 0, 0, 1)),
        (ms(2024, 6, 15, 0, 0, 0, 0), ms(2024, 6, 16, 0, 0, 0, 0)),
        (ms(2024, 2, 28, 23, 59, 59, 999), ms(2024, 2, 29, 0, 0, 0, 0)),
        (ms(2024, 2, 29, 23, 59, 59, 999), ms(2024, 3, 1, 0, 0, 0, 0)),
        (ms(2025, 2, 28, 23, 59, 59, 999), ms(2025, 3, 1, 0, 0, 0, 0)),
        (ms(2100, 2, 28, 23, 59, 59, 999), ms(2100, 3, 1, 0, 0, 0, 0)),
        (ms(2000, 2, 28, 23, 59, 59, 999), ms(2000, 2, 29, 0, 0, 0, 0)),
        (ms(2000, 2, 29, 23, 59, 59, 999), ms(2000, 3, 1, 0, 0, 0, 0)),
        (ms(1999, 12, 31, 23, 59, 59, 999), ms(2000, 1, 1, 0, 0, 0, 0)),
        (ms(2023, 12, 31, 23, 59, 59, 999), ms(2024, 1, 1, 0, 0, 0, 0)),
        (ms(2499, 12, 31, 23, 59, 59, 999), ms(2500, 1, 1, 0, 0, 0, 0)),
        (-1, 0),
        (ms(1969, 12, 31, 0, 0, 0, 0), ms(1970, 1, 1, 0, 0, 0, 0)),
        (ms(1969, 12, 30, 12, 0, 0, 0), ms(1969, 12, 31, 12, 0, 0, 0)),
        (ms(2024, 6, 15), ms(2024, 7, 15)),
        (ms(2024, 6, 15), ms(2025, 6, 15)),
        (ms(2024, 1, 31, 23, 0, 0, 0), ms(2024, 2, 1, 0, 0, 0, 0)),
        (ms(9999, 12, 31, 23, 59, 59, 999), ms(10000, 1, 1, 0, 0, 0, 0)),
    ]
    for last, now in forward:
        cases.append([0, last, now])
        cases.append([1, last, now])
        cases.append([MAX_FILE_SIZE, last, now])
        # date changed AND size > limit: the date check comes first
        cases.append([MAX_FILE_SIZE + 1, last, now])
        cases.append([LONG_MAX, last, now])
        cases.append([-1, last, now])
    # backward jumps on different days still rotate with a reset
    for last, now in forward:
        cases.append([0, now, last])
        cases.append([MAX_FILE_SIZE + 1, now, last])
    # backward inside the same day does not rotate (size decides)
    cases.append([0, day_end, day_start])
    cases.append([MAX_FILE_SIZE, day_end, day_start])
    cases.append([MAX_FILE_SIZE + 1, day_end, day_start])
    # negative-epoch same-day and cross-day pairs
    cases.append([5, -1, -2])
    cases.append([5, -86_400_000, -1])
    cases.append([5, -86_400_001, -86_400_000])
    cases.append([MAX_FILE_SIZE + 1, -86_400_000, -1])
    cases.append([5, -1, 0])
    cases.append([5, 0, -1])
    cases.append([MAX_FILE_SIZE + 1, -1, 0])
    # extreme instants
    cases.append([0, LONG_MIN, LONG_MAX])
    cases.append([0, LONG_MAX, LONG_MIN])
    cases.append([0, LONG_MIN, LONG_MIN])
    cases.append([MAX_FILE_SIZE + 1, LONG_MAX, LONG_MAX])
    cases.append([0, LONG_MAX - 1, LONG_MAX])
    # random pairs
    for _ in range(120):
        last = random_instant(rng)
        kind = rng.randint(0, 4)
        if kind == 0:
            now = last
        elif kind == 1:
            now = last + rng.randint(0, DAY_MS - 1)
        elif kind == 2:
            now = last + rng.randint(DAY_MS, 400 * DAY_MS)
        elif kind == 3:
            now = last - rng.randint(1, 400 * DAY_MS)
        else:
            now = random_instant(rng)
        size = rng.choice(sizes + [rng.randint(0, 2 * MAX_FILE_SIZE)])
        cases.append([size, last, now])
    return dedupe(cases)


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
    out_path = repo_root / "rust" / "inputs" / "log-tee.jsonl"
    out_path.parent.mkdir(parents=True, exist_ok=True)

    rng = random.Random(20261212)
    groups = [
        ("fileName", file_name_cases(rng)),
        ("timestamp", timestamp_cases(rng)),
        ("rotateNeeded", rotate_cases(rng)),
    ]
    total = 0
    with out_path.open("w", encoding="utf-8", newline="\n") as fh:
        for name, cases in groups:
            assert len(cases) >= 40, (name, len(cases))
            for args in cases:
                fh.write(json.dumps({"fn": name, "args": args}) + "\n")
            total += len(cases)
            print(f"{name}: {len(cases)} cases")
    print(f"Wrote {total} cases to {out_path}")


if __name__ == "__main__":
    main()

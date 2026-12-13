#!/usr/bin/env python3
"""Deterministic input generator for the `sea-planner` unit (SeaPlannerSeam).

Writes rust/inputs/sea-planner.jsonl, one `{"fn": ..., "args": ["<scenario JSON>"]}` per line, for the seam exports
`plan`, `clearOf` and `hull` (the scenario formats are in the seam's Javadoc), and refreshes the two files the port
embeds, git-ignored: rust/sea-planner-rs/fixtures/sea-242.dat (a byte-identical copy of the bundled sea map) and
fixtures/graph-v2.dat (the bundled web converted by rust/tools/GraphV2Converter.java, which needs the recording
classpath). Run it before `rust-anything build` or `record`, with JDK 11 on the path:

    export CLASSPATH="$(cmd.exe /c 'gradlew.bat -q -I rust\\tools\\print-classpath.gradle printAllDepCp --no-daemon' | tr -d '\\r')"
    python rust/tools/inputs/sea-planner.py

It reads the real data (numpy is used for the map): the sea map (sea-242.dat: tile info, sub-cell masks, docks), the web
(through the v2 file) and the rapids (rapids-242.tsv), only to choose where a boat starts and where it goes. The planner's
answers are Java's, recorded. Nothing a planner answered picks a coordinate except the dock pairs in SEA_LINE_PAIRS,
EMPTY_PAIRS, BIG_HULL_PAIRS and BIG_HULL_EMPTY_PAIRS, which were found by running the Java planner over the bundled data
(whatever a pair comes to is recorded, so a pair that stopped doing what it was picked for would only be a case that no
longer reaches its branch).

plan     dock to dock (the raft and upgraded boats, five hull sizes, starts that lie aground, the routes the web's
         corridor cannot hold and the whole-sea line that replaces them); open-water hops from starts spread over the sea
         and the basin north of it, 5 to 500 tiles in the eight compass directions, headings 0, 4, 8 and 12, speeds and
         modes, holdTicks 0, 1 and 3, every op (plan, planSimple, planThrough, planWithin, planThroughAll, planAhead);
         edge and failure cases (goals on land and in avoided families, enclosed lakes with no way out and the best
         partial way ahead, a goal that is the start, reach 1, 2 and 5, hull and swept objectives, 0 to 5 objectives,
         every validation of the planner and every constructor of its arguments); the dynamics (the real rapids with
         boosts and entering stacks, gusts, fetid pools with fouling, obstacles always and by tick, a trial's bounds and
         lane); planners that keep a line from one plan to the next; what the seam refuses (documents it cannot read,
         every field of a call one by one and every two of them, for every op); and what the constructors of the
         original refuse op by op (each refusal alone and every two, so that the first one met is the answer) with the
         profiles whose `256 * full` wraps to zero and ends in an ArithmeticException; and starts no boat can have (tiles
         the web's wrapped keys take for a node), whose corridor over squares no sea has Java cannot size
clearOf  routes of poses a tick apart against obstacles always and by tick, from every index, and the invalid
hull     fits, offending cells, tiles, sweptFits and clearanceToFit: coast tiles and tiles with a partial mask, aligned
         and unaligned pivots, all 2048 angles, the rules STRICT, CALIBRATED and others, swept moves round corners, hulls
         of thousands of sizes (the Pythagorean ones among them), and the hulls and rules that are refused
"""

from __future__ import annotations

import gzip
import json
import math
import os
import random
import shutil
import struct
import subprocess
import sys
from collections import deque
from pathlib import Path

import numpy as np

SEED = 20261213
REPO = Path(__file__).resolve().parents[3]
RESOURCES = REPO / "api/src/main/resources/com/tonic/services/pathfinder"
SEA_FILE = RESOURCES / "sea-242.dat"
GRAPH_FILE = RESOURCES / "graph.dat"
RAPIDS_FILE = RESOURCES / "rapids-242.tsv"
FIXTURES = REPO / "rust/sea-planner-rs/fixtures"
SEA_FIXTURE = FIXTURES / "sea-242.dat"
GRAPH_FIXTURE = FIXTURES / "graph-v2.dat"
CONVERTER = REPO / "rust/tools/GraphV2Converter.java"
OUT = REPO / "rust/inputs/sea-planner.jsonl"

INT_MIN = -(2**31)
INT_MAX = 2**31 - 1

Case = tuple[str, object]  # the export and its document: a dict or list is written as JSON, a string is the document

# ───────────────────────────── the boat ─────────────────────────────

RAFT = (192, 64, 64, 192)
UPGRADED = [(256, 64, 64, 384), (192, 64, 64, 320), (128, 64, 64, 128), (384, 128, 64, 512), (320, 64, 64, 448)]
RAFT_HULL = (192, 320)
# Hulls other than the raft's and the huge one, which only a few pairs below sail with.
OTHER_HULLS = [(128, 256), (192, 384), (256, 512), (64, 64)]
HUGE_HULL = (320, 640)
ALL_HULLS = [RAFT_HULL] + OTHER_HULLS + [HUGE_HULL]
CALIBRATED = None
STRICT = "STRICT"
RULES = [CALIBRATED, STRICT, [0, 1, 0, 0], [1, 0, 1, 64], [0, 1, 1, 17], [1, 1, 0, 32]]

# Throttle modes, as BoatKinematics numbers them.
STOPPED, SLOW, FULL, REVERSE, READY = 0, 1, 2, 3, 4

# The families a boat always avoids (WaterFamily.avoided), by number.
BASE_FAMILIES = [13, 2, 7, 6, 10, 11, 12]


def mask_of(numbers) -> int:
    return sum(1 << (n - 1) for n in numbers)


BASE = mask_of(BASE_FAMILIES)
EVERYTHING = (1 << 13) - 1


def profile_speeds(profile) -> list[int]:
    """BoatProfile.speeds(): the speeds a boat can be at, ascending."""
    full, slow, ramp, cap = profile
    targets = {-slow, 0, slow, full}
    for gust in (0, ramp):
        for stacks in range(16):
            targets.add(min(cap, full + 64 * stacks) + gust)
    seen: set[int] = set()
    queue = deque([0])
    while queue and len(seen) <= 16:
        speed = queue.popleft()
        if speed in seen:
            continue
        seen.add(speed)
        for target in sorted(targets):
            queue.append(min(target, speed + ramp) if speed < target else max(target, speed - ramp))
    return sorted(seen)


# ───────────────────────────── the real data ─────────────────────────────


class Sea:
    """The sea map as numpy grids, read here only to choose inputs."""

    def __init__(self, raw: bytes, web_nodes) -> None:
        data = gzip.decompress(raw)
        magic, version, count = struct.unpack_from(">IBi", data, 0)
        assert magic == 0x56534541 and version == 1
        pos = 9
        regions = {}
        for _ in range(count):
            (rid,) = struct.unpack_from(">i", data, pos)
            pos += 4
            info = np.frombuffer(data, dtype=np.uint8, count=4096, offset=pos).copy()
            pos += 4096
            (partial,) = struct.unpack_from(">i", data, pos)
            pos += 4
            masks = {}
            for _ in range(partial):
                key, mask = struct.unpack_from(">hH", data, pos)
                pos += 4
                masks[key & 0xFFFF] = mask
            regions[rid] = (info, masks)
        (dock_count,) = struct.unpack_from(">i", data, pos)
        pos += 4
        self.docks = []
        for _ in range(dock_count):
            dock_id, loc = struct.unpack_from(">Bi", data, pos)
            pos += 5
            tiles = []
            for _ in range(2):
                x, y, plane = struct.unpack_from(">hhB", data, pos)
                pos += 5
                tiles.append(None if x == -1 else (x, y, plane))
            self.docks.append((dock_id, loc, tiles[0], tiles[1]))
        assert pos == len(data)
        ids = sorted(regions)
        assert all((rid & 255) < 255 and (rid >> 8) < 255 for rid in ids)
        self.rx0, self.rx1 = min(r >> 8 for r in ids), max(r >> 8 for r in ids)
        self.ry0, self.ry1 = min(r & 255 for r in ids), max(r & 255 for r in ids)
        self.x0, self.y0 = self.rx0 * 64, self.ry0 * 64
        self.w, self.h = (self.rx1 - self.rx0 + 1) * 64, (self.ry1 - self.ry0 + 1) * 64
        self.info = np.zeros((self.w, self.h), dtype=np.uint8)
        self.cells = np.zeros((self.w, self.h), dtype=np.uint16)
        for rid, (info, masks) in regions.items():
            gx, gy = (rid >> 8) - self.rx0, (rid & 255) - self.ry0
            block = np.where((info & 15) != 0, np.uint16(0xFFFF), np.uint16(0)).astype(np.uint16)
            for key, mask in masks.items():
                if info[key] & 15:
                    block[key] = mask
            self.info[gx * 64:gx * 64 + 64, gy * 64:gy * 64 + 64] = info.reshape(64, 64)
            self.cells[gx * 64:gx * 64 + 64, gy * 64:gy * 64 + 64] = block.reshape(64, 64)
        self.family = self.info & 15
        self.clearance = self.info >> 5
        self.walk_blocked = (self.info & 16) != 0
        self.open = (self.family == 1) & (self.cells == 0xFFFF) & (self.clearance >= 3)
        self.land = self.family == 0
        self.partial = (self.cells != 0) & (self.cells != 0xFFFF)
        self.coast = (self.family != 0) & _dilate(self.land)
        self.web = np.array(web_nodes, dtype=np.int64).reshape(-1, 2)

    def inside(self, x: int, y: int) -> bool:
        return 0 <= x - self.x0 < self.w and 0 <= y - self.y0 < self.h

    def at(self, grid, x: int, y: int):
        return grid[x - self.x0, y - self.y0] if self.inside(x, y) else 0

    def is_open(self, x: int, y: int) -> bool:
        return bool(self.at(self.open, x, y))

    def web_distance(self, x: int, y: int) -> int:
        """How far, in tiles by Chebyshev distance, the nearest node of the web lies from a tile."""
        return int(np.maximum(np.abs(self.web[:, 0] - x), np.abs(self.web[:, 1] - y)).min())

    def snap(self, x: int, y: int, radius: int, mask=None):
        """The nearest tile of a mask (open water by default) to a tile, ring by ring, or None."""
        mask = self.open if mask is None else mask
        for ring in range(radius + 1):
            for dx in range(-ring, ring + 1):
                for dy in range(-ring, ring + 1):
                    if max(abs(dx), abs(dy)) == ring and self.inside(x + dx, y + dy) and mask[x + dx - self.x0, y + dy - self.y0]:
                        return x + dx, y + dy
        return None

    def water_flood(self, x: int, y: int, limit: int) -> int:
        """How many water tiles are connected to a tile, 8-wise; counting stops at the limit."""
        seen = {(x, y)}
        queue = deque([(x, y)])
        while queue and len(seen) < limit:
            cx, cy = queue.popleft()
            for dx in (-1, 0, 1):
                for dy in (-1, 0, 1):
                    n = (cx + dx, cy + dy)
                    if n not in seen and self.at(self.family, *n) != 0:
                        seen.add(n)
                        queue.append(n)
        return len(seen)


def _dilate(mask):
    out = mask.copy()
    out[1:, :] |= mask[:-1, :]
    out[:-1, :] |= mask[1:, :]
    out[:, 1:] |= mask[:, :-1]
    out[:, :-1] |= mask[:, 1:]
    out[1:, 1:] |= mask[:-1, :-1]
    out[:-1, :-1] |= mask[1:, 1:]
    out[1:, :-1] |= mask[:-1, 1:]
    out[:-1, 1:] |= mask[1:, :-1]
    return out


def read_web_nodes(data: bytes) -> list[tuple[int, int]]:
    """The tiles of the nodes of the web, from its v2 file."""
    assert data[:4] == b"GWEB" and data[4] == 2
    (count,) = struct.unpack_from(">i", data, 5)
    return [(k & 0x1FFF, (k >> 13) & 0x7FFF) for k in struct.unpack_from(f">{count}i", data, 9)]


def read_rapids() -> list[tuple[int, int, int, int, int]]:
    patches = []
    for line in RAPIDS_FILE.read_text(encoding="utf-8").splitlines():
        if line.strip() and not line.startswith("#"):
            patches.append(tuple(int(v) for v in line.split("\t")[:5]))
    return patches


def refresh_fixtures() -> None:
    """The copy of the sea map and the converted web that the port embeds."""
    FIXTURES.mkdir(parents=True, exist_ok=True)
    if not SEA_FIXTURE.exists() or SEA_FIXTURE.read_bytes() != SEA_FILE.read_bytes():
        shutil.copyfile(SEA_FILE, SEA_FIXTURE)
    classpath = os.environ.get("CLASSPATH")
    if not classpath:
        sys.exit("CLASSPATH is not set: see the docstring")
    run = subprocess.run(["java", "-cp", classpath, str(CONVERTER), str(GRAPH_FILE), str(GRAPH_FIXTURE)], capture_output=True, text=True)
    if run.returncode != 0:
        sys.exit(f"GraphV2Converter failed:\n{run.stdout}{run.stderr}")
    print(run.stdout.strip().splitlines()[0])


# ───────────────────────────── scenario helpers ─────────────────────────────


def fine(tile, heading: int = 0, dx: int = 0, dy: int = 0) -> list[int]:
    """The pose at the middle of a tile (plus a fine offset) facing a compass point."""
    return [tile[0] * 128 + 64 + dx, tile[1] * 128 + 64 + dy, heading * 128]


def heading_between(a, b) -> int:
    """The compass point (0 south, 4 west, 8 north, 12 east) a boat at a faces to go to b."""
    angle = round(math.atan2(-(b[0] - a[0]), -(b[1] - a[1])) * 2048 / (2 * math.pi)) & 2047
    return ((angle + 64) & 2047) // 128


def call(op: str, start, hull=RAFT_HULL, **fields) -> dict:
    c = {"op": op, "start": list(start), "hull": list(hull)}
    c.update(fields)
    return c


def scenario(calls, profile=None, rule=CALIBRATED) -> dict:
    return {"rule": rule, "profile": list(profile) if profile else None, "calls": calls}


def objective(tile, reach: int = 2, by_hull: int = 0, swept: int = 0, plane: int | None = None) -> list[int]:
    out = [tile[0], tile[1], reach, by_hull, swept]
    return out + [plane] if plane else out


def square(tile, half: int = 1) -> list[list[int]]:
    return [[tile[0] + dx, tile[1] + dy] for dx in range(-half, half + 1) for dy in range(-half, half + 1)]


class Plans:
    """The plan cases, with the pose and the hull of a case as a boat that has just been told to go somewhere has them."""

    def __init__(self) -> None:
        self.cases: list[Case] = []

    def add(self, *calls, profile=None, rule=CALIBRATED) -> None:
        self.cases.append(("plan", scenario(list(calls), profile, rule)))


# ───────────────────────────── plan: dock to dock ─────────────────────────────

# Found by running the Java planner over the bundled data: the raft's hull has no way through the web's corridor between
# these dock approaches (dock numbers, as the map lists them) and the planner searches the whole sea for a line.
SEA_LINE_PAIRS = [(7, 4), (22, 40), (40, 44), (44, 40), (2, 27), (3, 32), (25, 24), (32, 0), (31, 54), (28, 39), (30, 49),
                  (38, 30)]
# Pairs the raft's hull cannot sail between at all: the start does not fit, or the goal cannot be reached.
EMPTY_PAIRS = [(48, 49), (48, 21)]
# Pairs a hull of 320 by 640 does sail between, and ones it does not.
BIG_HULL_PAIRS = [(0, 3), (9, 11), (25, 53), (32, 45), (28, 30), (46, 26)]
BIG_HULL_EMPTY_PAIRS = [(0, 17), (2, 4)]


def dock_cases(sea: Sea) -> list[Case]:
    plans = Plans()
    approach = {d[0]: d[3] for d in sea.docks if d[3]}
    landing = {d[0]: d[2] for d in sea.docks if d[2]}
    assert len(approach) == 59 and len(landing) == 59
    nearest = {i: min((max(abs(a[0] - b[0]), abs(a[1] - b[1])), j) for j, b in approach.items() if j != i)[1] for i, a in approach.items()}

    def sail(i: int, j: int, hull=RAFT_HULL, profile=None, op: str = "planSimple", **fields) -> None:
        s, g = approach[i], approach[j]
        start = fine(s, heading_between(s, g))
        avoided = fields.pop("avoided", BASE)
        if op == "planAhead":
            c = call(op, start, hull, objectives=[objective(g, fields.pop("reach", 1))], stop=fields.pop("stop", True), avoided=avoided, **fields)
        else:
            c = call(op, start, hull, goal=list(g[:2]), avoided=avoided, **fields)
        plans.add(c, profile=profile)

    # The raft between neighbouring docks and far-off ones.
    for i in range(0, 59, 3):
        sail(i, nearest[i])
    for i in range(1, 59, 4):
        sail(i, (i * 5 + 17) % 59)
    for i, j in SEA_LINE_PAIRS:
        sail(i, j)
    for i, j in EMPTY_PAIRS:
        sail(i, j)
    # The other hulls and upgraded boats, and the plan overloads and ops that start from rest.
    for k, i in enumerate(range(2, 59, 4)):
        hull = OTHER_HULLS[k % len(OTHER_HULLS)]
        profile = UPGRADED[k % len(UPGRADED)]
        j = nearest[i] if k % 2 == 0 else (i * 3 + 11) % 59
        if k % 3 == 0:
            sail(i, j, hull, profile, "plan", speed=0, mode=STOPPED, holdTicks=k % 4)
        elif k % 3 == 1:
            sail(i, j, hull, profile, "planAhead", stop=True)
        else:
            sail(i, j, hull, profile, "planSimple")
    for i, j in BIG_HULL_PAIRS:
        sail(i, j, HUGE_HULL)
    for i, j in BIG_HULL_EMPTY_PAIRS:
        sail(i, j, HUGE_HULL)
    for i, j in ((5, 6), (10, 12), (15, 17), (20, 22)):
        sail(i, j, (256, 512), (256, 64, 64, 384), "planAhead", stop=False, reach=3)
    # Boats that start on the dock's land tile (aground), facing the water.
    for i in range(1, 59, 7):
        s, g = landing[i], approach[nearest[i]]
        plans.add(call("planSimple", fine(s, heading_between(s, g)), RAFT_HULL, goal=list(g[:2]), avoided=BASE))
    for i in range(3, 59, 13):
        s, g = landing[i], approach[(i * 7 + 5) % 59]
        plans.add(call("planAhead", fine(s, heading_between(s, g)), OTHER_HULLS[i % 3], objectives=[objective(g, 2)], stop=True, avoided=BASE))
    return plans.cases


# ───────────────────────────── plan: hops over open water ─────────────────────────────

DIRECTIONS = [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)]
DISTANCES = [5, 20, 100, 500]
BASIN = (1607, 5511)  # an enclosed basin of 30,000 tiles, far from the web
# The one hop that no hull of the raft's size can finish: its goal lies in a bay the boat cannot enter, so the plan floods
# the sea until the planner's per-tile tables outgrow an int, which ends in a NegativeArraySizeException after 4 million
# tiles and some 5 GB of heap. What a smaller heap makes of it is an OutOfMemoryError, so it is not a recordable case.
FLOODS_THE_SEA = {((1853, 3610), (1744, 3720))}


def spread_starts(sea: Sea, rng: random.Random, count: int, near_web: int = 60) -> list[tuple[int, int]]:
    """Open-water tiles spread over the sea (clearance 3 or more, every sub-cell water, plain water) within a number of
    tiles of the web, so that a plan from one searches a corridor along the web's line."""
    xs, ys = np.nonzero(sea.open)
    pick = rng.sample(range(len(xs)), 4000)
    chosen: list[tuple[int, int]] = []
    for i in pick:
        tile = (int(xs[i]) + sea.x0, int(ys[i]) + sea.y0)
        if tile[1] < 4200 and all(max(abs(tile[0] - c[0]), abs(tile[1] - c[1])) >= 90 for c in chosen) and sea.web_distance(*tile) <= near_web:
            chosen.append(tile)
        if len(chosen) == count:
            break
    assert len(chosen) == count
    return chosen


def hop_goal(sea: Sea, start, direction, distance: int):
    return sea.snap(start[0] + direction[0] * distance, start[1] + direction[1] * distance, max(3, distance // 8))


def hop_cases(sea: Sea, rng: random.Random) -> list[Case]:
    plans = Plans()
    starts = spread_starts(sea, rng, 30)
    assert sea.is_open(*BASIN)
    starts += [BASIN, (1613, 5530), (1620, 5600)]
    ops = ["plan", "planThrough", "planWithin", "planThroughAll", "planAhead"]
    speed_modes = [(0, STOPPED), (64, SLOW), (192, FULL)]
    long_hops = 0
    k = 0
    while len(plans.cases) < 130 and k < 3000:
        start = starts[k % len(starts)]
        distance = DISTANCES[(k * 3 + k // 7) % 4]
        if distance == 500:
            if long_hops >= 4 or start in starts[-3:]:
                k += 1
                continue
            long_hops += 1
        direction = DIRECTIONS[(k * 5 + k // 4) % 8]
        goal = hop_goal(sea, start, direction, distance)
        k += 1
        if goal is None or goal == start:
            if distance == 500:
                long_hops -= 1
            continue
        if (start, goal) in FLOODS_THE_SEA:
            continue
        speed, mode = speed_modes[(k * 7) % 3]
        heading = [0, 4, 8, 12][(k * 3) % 4]
        hold = [0, 1, 3][(k * 5) % 3]
        op = ops[k % 5]
        profile = RAFT if k % 6 else UPGRADED[(k // 6) % len(UPGRADED)]
        hull = RAFT_HULL if k % 4 else OTHER_HULLS[(k // 4) % 4]
        avoided = BASE if k % 3 else 0
        pose = fine(start, heading)
        if op == "plan":
            c = call(op, pose, hull, goal=list(goal), speed=speed, mode=mode, holdTicks=hold, boost=[0, 5, 40][k % 3], avoided=avoided)
        elif op in ("planThrough", "planWithin"):
            c = call(op, pose, hull, goal=list(goal), speed=speed, mode=mode, holdTicks=hold, reach=[1, 2, 5][k % 3], avoided=avoided)
        elif op == "planThroughAll":
            middle = hop_goal(sea, start, direction, max(3, distance // 2)) or goal
            c = call(op, pose, hull, speed=speed, mode=mode, holdTicks=hold, avoided=avoided,
                     objectives=[objective(middle, 2), objective(goal, [1, 2, 3][k % 3], by_hull=k % 2)])
        else:
            objectives = [objective(goal, [1, 2, 5][k % 3], by_hull=(k // 3) % 2)]
            if k % 4 == 0:
                middle = hop_goal(sea, start, direction, max(3, distance // 2)) or goal
                objectives.insert(0, objective(middle, 3, swept=1))
            c = call(op, pose, hull, speed=speed, mode=mode, objectives=objectives, stop=k % 2 == 0, avoided=avoided)
        plans.add(c, profile=None if profile == RAFT else profile)
    # Two hops from where no node of the web lies within 100 tiles: the corridor holds every tile, and the search is of
    # the whole sea.
    for start, direction, op in (((3997, 3671), (0, -1), "planSimple"), ((1021, 3645), (1, 0), "planAhead")):
        goal = hop_goal(sea, start, direction, 20)
        assert goal is not None and sea.web_distance(*start) > 100
        if op == "planSimple":
            plans.add(call(op, fine(start, 8), RAFT_HULL, goal=list(goal), avoided=BASE))
        else:
            plans.add(call(op, fine(start, 4), RAFT_HULL, objectives=[objective(goal, 2)], stop=True, avoided=BASE))
    return plans.cases


# ───────────────────────────── plan: edge and failure cases ─────────────────────────────

# Seeds in enclosed water: each was the tile of most clearance of a body of water that the sea does not join, found by
# labelling the map; the generator checks that each is still enclosed.
LAKES = [(2597, 3420), (2421, 4614), (1636, 4801)]


def edge_cases(sea: Sea) -> list[Case]:
    plans = Plans()
    start = sea.snap(2000, 3000, 20)
    east = sea.snap(start[0] + 40, start[1] + 10, 10)
    north = sea.snap(start[0] + 5, start[1] + 60, 10)
    west = sea.snap(start[0] - 30, start[1] + 30, 10)
    south = sea.snap(start[0] - 40, start[1] - 20, 10)
    spare = sea.snap(start[0] + 20, start[1] - 40, 10)
    pose = fine(start, 8)
    hull = RAFT_HULL
    land = sea.snap(start[0] + 30, start[1], 200, sea.land)
    assert land is not None and sea.at(sea.family, *land) == 0

    # A goal that is land, one in each family a boat may avoid, and one that is not avoided.
    for op, fields in (("planSimple", {}), ("plan", dict(speed=192, mode=FULL)), ("planThrough", dict(reach=2)), ("planWithin", dict(reach=2))):
        plans.add(call(op, pose, hull, goal=list(land), avoided=BASE, **fields))
    plans.add(call("planAhead", pose, hull, objectives=[objective(land)], stop=True, avoided=BASE))
    plans.add(call("planThroughAll", pose, hull, objectives=[objective(east), objective(land)]))
    plans.add(call("planAhead", pose, hull, objectives=[objective(east, 1), objective(north, 1), objective(land, 1)], stop=False, speed=192, mode=FULL))
    for number in range(2, 14):
        xs, ys = np.nonzero((sea.family == number) & (sea.clearance >= 1))
        if len(xs) == 0:
            xs, ys = np.nonzero(sea.family == number)
        if len(xs) == 0:
            continue
        i = len(xs) // 2
        goal = (int(xs[i]) + sea.x0, int(ys[i]) + sea.y0)
        plans.add(call("planSimple", pose, hull, goal=list(goal), avoided=1 << (number - 1)))
        if number in (5, 9, 13):
            plans.add(call("planAhead", pose, hull, objectives=[objective(goal, 2)], stop=True, avoided=BASE | 1 << (number - 1), speed=64, mode=SLOW))
        if number in (2, 3, 8):
            plans.add(call("planSimple", pose, hull, goal=list(goal), avoided=0))  # the family is not avoided: the goal is water
    # A goal that is the start, with and without stopping; a goal in reach of the start.
    here = (start[0], start[1])
    plans.add(call("planSimple", pose, hull, goal=list(here)))
    plans.add(call("plan", pose, hull, goal=list(here), speed=192, mode=FULL))
    plans.add(call("planThrough", pose, hull, goal=list(here), reach=1, speed=192, mode=FULL))
    plans.add(call("planWithin", pose, hull, goal=list(here), reach=3, speed=64, mode=SLOW))
    plans.add(call("planAhead", pose, hull, objectives=[objective(here, 1)], stop=True, speed=0, mode=STOPPED))
    plans.add(call("planAhead", pose, hull, objectives=[objective(here, 1)], stop=True, speed=64, mode=SLOW))
    plans.add(call("planAhead", pose, hull, objectives=[objective(here, 2), objective(east, 1)], stop=False, speed=192, mode=FULL))
    plans.add(call("planAhead", pose, hull, objectives=[objective(east, 1, by_hull=1)], stop=False, speed=192, mode=FULL, derive=None))
    # Reach 1, 2 and 5, hull-measured and swept objectives.
    for reach in (1, 2, 5):
        for by_hull, swept in ((0, 0), (1, 0), (0, 1)):
            plans.add(call("planAhead", pose, hull, objectives=[objective(east, reach, by_hull, swept)], stop=False, speed=192, mode=FULL))
    plans.add(call("planAhead", pose, hull, objectives=[objective(east, 2, 0, 1), objective(north, 3, 1, 0)], stop=True, speed=192, mode=FULL))
    # Objective counts: 1 to 4 sail, 0 and 5 are refused.
    spots = [east, north, west, south, spare]
    for n in range(0, 6):
        plans.add(call("planAhead", pose, hull, objectives=[objective(s, 2) for s in spots[:n]], stop=n % 2 == 0, speed=192, mode=FULL))
        plans.add(call("planThroughAll", pose, hull, objectives=[objective(s, 2) for s in spots[:n]], speed=192, mode=FULL))
    # The constructors and checks of the arguments, one refusal each.
    refused = [
        call("planThrough", pose, hull, goal=list(east), reach=0),
        call("planThrough", pose, hull, goal=list(east), reach=-3),
        call("planWithin", pose, hull, goal=list(east), reach=0),
        call("planAhead", pose, hull, objectives=[objective(east, 0)], stop=True),
        call("planAhead", pose, hull, objectives=[objective(east, -1)], stop=True),
        call("planAhead", pose, hull, objectives=[objective(east, 2, 1, 1)], stop=True),
        call("planThroughAll", pose, hull, objectives=[objective(east, 2, 1, 1)]),
        call("plan", pose, hull, goal=list(east), speed=100, mode=FULL),
        call("plan", pose, hull, goal=list(east), speed=-192, mode=FULL),
        call("plan", pose, hull, goal=list(east), speed=64, mode=5),
        call("plan", pose, hull, goal=list(east), speed=64, mode=-1),
        call("plan", pose, hull, goal=list(east), speed=0, mode=STOPPED, holdTicks=-1),
        call("plan", pose, hull, goal=list(east), speed=0, mode=STOPPED, entering=-1),
        call("plan", pose, hull, goal=list(east), speed=0, mode=STOPPED, holdTicks=-2, entering=-3),
        call("plan", pose, hull, goal=list(east), speed=100, mode=7, holdTicks=-1),
        call("planAhead", pose, hull, objectives=[objective(east, 1)], stop=True, speed=100, mode=FULL),
        call("planAhead", pose, hull, objectives=[objective(east, 1)], stop=True, speed=0, mode=9),
        call("planAhead", pose, hull, objectives=[objective(east, 1)], stop=True, speed=0, mode=0, entering=-1),
        call("planAhead", pose, hull, objectives=[objective(east, 1)], stop=True, gust=[-1, 0, 0]),
        call("planAhead", pose, hull, objectives=[objective(east, 1)], stop=True, gust=[0, -1, 0]),
        call("planAhead", pose, hull, objectives=[objective(east, 1)], stop=True, gust=[0, 0, -1]),
        call("planAhead", pose, hull, objectives=[objective(east, 1)], stop=True, fouling=[7, 0]),
        call("planAhead", pose, hull, objectives=[objective(east, 1)], stop=True, fouling=[-1, 1]),
        call("planAhead", pose, hull, objectives=[objective(east, 1)], stop=True, rapidsBoost=[16, 0]),
        call("planAhead", pose, hull, objectives=[objective(east, 1)], stop=True, rapidsBoost=[0, 15]),
        call("planAhead", pose, hull, objectives=[objective(east, 1)], stop=True, rapidsBoost=[-1, 0]),
        call("plan", pose, hull, goal=list(east), rapids=[[2240, 3016, 0, 5, 2]]),
        call("plan", pose, hull, goal=list(east), rapids=[[2240, 3016, 5, -1, 2]]),
        call("plan", pose, hull, goal=list(east), rapids=[[2240, 3016, 5, 5, 0]]),
        call("plan", pose, hull, goal=list(east), rapids=[[2240, 3016, 5, 5, 4]]),
        call("plan", pose, hull, goal=list(east), rapidsBoost=[3, 15]),
        call("plan", pose, (0, 320), goal=list(east)),
        call("plan", pose, (192, 0), goal=list(east)),
        call("planAhead", pose, (-5, 320), objectives=[objective(east, 1)], stop=True),
        call("planSimple", pose, (192, -1), goal=list(east)),
        call("plan", pose, hull, goal=list(east), derive={"bounds": [10, 10, 5, 20]}),
        call("plan", pose, hull, goal=list(east), derive={"bounds": [10, 10, 20, 5]}),
        call("plan", pose, hull, goal=list(east), derive={"profile": [0, 64, 64, 192]}),
        call("plan", pose, hull, goal=list(east), derive={"profile": [192, 64, 64, 100]}),
    ]
    for c in refused:
        plans.add(c)
    # Profiles the constructor refuses, and rules it refuses, whatever the call is.
    for profile in ([0, 64, 64, 192], [192, 0, 64, 192], [192, 64, 0, 192], [-5, 64, 64, 192], [192, 64, 64, 100],
                    [200, 64, 64, 200], [192, 256, 64, 192], [192, 100, 64, 192], [64, 64, 1, 64], [1024, 64, 16, 1024],
                    [192, 64, 64, 191]):
        plans.add(call("planSimple", pose, hull, goal=list(east)), profile=profile)
    for rule in ([0, 0, 0, -1], [1, 1, 1, INT_MIN], [1, 0, 1, -32]):
        plans.add(call("planSimple", pose, hull, goal=list(east)), rule=rule)
    # Odd goals and starts: a goal in another plane; a start on land and ones far outside the map.
    plans.add(call("planSimple", pose, hull, goal=[east[0], east[1], 1]))
    plans.add(call("planAhead", pose, hull, objectives=[objective(east, 2, plane=2)], stop=False, speed=192, mode=FULL))
    plans.add(call("planSimple", fine(land, 4), hull, goal=list(east), avoided=BASE))
    plans.add(call("planAhead", fine(land, 4), hull, objectives=[objective(east, 2)], stop=True, avoided=BASE))
    plans.add(call("planSimple", fine((-50, -50), 0), hull, goal=list(east)))
    plans.add(call("planAhead", fine((20000, 30000), 0), hull, objectives=[objective(east, 2)], stop=True, speed=192, mode=FULL))
    # A boat whose profile is not the raft's lattice: the pools hold it at a speed that is not one it moves at, and the
    # plan ends in the exception of the speed lookup in the middle of its search.
    odd = [200, 100, 100, 200]
    pools = [[start[0] + dx, start[1] + dy] for dx in range(-1, 2) for dy in range(-1, 2)]
    plans.add(call("planAhead", fine(start, 4), hull, objectives=[objective(east, 2)], stop=False, speed=100, mode=SLOW, derive={"fetid": pools}), profile=odd)
    plans.add(call("plan", fine(start, 4), hull, goal=list(east), speed=100, mode=SLOW, derive={"fetid": pools}), profile=odd)
    plans.add(call("planAhead", fine(start, 4), hull, objectives=[objective(east, 2)], stop=False, speed=200, mode=FULL, derive={"fetid": pools}), profile=odd)
    # Enclosed water: the way out of it is not there, and ahead the best partial way is. The goal is in the open sea.
    open_sea = sea.snap(2000, 3000, 50)
    for x, y in LAKES:
        assert sea.water_flood(x, y, 45000) < 41000, f"the water at {x},{y} is no longer enclosed"
        out = open_sea
        pose_in = fine((x, y), 8)
        plans.add(call("planSimple", pose_in, RAFT_HULL, goal=list(out), avoided=BASE))
        plans.add(call("planAhead", pose_in, RAFT_HULL, objectives=[objective(out, 2)], stop=True, speed=0, mode=STOPPED, avoided=BASE))
        plans.add(call("planAhead", pose_in, RAFT_HULL, objectives=[objective(out, 2)], stop=False, speed=192, mode=FULL, avoided=BASE))
    return plans.cases


# ───────────────────────────── plan: dynamics ─────────────────────────────

BOOSTS = [(0, 0), (5, 0), (15, 14), (3, 14)]
GUSTS = [(0, 0, 0), (0, 5, 0), (1, 5, 10), (3, 40, 50)]


def dynamics_cases(sea: Sea, rng: random.Random) -> list[Case]:
    plans = Plans()
    starts = spread_starts(sea, rng, 22)
    rapids = [r for r in read_rapids() if r[4] < 4]
    # The real rapids: routes along the row of a patch, from open water to open water, over the patches in reach of them.
    for n, (px, py, sx, sy, tier) in enumerate(rapids[::8]):
        s = sea.snap(px - 55, py + 2, 25)
        g = sea.snap(px + 60, py + 2, 25)
        if s is None or g is None:
            continue
        near = [list(r) for r in rapids if abs(r[0] - px) < 90 and abs(r[1] - py) < 45]
        pose = fine(s, 12)
        stacks, clock = BOOSTS[n % 4]
        plans.add(call("plan", pose, RAFT_HULL, goal=list(g), speed=192, mode=FULL, rapids=near, rapidsBoost=[stacks, clock], entering=[0, 1, 3][n % 3], avoided=BASE))
        plans.add(call("planThrough", pose, RAFT_HULL, goal=list(g), reach=3, speed=192, mode=FULL, rapids=near, rapidsBoost=[stacks, clock], avoided=BASE))
        plans.add(call("planAhead", pose, RAFT_HULL, objectives=[objective(g, 2)], stop=n % 2 == 0, speed=192, mode=FULL, rapids=near,
                       rapidsBoost=list(BOOSTS[(n + 1) % 4]), entering=[1, 3, 0][n % 3], avoided=BASE))
        plans.add(call("planAhead", pose, RAFT_HULL, objectives=[objective(g, 2)], stop=True, speed=192, mode=FULL, rapids=near, avoided=BASE),
                  profile=UPGRADED[n % len(UPGRADED)])
    # Boosts and stacks with no rapids in view, and rapids with no boost.
    base_start = sea.snap(2000, 3000, 20)
    far = hop_goal(sea, base_start, (1, 0), 100)
    for stacks, clock in BOOSTS:
        for entering in (0, 1, 3):
            plans.add(call("planAhead", fine(base_start, 12), RAFT_HULL, objectives=[objective(far, 2)], stop=False, speed=192, mode=FULL,
                           rapidsBoost=[stacks, clock], entering=entering, avoided=BASE))
    # Gusts on hops of 20 and 100 tiles, and the boost moves of the plain plan.
    for distance in (20, 100):
        goal = hop_goal(sea, base_start, (1, 1), distance)
        for gust in GUSTS:
            plans.add(call("planAhead", fine(base_start, 12), RAFT_HULL, objectives=[objective(goal, 2)], stop=True, speed=192, mode=FULL, gust=list(gust), avoided=BASE))
            plans.add(call("planAhead", fine(base_start, 12), RAFT_HULL, objectives=[objective(goal, 2)], stop=False, speed=64, mode=SLOW, gust=list(gust)))
    for moves in (0, 1, 5, 40):
        plans.add(call("plan", fine(base_start, 12), RAFT_HULL, goal=list(far), speed=192, mode=FULL, boost=moves, avoided=BASE))
    # Fetid pools at the start and ahead, the weight that falls to 1.0, fouling, a gust's immunity to them.
    for n, distance in enumerate((20, 50, 100)):
        direction = DIRECTIONS[(n * 3) % 8]
        s = starts[n]
        g = hop_goal(sea, s, direction, distance)
        if g is None:
            continue
        heading = heading_between(s, g)
        ahead = [(s[0] + round((g[0] - s[0]) * f), s[1] + round((g[1] - s[1]) * f)) for f in (0, 0.1, 0.2, 0.3, 0.5)]
        pools = [list(t) for t in ahead] + [[t[0] + 1, t[1]] for t in ahead[1:3]]
        for moves in (0, 1, 6):
            for contact in (0, 1):
                gust = GUSTS[(moves + contact + n) % 4]
                plans.add(call("planAhead", fine(s, heading), RAFT_HULL, objectives=[objective(g, 2)], stop=True, speed=192, mode=FULL,
                               fouling=[moves, contact], gust=list(gust), derive={"fetid": pools}, avoided=BASE))
        plans.add(call("planAhead", fine(s, heading), RAFT_HULL, objectives=[objective(g, 2)], stop=False, speed=64, mode=SLOW, derive={"fetid": pools}))
        plans.add(call("plan", fine(s, heading), RAFT_HULL, goal=list(g), speed=192, mode=FULL, derive={"fetid": pools}, avoided=BASE))
        plans.add(call("planAhead", fine(s, heading), RAFT_HULL, objectives=[objective(g, 2)], stop=True, speed=192, mode=FULL, derive={"fetid": []}))
    # Obstacles: a wall across the way that is always there, boats that cross at a tick, obstacles under the start.
    for n in range(8):
        s = starts[3 + n]
        direction = DIRECTIONS[(n * 3) % 8]
        g = hop_goal(sea, s, direction, 60)
        if g is None:
            continue
        heading = heading_between(s, g)
        mid = (round((s[0] + g[0]) / 2), round((s[1] + g[1]) / 2))
        perpendicular = (-direction[1], direction[0])
        wall = [[mid[0] + perpendicular[0] * k, mid[1] + perpendicular[1] * k] for k in range(-3 - 5 * (n % 3), 4 + 5 * (n % 3))]
        pose = fine(s, heading)
        objectives = [objective(g, 2)]
        plans.add(call("planAhead", pose, RAFT_HULL, objectives=objectives, stop=True, speed=192, mode=FULL, obstacles={"always": wall, "byTick": []}, avoided=BASE))
        spots = [(round(s[0] + (g[0] - s[0]) * f), round(s[1] + (g[1] - s[1]) * f)) for f in (0.2, 0.4, 0.6)]
        ticks = [[] for _ in range(17)]
        for tick, spot in zip((3, 7, 12), spots):
            ticks[tick] = square(spot, 1 + n % 2)
        plans.add(call("planAhead", pose, RAFT_HULL, objectives=objectives, stop=True, speed=192, mode=FULL, obstacles={"always": [], "byTick": ticks}))
        plans.add(call("planAhead", pose, RAFT_HULL, objectives=objectives, stop=False, speed=192, mode=FULL,
                       obstacles={"always": [list(mid)] + square(s, 1), "byTick": ticks[:9]}, avoided=BASE))
        plans.add(call("planAhead", pose, OTHER_HULLS[n % 4], objectives=objectives, stop=True, speed=0, mode=STOPPED,
                       obstacles={"always": [[mid[0], mid[1], 1]], "byTick": [[[spots[0][0], spots[0][1], 2]]]}))
    # A trial: bounds that hold the hop or clip it, a lane along it or off it, and a profile.
    for n in range(8):
        s = starts[11 + n]
        g = hop_goal(sea, s, DIRECTIONS[(n * 5) % 8], [30, 60, 100][n % 3])
        if g is None:
            continue
        box = [min(s[0], g[0]) - 8, min(s[1], g[1]) - 8, max(s[0], g[0]) + 8, max(s[1], g[1]) + 8]
        clipped = [min(s[0], g[0]) - 8, min(s[1], g[1]) - 8, (s[0] + g[0]) // 2, (s[1] + g[1]) // 2]
        lane = [list(t) for t in [(round(s[0] + (g[0] - s[0]) * f / 30), round(s[1] + (g[1] - s[1]) * f / 30)) for f in range(31)]]
        off = [[t[0], t[1] + 6] for t in lane]
        pose = fine(s, heading_between(s, g))
        for bounds, tiles in ((box, lane), (box, off), (clipped, lane), (clipped, [])):
            plans.add(call("planAhead", pose, RAFT_HULL, objectives=[objective(g, 2)], stop=False, speed=192, mode=FULL, avoided=BASE,
                           derive={"bounds": bounds, "lane": tiles}))
        plans.add(call("planAhead", pose, RAFT_HULL, objectives=[objective(g, 2)], stop=True, speed=64, mode=SLOW,
                       derive={"profile": list(UPGRADED[n % len(UPGRADED)]), "bounds": box, "lane": lane, "fetid": [lane[3]]}))
        plans.add(call("planThroughAll", pose, RAFT_HULL, objectives=[objective(g, 3)], speed=192, mode=FULL, derive={"bounds": box}))
    return plans.cases


# ───────────────────────────── plan: planners that keep a line ─────────────────────────────


def kept_line_cases(sea: Sea) -> list[Case]:
    plans = Plans()
    approach = {d[0]: d[3] for d in sea.docks if d[3]}
    for i, j in ((7, 4), (22, 40), (40, 44), (44, 40), (25, 24)):
        s, g = approach[i], approach[j]
        heading = heading_between(s, g)
        pose = fine(s, heading)
        near = fine((s[0] + (g[0] - s[0]) // 40, s[1] + (g[1] - s[1]) // 40), heading)
        objectives = [objective(g, 1)]
        first = call("planAhead", pose, RAFT_HULL, objectives=objectives, stop=True, avoided=BASE)
        # The same plan again, from nearby, over the line the first one kept; with another hull, other families to avoid,
        # other objectives, a planner derived for another boat; ending with a plan that takes the line from where it is.
        calls = [
            first,
            call("planAhead", near, RAFT_HULL, objectives=objectives, stop=True, avoided=BASE),
            call("planAhead", pose, OTHER_HULLS[0], objectives=objectives, stop=True, avoided=BASE),
            call("planAhead", pose, RAFT_HULL, objectives=objectives, stop=True, avoided=BASE | 1 << 3),
            call("planAhead", pose, RAFT_HULL, objectives=[objective(g, 2)], stop=True, avoided=BASE),
            call("planAhead", near, RAFT_HULL, objectives=objectives, stop=False, avoided=BASE, derive={"profile": list(UPGRADED[0])}),
            call("planSimple", near, RAFT_HULL, goal=list(g[:2]), avoided=BASE),
            call("planAhead", fine((s[0] + 200, s[1]), heading), RAFT_HULL, objectives=objectives, stop=True, avoided=BASE),
        ]
        plans.add(*calls)
    # A wall across the corridor that obstacles hold, ahead: the corridor is shut, the whole sea is searched, and the line
    # it finds is kept for the plan after.
    s = sea.snap(1990, 2995, 50)
    g = hop_goal(sea, s, (1, 0), 100)
    heading = heading_between(s, g)
    mid = ((s[0] + g[0]) // 2, (s[1] + g[1]) // 2)
    wall = [[mid[0], mid[1] + k] for k in range(-60, 61)]
    pose = fine(s, heading)
    plans.add(call("planAhead", pose, RAFT_HULL, objectives=[objective(g, 2)], stop=True, speed=192, mode=FULL, obstacles={"always": wall, "byTick": []}, avoided=BASE),
              call("planAhead", fine((s[0] + 3, s[1]), heading), RAFT_HULL, objectives=[objective(g, 2)], stop=True, speed=192, mode=FULL, obstacles={"always": wall, "byTick": []}, avoided=BASE),
              call("planAhead", pose, RAFT_HULL, objectives=[objective(g, 2)], stop=True, speed=192, mode=FULL, avoided=BASE))
    return plans.cases


# ───────────────────────────── clearOf ─────────────────────────────


def route_poses(start, angle: int, speed: int, count: int) -> list[list[int]]:
    radians = angle * (2 * math.pi / 2048)
    return [[start[0] + round(-speed * math.sin(radians) * i), start[1] + round(-speed * math.cos(radians) * i), angle] for i in range(count)]


def clear_cases(sea: Sea, rng: random.Random) -> list[Case]:
    cases: list[Case] = []

    def add(hull, poses, from_index, always=(), by_tick=()) -> None:
        cases.append(("clearOf", {"hull": list(hull), "poses": poses, "from": from_index,
                                  "obstacles": {"always": [list(t) for t in always], "byTick": [[list(t) for t in tick] for tick in by_tick]}}))

    starts = [(256064 + 128 * k, 384064 - 256 * k) for k in range(8)]
    angles = [0, 256, 512, 768, 1024, 1280, 1536, 1792, 100, 1900, 333, 1500]
    for n in range(16):
        start = starts[n % 8]
        angle = angles[n % len(angles)]
        hull = ALL_HULLS[n % len(ALL_HULLS)]
        count = [2, 5, 12, 30, 41][n % 5]
        poses = route_poses(start, angle, [192, 128, 64, 256][n % 4], count)
        tiles = [(p[0] >> 7, p[1] >> 7) for p in poses]
        mid = len(poses) // 2
        spot = tiles[mid]
        # no obstacles: clear from anywhere
        add(hull, poses, n % count)
        # a tile of the way that is always blocked: blocked from before it, clear from after it
        for from_index in sorted({0, max(0, mid - 1), mid, min(count - 1, mid + 1), count - 1}):
            add(hull, poses, from_index, always=[spot])
        # a boat that crosses at a tick: the tick counts from the pose checked from
        for tick in (1, 3, 8):
            by_tick = [[] for _ in range(tick + 3)]
            by_tick[tick] = square(tiles[min(count - 1, tick)], 1) if tick < count else [spot]
            add(hull, poses, 0, by_tick=by_tick)
            add(hull, poses, min(count - 1, 1), by_tick=by_tick)
        # obstacles under the start pose are not struck by the start, but those beyond it are
        add(hull, poses, 0, always=square(tiles[0], 2))
        add(hull, poses, 0, always=square(tiles[0], 2) + [tiles[-1]])
        # obstacles in another plane are no obstacles
        cases.append(("clearOf", {"hull": list(hull), "poses": poses, "from": 0,
                                  "obstacles": {"always": [[spot[0], spot[1], 1]], "byTick": [[[spot[0], spot[1], 3]]]}}))
        # ticks past the end of the byTick list have only what is always
        add(hull, poses, 0, always=[tiles[-1]], by_tick=[[]])
    # poses at every angle round a pivot, one obstacle two tiles off it
    pivot = (256064, 384064)
    for hull in (RAFT_HULL, (64, 64), (320, 640)):
        for angle in range(0, 2048, 211):
            add(hull, [[pivot[0], pivot[1], angle], [pivot[0] + 96, pivot[1] + 64, angle]], 0, always=[(pivot[0] // 128 + 2, pivot[1] // 128)])
            add(hull, [[pivot[0], pivot[1], angle], [pivot[0] + 96, pivot[1] + 64, angle]], 0, by_tick=[[], [(pivot[0] // 128, pivot[1] // 128 + 3)]])
    # refused: from out of range, no poses, hulls that are not hulls
    poses = route_poses(starts[0], 512, 192, 6)
    for from_index in (-1, 6, 7, 1000, INT_MIN, INT_MAX, -2):
        add(RAFT_HULL, poses, from_index, always=[(2000, 3000)])
        add(RAFT_HULL, poses, from_index)
    add(RAFT_HULL, [], 0)
    add(RAFT_HULL, [], -1, always=[(1, 1)])
    for hull in ((0, 320), (192, 0), (-1, -1), (INT_MIN, 5), (5, INT_MIN), (0, 0)):
        add(hull, poses, 0, always=[(2000, 3000)])
        add(hull, poses, 99)
    return cases


# ───────────────────────────── hull ─────────────────────────────


def pose_list(tile, angles, dx: int = 0, dy: int = 0) -> list[list[int]]:
    return [[tile[0] * 128 + 64 + dx, tile[1] * 128 + 64 + dy, angle] for angle in angles]


def hull_cases(sea: Sea, rng: random.Random) -> list[Case]:
    cases: list[Case] = []

    def add(op, hull=None, rule=CALIBRATED, poses=None, tos=None, hulls=None) -> None:
        body: dict = {"op": op}
        if hulls is not None:
            body["hulls"] = hulls
        else:
            body["hull"] = list(hull)
            body["rule"] = rule
            body["poses"] = poses
            if tos is not None:
                body["tos"] = tos
        cases.append(("hull", body))

    xs, ys = np.nonzero(sea.partial)
    partial = [(int(xs[i]) + sea.x0, int(ys[i]) + sea.y0) for i in range(0, len(xs), max(1, len(xs) // 40))]
    cxs, cys = np.nonzero(sea.coast & (sea.clearance <= 1))
    coast = [(int(cxs[i]) + sea.x0, int(cys[i]) + sea.y0) for i in range(0, len(cxs), max(1, len(cxs) // 200))]
    assert len(partial) >= 30 and len(coast) >= 150
    boundary = [partial[3], partial[len(partial) // 2], coast[len(coast) // 3]]

    all_angles = list(range(2048))
    eighth = list(range(0, 2048, 8))
    sixteenth = list(range(0, 2048, 16))
    thirty_second = list(range(0, 2048, 32))
    # Every angle at three boundary pivots, aligned (offset 0) and not (1, 17, 31), for two hulls and the rules.
    for tile in boundary:
        for hull in (RAFT_HULL, (128, 256)):
            for dx, dy in ((0, 0), (1, 0), (17, 31), (31, 17)):
                add("fits", hull, CALIBRATED, pose_list(tile, all_angles, dx, dy))
        for rule in RULES[1:]:
            add("fits", RAFT_HULL, rule, pose_list(tile, eighth, 0, 0))
            add("fits", (64, 64), rule, pose_list(tile, eighth, 17, 1))
        for hull in (RAFT_HULL, (192, 384)):
            for dx, dy in ((0, 0), (17, 17)):
                add("offending", hull, CALIBRATED, pose_list(tile, thirty_second, dx, dy))
        add("offending", (64, 64), STRICT, pose_list(tile, sixteenth, 31, 0))
        add("tiles", RAFT_HULL, CALIBRATED, pose_list(tile, sixteenth, 0, 0))
        add("tiles", (320, 640), CALIBRATED, pose_list(tile, sixteenth, 5, 9))
    # Poses spread over the coasts and the tiles with partial masks, with every hull and rule.
    for n in range(36):
        tiles = [coast[(n * 7 + k * 13) % len(coast)] for k in range(40)] + [partial[(n + k) % len(partial)] for k in range(40)]
        poses = [[t[0] * 128 + rng.randrange(128), t[1] * 128 + rng.randrange(128), rng.randrange(2048)] for t in tiles]
        hull = ALL_HULLS[n % len(ALL_HULLS)]
        rule = RULES[n % len(RULES)]
        add(["fits", "offending", "tiles"][n % 3], hull, rule, poses)
        add("fits", hull, RULES[(n + 1) % len(RULES)], poses)
    # Pivots at the corners of cells, and at the edges of the map and of the integers.
    corner = [[boundary[0][0] * 128 + dx, boundary[0][1] * 128 + dy, a] for dx in (0, 32, 64, 96, 127) for dy in (0, 32, 64, 96, 127) for a in (0, 512, 1024, 1536, 700)]
    for op in ("fits", "offending", "tiles"):
        add(op, RAFT_HULL, CALIBRATED, corner)
        add(op, (64, 64), STRICT, corner)
    edges = [[x, y, a] for x in (0, -1, 127, -129, 1 << 20, INT_MAX, INT_MIN, INT_MAX - 100) for y in (0, -128, 16384 * 128, INT_MAX, INT_MIN) for a in (0, -1, 2048, 4095, INT_MAX, INT_MIN, 777)]
    for op in ("fits", "tiles"):
        add(op, RAFT_HULL, CALIBRATED, edges)
        add(op, (64, 64), STRICT, edges)
    add("offending", (64, 64), STRICT, edges[:60] + [[100000, 100000, 3]])
    # Swept moves: to the next tile, round a corner of the coast, across a channel, turning on the spot.
    for n in range(14):
        base = coast[(n * 11) % len(coast)]
        froms, tos = [], []
        for k in range(30):
            dx, dy = rng.randrange(-1100, 1100), rng.randrange(-1100, 1100)
            a0 = rng.randrange(2048)
            froms.append([base[0] * 128 + 64 + rng.randrange(-300, 300), base[1] * 128 + 64 + rng.randrange(-300, 300), a0])
            tos.append([froms[-1][0] + dx, froms[-1][1] + dy, (a0 + rng.choice((0, 60, 512, 1024, 1500, 2047))) % 2048])
        add("sweptFits", ALL_HULLS[n % len(ALL_HULLS)], RULES[n % len(RULES)], froms, tos)
    for n, tile in enumerate(boundary):
        stay = [[tile[0] * 128 + 64, tile[1] * 128 + 64, a, ] for a in range(0, 2048, 16)]
        turned = [[p[0], p[1], (p[2] + 1000) % 2048] for p in stay]
        add("sweptFits", RAFT_HULL, CALIBRATED, stay, turned)
        add("sweptFits", (128, 256), STRICT, stay, [[p[0] + 300, p[1] - 200, p[2]] for p in stay])
    add("sweptFits", RAFT_HULL, CALIBRATED, [[100, 100, 0], [INT_MAX, 5, 3]], [[100, 100, 0], [INT_MIN, 5, 99]])
    add("sweptFits", RAFT_HULL, CALIBRATED, [], [])
    # clearanceToFit: every size of a small hull, the Pythagorean ones, near them, random, and the largest.
    add("clearanceToFit", hulls=[[a, b] for a in range(1, 91) for b in range(1, 91)])
    triples = sorted({(k * (m * m - n * n), k * 2 * m * n) for m in range(2, 70) for n in range(1, m) for k in range(1, 4) if k * (m * m + n * n) <= 6000})
    add("clearanceToFit", hulls=[[a, b] for a, b in triples] + [[b, a] for a, b in triples])
    add("clearanceToFit", hulls=[[a + da, b + db] for a, b in triples for da, db in ((1, 0), (0, 1), (-1, 0), (0, -1), (1, 1)) if a + da > 0 and b + db > 0])
    add("clearanceToFit", hulls=[[rng.randrange(1, 3000), rng.randrange(1, 3000)] for _ in range(3000)])
    add("clearanceToFit", hulls=[[3 * 2**k, 4 * 2**k] for k in range(0, 28)] + [[5 * 2**k, 12 * 2**k] for k in range(0, 27)] + [[8 * 2**k, 15 * 2**k] for k in range(0, 27)])
    add("clearanceToFit", hulls=[[INT_MAX, INT_MAX], [INT_MAX, 1], [1, INT_MAX], [1 << 30, 1 << 30], [1 << 29, 3 << 28], [100000000, 100000000], [1, 1], [64, 64], [192, 320], [320, 640], [127, 1], [1, 127]])
    for chunk in range(6):
        add("clearanceToFit", hulls=[[rng.randrange(1, 50000), rng.randrange(1, 50000)] for _ in range(400)] + [[rng.randrange(1, 300), rng.randrange(1, 300)] for _ in range(400)])
    # Refused: hulls that are not hulls, rules that are not rules, whatever the op.
    for op in ("fits", "offending", "tiles"):
        poses = pose_list(boundary[0], [0, 512, 1024])
        for hull in ((0, 320), (192, 0), (-1, 5), (0, 0), (INT_MIN, INT_MIN)):
            add(op, hull, CALIBRATED, poses)
        for rule in ([0, 0, 0, -1], [1, 1, 1, INT_MIN]):
            add(op, RAFT_HULL, rule, poses)
        add(op, (0, 0), [0, 0, 0, -1], poses)
    add("sweptFits", (0, 1), CALIBRATED, [[0, 0, 0]], [[1, 1, 1]])
    add("sweptFits", RAFT_HULL, [1, 1, 1, -3], [[0, 0, 0]], [[1, 1, 1]])
    add("clearanceToFit", hulls=[[192, 320], [0, 5], [5, 0]])
    add("clearanceToFit", hulls=[[-1, 5]])
    add("clearanceToFit", hulls=[])
    return cases


# ───────────────────────────── what the seam refuses ─────────────────────────────

GONE = object()  # a key that a case leaves out
# Spellings of numbers that are no int: a marker string in a case is written as the bare token.
TOKENS = {"@NEG0@": "-0", "@FRAC@": "1.5", "@EXP@": "1e2", "@BIG@": "3000000000", "@WHOLE@": "5.0"}
BAD_INTS = ["a", "@FRAC@", "@EXP@", "@BIG@", "@NEG0@", "@WHOLE@", None, True, [], {}, "5", INT_MAX + 1, INT_MIN - 1]
BAD_TILES = [GONE, None, [1], [1, 2, 3, 4], ["a", 2], [1, "@FRAC@"], 5, "x", [[1, 2]]]
DOCUMENTS = ["", " ", "[]", "5", "null", "true", '"x"', "{", "}", '{"a":1,}', '{"a":1} x', "{'a':1}", "NaN", '{"a":[NaN]}', "\ufeff{}",
             '{"a":1,"a":2}', "{}", "[{}]"]


def encode(body) -> str:
    """The document of a case: a string is the document itself, anything else is written as JSON, the tokens spelled."""
    if isinstance(body, str):
        return body
    text = json.dumps(body, separators=(",", ":"))
    for marker, token in TOKENS.items():
        text = text.replace(f'"{marker}"', token)
    return text


def with_fields(base: dict, **changes) -> dict:
    out = dict(base)
    for key, value in changes.items():
        if value is GONE:
            out.pop(key, None)
        else:
            out[key] = value
    return out


def invalid_cases(sea: Sea) -> list[Case]:
    """What the seam refuses, field by field and in the order it reads them, the documents it cannot read, and a few that
    are accepted to show where the line lies: each ends in {"invalidInput": field} or in the exception of the constructor
    that refuses, and every plan that is made is a short one."""
    cases: list[Case] = []
    s = sea.snap(2000, 3000, 20)
    g = sea.snap(s[0] + 8, s[1] + 3, 6)
    simple = call("planSimple", fine(s, 8), RAFT_HULL, goal=list(g), avoided=BASE)
    plain = call("plan", fine(s, 8), RAFT_HULL, goal=list(g), speed=0, mode=STOPPED, avoided=BASE)
    through = call("planThrough", fine(s, 8), RAFT_HULL, goal=list(g), speed=0, mode=STOPPED, reach=2, avoided=BASE)
    within = with_fields(through, op="planWithin")
    every = call("planThroughAll", fine(s, 8), RAFT_HULL, objectives=[objective(g, 2)], speed=0, mode=STOPPED, avoided=BASE)
    ahead = call("planAhead", fine(s, 8), RAFT_HULL, objectives=[objective(g, 2)], stop=True, speed=0, mode=STOPPED, avoided=BASE)

    def plan_case(*calls, **top) -> None:
        body = {"rule": None, "profile": None, "calls": list(calls)}
        for key, value in top.items():
            if value is GONE:
                body.pop(key, None)
            else:
                body[key] = value
        cases.append(("plan", body))

    def alter(base: dict, **changes) -> None:
        plan_case(with_fields(base, **changes))

    plan_case(simple, plain, through, within, every, ahead)
    for calls in (GONE, None, 5, "x", {}, [5], [[]], [None], ["x"], [simple, 5], []):
        plan_case(calls=calls)
    for document in DOCUMENTS + ['{"calls":[]}', '{"calls":[],"calls":[5]}']:
        cases.append(("plan", document))
    for rule in (True, 5, "strict", "STRICT ", "", [1, 1, 1], [1, 1, 1, 0, 0], [2, 1, 1, 0], [1, 1, -1, 0], [1, 1, 1, "a"], [1, 1, 1, "@FRAC@"],
                 [1, 1, 1, "@NEG0@"], [1, 1, 1, "@BIG@"], {}, [[1], [1], [1], [1]], "CALIBRATED", "STRICT", [1, 0, 1, 5], [0, 0, 0, 0],
                 [1, 1, 1, -1], [0, 0, 0, INT_MIN], GONE):
        plan_case(simple, rule=rule)
    for profile in ("x", 5, [1, 2, 3], [1, 2, 3, 4, 5], [192, 64, 64, "a"], {}, [192, 64, 64, "@FRAC@"], [0, 64, 64, 192], [192, 0, 64, 192],
                    [192, 64, 0, 192], [100, 64, 64, 192], [192, 100, 64, 192], [192, 256, 64, 192], [192, 64, 64, 100], [64, 64, 1, 64],
                    [INT_MIN, 1, 1, 1], [256, 64, 64, 384], GONE):
        plan_case(simple, profile=profile)
    for value in (GONE, None, 5, "x", {}, [], "plan2", "", "PLAN", ["plan"]):
        alter(simple, op=value)
    for value in (5, [], "x", {"profile": "x"}, {"profile": [1, 2, 3]}, {"profile": [192, 64, 64, "a"]}, {"bounds": [1, 2, 3]},
                  {"bounds": [1, 2, 3, "a"]}, {"lane": 5}, {"lane": [[1]]}, {"lane": [[1, 2, 3, 4]]}, {"fetid": {}}, {"fetid": [["a", 1]]}, {},
                  {"profile": None, "bounds": None, "lane": None, "fetid": None}, {"profile": [0, 64, 64, 192]}, {"bounds": [10, 10, 5, 20]},
                  {"bounds": [10, 10, 20, 5]}, {"lane": [], "fetid": []}):
        alter(ahead, derive=value)
    for value in (GONE, None, [1, 2], [1, 2, 3, 4], ["a", 2, 3], ["@FRAC@", 2, 3], ["@NEG0@", 2, 3], ["@BIG@", 2, 3], True, {}, "x",
                  [[1, 2, 3]], [INT_MAX + 1, 2, 3]):
        alter(simple, start=value)
    for field in ("speed", "mode", "holdTicks", "boost", "entering"):
        for value in BAD_INTS:
            alter(simple, **{field: value})
    for value in ([1, 2], [1, 2, 3, 4], None, "x", [1, 2, "a"], [-1, 0, 0], [0, -1, 0], [0, 0, -1], [0, 5, 0], [1, 5, 10],
                  [INT_MAX, INT_MAX, INT_MAX]):
        alter(ahead, gust=value)
    for value in (5, None, [[1, 2, 3, 4]], [[1, 2, 3, 4, 5, 6]], [5], [[1, 2, 3, 4, "a"]], [[10, 10, 2, 2, 1]], [[1, 2, 0, 3, 1]],
                  [[1, 2, 3, 0, 1]], [[1, 2, 3, 3, 0]], [[1, 2, 3, 3, 4]], [[10, 10, 2, 2, 1], [1, 2, 3, 3, 4]], []):
        alter(plain, rapids=value)
    for value in ([1], None, [1, 2, 3], [16, 0], [0, 15], [-1, 0], [0, -1], [3, 4], [15, 14], "x"):
        alter(plain, rapidsBoost=value)
    for value in ([1], [1, 2], [1, -1], [1, 0, 0], None, [7, 0], [-1, 0], [3, 1], [0, 0], "x"):
        alter(ahead, fouling=value)
    for base in (simple, plain, through, within):
        for value in BAD_TILES + [[g[0], g[1], 7], [g[0], g[1], -1]]:
            alter(base, goal=value)
    for base in (through, within):
        for value in (GONE, "a", 0, -1, None, "@FRAC@", 5, 1, INT_MAX, INT_MIN):
            alter(base, reach=value)
    for base in (every, ahead):
        for value in (GONE, None, 5, [], [[1, 2, 3, 0]], [[1, 2, 3, 0, 0, 0, 0]], [[g[0], g[1], 2, 2, 0]], [[g[0], g[1], 2, 0, 2]],
                      [[g[0], g[1], 0, 0, 0]], [[g[0], g[1], 2, 1, 1]], [objective(g, 2)] * 5, [objective(g, 2)] * 4, [objective(g, 2), "x"],
                      [[g[0], g[1], 2, "a", 0]], [objective(g, 2, plane=5)], [objective(g, 1, 1), objective(g, 2, 0, 1)],
                      [[g[0], g[1], -1, 0, 0]]):
            alter(base, objectives=value)
    for base in (simple, ahead):
        for value in ("true", 1, None, 0, False, True, [], {}):
            alter(base, stop=value)
    for value in (GONE, None, [1], [1, 2, 3], ["a", 2], [0, 320], [192, 0], [-5, 3], [INT_MIN, INT_MIN], "x", [[1, 2]], [1, "@FRAC@"]):
        alter(simple, hull=value)
    for value in (-1, 8192, INT_MIN, "@BIG@", "@FRAC@", "a", None, 4096, 8191, 0, True, [], INT_MAX):
        alter(simple, avoided=value)
    for value in (5, None, [[1]], [[1, 2, 3, 4]], [["a", 2]], [[g[0], g[1]]], [[g[0], g[1], 1], [g[0] + 1, g[1]]], [], "x", [5]):
        alter(simple, avoidedTiles=value)
    for base in (simple, ahead):
        for value in (None, [], 5, {}, {"always": []}, {"always": 5, "byTick": []}, {"always": [], "byTick": 5}, {"always": [], "byTick": [5]},
                      {"always": [[1]], "byTick": []}, {"always": [], "byTick": [[[1, 2, 3, 4]]]}, {"always": [], "byTick": []},
                      {"always": [], "byTick": [None]}, "x"):
            alter(base, obstacles=value)
    # Two refusals in one call: the seam names the one it reads first.
    broken = {"op": "nope", "derive": 5, "start": [1, 2], "speed": "a", "mode": "a", "holdTicks": "a", "boost": "a", "gust": [1, 2],
              "rapids": 5, "rapidsBoost": [1], "entering": "a", "fouling": [1, 2], "goal": [1], "reach": "a", "objectives": 5, "stop": "x",
              "hull": [1], "avoided": -1, "avoidedTiles": 5, "obstacles": 5}
    order = list(broken)
    for i, first in enumerate(order):
        for second in order[i + 1:]:
            pair = {first, second}
            if "objectives" in pair and pair & {"goal", "reach"}:
                continue
            alter(ahead if "objectives" in pair else through, **{first: broken[first], second: broken[second]})

    # clearOf
    clear = {"hull": [192, 320], "poses": route_poses((256064, 384064), 512, 192, 3), "from": 0, "obstacles": {"always": [[2000, 3000]], "byTick": []}}

    def clear_case(**changes) -> None:
        cases.append(("clearOf", with_fields(clear, **changes)))

    for document in DOCUMENTS:
        cases.append(("clearOf", document))
    for value in (GONE, None, [1], [1, 2, 3], ["a", 2], [0, 320], [192, "@FRAC@"], "x"):
        clear_case(hull=value)
    for value in (GONE, None, 5, [[1, 2]], [[1, 2, 3, 4]], [["a", 1, 2]], [5], [], [[1, 2, "@NEG0@"]], "x"):
        clear_case(poses=value)
    for value in (GONE, "a", "@FRAC@", None, "@BIG@", "@NEG0@", True, 1, 2, 3, -1, []):
        clear_case(**{"from": value})
    for value in (GONE, None, [], 5, {}, {"always": []}, {"always": 5, "byTick": []}, {"always": [], "byTick": 5}, {"always": [], "byTick": [5]},
                  {"always": [[1]], "byTick": []}, {"always": [], "byTick": []}, "x"):
        clear_case(obstacles=value)
    broken = {"hull": [1], "poses": 5, "from": "a", "obstacles": 5}
    order = list(broken)
    for i, first in enumerate(order):
        for second in order[i + 1:]:
            clear_case(**{first: broken[first], second: broken[second]})

    # hull
    poses = pose_list(g, [0, 512])
    hull = {"op": "fits", "hull": [192, 320], "rule": None, "poses": poses}

    def hull_case(base: dict, **changes) -> None:
        cases.append(("hull", with_fields(base, **changes)))

    for document in DOCUMENTS:
        cases.append(("hull", document))
    for value in (GONE, None, 5, "fit", "FITS", "", ["fits"], {}, True):
        hull_case(hull, op=value)
    for op in ("fits", "offending", "tiles", "sweptFits"):
        base = with_fields(hull, op=op, tos=poses) if op == "sweptFits" else with_fields(hull, op=op)
        for value in (GONE, None, [1], [1, 2, 3], ["a", 2], [0, 320], [192, 0], "x"):
            hull_case(base, hull=value)
        for value in (True, 5, "strict", "", [1, 1, 1], [1, 1, 1, 0, 0], [2, 1, 1, 0], [1, 1, 1, -1], {}, "STRICT", [0, 1, 0, 0]):
            hull_case(base, rule=value)
        for value in (GONE, None, 5, [[1, 2]], [[1, 2, 3, 4]], [["a", 1, 2]], [5], [], "x"):
            hull_case(base, poses=value)
    for value in (GONE, None, 5, [], poses[:1], poses + poses, [[1, 2]], [[1, 2, 3, 4]], [["a", 1, 2]], "x"):
        hull_case(with_fields(hull, op="sweptFits"), tos=value)
    for value in (GONE, None, 5, [[1]], [[1, 2, 3]], ["a"], [[0, 5]], [], [[192, 320], [0, 5]], "x", [[1, "@FRAC@"]], [[192, 320]]):
        hull_case({"op": "clearanceToFit"}, hulls=value)
    broken = {"hull": [1], "rule": 5, "poses": 5, "tos": 5}
    order = list(broken)
    for i, first in enumerate(order):
        for second in order[i + 1:]:
            hull_case(with_fields(hull, op="sweptFits", tos=poses), **{first: broken[first], second: broken[second]})
    return cases


def constructor_cases(sea: Sea) -> list[Case]:
    """What the constructors and the checks of the original refuse once the seam has read a call, op by op: each refusal
    alone, and every two of them that the op meets, so that the exception of the first one met is the answer. A field an op
    ignores (planSimple builds no gust, for one) is left in, and the plan runs. The profiles whose speeds make
    `256 * full` wrap to zero, which the planner divides by, end in an ArithmeticException."""
    cases: list[Case] = []
    s = sea.snap(2000, 3000, 20)
    g = sea.snap(s[0] + 8, s[1] + 3, 6)
    start = fine(s, 8)
    ops = {
        "planSimple": call("planSimple", start, RAFT_HULL, goal=list(g), avoided=BASE),
        "plan": call("plan", start, RAFT_HULL, goal=list(g), speed=0, mode=STOPPED, avoided=BASE),
        "planThrough": call("planThrough", start, RAFT_HULL, goal=list(g), speed=0, mode=STOPPED, reach=2, avoided=BASE),
        "planWithin": call("planWithin", start, RAFT_HULL, goal=list(g), speed=0, mode=STOPPED, reach=2, avoided=BASE),
        "planThroughAll": call("planThroughAll", start, RAFT_HULL, objectives=[objective(g, 2)], speed=0, mode=STOPPED, avoided=BASE),
        "planAhead": call("planAhead", start, RAFT_HULL, objectives=[objective(g, 2)], stop=True, speed=0, mode=STOPPED, avoided=BASE),
    }

    def derived(**fields):
        def apply(c: dict) -> dict:
            return with_fields(c, derive={**(c.get("derive") or {}), **fields})

        return apply

    def setting(**fields):
        return lambda c: with_fields(c, **fields)

    every = set(ops)
    goals = every - {"planSimple"}
    boosted = {"plan", "planThrough", "planWithin", "planThroughAll"}
    counted = {"planThroughAll", "planAhead"}
    # name: (what refuses, the ops that read it, the group of refusals of one field of which only one can be made)
    refusals = {
        "profile": (derived(profile=[0, 64, 64, 192]), every, "derive"),
        "bounds": (derived(bounds=[10, 10, 5, 20]), every, "derive"),
        "hull": (setting(hull=[0, 320]), every, "hull"),
        "rapids": (setting(rapids=[[g[0], g[1], 0, 3, 1]]), goals, "rapids"),
        "rapidsBoost": (setting(rapidsBoost=[16, 0]), goals, "rapidsBoost"),
        "boost": (setting(boost=-1), boosted, "boost"),
        "gust": (setting(gust=[-1, 0, 0]), {"planAhead"}, "gust"),
        "fouling": (setting(fouling=[7, 0]), {"planAhead"}, "fouling"),
        "reach": (setting(reach=0), {"planThrough", "planWithin"}, "reach"),
        "swept": (setting(objectives=[objective(g, 2, 1, 1)]), counted, "objectives"),
        "noObjectives": (setting(objectives=[]), counted, "objectives"),
        "tooMany": (setting(objectives=[objective(g, 2)] * 6), counted, "objectives"),
        "shortReach": (setting(objectives=[objective(g, 0)]), counted, "objectives"),
        "holdTicks": (setting(holdTicks=-1), boosted, "holdTicks"),
        "entering": (setting(entering=-1), goals, "entering"),
        "speed": (setting(speed=5), goals, "speed"),
        "mode": (setting(mode=9), goals, "mode"),
    }
    for op, base in ops.items():
        names = [name for name, (_, reads, _) in refusals.items() if op in reads]
        for name in refusals:
            cases.append(("plan", scenario([refusals[name][0](base)])))
        for i, first in enumerate(names):
            for second in names[i + 1:]:
                if refusals[first][2] == refusals[second][2]:
                    continue
                cases.append(("plan", scenario([refusals[second][0](refusals[first][0](base))])))
    # Profiles that make the planner divide by zero, with the plans each op makes over them, and refusals between plans
    # that are made (one planner serves them all).
    for profile in ([16777216] * 4, [33554432] * 4, [16777216, 16777216, 16777216, 33554432]):
        for op in ("planSimple", "plan", "planThroughAll", "planAhead"):
            cases.append(("plan", scenario([ops[op]], profile=profile)))
        cases.append(("plan", scenario([ops["planSimple"], ops["planAhead"], ops["planSimple"]], profile=profile)))
    # Pools that hold a boat at its start, under a profile whose division by zero comes before any move: Java ends with the
    # ArithmeticException at the first heuristic, not with the refusal of the speed the held boat would be given.
    held = call("plan", start, (64, 64), goal=list(g), speed=16777216, mode=FULL, avoided=BASE, derive={"fetid": [list(s)]})
    for hold in (held, with_fields(held, speed=0, mode=STOPPED)):
        cases.append(("plan", scenario([hold], profile=[16777216] * 4)))
    cases.append(("plan", scenario([ops["planSimple"], refusals["rapids"][0](ops["plan"]), ops["planAhead"], refusals["speed"][0](ops["planAhead"]), ops["plan"]])))
    return cases


def aliased_cases(sea: Sea) -> list[Case]:
    """Starts that no boat can have: tiles a multiple of 8192 in x and of 32768 in y from a node of the web, which the web's
    key (13 bits of x, 15 of y) takes for that node, so the plan gets a line from the start to the goal and sizes a corridor
    over squares no sea has. The count of squares wraps the `int` that holds it: Java's answer is the exception of the
    table it cannot make (`NegativeArraySizeException`) or the one of the square it files outside it
    (`ArrayIndexOutOfBoundsException`, no message), and where the count does not wrap, a plan from a start out at sea.
    (Tables Java's heap decides about, which end in `OutOfMemoryError` on one machine and a plan on a larger one, are not
    here.)"""
    nodes = sea.web
    nearest = ((nodes[:, 0] - 3000) ** 2 + (nodes[:, 1] - 3000) ** 2).argmin()
    nx, ny = int(nodes[nearest][0]), int(nodes[nearest][1])
    g = sea.snap(nx + 8, ny + 3, 6)
    cases: list[Case] = []
    for a, b in [(-256, -32), (-300, -40), (-512, -64), (1, 1), (2, 3), (-1, -1)]:
        start = [(nx + a * 8192) << 7 | 64, (ny + b * 32768) << 7 | 64, 0]
        simple = call("planSimple", start, RAFT_HULL, goal=list(g), avoided=BASE)
        ahead = call("planAhead", start, RAFT_HULL, objectives=[objective(g, 2)], stop=True, speed=0, mode=STOPPED, avoided=BASE)
        cases.extend([("plan", scenario([simple])), ("plan", scenario([ahead])), ("plan", scenario([simple, ahead]))])
    return cases


# ───────────────────────────── main ─────────────────────────────


def dedupe(cases: list[Case]) -> list[Case]:
    seen: set[str] = set()
    out: list[Case] = []
    for fn, body in cases:
        line = json.dumps({"fn": fn, "args": [encode(body)]}, separators=(",", ":"))
        if line not in seen:
            seen.add(line)
            out.append((fn, body))
    return out


def main() -> None:
    refresh_fixtures()
    sea = Sea(SEA_FILE.read_bytes(), read_web_nodes(GRAPH_FIXTURE.read_bytes()))
    groups = {
        "docks": dock_cases(sea),
        "hops": hop_cases(sea, random.Random(SEED + 1)),
        "edges": edge_cases(sea),
        "dynamics": dynamics_cases(sea, random.Random(SEED + 2)),
        "kept": kept_line_cases(sea),
        "clearOf": clear_cases(sea, random.Random(SEED + 3)),
        "hull": hull_cases(sea, random.Random(SEED + 4)),
        "invalid": invalid_cases(sea),
        "refused": constructor_cases(sea),
        "aliased": aliased_cases(sea),
    }
    cases = dedupe([case for group in groups.values() for case in group])
    OUT.parent.mkdir(parents=True, exist_ok=True)
    size = 0
    with OUT.open("w", encoding="utf-8", newline="\n") as fh:
        for fn, body in cases:
            line = json.dumps({"fn": fn, "args": [encode(body)]}, separators=(",", ":")) + "\n"
            size += len(line)
            fh.write(line)
    counts = {fn: sum(1 for f, _ in cases if f == fn) for fn in ("plan", "clearOf", "hull")}
    print(f"Wrote {len(cases)} cases ({size / 1e6:.2f} MB of inputs) to {OUT}: {counts}")
    print("groups: " + ", ".join(f"{name} {len(group)}" for name, group in groups.items()))


if __name__ == "__main__":
    main()

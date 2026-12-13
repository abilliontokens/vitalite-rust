#!/usr/bin/env python3
"""Deterministic generator of the shadow run of the `pathfinder` unit (`FacadeReplay ... shadow <jsonl>`).

Writes two JSONL files, one `{"fn": ..., "args": [<document>], "kind": <family>}` a line, in the documents of
`rust/tools/inputs/pathfinder.py` (see its docstring for the seam contract), but over the real collision map:

  rust/inputs/pathfinder-shadow.jsonl         `find` documents (10,000 by default)
  rust/inputs/pathfinder-shadow-reach.jsonl   `boundedReach` documents (3,000 by default)

Every document says `"collision": "walker"`, so the seam leaves `Walker`'s real map in place and the search reads
it: the Java route over `GlobalCollisionMap`, the native route over the same shared file mapped by Rust. Both are
asked the same document in one JVM by `FacadeReplay shadow`, which requires equal answers.

The transport graph is the real `transports.json` (5,136 edges): the whole of it in a few hundred documents, the
edges around the scenario's tiles (and a few far ones) in the rest, each edge allowed or not by a mask of mixed
density. Starts and goals are drawn from the tiles the real map says can be stood on, in 18 hubs (a 192 x 192 box
round a town, four planes each, dumped by `PathfinderDump.java`); `kind` names the family of a scenario:

  walk-short, walk-long          routes inside one hub, 2 to 25 and 25 to 170 tiles apart, plane 0
  walk-cross-hub                 routes from one hub to a neighbouring one, a hundred to several hundred tiles
  transport-regional             a real transport between planes (stairs, ladders, doors), the edges round it
  transport-full-graph           the same with every real edge, so the search can jump across the world
  teleport                       teleport landings (real ones, the goal's neighbourhood, the start itself), penalties
                                 from 0 to 200 including the 24/25/26 boundary and a negative one
  unreachable-limit              a goal no walk reaches, the search stopped by `mostTiles`
  unreachable-exhaust            a start in a closed basin of the real map (a room whose doors are shut, a pocket), found
                                 by a flood fill, and no transport or teleport: the search runs out of tiles by itself
  blocked-single, blocked-start  the single-target overload on a tile nobody can stand on; a start nobody can stand on
  goal-variety                   start equal to the goal, no goal, duplicate goals, several goals, far goals
  limit-tiny                     `mostTiles` of 1 to 40, and the 0 and negative limits `limitedTo` refuses
  live-scene                     a scene of 48 to 104 tiles a side (four planes cut from the real map) with a border
                                 of blocked rows, solids, shut tiles, doorways opened and straightened, a blocked start
  instance                       an instanced scene (13 x 13 chunks a plane, 1 to 4 planes) assembled from blocks of 2
                                 to 5 chunks square of the real map, each turned by a quarter turn or not, some blocks
                                 copied twice, single rotated chunks, empty chunks; real transports leave from and land
                                 on the copied chunks, and goals are template tiles whose copies are the goals

and, in the reach file, `reach-walk`, `reach-transport`, `reach-outside` (start or goals outside the square),
`reach-large` (squares of 200 to 512 tiles) and `reach-multi-plane`.

Everything is seeded: two runs write identical bytes. Run it with JDK 11 on the recording classpath (it calls
`PathfinderDump.java`, with a fresh `user.home`, so nothing under `~/.runelite` is touched):

    export CLASSPATH="$(cmd.exe /c 'gradlew.bat -q -I rust\\tools\\print-classpath.gradle printAllDepCp --no-daemon' | tr -d '\\r')"
    python rust/tools/inputs/pathfinder-shadow.py [--find 10000] [--reach 3000]
    java -Duser.home=<a fresh temp dir> -Dvitalite.native.lib=<vitalite_jni> -Dvitalite.shadow.results=<tsv> \\
         -cp "$CLASSPATH" rust/tools/facade-replay/FacadeReplay.java rust/pathfinder-rs shadow rust/inputs/pathfinder-shadow.jsonl
    python rust/tools/inputs/pathfinder-shadow.py --census <tsv>       # what the scenarios found, per kind

`FacadeReplay shadow` takes the JSONL, not this script; it prints the tally of each `kind` and the time of each route.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import random
import shutil
import subprocess
import sys
import tempfile
from collections import defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import pathfinder as base  # the recording generator: packing, live-layer documents and the real transports

REPO = base.REPO
OUT_FIND = REPO / "rust" / "inputs" / "pathfinder-shadow.jsonl"
OUT_REACH = REPO / "rust" / "inputs" / "pathfinder-shadow-reach.jsonl"
DUMP = HERE / "PathfinderDump.java"
SEED = 20261214

BOX = 192
STEPS = base.STEPS  # (dx, dy, bit) for NW N NE W E SW S SE
BIT_OF = {(dx, dy): bit for dx, dy, bit in STEPS}
OPPOSITE = {bit: BIT_OF[(-dx, -dy)] for dx, dy, bit in STEPS}
CARDINAL = [(dx, dy, bit) for dx, dy, bit in STEPS if dx == 0 or dy == 0]
INVERT = bytes([1, 0] + [0] * 254)  # walkable (1) -> not solid (0) and the other way

HUBS = [
    ("lumbridge", 3222, 3218), ("varrock", 3213, 3428), ("falador", 2964, 3379), ("draynor", 3092, 3243),
    ("edgeville", 3094, 3491), ("al-kharid", 3293, 3174), ("wizards-tower", 3109, 3165), ("camelot", 2757, 3478),
    ("ardougne", 2625, 3285), ("port-sarim", 3029, 3217), ("taverley", 2930, 3450), ("seers", 2725, 3490),
    ("yanille", 2612, 3093), ("catherby", 2808, 3440), ("draynor-manor", 3100, 3290), ("barbarian-village", 3082, 3420),
    ("rimmington", 2957, 3214), ("canifis", 3495, 3490),
]
PENALTIES = [-3, 0, 0, 1, 5, 10, 24, 25, 25, 25, 26, 40, 90, 200]
LIMITS_SMALL = [1, 2, 3, 7, 40, 300, 1500, 4000]
LIMITS_MEDIUM = [20000, 50000, 200000]


# --------------------------------------------------------------------------------------------------
# The real map
# --------------------------------------------------------------------------------------------------


class Hub:
    """A BOX x BOX square of the real map round a town: `flags[z]` and `walk[z]` indexed (x - x0) * BOX + (y - y0)."""

    def __init__(self, name: str, cx: int, cy: int):
        self.name = name
        self.cx, self.cy = cx, cy
        self.x0, self.y0 = cx - BOX // 2, cy - BOX // 2
        self.flags = [bytearray(BOX * BOX) for _ in range(4)]
        self.walk = [bytearray(BOX * BOX) for _ in range(4)]
        self._walkables: list = [None] * 4

    def idx(self, x: int, y: int) -> int:
        return (x - self.x0) * BOX + (y - self.y0)

    def has(self, x: int, y: int) -> bool:
        return self.x0 <= x < self.x0 + BOX and self.y0 <= y < self.y0 + BOX

    def is_walkable(self, x: int, y: int, z: int) -> bool:
        return self.has(x, y) and self.walk[z][self.idx(x, y)] == 1

    def walkables(self, z: int) -> list:
        if self._walkables[z] is None:
            walk = self.walk[z]
            self._walkables[z] = [i for i in range(BOX * BOX) if walk[i]]
        return self._walkables[z]

    def tile(self, i: int, z: int) -> tuple:
        return (self.x0 + i // BOX, self.y0 + i % BOX, z)


def dump_hubs(hubs: list) -> None:
    """Fills the hubs from the real map, through `PathfinderDump.java` (a JVM with a fresh `user.home`)."""
    if "CLASSPATH" not in os.environ:
        sys.exit("CLASSPATH is not set: see the docstring")
    boxes = [(p, h.x0, h.y0, h.x0 + BOX - 1, h.y0 + BOX - 1) for h in hubs for p in range(4)]
    text = "".join(f"{p} {x0} {y0} {x1} {y1}\n" for p, x0, y0, x1, y1 in boxes)
    home = tempfile.mkdtemp(prefix="vitalite-shadow-dump-")
    try:
        run = subprocess.run(["java", f"-Duser.home={home}", "-cp", os.environ["CLASSPATH"], str(DUMP)],
                             input=text.encode(), capture_output=True, check=False)
    finally:
        shutil.rmtree(home, ignore_errors=True)
    if run.returncode != 0:
        sys.exit(f"PathfinderDump failed:\n{run.stderr.decode()}")
    lines = run.stdout.decode().splitlines()
    at = 0
    by_origin = {(h.x0, h.y0): h for h in hubs}
    while at < len(lines):
        head = lines[at].split()
        assert head[0] == "B", head
        plane, x0, y0, x1, y1 = map(int, head[1:])
        hub = by_origin[(x0, y0)]
        assert x1 - x0 + 1 == BOX and y1 - y0 + 1 == BOX
        for x in range(BOX):
            values = list(map(int, lines[at + 1 + x].split()))
            assert len(values) == BOX
            hub.flags[plane][x * BOX:(x + 1) * BOX] = bytes(v & 0xFF for v in values)
            hub.walk[plane][x * BOX:(x + 1) * BOX] = bytes(1 if v & 256 else 0 for v in values)
        at += 1 + BOX


# --------------------------------------------------------------------------------------------------
# The real transports
# --------------------------------------------------------------------------------------------------

EDGES = base.load_transports()
EDGE_GRID: dict = defaultdict(list)
for _i, _e in enumerate(EDGES):
    for _tile in (_e["from"], _e["to"]):
        _cell = (_tile[0] >> 6, _tile[1] >> 6)
        if not EDGE_GRID[_cell] or EDGE_GRID[_cell][-1] != _i:
            EDGE_GRID[_cell].append(_i)
ALL_EDGES = list(range(len(EDGES)))


def edges_near(rng: random.Random, rects: list, cap: int = 160, far: int = 20) -> list:
    """Indices of the real edges that touch the map squares under the rectangles (x0, y0, x1, y1), at most `cap` of
    them, and up to `far` others from anywhere."""
    found: set = set()
    for x0, y0, x1, y1 in rects:
        for gx in range(x0 >> 6, (x1 >> 6) + 1):
            for gy in range(y0 >> 6, (y1 >> 6) + 1):
                found.update(EDGE_GRID.get((gx, gy), ()))
    picked = sorted(found)
    if len(picked) > cap:
        picked = sorted(rng.sample(picked, cap))
    if far:
        picked = sorted(set(picked) | set(rng.sample(ALL_EDGES, rng.randint(0, far))))
    return picked


def availability(rng: random.Random, idxs: list, must: int = -1) -> list:
    """A mask of mixed density over the edges; the edge `must` (an index into `idxs`) is allowed four times in five."""
    mode = rng.choice(["all", "all", "none", "p10", "p30", "p50", "p90", "requirements"])
    if mode == "all":
        mask = [True] * len(idxs)
    elif mode == "none":
        mask = [False] * len(idxs)
    elif mode == "requirements":
        mask = [(not EDGES[i]["requirements"]) or rng.random() < 0.2 for i in idxs]
    else:
        blocked = int(mode[1:]) / 100
        mask = [rng.random() >= blocked for _ in idxs]
    if 0 <= must < len(mask) and rng.random() < 0.8:
        mask[must] = True
    return mask


def transport_arrays(idxs: list) -> dict:
    return {
        "from": [base.pack(*EDGES[i]["from"]) for i in idxs],
        "to": [base.pack(*EDGES[i]["to"]) for i in idxs],
        "duration": [EDGES[i]["duration"] for i in idxs],
    }


# --------------------------------------------------------------------------------------------------
# Picking tiles
# --------------------------------------------------------------------------------------------------


def pick_walkable(rng: random.Random, hub: Hub, z: int):
    tiles = hub.walkables(z)
    return hub.tile(rng.choice(tiles), z) if tiles else None


def pick_near(rng: random.Random, hub: Hub, z: int, anchor: tuple, lo: int, hi: int, walkable: bool = True, tries: int = 600):
    """A tile exactly `lo`..`hi` (Chebyshev) from the anchor, inside the hub, that can (or cannot) be stood on."""
    for _ in range(tries):
        r = rng.randint(lo, hi)
        if rng.random() < 0.5:
            dx, dy = rng.choice((-r, r)), rng.randint(-r, r)
        else:
            dx, dy = rng.randint(-r, r), rng.choice((-r, r))
        x, y = anchor[0] + dx, anchor[1] + dy
        if hub.has(x, y) and (hub.walk[z][hub.idx(x, y)] == 1) == walkable:
            return (x, y, z)
    return None


def pick_unwalkable_beside(rng: random.Random, hub: Hub, z: int, anchor: tuple, hi: int = 8):
    """A tile nobody can stand on, next to one somebody can: a wall, a rock, the edge of the water."""
    return pick_near(rng, hub, z, anchor, 1, hi, walkable=False)


def closed_basin(rng: random.Random, hub: Hub, z: int, cap: int = 2000, tries: int = 60):
    """A start whose reachable tiles (by the flags of the plane, one-way steps included) are fewer than `cap` and
    never touch the edge of the hub's box: a search from it runs out of tiles. Returns (index of the start, set of
    the indexes it reaches), or None when `tries` random tiles are all in the open."""
    tiles = hub.walkables(z)
    flags = hub.flags[z]
    for _ in range(tries if tiles else 0):
        start = rng.choice(tiles)
        seen = {start}
        queue = [start]
        closed = True
        at = 0
        while at < len(queue) and closed:
            cur = queue[at]
            at += 1
            x, y = divmod(cur, BOX)
            if x == 0 or y == 0 or x == BOX - 1 or y == BOX - 1:
                closed = False
                break
            for dx, dy, bit in STEPS:
                if flags[cur] & bit:
                    nxt = cur + dx * BOX + dy
                    if nxt not in seen:
                        seen.add(nxt)
                        queue.append(nxt)
            if len(seen) > cap:
                closed = False
        if closed:
            return start, seen
    return None


def choose_most(rng: random.Random, *, default_weight: float = 0.5, big: bool = True):
    """None (the default limit), or a limit: now and then a small one that stops the search at once, else up to a
    million tiles."""
    if rng.random() < default_weight:
        return None
    if rng.random() < 0.35:
        return rng.choice(LIMITS_SMALL)
    return rng.choice(LIMITS_MEDIUM + ([1_000_000] if big else []))


def find_doc(start, goals, idxs, mask, teleports, penalty, most, single, live) -> dict:
    doc = {
        "start": base.pack(*start),
        "goals": [base.pack(*g) for g in goals],
        "transports": transport_arrays(idxs),
        "availability": mask,
        "teleportDests": [base.pack(*t) for t in teleports],
        "teleportPenalty": penalty,
    }
    if most is not None:
        doc["mostTiles"] = most
    doc["single"] = single
    doc["live"] = live
    doc["collision"] = "walker"
    return doc


def rect_of(tiles: list, pad: int) -> tuple:
    xs = [t[0] for t in tiles]
    ys = [t[1] for t in tiles]
    return (min(xs) - pad, min(ys) - pad, max(xs) + pad, max(ys) + pad)


def goal_list(rng: random.Random, main_goal, hub: Hub, z: int):
    """One goal mostly; now and then several, with a duplicate or a goal on another floor."""
    roll = rng.random()
    if roll < 0.78:
        return [main_goal]
    goals = [main_goal]
    for _ in range(rng.randint(1, 3)):
        extra = pick_walkable(rng, hub, rng.choice([z, z, 0, 1, 2]))
        if extra:
            goals.append(extra)
    if rng.random() < 0.3:
        goals.append(rng.choice(goals))
    rng.shuffle(goals)
    return goals


def teleports_for(rng: random.Random, hub: Hub, z: int, start, goal, chance: float):
    if rng.random() >= chance:
        return []
    out = []
    for _ in range(rng.randint(1, 3)):
        roll = rng.random()
        if roll < 0.35:
            real = [t for t in base.REAL_TELEPORTS if hub.has(t[0], t[1])]
            out.append(rng.choice(real) if real else pick_walkable(rng, hub, 0))
        elif roll < 0.65:
            out.append(pick_near(rng, hub, goal[2], goal, 0, 12) or goal)
        elif roll < 0.75:
            out.append(start)
        elif roll < 0.85:
            out.append(pick_near(rng, hub, z, start, 1, 6, walkable=False) or start)  # a landing nobody can stand on
        else:
            out.append(pick_walkable(rng, hub, rng.choice([0, 0, 1, 2])))
    return [t for t in out if t]


# --------------------------------------------------------------------------------------------------
# Live scenes
# --------------------------------------------------------------------------------------------------


def straighten(fl: bytearray, size_x: int, size_y: int, x: int, y: int):
    base.straighten(fl, size_x, size_y, x, y)


def block_ring(fl: bytearray, so: bytearray, size_x: int, size_y: int, thickness: tuple):
    """The client blocks a border of rows at the scene's edges: west, south, east, north thickness."""
    w, s, e, n = thickness
    for x in range(size_x):
        for y in range(size_y):
            if x < w or y < s or x >= size_x - e or y >= size_y - n:
                fl[x * size_y + y] = 0
                so[x * size_y + y] = 1


def shut_tile(fl: bytearray, so: bytearray, size_x: int, size_y: int, x: int, y: int):
    """`LiveLayer.shutBlockedTiles` for one tile."""
    fl[x * size_y + y] = 0
    so[x * size_y + y] = 1
    for dx, dy, _bit in STEPS:
        nx, ny = x + dx, y + dy
        if 0 <= nx < size_x and 0 <= ny < size_y:
            fl[nx * size_y + ny] &= ~BIT_OF[(-dx, -dy)] & 0xFF


def open_door(rng: random.Random, fl: bytearray, so: bytearray, size_x: int, size_y: int, lo: tuple, hi: tuple) -> bool:
    """Opens one closed edge between two tiles that can be stood on and straightens both, as the walker does a doorway."""
    for _ in range(80):
        x, y = rng.randint(lo[0], hi[0] - 1), rng.randint(lo[1], hi[1] - 1)
        dx, dy, bit = rng.choice(CARDINAL)
        nx, ny = x + dx, y + dy
        if not (0 <= nx < size_x and 0 <= ny < size_y):
            continue
        here, there = x * size_y + y, nx * size_y + ny
        if so[here] or so[there] or fl[here] == 0 or fl[there] == 0 or fl[here] & bit:
            continue
        fl[here] |= bit
        fl[there] |= OPPOSITE[bit]
        straighten(fl, size_x, size_y, x, y)
        straighten(fl, size_x, size_y, nx, ny)
        return True
    return False


def scene_planes(hub: Hub, base_x: int, base_y: int, size_x: int, size_y: int) -> tuple:
    """The four planes of a scene as the real map has them: flags, and solid where nobody can stand."""
    planes, solids = [], []
    for z in range(4):
        fl = bytearray(size_x * size_y)
        so = bytearray(size_x * size_y)
        for x in range(size_x):
            src = hub.idx(base_x + x, base_y)
            fl[x * size_y:(x + 1) * size_y] = hub.flags[z][src:src + size_y]
            so[x * size_y:(x + 1) * size_y] = hub.walk[z][src:src + size_y].translate(INVERT)
        planes.append(fl)
        solids.append(so)
    return planes, solids


def standable(fl: bytearray, so: bytearray, size_y: int, x: int, y: int) -> bool:
    return fl[x * size_y + y] != 0 and so[x * size_y + y] == 0


def pick_standable(rng: random.Random, fl, so, size_x, size_y, lo: tuple, hi: tuple, tries: int = 400):
    for _ in range(tries):
        x, y = rng.randint(lo[0], hi[0] - 1), rng.randint(lo[1], hi[1] - 1)
        if standable(fl, so, size_y, x, y):
            return (x, y)
    return None


def live_scene(rng: random.Random, hub: Hub):
    """A scene cut from the real map: (live document, covered rectangle of tiles, planes, solids, base, size, margins)."""
    size_x = rng.choice([104, 104, 104, 104, 96, 80, 64, 48])
    size_y = rng.choice([104, 104, 104, 104, 96, 80, 64, 48])
    base_x = hub.x0 + rng.randint(0, BOX - size_x)
    base_y = hub.y0 + rng.randint(0, BOX - size_y)
    margins = tuple(rng.randint(1, 8) for _ in range(4))
    planes, solids = scene_planes(hub, base_x, base_y, size_x, size_y)
    for z in range(4):
        block_ring(planes[z], solids[z], size_x, size_y, tuple(m - 1 for m in margins))
    lo = (margins[0], margins[1])
    hi = (size_x - margins[2], size_y - margins[3])
    # what stands in the scene that is not in the map: objects (solid, steps off kept), shut tiles, opened doorways
    for z in range(3):
        fl, so = planes[z], solids[z]
        if rng.random() < 0.7:
            for _ in range(rng.randint(0, 3 + (size_x * size_y) // 500)):
                x, y = rng.randint(lo[0], hi[0] - 1), rng.randint(lo[1], hi[1] - 1)
                so[x * size_y + y] = 1
        if rng.random() < 0.4:
            for _ in range(rng.randint(1, 3)):
                x, y = rng.randint(lo[0], hi[0] - 1), rng.randint(lo[1], hi[1] - 1)
                shut_tile(fl, so, size_x, size_y, x, y)
        for _ in range(rng.choice([0, 0, 1, 3, 8])):
            open_door(rng, fl, so, size_x, size_y, lo, hi)
        if rng.random() < 0.3:
            for _ in range(rng.randint(1, 4)):
                x, y = rng.randint(lo[0], hi[0] - 1), rng.randint(lo[1], hi[1] - 1)
                straighten(fl, size_x, size_y, x, y)
    doc = base.live_doc(base_x, base_y, size_x, size_y, planes, solid=solids, margins=margins)
    return doc, (base_x, base_y, size_x, size_y, margins, lo, hi, planes, solids)


# --------------------------------------------------------------------------------------------------
# Instances
# --------------------------------------------------------------------------------------------------


def forward(x: int, y: int, r: int) -> tuple:
    """`InstanceMap.forward`: where a tile of a template lies in its rotated copy."""
    r &= 3
    if r == 1:
        return (y, 7 - x)
    if r == 2:
        return (7 - x, 7 - y)
    if r == 3:
        return (7 - y, x)
    return (x, y)


def rotate_flags(flags: int, r: int) -> int:
    """The directions out of a template tile as they read in its copy rotated by `r`."""
    out = 0
    for dx, dy, bit in STEPS:
        if flags & bit:
            (ax, ay), (bx, by) = forward(0, 0, r), forward(dx, dy, r)
            out |= BIT_OF[(bx - ax, by - ay)]
    return out


ROTATE = [[rotate_flags(f, r) for f in range(256)] for r in range(4)]


def chunk_code(tx: int, ty: int, tz: int, r: int) -> int:
    return base.chunk(tx, ty, tz, r)


def block_slot(i: int, j: int, r: int, k: int) -> tuple:
    """Where chunk (i, j) of a k x k block of chunks lies once the block is rotated by `r`: `forward` at chunk scale,
    so that the tiles of the rotated chunks line up as the rotated block's tiles do."""
    r &= 3
    if r == 1:
        return (j, k - 1 - i)
    if r == 2:
        return (k - 1 - i, k - 1 - j)
    if r == 3:
        return (k - 1 - j, i)
    return (i, j)


def fill_chunk(hub: Hub, flags: bytearray, solid: bytearray, size: int, cx: int, cy: int, tx: int, ty: int, tz: int, r: int):
    """Copies the template chunk of the real map at (tx, ty) on plane tz into the scene chunk (cx, cy), rotated by r."""
    for lx in range(8):
        for ly in range(8):
            src = hub.idx(tx + lx, ty + ly)
            sx, sy = forward(lx, ly, r)
            at = (cx * 8 + sx) * size + cy * 8 + sy
            flags[at] = ROTATE[r][hub.flags[tz][src]]
            solid[at] = 0 if hub.walk[tz][src] else 1


def instance_scene(rng: random.Random, hub: Hub, anchors: list):
    """An instanced scene of 13 x 13 chunks a plane (104 x 104 tiles at a base far off the world's), assembled from
    blocks of 2 to 5 chunks square of the real map, each block rotated by a quarter turn or not, some copied twice,
    with chunks left empty between them. A block is placed round one of the `anchors` (real tiles that should be
    inside a copy, such as the ends of a transport) when it can be. Returns (document, (base x, base y, size, planes,
    flags, solids, placed)), `placed` listing (tx, ty, tz, k, plane) of every block put in the scene."""
    size = 104
    base_x = 8200 + 8 * rng.randint(0, 600)
    base_y = 9000 + 8 * rng.randint(0, 600)
    planes_count = rng.choice([1, 2, 3, 4, 4])
    flags = [bytearray(size * size) for _ in range(4)]
    solid = [bytearray(b"\x01" * (size * size)) for _ in range(4)]
    table: list = []
    placed: list = []
    for p in range(planes_count):
        grid = [[-1] * 13 for _ in range(13)]
        taken: set = set()
        wanted = rng.randint(1, 3)
        queue: list = []
        for _ in range(60):
            if len(queue) >= wanted:
                break
            k = rng.choice([2, 3, 3, 4, 5])
            if anchors and rng.random() < 0.7:
                ax, ay, az = rng.choice(anchors)
            else:
                spot = pick_walkable(rng, hub, rng.choice([0, 0, 1]))
                if not spot:
                    continue
                ax, ay, az = spot
            tx, ty = ((ax >> 3) - rng.randint(0, k - 1)) * 8, ((ay >> 3) - rng.randint(0, k - 1)) * 8
            if hub.has(tx, ty) and hub.has(tx + 8 * k - 1, ty + 8 * k - 1):
                queue.append((tx, ty, az, k))
                if rng.random() < 0.35:
                    queue.append((tx, ty, az, k))  # the same block again: every tile of it has two copies
        for tx, ty, tz, k in queue:
            for _ in range(12):
                r = rng.randint(0, 3)
                ox, oy = rng.randint(0, 13 - k), rng.randint(0, 13 - k)
                slots = {(i, j): (ox + block_slot(i, j, r, k)[0], oy + block_slot(i, j, r, k)[1]) for i in range(k) for j in range(k)}
                if any(cell in taken for cell in slots.values()):
                    continue
                for (i, j), (cx, cy) in slots.items():
                    taken.add((cx, cy))
                    grid[cx][cy] = chunk_code(tx + 8 * i, ty + 8 * j, tz, r)
                    fill_chunk(hub, flags[p], solid[p], size, cx, cy, tx + 8 * i, ty + 8 * j, tz, r)
                placed.append((tx, ty, tz, k, p, ox, oy))
                break
        for _ in range(rng.randint(0, 4)):  # a few single chunks from the real map, rotated
            tile = pick_walkable(rng, hub, rng.choice([0, 0, 1]))
            cx, cy = rng.randrange(13), rng.randrange(13)
            if tile and (cx, cy) not in taken and hub.has(tile[0] & ~7, tile[1] & ~7) and hub.has((tile[0] & ~7) + 7, (tile[1] & ~7) + 7):
                r = rng.randint(0, 3)
                taken.add((cx, cy))
                grid[cx][cy] = chunk_code(tile[0] & ~7, tile[1] & ~7, tile[2], r)
                fill_chunk(hub, flags[p], solid[p], size, cx, cy, tile[0] & ~7, tile[1] & ~7, tile[2], r)
                placed.append((tile[0] & ~7, tile[1] & ~7, tile[2], 1, p, cx, cy))
        for _ in range(rng.randint(0, 30)):
            solid[p][rng.randrange(size * size)] = 1   # objects in the instance
        table.extend(grid[cx][cy] for cx in range(13) for cy in range(13))
    doc = base.live_doc(base_x, base_y, size, size, flags, solid=solid, margins=(0, 0, 0, 0), instanced=True,
                        inst_base=(base_x, base_y), chunk_dims=[(13, 13)] * planes_count, chunks=table)
    return doc, (base_x, base_y, size, planes_count, flags, solid, placed)


# --------------------------------------------------------------------------------------------------
# Families of `find` scenarios
# --------------------------------------------------------------------------------------------------


class Builder:
    def __init__(self, hubs: list):
        self.hubs = hubs
        self.pairs = [(a, b) for a in hubs for b in hubs
                      if a is not b and 100 <= math.hypot(a.cx - b.cx, a.cy - b.cy) <= 380]
        self.stair_edges = {}  # the real edges with both ends inside a hub's box
        for h in hubs:
            self.stair_edges[h.name] = [i for i, e in enumerate(EDGES) if h.has(*e["from"][:2]) and h.has(*e["to"][:2])]

    # -- helpers ------------------------------------------------------------------------------

    def region_edges(self, rng, tiles, pad=45):
        return edges_near(rng, [rect_of(tiles, pad)])

    def route(self, rng, hub, z, lo, hi):
        start = pick_walkable(rng, hub, z)
        goal = pick_near(rng, hub, z, start, lo, hi) if start else None
        return (start, goal) if goal else None

    def plain(self, kind, rng, start, goal, hub, *, z=0, edges=None, teleports=None, penalty=None, most="auto",
              single=None, goals=None, live=None, mask=None):
        idxs = edges if edges is not None else self.region_edges(rng, [start, goal])
        mask = mask if mask is not None else availability(rng, idxs)
        goals = goals if goals is not None else goal_list(rng, goal, hub, z)
        return ("find", kind, find_doc(
            start, goals, idxs, mask,
            teleports if teleports is not None else teleports_for(rng, hub, z, start, goal, 0.25),
            penalty if penalty is not None else rng.choice(PENALTIES),
            choose_most(rng, default_weight=0.55) if most == "auto" else most,
            single if single is not None else rng.random() < 0.3,
            live))

    # -- the families -------------------------------------------------------------------------

    def walk_short(self, rng):
        hub = rng.choice(self.hubs)
        picked = self.route(rng, hub, 0, 2, 25)
        return self.plain("walk-short", rng, *picked, hub) if picked else None

    def walk_long(self, rng):
        hub = rng.choice(self.hubs)
        picked = self.route(rng, hub, 0, 25, 170)
        return self.plain("walk-long", rng, *picked, hub) if picked else None

    def cross_hub(self, rng):
        a, b = rng.choice(self.pairs)
        start, goal = pick_walkable(rng, a, 0), pick_walkable(rng, b, 0)
        if not (start and goal):
            return None
        most = rng.choice([None, 2_000_000, 2_000_000, 600_000, 600_000, 600_000])
        idxs = edges_near(rng, [rect_of([start], 70), rect_of([goal], 70)], cap=120, far=15)
        return self.plain("walk-cross-hub", rng, start, goal, b, edges=idxs, most=most)

    def transport_regional(self, rng):
        hub = rng.choice(self.hubs)
        found = self.stair_edges[hub.name]
        if not found:
            return None
        e = EDGES[rng.choice(found)]
        start = pick_near(rng, hub, e["from"][2], e["from"], 0, 10)
        goal = pick_near(rng, hub, e["to"][2], e["to"], 0, 10)
        if not (start and goal):
            return None
        idxs = self.region_edges(rng, [start, goal], pad=30)
        must = next((k for k, i in enumerate(idxs) if EDGES[i] is e), -1)
        return self.plain("transport-regional", rng, start, goal, hub, z=goal[2], edges=idxs,
                          mask=availability(rng, idxs, must), most=choose_most(rng, default_weight=0.45, big=False))

    def transport_full(self, rng):
        hub = rng.choice(self.hubs)
        found = self.stair_edges[hub.name]
        if not found:
            return None
        chosen = rng.choice(found)
        e = EDGES[chosen]
        start = pick_near(rng, hub, e["from"][2], e["from"], 0, 10)
        goal = pick_near(rng, hub, e["to"][2], e["to"], 0, 10)
        if not (start and goal):
            return None
        return self.plain("transport-full-graph", rng, start, goal, hub, z=goal[2], edges=ALL_EDGES,
                          mask=availability(rng, ALL_EDGES, chosen), most=rng.choice([None, 50000, 200000, 200000, 1_000_000]))

    def teleport(self, rng):
        hub = rng.choice(self.hubs)
        picked = self.route(rng, hub, 0, 20, 170)
        if not picked:
            return None
        start, goal = picked
        tele = teleports_for(rng, hub, 0, start, goal, 1.0)
        return self.plain("teleport", rng, start, goal, hub, teleports=tele,
                          penalty=rng.choice(PENALTIES), most=choose_most(rng, default_weight=0.4, big=False))

    def unreachable_limit(self, rng):
        hub = rng.choice(self.hubs)
        start = pick_walkable(rng, hub, 0)
        if not start:
            return None
        goal = pick_walkable(rng, hub, rng.choice([3, 3, 2, 1]))
        if not goal:
            goal = pick_near(rng, hub, 0, start, 5, 60, walkable=False) or start
        return self.plain("unreachable-limit", rng, start, goal, hub, edges=[], mask=[], teleports=[], goals=[goal],
                          most=rng.choice([50, 500, 5000, 50000, 200000]), single=rng.random() < 0.3)

    def unreachable_exhaust(self, rng):
        hub = rng.choice(self.hubs)
        z = rng.choice([0, 0, 0, 1, 2])
        found = closed_basin(rng, hub, z)
        if not found:
            return None
        index, seen = found
        start = hub.tile(index, z)
        goal = None
        for _ in range(40):
            other = pick_walkable(rng, hub, rng.choice([0, 0, 1, 2]))
            if other and (other[2] != z or (other[0] - hub.x0) * BOX + other[1] - hub.y0 not in seen):
                goal = other
                break
        if not goal:
            return None
        idxs = self.region_edges(rng, [start, goal]) if rng.random() < 0.4 else []
        return self.plain("unreachable-exhaust", rng, start, goal, hub, z=z, edges=idxs, mask=[False] * len(idxs),
                          teleports=[], goals=[goal], most=None, single=rng.random() < 0.3)

    def blocked_single(self, rng):
        hub = rng.choice(self.hubs)
        start = pick_walkable(rng, hub, 0)
        goal = pick_unwalkable_beside(rng, hub, 0, start) if start else None
        if not goal:
            return None
        return self.plain("blocked-single", rng, start, goal, hub, single=True, goals=[goal],
                          most=choose_most(rng, default_weight=0.2, big=False))

    def blocked_start(self, rng):
        hub = rng.choice(self.hubs)
        anchor = pick_walkable(rng, hub, 0)
        start = pick_unwalkable_beside(rng, hub, 0, anchor, 3) if anchor else None
        goal = pick_near(rng, hub, 0, start, 3, 40) if start else None
        if not goal:
            return None
        return self.plain("blocked-start", rng, start, goal, hub, most=choose_most(rng, default_weight=0.5, big=False))

    def goal_variety(self, rng):
        hub = rng.choice(self.hubs)
        start = pick_walkable(rng, hub, 0)
        if not start:
            return None
        roll = rng.random()
        near = pick_near(rng, hub, 0, start, 1, 30) or start
        if roll < 0.25:
            goals = [start]
        elif roll < 0.4:
            goals = []
        elif roll < 0.6:
            goals = [near, near, near]
        elif roll < 0.8:
            goals = [pick_walkable(rng, hub, rng.choice([0, 1, 2])) or near for _ in range(rng.randint(2, 5))]
        else:
            goals = [near, pick_walkable(rng, hub, 0) or near]
        return self.plain("goal-variety", rng, start, near, hub, goals=goals,
                          most=choose_most(rng, default_weight=0.5, big=False))

    def limit_tiny(self, rng):
        hub = rng.choice(self.hubs)
        picked = self.route(rng, hub, 0, 1, 40)
        if not picked:
            return None
        most = rng.choice([1, 1, 2, 3, 7, 12, 40, 40, 0, -5])
        return self.plain("limit-tiny", rng, *picked, hub, most=most)

    # -- scenes -------------------------------------------------------------------------------

    def live_scene(self, rng):
        hub = rng.choice(self.hubs)
        blocked_start = rng.random() < 0.2
        doc, (bx, by, sx, sy, margins, lo, hi, planes, solids) = live_scene(rng, hub)
        z = rng.choice([0, 0, 0, 1, 2])
        fl, so = planes[z], solids[z]
        spot = pick_standable(rng, fl, so, sx, sy, lo, hi)
        if spot is None:
            return None
        if blocked_start:
            x, y = spot
            if rng.random() < 0.5:
                so[x * sy + y] = 1          # an object stands on the start tile: steps off kept, nobody stands there
            else:
                shut_tile(fl, so, sx, sy, x, y)  # a shut tile: nothing goes in or out
            doc = base.live_doc(bx, by, sx, sy, planes, solid=solids, margins=margins)
        start = (bx + spot[0], by + spot[1], z)
        roll = rng.random()
        if roll < 0.45:
            goal = None
            for _ in range(60):
                other = pick_standable(rng, fl, so, sx, sy, lo, hi)
                if other and other != spot:
                    goal = (bx + other[0], by + other[1], z)
                    break
        elif roll < 0.8:
            goal = pick_near(rng, hub, z, start, 10, 90)
        else:
            goal = pick_walkable(rng, hub, rng.choice([0, 1, 2]))
        if goal is None:
            return None
        tiles = [start, goal]
        idxs = self.region_edges(rng, tiles, pad=20)
        return self.plain("live-scene", rng, start, goal, hub, z=z, edges=idxs, live=doc,
                          most=choose_most(rng, default_weight=0.55, big=False))

    def instance(self, rng):
        hub = rng.choice(self.hubs)
        found = self.stair_edges[hub.name]
        anchors = []
        for i in rng.sample(found, min(len(found), rng.randint(1, 3))):
            anchors.extend((EDGES[i]["from"], EDGES[i]["to"]))
        doc, (bx, by, size, planes_count, flags, solid, placed) = instance_scene(rng, hub, anchors)
        if not placed:
            return None
        tx0, ty0, tz0, k0, z, ox0, oy0 = rng.choice(placed)      # the start lies in this copy
        inside = ((ox0 * 8, oy0 * 8), ((ox0 + k0) * 8, (oy0 + k0) * 8))
        spot = pick_standable(rng, flags[z], solid[z], size, size, *inside)
        if spot is None:
            return None
        start = (bx + spot[0], by + spot[1], z)
        roll = rng.random()
        if roll < 0.55:                       # a tile of a template: the copies of it in the scene are the goals
            tx, ty, tz, k, *_ = (tx0, ty0, tz0, k0) if rng.random() < 0.7 else rng.choice(placed)
            goal = pick_near(rng, hub, tz, (tx + 4 * k, ty + 4 * k), 0, 4 * k - 1)
        elif roll < 0.8:
            other = pick_standable(rng, flags[z], solid[z], size, size, *inside)
            goal = (bx + other[0], by + other[1], z) if other else None
        else:
            goal = pick_walkable(rng, hub, rng.choice([0, 1, 2]))
        if goal is None:
            return None
        rects = [(tx - 12, ty - 12, tx + 8 * k + 12, ty + 8 * k + 12) for tx, ty, _, k, *_ in placed]
        idxs = edges_near(rng, rects, cap=140, far=10)
        landings = []
        if rng.random() < 0.4:
            tx, ty, tz, k, *_ = rng.choice(placed)
            landing = pick_near(rng, hub, tz, (tx + 4 * k, ty + 4 * k), 0, 4 * k - 1)
            if landing:
                landings.append(landing)
        return self.plain("instance", rng, start, goal, hub, z=z, edges=idxs, live=doc, teleports=landings,
                          most=choose_most(rng, default_weight=0.65, big=False))


FIND_FAMILIES = [
    # (kind, weight, method)
    ("walk-short", 1400, "walk_short"),
    ("walk-long", 1000, "walk_long"),
    ("walk-cross-hub", 700, "cross_hub"),
    ("transport-regional", 1500, "transport_regional"),
    ("transport-full-graph", 300, "transport_full"),
    ("teleport", 1200, "teleport"),
    ("unreachable-limit", 500, "unreachable_limit"),
    ("unreachable-exhaust", 400, "unreachable_exhaust"),
    ("blocked-single", 250, "blocked_single"),
    ("blocked-start", 150, "blocked_start"),
    ("goal-variety", 200, "goal_variety"),
    ("limit-tiny", 300, "limit_tiny"),
    ("live-scene", 1600, "live_scene"),
    ("instance", 500, "instance"),
]


# --------------------------------------------------------------------------------------------------
# Families of `boundedReach` scenarios
# --------------------------------------------------------------------------------------------------


class ReachBuilder:
    def __init__(self, builder: Builder):
        self.b = builder
        self.hubs = builder.hubs

    def doc(self, start, goals, idxs, mask, west, south, size):
        return {
            "start": base.pack(*start), "goals": [base.pack(*g) for g in goals],
            "transports": transport_arrays(idxs), "availability": mask,
            "west": west, "south": south, "size": size, "collision": "walker",
        }

    def square_about(self, rng, tiles, size):
        """A square of `size` tiles, placed at random so that it holds every tile; None when they are too far apart."""
        west_min = max(t[0] for t in tiles) - size + 1
        west_max = min(t[0] for t in tiles)
        south_min = max(t[1] for t in tiles) - size + 1
        south_max = min(t[1] for t in tiles)
        if west_min > west_max or south_min > south_max:
            return None
        return rng.randint(west_min, west_max), rng.randint(south_min, south_max)

    def walk(self, rng):
        hub = rng.choice(self.hubs)
        picked = self.b.route(rng, hub, 0, 2, 90)
        if not picked:
            return None
        start, goal = picked
        size = rng.choice([32, 64, 104, 104, 104, 160])
        square = self.square_about(rng, [start, goal], size)
        if not square:
            return None
        idxs = self.b.region_edges(rng, [start, goal], pad=20)
        return ("boundedReach", "reach-walk", self.doc(start, goal_list(rng, goal, hub, 0), idxs, availability(rng, idxs), *square, size))

    def transport(self, rng):
        hub = rng.choice(self.hubs)
        found = self.b.stair_edges[hub.name]
        if not found:
            return None
        e = EDGES[rng.choice(found)]
        start = pick_near(rng, hub, e["from"][2], e["from"], 0, 10)
        goal = pick_near(rng, hub, e["to"][2], e["to"], 0, 10)
        if not (start and goal):
            return None
        size = rng.choice([32, 64, 104, 104])
        square = self.square_about(rng, [start, goal, e["from"], e["to"]], size)
        if not square:
            return None
        idxs = self.b.region_edges(rng, [start, goal], pad=size)
        must = next((k for k, i in enumerate(idxs) if EDGES[i] is e), -1)
        return ("boundedReach", "reach-transport", self.doc(start, [goal], idxs, availability(rng, idxs, must), *square, size))

    def outside(self, rng):
        hub = rng.choice(self.hubs)
        picked = self.b.route(rng, hub, 0, 20, 120)
        if not picked:
            return None
        start, goal = picked
        size = rng.choice([16, 32, 64])
        west = rng.randint(start[0] - size + 1, start[0])
        south = rng.randint(start[1] - size + 1, start[1])
        roll = rng.random()
        if roll < 0.4:   # the goal lies outside
            pass
        elif roll < 0.7:  # the start lies outside the square
            west, south = goal[0] - rng.randint(0, size - 1), goal[1] - rng.randint(0, size - 1)
        else:             # goals both inside and outside
            goals = [goal, pick_near(rng, hub, 0, start, 1, max(1, size // 2)) or goal]
            idxs = self.b.region_edges(rng, [start, goal], pad=20)
            return ("boundedReach", "reach-outside", self.doc(start, goals, idxs, availability(rng, idxs), west, south, size))
        idxs = self.b.region_edges(rng, [start, goal], pad=20)
        return ("boundedReach", "reach-outside", self.doc(start, [goal], idxs, availability(rng, idxs), west, south, size))

    def large(self, rng):
        hub = rng.choice(self.hubs)
        picked = self.b.route(rng, hub, 0, 20, 170)
        if not picked:
            return None
        start, goal = picked
        size = rng.choice([200, 256, 400, 512])
        square = self.square_about(rng, [start, goal], size)
        if not square:
            return None
        idxs = self.b.region_edges(rng, [start, goal], pad=60)
        return ("boundedReach", "reach-large", self.doc(start, [goal], idxs, availability(rng, idxs), *square, size))

    def multi_plane(self, rng):
        hub = rng.choice(self.hubs)
        start = pick_walkable(rng, hub, 0)
        goal = pick_walkable(rng, hub, rng.choice([1, 2, 3]))
        if not (start and goal):
            return None
        size = rng.choice([64, 104, 160, 256])
        square = self.square_about(rng, [start, goal], size)
        if not square:
            return None
        idxs = self.b.region_edges(rng, [start, goal], pad=size // 2)
        return ("boundedReach", "reach-multi-plane", self.doc(start, [goal], idxs, availability(rng, idxs), *square, size))


REACH_FAMILIES = [
    ("reach-walk", 900, "walk"),
    ("reach-transport", 900, "transport"),
    ("reach-outside", 500, "outside"),
    ("reach-large", 300, "large"),
    ("reach-multi-plane", 400, "multi_plane"),
]


# --------------------------------------------------------------------------------------------------


def scaled(families: list, total: int) -> list:
    weight = sum(w for _, w, _ in families)
    counts = [max(1, round(total * w / weight)) for _, w, _ in families]
    counts[0] += total - sum(counts)
    return [(kind, n, method) for (kind, _, method), n in zip(families, counts)]


def write(path: Path, builder, families: list, total: int, label: str):
    """Writes `total` scenarios of `families` to `path`; `label` seeds the order of the scenarios, so the bytes do not depend on the file's name."""
    plan = [(kind, method, i) for kind, n, method in scaled(families, total) for i in range(n)]
    random.Random(f"{SEED}:plan:{label}").shuffle(plan)
    census: dict = defaultdict(int)
    size = 0
    with path.open("w", encoding="utf-8", newline="\n") as out:
        for kind, method, i in plan:
            for attempt in range(60):
                rng = random.Random(f"{SEED}:{kind}:{i}:{attempt}")
                made = getattr(builder, method)(rng)
                if made:
                    break
            else:
                sys.exit(f"no {kind} scenario could be made for #{i}")
            fn, tag, doc = made
            assert tag == kind, (tag, kind)
            text = json.dumps(doc, separators=(",", ":"))
            line = json.dumps({"fn": fn, "args": [text], "kind": kind}, separators=(",", ":"))
            out.write(line + "\n")
            size += len(line) + 1
            census[kind] += 1
    print(f"wrote {sum(census.values())} {path.name} lines, {size / 1048576:.1f} MiB", file=sys.stderr)
    for kind, n in sorted(census.items()):
        print(f"  {kind}: {n}", file=sys.stderr)


def census(path: Path):
    """What the scenarios found, counted from the file `FacadeReplay` writes under `-Dvitalite.shadow.results`
    (line number, kind, `equal` or `DIFFERENT`, the Java route's answer): per kind, how many ended in a route, how many
    took a transport or began with a teleport, how many explored more than 100,000 tiles, how many found nothing."""
    stats: dict = defaultdict(lambda: defaultdict(int))
    for text in path.read_text(encoding="utf-8").splitlines():
        _, kind, verdict, answer = text.split("\t", 3)
        s = stats[kind]
        s["scenarios"] += 1
        if verdict != "equal":
            s["DIFFERENT"] += 1
        if answer.startswith("error"):
            s["threw"] += 1
            continue
        doc = json.loads(answer)
        if "invalidInput" in doc:
            s["refused"] += 1
        elif "error" in doc:
            s["original threw " + doc["error"]["class"].rsplit(".", 1)[-1]] += 1
        elif "reached" in doc:
            s["reachable" if doc["reached"] else "not reachable"] += 1
        else:
            s["route" if doc["path"] else "no route"] += 1
            if len(doc["path"]) > 100:
                s["route over 100 tiles"] += 1
            if any(i >= 0 for i in doc["transportIdx"]):
                s["takes a transport"] += 1
            if doc["teleportIndex"] >= 0:
                s["begins with a teleport"] += 1
            if doc["tilesReached"] > 100_000:
                s["explores over 100,000 tiles"] += 1
    totals: dict = defaultdict(int)
    for kind in sorted(stats):
        print(f"{kind}: " + ", ".join(f"{n} {what}" for what, n in sorted(stats[kind].items(), key=lambda kv: (kv[0] != "scenarios", kv[0]))))
        for what, n in stats[kind].items():
            totals[what] += n
    print("all: " + ", ".join(f"{n} {what}" for what, n in sorted(totals.items(), key=lambda kv: (kv[0] != "scenarios", kv[0]))))


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--find", type=int, default=10000, help="`find` documents")
    parser.add_argument("--reach", type=int, default=3000, help="`boundedReach` documents")
    parser.add_argument("--out", type=Path, default=OUT_FIND)
    parser.add_argument("--out-reach", type=Path, default=OUT_REACH)
    parser.add_argument("--census", type=Path, help="count what the scenarios found from a results file instead of generating")
    args = parser.parse_args()
    if args.census:
        census(args.census)
        return

    hubs = [Hub(*h) for h in HUBS]
    dump_hubs(hubs)
    builder = Builder(hubs)
    if args.find:
        write(args.out, builder, FIND_FAMILIES, args.find, OUT_FIND.name)
    if args.reach:
        write(args.out_reach, ReachBuilder(builder), REACH_FAMILIES, args.reach, OUT_REACH.name)


if __name__ == "__main__":
    main()

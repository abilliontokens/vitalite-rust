#!/usr/bin/env python3
"""Deterministic input generator for the `pathfinder` unit (`com.tonic.seams.PathfinderSeam`).

Writes `rust/inputs/pathfinder.jsonl`, one `{"fn": ..., "args": [<document>]}` per line, in compact JSON.
Everything is seeded: two runs write identical bytes (given the same `collision.dat` and `transports.json`).

Run it with JDK 11 on the recording classpath (it calls `PathfinderDump.java` for the real map):

    export CLASSPATH="$(cmd.exe /c 'gradlew.bat -q -I rust\\tools\\print-classpath.gradle printAllDepCp --no-daemon' | tr -d '\\r')"
    python rust/tools/inputs/pathfinder.py            # PATHFINDER_SKIP_REAL=1 leaves the real routes out

The seam contract (every number an int, every tile `WorldPointUtil.compress`: `x | y << 14 | plane << 29`):

  find(doc) -> {"path":[tile..],"transportIdx":[int..],"tilesReached":int,"teleportIndex":int}
    doc = {"start":tile, "goals":[tile..],
           "transports":{"from":[tile..],"to":[tile..],"duration":[int..]},      parallel arrays
           "availability":[bool..],                  one per transport, same index
           "teleportDests":[tile..], "teleportPenalty":int, "mostTiles":int (optional), "single":bool,
           "live": null | {"baseX","baseY","sizeX","sizeY","margins":[W,S,E,N],
                           "flagsB64","solidB64","instanced","instBaseX","instBaseY","chunkDims":[[dx,dy]..],
                           "chunksB64"},
           "collision": null | {"table":[[tile,allFlags,walkable]..],"defaultAll":int,"defaultWalkable":0|1}}
  boundedReach(doc) -> {"reached":bool}
    doc = {"start", "goals", "transports", "availability", "west", "south", "size", "collision"}

`flagsB64` and `solidB64` are the Base64 of the four planes one after another, each indexed `x * sizeY + y`;
`chunksB64` is the Base64 of the template chunks as big-endian ints, plane by plane, each plane `dx` columns of
`dy` chunks (`cx * dy + cy`); the seam decodes with `java.util.Base64.getDecoder()` (padding may be left off, half a
padding or anything after it is refused). `collision: "walker"` (the real map) exists for a later shadow run and is
never recorded. The seam refuses (`{"invalidInput":"<field>"}`) a `mostTiles` above 10,000,000, a `size` above 512,
scenes above 512 tiles a side, negative margins and every document it cannot read, naming the first wrong field in
the order the documents above list them (a malformed document is "json"); a `mostTiles` of 0 or less is the
original's own `IllegalArgumentException`.

`rust-anything record` changes the first values of the first lines (in document order) of this file, so the first
200 lines are small hand cases, each with a different key first.

Sections, in file order: the small hand cases (the algorithm contract point by point, `find` then `boundedReach`),
seeded random `find` and `boundedReach` cases (the reach cases balanced between reachable and not), the big hand
cases (rasters and instances), input the seam refuses, and real routes over `transports.json` and the real
collision map (`collision.dat`), each with a table of what the real map answers in a box of at least 32 tiles
round the route.
"""

from __future__ import annotations

import base64
import json
import os
import random
import struct
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
RESOURCES = REPO / "api" / "src" / "main" / "resources" / "com" / "tonic" / "services" / "pathfinder"
OUT = REPO / "rust" / "inputs" / "pathfinder.jsonl"
DUMP = Path(__file__).with_name("PathfinderDump.java")
SEED = 20261213

# Flags.java
NW, N, NE, W, E, SW, S, SE = 0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80
STEPS = [(-1, 1, NW), (0, 1, N), (1, 1, NE), (-1, 0, W), (1, 0, E), (-1, -1, SW), (0, -1, S), (1, -1, SE)]
MOST_TILES = 10_000_000
INT_MAX, INT_MIN = 2**31 - 1, -(2**31)


def i32(v: int) -> int:
    v &= 0xFFFFFFFF
    return v - (1 << 32) if v & 0x80000000 else v


def pack(x: int, y: int, z: int = 0) -> int:
    """WorldPointUtil.compress, in 32-bit arithmetic."""
    return i32(x | (y << 14) | (z << 29))


def unpack(tile: int) -> tuple[int, int, int]:
    u = tile & 0xFFFFFFFF
    return u & 0x3FFF, (u >> 14) & 0x7FFF, (u >> 29) & 7


def chunk(template_x: int, template_y: int, plane: int = 0, rotation: int = 0) -> int:
    """An InstanceMap template chunk of the world tile (template_x, template_y) (multiples of 8)."""
    return i32((plane << 24) | ((template_x // 8) << 14) | ((template_y // 8) << 3) | (rotation << 1))


# --------------------------------------------------------------------------------------------------
# Worlds: what the static map answers, as a table
# --------------------------------------------------------------------------------------------------


def derive(is_open, x: int, y: int, z: int) -> int:
    """The directions out of an open tile when only open tiles can be stepped on and corners are not cut."""
    if not is_open(x, y, z):
        return 0
    flags = 0
    for dx, dy, bit in STEPS:
        if not is_open(x + dx, y + dy, z):
            continue
        if dx and dy and not (is_open(x + dx, y, z) and is_open(x, y + dy, z)):
            continue
        flags |= bit
    return flags


class World:
    """A rectangle of tiles whose openness is given; outside it every tile is open (`default_open`) or blocked.

    `raw[(x, y, z)] = (all, walkable)` overrides what the derived rules give for a tile.
    """

    def __init__(self, rect: tuple[int, int, int, int], planes=(0,), default_open=False):
        self.rect = rect  # x0, y0, x1, y1 inclusive
        self.planes = tuple(planes)
        self.default_open = default_open
        self.tiles: set[tuple[int, int, int]] = set()  # open tiles (default blocked) or blocked tiles (default open)
        self.raw: dict[tuple[int, int, int], tuple[int, int]] = {}

    def inside(self, x, y, z):
        x0, y0, x1, y1 = self.rect
        return x0 <= x <= x1 and y0 <= y <= y1 and z in self.planes

    def is_open(self, x, y, z) -> bool:
        if not self.inside(x, y, z):
            return self.default_open
        return ((x, y, z) not in self.tiles) if self.default_open else ((x, y, z) in self.tiles)

    def open(self, *tiles):
        for t in tiles:
            (self.tiles.discard if self.default_open else self.tiles.add)(t)
        return self

    def block(self, *tiles):
        for t in tiles:
            (self.tiles.add if self.default_open else self.tiles.discard)(t)
        return self

    def answer(self, x, y, z) -> tuple[int, int]:
        if (x, y, z) in self.raw:
            return self.raw[(x, y, z)]
        if not self.inside(x, y, z):
            return (255, 1) if self.default_open else (0, 0)
        return derive(self.is_open, x, y, z), 1 if self.is_open(x, y, z) else 0

    def default(self) -> tuple[int, int]:
        return (255, 1) if self.default_open else (0, 0)

    def table(self) -> dict:
        x0, y0, x1, y1 = self.rect
        default = self.default()
        rows = []
        for z in self.planes:
            for x in range(x0 - 1, x1 + 2):
                for y in range(y0 - 1, y1 + 2):
                    a = self.answer(x, y, z)
                    if a != default:
                        rows.append([pack(x, y, z), a[0], a[1]])
        for (x, y, z), a in sorted(self.raw.items()):
            if not self.inside(x, y, z) and a != default and [pack(x, y, z), a[0], a[1]] not in rows:
                rows.append([pack(x, y, z), a[0], a[1]])
        rows.sort()
        return {"table": rows, "defaultAll": default[0], "defaultWalkable": default[1]}


def ascii_world(rows: list[str], x0=3200, y0=3200, z=0, planes=None, default_open=False):
    """`#` blocked, anything else open; marks are the other characters. Row 0 is the northmost row."""
    h = len(rows)
    w = max(len(r) for r in rows)
    world = World((x0, y0, x0 + w - 1, y0 + h - 1), planes or (z,), default_open)
    marks: dict[str, tuple[int, int, int]] = {}
    for r, row in enumerate(rows):
        for c in range(w):
            ch = row[c] if c < len(row) else '#'
            x, y = x0 + c, y0 + h - 1 - r
            if default_open:
                if ch == '#':
                    world.tiles.add((x, y, z))
            elif ch != '#':
                world.tiles.add((x, y, z))
            if ch not in '#. ':
                marks[ch] = (x, y, z)
    return world, marks


def room(w, h, marks=None, walls=(), x0=3200, y0=3200, z=0, default_open=False):
    """A w x h room; marks and walls at (column, row) from the south-west corner."""
    rows = [['.'] * w for _ in range(h)]
    for cx, cy in walls:
        rows[h - 1 - cy][cx] = '#'
    for k, (cx, cy) in (marks or {}).items():
        rows[h - 1 - cy][cx] = k
    return ascii_world([''.join(r) for r in rows], x0, y0, z, default_open=default_open)


# --------------------------------------------------------------------------------------------------
# Documents
# --------------------------------------------------------------------------------------------------

FIND_KEYS = ["start", "goals", "transports", "availability", "teleportDests", "teleportPenalty", "mostTiles", "single", "live", "collision"]


def find_doc(world, start, goals, *, edges=(), availability=None, teleports=(), penalty=25, most=500, single=False,
             live=None, collision="table"):
    edges = list(edges)
    doc = {
        "start": start if isinstance(start, int) else pack(*start),
        "goals": [g if isinstance(g, int) else pack(*g) for g in goals],
        "transports": {
            "from": [e[0] if isinstance(e[0], int) else pack(*e[0]) for e in edges],
            "to": [e[1] if isinstance(e[1], int) else pack(*e[1]) for e in edges],
            "duration": [e[2] for e in edges],
        },
        "availability": list(availability) if availability is not None else [True] * len(edges),
        "teleportDests": [t if isinstance(t, int) else pack(*t) for t in teleports],
        "teleportPenalty": penalty,
    }
    if most is not None:
        doc["mostTiles"] = most
    doc["single"] = single
    doc["live"] = live
    doc["collision"] = world.table() if collision == "table" else collision
    return doc


def reach_doc(world, start, goals, *, edges=(), availability=None, west=3200, south=3200, size=104, collision="table"):
    doc = find_doc(world, start, goals, edges=edges, availability=availability, collision=collision)
    return {
        "start": doc["start"], "goals": doc["goals"], "transports": doc["transports"],
        "availability": doc["availability"], "west": west, "south": south, "size": size,
        "collision": doc["collision"],
    }


def rotated(doc: dict, first: str) -> dict:
    """The document with one key moved to the front (record changes the first values of a document)."""
    if first not in doc:
        return doc
    return {first: doc[first], **{k: v for k, v in doc.items() if k != first}}


def line(fn: str, doc) -> str:
    text = doc if isinstance(doc, str) else json.dumps(doc, separators=(",", ":"))
    return json.dumps({"fn": fn, "args": [text]}, separators=(",", ":"))


# --------------------------------------------------------------------------------------------------
# Live layers
# --------------------------------------------------------------------------------------------------


def live_flags(is_open, base_x, base_y, size_x, size_y, z):
    """Directions out of each tile of a scene plane, as LiveCollision.canMove gives them for open tiles."""
    out = bytearray(size_x * size_y)
    for x in range(size_x):
        for y in range(size_y):
            out[x * size_y + y] = derive(is_open, base_x + x, base_y + y, z)
    return out


def straighten(flags: bytearray, size_x, size_y, x, y):
    """LiveLayer.straightenTile: clear a tile's diagonal steps and the diagonal steps onto it."""
    if not (0 <= x < size_x and 0 <= y < size_y):
        return
    for dx, dy, bit in STEPS:
        if dx == 0 or dy == 0:
            continue
        flags[x * size_y + y] &= ~bit & 0xFF
        fx, fy = x + dx, y + dy
        if 0 <= fx < size_x and 0 <= fy < size_y:
            opposite = next(b for ddx, ddy, b in STEPS if (ddx, ddy) == (-dx, -dy))
            flags[fx * size_y + fy] &= ~opposite & 0xFF


def live_doc(base_x, base_y, size_x, size_y, planes, *, solid=None, margins=(1, 1, 1, 1), instanced=False,
             inst_base=(0, 0), chunk_dims=(), chunks=()):
    """`planes[p]` is a bytearray of size_x * size_y flags (None: all blocked); `solid[p]` likewise (0/1)."""
    cells = size_x * size_y
    flags = b"".join(bytes(planes[p]) if p < len(planes) and planes[p] is not None else bytes(cells) for p in range(4))
    solids = b"".join(bytes(solid[p]) if solid and p < len(solid) and solid[p] is not None else bytes(cells) for p in range(4))
    return {
        "baseX": base_x, "baseY": base_y, "sizeX": size_x, "sizeY": size_y, "margins": list(margins),
        "flagsB64": base64.b64encode(flags).decode(), "solidB64": base64.b64encode(solids).decode(),
        "instanced": instanced, "instBaseX": inst_base[0], "instBaseY": inst_base[1],
        "chunkDims": [list(d) for d in chunk_dims],
        "chunksB64": base64.b64encode(b"".join(struct.pack(">i", c) for c in chunks)).decode(),
    }


def open_live(is_open_by_plane, base_x, base_y, size_x, size_y, **kw):
    planes = [live_flags(is_open_by_plane.get(z, lambda x, y, z: False), base_x, base_y, size_x, size_y, z) for z in range(4)]
    return live_doc(base_x, base_y, size_x, size_y, planes, **kw)


# --------------------------------------------------------------------------------------------------
# Hand cases
# --------------------------------------------------------------------------------------------------

HAND: list[tuple[str, dict]] = []


def hand(name: str, doc: dict, fn="find"):
    HAND.append((fn, doc))


def hand_cases():
    # --- start, goal, shapes ------------------------------------------------------------------
    w, m = room(5, 5, {"S": (2, 2)})
    hand("start is goal", find_doc(w, m["S"], [m["S"]]))
    hand("start is goal, single", find_doc(w, m["S"], [m["S"]], single=True))
    w, m = room(10, 8, {"S": (0, 0), "G": (9, 7)})
    hand("diagonal across an open room", find_doc(w, m["S"], [m["G"]]))
    hand("diagonal across an open room, back", find_doc(w, m["G"], [m["S"]]))
    hand("open room, single", find_doc(w, m["S"], [m["G"]], single=True))
    w, m = room(9, 9, {"S": (4, 0), "G": (4, 8)})
    hand("straight up", find_doc(w, m["S"], [m["G"]]))
    w, m = room(15, 1, {"S": (0, 0), "G": (14, 0)})
    hand("corridor", find_doc(w, m["S"], [m["G"]]))
    w, m = room(11, 9, {"S": (1, 4), "G": (9, 4)}, walls=[(5, y) for y in range(0, 8)])
    hand("around a wall", find_doc(w, m["S"], [m["G"]]))
    w, m = room(11, 9, {"S": (1, 4), "G": (9, 4)}, walls=[(5, y) for y in range(0, 9)])
    hand("behind a full wall", find_doc(w, m["S"], [m["G"]], most=1000))
    w, m = room(7, 7, {"S": (0, 0), "G": (6, 6)}, walls=[(3, 3), (2, 3), (3, 2)])
    hand("corner cutting blocked", find_doc(w, m["S"], [m["G"]]))
    w, m = room(6, 6, {"S": (0, 0), "G": (5, 5), "A": (3, 3), "B": (2, 2)})
    w.raw[m["A"]] = (E | N, 1)            # one way: east and north only
    w.raw[(m["A"][0] + 1, m["A"][1], 0)] = (W | E | N | S, 1)
    hand("partial flags", find_doc(w, m["S"], [m["G"]]))
    w, m = room(6, 6, {"S": (1, 1), "G": (4, 1)})
    for x in range(3200, 3206):
        w.raw[(x, 3201, 0)] = (E, 1)      # a conveyor going east only
    hand("one-way row, with", find_doc(w, (3200, 3201, 0), [(3205, 3201, 0)]))
    hand("one-way row, against", find_doc(w, (3205, 3201, 0), [(3200, 3201, 0)], most=300))
    w, m = room(8, 8, {"S": (0, 0), "G": (7, 7)})
    for t in [(3203, 3203, 0), (3204, 3204, 0)]:
        w.raw[t] = (0xFF & ~(NE | SW), 1)   # a doorway crossed straight
    hand("doorway straightened", find_doc(w, m["S"], [m["G"]]))
    # --- goals -----------------------------------------------------------------------------------
    w, m = room(12, 6, {"S": (0, 3), "A": (11, 0), "B": (7, 5), "C": (7, 1)})
    hand("nearest of three goals", find_doc(w, m["S"], [m["A"], m["B"], m["C"]]))
    hand("goal order breaks a tie", find_doc(w, m["S"], [m["C"], m["B"]]))
    hand("duplicate goals", find_doc(w, m["S"], [m["B"], m["B"], m["B"]]))
    hand("no goals", find_doc(w, m["S"], []))
    hand("no goals, single", find_doc(w, m["S"], [], single=True))
    hand("single uses the first goal", find_doc(w, m["S"], [m["B"], m["A"]], single=True))
    w, m = room(8, 5, {"S": (0, 2), "G": (7, 2)})
    w.raw[m["G"]] = (255, 0)              # reachable by flags, not walkable
    hand("goal not walkable, areas", find_doc(w, m["S"], [m["G"]]))
    hand("goal not walkable, single (blocked tile)", find_doc(w, m["S"], [m["G"]], single=True))
    w, m = room(8, 5, {"S": (0, 2), "G": (7, 2)})
    w.raw[m["G"]] = (0, 1)                # walkable, no way out
    hand("goal walkable without exits, single", find_doc(w, m["S"], [m["G"]], single=True))
    w, m = room(8, 5, {"S": (0, 2), "G": (7, 2)})
    hand("goal on another plane", find_doc(w, m["S"], [(m["G"][0], m["G"][1], 1)], most=300))
    hand("goal outside the table", find_doc(w, m["S"], [(3300, 3300, 0)], most=300))
    hand("goal outside the table, single", find_doc(w, m["S"], [(3300, 3300, 0)], single=True, most=300))
    # --- tile limit --------------------------------------------------------------------------------
    w, m = room(9, 1, {"S": (0, 0), "G": (8, 0)})
    for limit in range(1, 13):
        hand(f"corridor, limit {limit}", find_doc(w, m["S"], [m["G"]], most=limit))
    w, m = room(5, 5, {"S": (2, 2)}, walls=[(c, 0) for c in range(5)] + [(c, 4) for c in range(5)] + [(0, c) for c in range(5)] + [(4, c) for c in range(5)])
    hand("sealed room, unreachable", find_doc(w, m["S"], [(3210, 3210, 0)], most=1000))
    hand("sealed room, limit 7", find_doc(w, m["S"], [(3210, 3210, 0)], most=7))
    hand("sealed room, limit 3, areas", find_doc(w, m["S"], [(3210, 3210, 0)], most=3, single=False))
    hand("sealed room, limit 1", find_doc(w, m["S"], [(3210, 3210, 0)], most=1))
    hand("limit 0 throws", find_doc(w, m["S"], [m["S"]], most=0))
    hand("limit -5 throws", find_doc(w, m["S"], [m["S"]], most=-5))
    hand("limit is the default (no limitedTo)", find_doc(w, m["S"], [m["S"]], most=MOST_TILES))
    hand("no limit given", find_doc(w, m["S"], [m["S"]], most=None))
    hand("no limit given, unreachable", find_doc(w, m["S"], [(3210, 3210, 0)], most=None))
    hand("limit above the default is refused", find_doc(w, m["S"], [m["S"]], most=MOST_TILES + 1))
    w, m = room(5, 5, {"S": (2, 2)}, default_open=True)
    hand("open world, limit 1", find_doc(w, m["S"], [(3300, 3300, 0)], most=1))
    hand("open world, limit 50", find_doc(w, m["S"], [(3300, 3300, 0)], most=50))
    hand("open world, limit 400", find_doc(w, m["S"], [(3300, 3300, 0)], most=400))
    hand("open world, goal in reach", find_doc(w, m["S"], [(3230, 3210, 0)], most=5000))
    # --- a blocked start -----------------------------------------------------------------------------
    w, m = room(9, 9, {"S": (4, 4), "G": (4, 7)})
    w.raw[m["S"]] = (0, 0)
    hand("blocked start, step off to the goal", find_doc(w, m["S"], [m["G"]]))
    w.raw[m["S"]] = (255, 0)
    hand("not walkable start with exits", find_doc(w, m["S"], [m["G"]]))
    w, m = room(9, 9, {"S": (4, 4), "G": (4, 8)})
    w.raw[m["S"]] = (0, 0)
    w.block((3204, 3205, 0), (3205, 3205, 0), (3203, 3205, 0))
    hand("blocked start, some tiles beside it blocked", find_doc(w, m["S"], [m["G"]]))
    w, m = room(9, 9, {"S": (4, 4), "G": (0, 0)})
    w.raw[m["S"]] = (0, 0)
    for dx in (-1, 0, 1):
        for dy in (-1, 0, 1):
            if dx or dy:
                w.block((3204 + dx, 3204 + dy, 0))
    hand("blocked start walled in", find_doc(w, m["S"], [m["G"]], most=100))
    w, m = room(9, 9, {"S": (4, 4), "G": (4, 7)})
    w.raw[m["S"]] = (0, 0)
    hand("blocked start, single", find_doc(w, m["S"], [m["G"]], single=True))
    hand("blocked start is the goal", find_doc(w, m["S"], [m["S"]]))
    w, m = room(9, 9, {"S": (4, 4), "G": (4, 7)})
    w.raw[m["S"]] = (0, 0)
    hand("blocked start, teleport beside it", find_doc(w, m["S"], [m["G"]], teleports=[(3204, 3206, 0)], penalty=0))
    for penalty in (0, 3, 25):
        hand(f"blocked start, a teleport lands on a tile beside it, penalty {penalty}", find_doc(w, m["S"], [m["G"]], teleports=[(3204, 3205, 0)], penalty=penalty))
    hand("blocked start, teleports land on the start and beside it", find_doc(w, m["S"], [m["G"]], teleports=[(3205, 3205, 0), m["S"], (3203, 3204, 0)], penalty=2))
    # --- teleports -----------------------------------------------------------------------------------
    for walk, label in ((25, "W25"), (26, "W26")):
        w, m = room(walk + 1, 1, {"S": (0, 0), "G": (walk, 0)})
        for penalty in (0, 23, 24, 25, 26, 27):
            hand(f"teleport {label} penalty {penalty}", find_doc(w, m["S"], [m["G"]], teleports=[(3200 + walk - 1, 3200, 0)], penalty=penalty))
    w, m = room(41, 1, {"S": (0, 0), "G": (40, 0)})
    for penalty in (0, 24, 25, 26, 29, 30, 31):
        hand(f"teleport 10 from the goal, penalty {penalty}", find_doc(w, m["S"], [m["G"]], teleports=[(3230, 3200, 0)], penalty=penalty))
    hand("teleport on the goal", find_doc(w, m["S"], [m["G"]], teleports=[m["G"]], penalty=25))
    hand("teleport on the start is never taken", find_doc(w, m["S"], [m["G"]], teleports=[m["S"]], penalty=0))
    hand("teleport not walkable is skipped", find_doc(w, m["S"], [m["G"]], teleports=[(3300, 3200, 0), (3235, 3200, 0)], penalty=0))
    hand("two teleports, the second is nearer", find_doc(w, m["S"], [m["G"]], teleports=[(3220, 3200, 0), (3236, 3200, 0)], penalty=3))
    hand("two teleports, the same landing", find_doc(w, m["S"], [m["G"]], teleports=[(3236, 3200, 0), (3236, 3200, 0)], penalty=3))
    hand("two teleports tie", find_doc(w, m["S"], [m["G"]], teleports=[(3237, 3200, 0), (3239, 3200, 0)], penalty=0))
    hand("negative penalty is zero", find_doc(w, m["S"], [m["G"]], teleports=[(3236, 3200, 0)], penalty=-7))
    hand("penalty beyond reach", find_doc(w, m["S"], [m["G"]], teleports=[(3236, 3200, 0)], penalty=INT_MAX))
    hand("teleport on another plane", find_doc(w, m["S"], [m["G"]], teleports=[(3236, 3200, 1)], penalty=0))
    hand("teleports and no goal", find_doc(w, m["S"], [], teleports=[(3236, 3200, 0), (3237, 3200, 0)], penalty=0))
    # --- transports ---------------------------------------------------------------------------------
    w, m = room(10, 6, {"S": (0, 0), "T": (3, 3), "G": (8, 4)})
    both = World((3200, 3200, 3209, 3205), (0, 1))
    both.tiles = {(x, y, z) for x in range(3200, 3210) for y in range(3200, 3206) for z in (0, 1)}
    up = (m["T"], (3203, 3203, 1), 2)
    hand("stairs up to a goal on the next plane", find_doc(both, m["S"], [(3208, 3204, 1)], edges=[up]))
    hand("stairs up, unavailable", find_doc(both, m["S"], [(3208, 3204, 1)], edges=[up], availability=[False], most=800))
    hand("stairs up, single", find_doc(both, m["S"], [(3208, 3204, 1)], edges=[up], single=True))
    down = ((3203, 3203, 1), (3203, 3203, 0), 1)
    hand("up and down", find_doc(both, m["S"], [(3205, 3203, 0)], edges=[up, down]))
    chain = [((3201, 3200, 0), (3201, 3200, 1), 1), ((3201, 3200, 1), (3201, 3200, 2), 1), ((3201, 3200, 2), (3209, 3205, 2), 4)]
    three = World((3200, 3200, 3209, 3205), (0, 1, 2))
    three.tiles = {(x, y, z) for x in range(3200, 3210) for y in range(3200, 3206) for z in (0, 1, 2)}
    hand("a chain of transports", find_doc(three, (3200, 3200, 0), [(3209, 3205, 2)], edges=chain))
    # ties between transports
    w, m = room(12, 3, {"S": (0, 1), "T": (4, 1), "D": (9, 1)})
    first_second = [(m["T"], m["D"], 2), (m["T"], m["D"], 2)]
    hand("two transports tie, the first is kept", find_doc(w, m["S"], [(3211, 3201, 0)], edges=first_second))
    hand("two transports tie, the first is unavailable", find_doc(w, m["S"], [(3211, 3201, 0)], edges=first_second, availability=[False, True]))
    hand("two transports, the second is quicker", find_doc(w, m["S"], [(3211, 3201, 0)], edges=[(m["T"], m["D"], 3), (m["T"], m["D"], 1)]))
    hand("two transports, the first is quicker", find_doc(w, m["S"], [(3211, 3201, 0)], edges=[(m["T"], m["D"], 1), (m["T"], m["D"], 3)]))
    hand("three transports, durations 4 2 2", find_doc(w, m["S"], [(3211, 3201, 0)], edges=[(m["T"], m["D"], 4), (m["T"], m["D"], 2), (m["T"], m["D"], 2)]))
    hand("two transports from two tiles to one", find_doc(w, m["S"], [(3211, 3201, 0)], edges=[((3205, 3201, 0), m["D"], 2), (m["T"], m["D"], 3)]))
    hand("all transports unavailable", find_doc(w, m["S"], [(3211, 3201, 0)], edges=first_second, availability=[False, False], most=400))
    # walking against a transport landing on the same tile in the same level
    w, m = room(14, 1, {"S": (0, 0), "G": (13, 0)})
    for walk_to in (5, 6, 7):  # the walk to the landing takes `walk_to` levels; the transport 2 * duration
        for duration in (2, 3, 4):
            edge = ((3200, 3200, 0), (3200 + walk_to, 3200, 0), duration)
            hand(f"walk {walk_to} against transport {2 * duration}", find_doc(w, m["S"], [m["G"]], edges=[edge]))
    w, m = room(14, 3, {"S": (0, 1), "G": (13, 1)})
    hand("transport lands on a tile walking reaches in the same level", find_doc(w, m["S"], [m["G"]], edges=[((3201, 3201, 0), (3204, 3200, 0), 1)]))
    hand("transport lands where walking is one level quicker", find_doc(w, m["S"], [m["G"]], edges=[((3201, 3201, 0), (3205, 3201, 0), 1)]))
    hand("transport lands one level before walking", find_doc(w, m["S"], [m["G"]], edges=[((3200, 3201, 0), (3204, 3201, 0), 1)]))
    # a door: a wall tile with a transport across
    w, m = room(11, 5, {"S": (1, 2), "G": (9, 2)}, walls=[(5, y) for y in range(0, 5)])
    door = ((3204, 3202, 0), (3206, 3202, 0), 1)
    hand("a transport across a wall", find_doc(w, m["S"], [m["G"]], edges=[door]))
    hand("a transport across a wall, unavailable", find_doc(w, m["S"], [m["G"]], edges=[door], availability=[False], most=600))
    w, m = room(11, 5, {"S": (1, 2), "G": (9, 2)}, walls=[(5, y) for y in range(1, 5)])
    hand("a detour or a transport", find_doc(w, m["S"], [m["G"]], edges=[((3204, 3202, 0), (3206, 3202, 0), 1)]))
    hand("a detour or a slow transport", find_doc(w, m["S"], [m["G"]], edges=[((3204, 3202, 0), (3206, 3202, 0), 5)]))
    # destinations
    w, m = room(8, 3, {"S": (0, 1), "G": (7, 1)})
    w.raw[(3205, 3201, 0)] = (255, 0)
    hand("transport lands on a tile that is not walkable", find_doc(w, m["S"], [m["G"]], edges=[((3201, 3201, 0), (3205, 3201, 0), 1)]))
    hand("transport to a tile outside the table", find_doc(w, m["S"], [(3500, 3500, 0)], edges=[((3201, 3201, 0), (3500, 3500, 0), 1)]))
    hand("transport out and on again", find_doc(w, m["S"], [m["G"]], edges=[((3201, 3201, 0), (3500, 3500, 0), 1), ((3500, 3500, 0), (3207, 3201, 0), 2)]))
    hand("transport back to the start", find_doc(w, m["S"], [m["G"]], edges=[((3201, 3201, 0), m["S"], 1)]))
    hand("transport from the start", find_doc(w, m["S"], [m["G"]], edges=[(m["S"], (3206, 3201, 0), 3)]))
    hand("transport from the goal", find_doc(w, m["S"], [m["G"]], edges=[(m["G"], m["S"], 1)]))
    hand("transport to the goal", find_doc(w, m["S"], [m["G"]], edges=[((3202, 3201, 0), m["G"], 1)]))
    hand("transport from an unreached tile", find_doc(w, m["S"], [m["G"]], edges=[((3400, 3400, 0), m["G"], 1)]))
    for duration in (INT_MIN, -4, 0, 1, 2, 5, 12, 1 << 30, 1_500_000_000, INT_MAX):
        hand(f"transport duration {duration}", find_doc(w, m["S"], [m["G"]], edges=[((3201, 3201, 0), (3206, 3201, 0), duration)]))
    hand("five transports from one tile", find_doc(w, m["S"], [m["G"]], edges=[((3201, 3201, 0), (3203 + i, 3201, 0), 1 + i % 3) for i in range(5)]))
    hand("transports and teleports", find_doc(w, m["S"], [m["G"]], edges=[((3201, 3201, 0), (3206, 3201, 0), 6)], teleports=[(3205, 3201, 0)], penalty=2))
    hand("huge penalty and a transport", find_doc(w, m["S"], [m["G"]], edges=[((3201, 3201, 0), (3206, 3201, 0), 6)], teleports=[(3205, 3201, 0)], penalty=INT_MAX))
    hand("transport landing after a held level", find_doc(w, m["S"], [m["G"]], edges=[((3201, 3201, 0), (3206, 3201, 0), 1 << 30)], teleports=[(3205, 3201, 0)], penalty=INT_MAX - 1))
    # taken at level 0 a transport of 2^30 ticks weighs one step (the product wraps negative), and one of 2^30 - 1 ticks
    # weighs 2^31 - 2, so its landing is held to the very end
    hand("a transport of 2^30 ticks from the start weighs one step", find_doc(w, m["S"], [m["G"]], edges=[(m["S"], (3206, 3201, 0), 1 << 30)]))
    hand("a transport of 2^30 - 1 ticks from the start weighs the most it can", find_doc(w, m["S"], [m["G"]], edges=[(m["S"], (3206, 3201, 0), (1 << 30) - 1)]))
    # transports that take no time still weigh a step: two of them tie and their landings join in the order listed
    pocket = World((3200, 3200, 3212, 3203))
    pocket.tiles = {(3200, 3200, 0)} | {(x, y, 0) for x in range(3210, 3213) for y in range(3200, 3204)}
    no_time = [((3200, 3200, 0), (3210, 3200, 0), 0), ((3200, 3200, 0), (3212, 3200, 0), -1)]
    hand("transports of no time tie at one step", find_doc(pocket, (3200, 3200, 0), [(3211, 3203, 0)], edges=no_time))
    hand("transports of no time tie at one step, the other way round", find_doc(pocket, (3200, 3200, 0), [(3211, 3203, 0)], edges=no_time[::-1]))
    hand("a transport of no time against one of a tick", find_doc(pocket, (3200, 3200, 0), [(3211, 3203, 0)], edges=[no_time[1], ((3200, 3200, 0), (3210, 3200, 0), 1)]))
    # A transport of 2^30 - 1 ticks weighs 2^31 - 2 steps: taken at level 3 its arrival level wraps (Java ints) to a
    # very negative one and the held tile joins the very next level; a teleport held at level 8 then wins, one at 12 not.
    w = World((3200, 3200, 3215, 3201))
    w.tiles = {(x, 3200, 0) for x in [*range(3200, 3204), *range(3208, 3216)]} | {(x, 3201, 0) for x in range(3208, 3216)}
    wrap = ((3203, 3200, 0), (3208, 3200, 0), (1 << 30) - 1)
    hand("an arrival level that wraps", find_doc(w, (3200, 3200, 0), [(3215, 3200, 0)], edges=[wrap]))
    for penalty in (2, 8, 12):
        hand(f"an arrival level that wraps, a teleport at level {penalty}", find_doc(w, (3200, 3200, 0), [(3215, 3200, 0)], edges=[wrap], teleports=[(3214, 3201, 0)], penalty=penalty))
    hand("an arrival level that wraps, then a second transport", find_doc(w, (3200, 3200, 0), [(3215, 3200, 0)], edges=[wrap, ((3210, 3200, 0), (3215, 3200, 0), 3)]))
    # Tiles of an instance that were copied from nowhere take no transport, whatever leaves packed tile -1.
    template = World((3192, 3192, 3223, 3223), (0, 1), default_open=True)
    nowhere = open_live({0: lambda x, y, z: 6400 <= x < 6408 and 6400 <= y < 6408}, 6400, 6400, 8, 8, margins=(0, 0, 0, 0), instanced=True,
                        inst_base=(6400, 6400), chunk_dims=[(1, 1)], chunks=[-1])
    hand("instance tiles without a template take no transport", find_doc(template, (6401, 6401, 0), [(6405, 6405, 0)], live=nowhere,
                                                                         edges=[(-1, (6405, 6405, 0), 1)], most=500))
    # --- the collision map is missing ----------------------------------------------------------------
    w, m = room(8, 3, {"S": (0, 1), "G": (7, 1)})
    hand("no collision map", find_doc(w, m["S"], [m["G"]], collision=None))
    hand("no collision map, single", find_doc(w, m["S"], [m["G"]], single=True, collision=None))
    hand("no collision map, no goals, single", find_doc(w, m["S"], [], single=True, collision=None))
    hand("no collision map, limit 0", find_doc(w, m["S"], [m["G"]], most=0, collision=None))
    cells = open_live({0: lambda x, y, z: 3200 <= x < 3216 and 3200 <= y < 3216}, 3200, 3200, 16, 16, margins=(0, 0, 0, 0))
    hand("no collision map, the layer covers the target, single", find_doc(w, (3202, 3202, 0), [(3205, 3205, 0)], single=True, live=cells, collision=None))
    hand("no collision map, the layer covers the target, areas", find_doc(w, (3202, 3202, 0), [(3205, 3205, 0)], live=cells, collision=None))
    hand("no collision map, the target is outside the layer, single", find_doc(w, (3202, 3202, 0), [(3250, 3205, 0)], single=True, live=cells, collision=None))
    hand("no collision map, solid target, single", find_doc(w, (3202, 3202, 0), [(3205, 3205, 0)], single=True, collision=None,
                                                                live=open_live({0: lambda x, y, z: 3200 <= x < 3216 and 3200 <= y < 3216}, 3200, 3200, 16, 16, margins=(0, 0, 0, 0),
                                                                               solid=[bytearray((1 if (x, y) == (5, 5) else 0) for x in range(16) for y in range(16))])))
    # --- packed arithmetic ----------------------------------------------------------------------------
    w = World((0, 0, 7, 7))
    w.tiles = {(x, y, 0) for x in range(8) for y in range(8)}
    hand("the south-west corner of the world", find_doc(w, (1, 1, 0), [(6, 6, 0)]))
    hand("starting on the corner", find_doc(w, (0, 0, 0), [(5, 3, 0)]))
    hand("goal on the corner", find_doc(w, (4, 4, 0), [(0, 0, 0)]))
    hand("the corner is a goal, areas", find_doc(w, (4, 0, 0), [(0, 7, 0)]))
    w = World((16376, 32760, 16383, 32767), (0, 7))
    w.tiles = {(x, y, z) for x in range(16376, 16384) for y in range(32760, 32768) for z in (0, 7)}
    hand("the north-east corner, plane 0", find_doc(w, (16378, 32762, 0), [(16383, 32767, 0)]))
    hand("the north-east corner, plane 7", find_doc(w, (16378, 32762, 7), [(16383, 32767, 7)]))
    hand("start past the corner", find_doc(w, (16383, 32767, 7), [(16376, 32760, 7)], most=200))
    # --- live layers --------------------------------------------------------------------------------------
    walls = lambda x, y, z: 3200 <= x < 3224 and 3200 <= y < 3224 and not (x == 3210 and y != 3215)
    layer = open_live({0: walls}, 3200, 3200, 24, 24, margins=(1, 1, 1, 1))
    outside = World((3195, 3195, 3229, 3229))
    hand("a live room with a wall and a gap", find_doc(outside, (3202, 3202, 0), [(3220, 3220, 0)], live=layer))
    hand("a live room, single", find_doc(outside, (3202, 3202, 0), [(3220, 3220, 0)], live=layer, single=True))
    hand("a live room, goal outside the layer", find_doc(outside, (3202, 3202, 0), [(3227, 3202, 0)], live=layer, most=300))
    outside = World((3195, 3195, 3229, 3229), default_open=True)
    hand("from the static map into the layer", find_doc(outside, (3197, 3205, 0), [(3220, 3220, 0)], live=layer))
    hand("from the layer into the static map", find_doc(outside, (3202, 3202, 0), [(3227, 3202, 0)], live=layer))
    wide = open_live({0: walls}, 3200, 3200, 24, 24, margins=(4, 3, 2, 6))
    hand("margins leave the border to the static map", find_doc(outside, (3197, 3205, 0), [(3220, 3220, 0)], live=wide))
    flags0 = live_flags(walls, 3200, 3200, 24, 24, 0)
    solid0 = bytearray(24 * 24)
    for x, y in [(8, 8), (9, 8), (10, 8), (10, 9)]:
        solid0[x * 24 + y] = 1
    hand("solid tiles that flags still step onto", find_doc(outside, (3202, 3208, 0), [(3218, 3208, 0)], live=live_doc(3200, 3200, 24, 24, [flags0], solid=[solid0])))
    foot = bytearray(flags0)
    foot[5 * 24 + 5] = 0x7E
    solid_foot = bytearray(24 * 24)
    solid_foot[5 * 24 + 5] = 1
    hand("start at the foot of a climb", find_doc(outside, (3205, 3205, 0), [(3212, 3212, 0)], live=live_doc(3200, 3200, 24, 24, [foot], solid=[solid_foot])))
    shut = bytearray(flags0)
    shut[5 * 24 + 5] = 0
    hand("shut start in the layer", find_doc(outside, (3205, 3205, 0), [(3212, 3212, 0)], live=live_doc(3200, 3200, 24, 24, [shut], solid=[solid_foot])))
    doorway = bytearray(flags0)
    for t in [(10, 15), (9, 15), (11, 15)]:
        straighten(doorway, 24, 24, *t)
    hand("a straightened doorway", find_doc(outside, (3202, 3202, 0), [(3220, 3220, 0)], live=live_doc(3200, 3200, 24, 24, [doorway])))
    upstairs = lambda x, y, z: 3205 <= x < 3215 and 3205 <= y < 3215
    two = open_live({0: walls, 1: upstairs}, 3200, 3200, 24, 24)
    outside2 = World((3195, 3195, 3229, 3229), (0, 1), default_open=True)
    hand("a transport up inside the layer", find_doc(outside2, (3202, 3202, 0), [(3212, 3212, 1)], live=two, edges=[((3204, 3204, 0), (3206, 3206, 1), 2)]))
    hand("goal on a plane the layer covers, no transport", find_doc(outside2, (3202, 3202, 0), [(3212, 3212, 1)], live=two, most=900))
    big_open = lambda x, y, z: 3200 <= x < 3304 and 3200 <= y < 3304 and (x % 13 != 6 or y % 29 in (3, 4, 5)) and (y % 17 != 9 or x % 31 in (7, 8))
    big = open_live({0: big_open}, 3200, 3200, 104, 104, margins=(4, 4, 4, 4))
    outside3 = World((3190, 3190, 3314, 3314), default_open=True)
    hand("a 104 by 104 scene", find_doc(outside3, (3204, 3204, 0), [(3298, 3290, 0)], live=big, most=40000))
    hand("a 104 by 104 scene, areas", find_doc(outside3, (3298, 3290, 0), [(3204, 3204, 0), (3280, 3210, 0)], live=big, most=40000))
    hand("a 104 by 104 scene, a goal too far for the limit", find_doc(outside3, (3204, 3204, 0), [(3250, 3500, 0)], live=big, most=15000))
    # --- instances ---------------------------------------------------------------------------------------------
    template = World((3192, 3192, 3223, 3223), (0, 1), default_open=True)
    inst_open = lambda x, y, z: 6400 <= x < 6424 and 6400 <= y < 6424
    for rotation in range(4):
        chunks = [chunk(3200 + 8 * ((c * 3 + r) % 2), 3200, 0, rotation if (c, r) == (0, 0) else 0) for c in range(3) for r in range(3)]
        layer = open_live({0: inst_open}, 6400, 6400, 24, 24, margins=(0, 0, 0, 0), instanced=True, inst_base=(6400, 6400), chunk_dims=[(3, 3)], chunks=chunks)
        edge = ((3203, 3201, 0), (3216, 3216, 0), 2)  # leaves a template tile of chunk (0, 0)
        hand(f"instance, chunk rotation {rotation}", find_doc(template, (6402, 6402, 0), [(3217, 3216, 0)], live=layer, edges=[edge], most=1500))
    # one template chunk copied twice, the goal a template tile
    chunks = [chunk(3200, 3200, 0, 0), chunk(3200, 3200, 0, 2), chunk(3208, 3200, 0, 1)] + [chunk(3200, 3208, 0, 3)] * 3 + [-1, chunk(3208, 3208, 1, 0), chunk(3200, 3200, 0, 0)]
    copies = open_live({0: inst_open, 1: lambda x, y, z: 6408 <= x < 6416 and 6408 <= y < 6416}, 6400, 6400, 24, 24, margins=(0, 0, 0, 0), instanced=True,
                       inst_base=(6400, 6400), chunk_dims=[(3, 3), (1, 1)], chunks=chunks + [chunk(3208, 3208, 0, 0)])
    hand("instance, a goal with several copies", find_doc(template, (6420, 6420, 0), [(3203, 3203, 0)], live=copies, most=2000))
    hand("instance, a goal with several copies, single", find_doc(template, (6420, 6420, 0), [(3203, 3203, 0)], live=copies, single=True, most=2000))
    # the player stands in the world at the template tile the goal names, the instance loaded elsewhere
    hand("instance, the start is the goal's template tile", find_doc(template, (3203, 3203, 0), [(3203, 3203, 0)], live=copies, most=300))
    hand("instance, the start is beside the goal's template tile", find_doc(template, (3204, 3203, 0), [(3203, 3203, 0)], live=copies, most=300))
    hand("instance, the start is beside the goal's template tile, single", find_doc(template, (3204, 3203, 0), [(3203, 3203, 0)], live=copies, single=True, most=300))
    hand("instance, a goal with no copy", find_doc(template, (6420, 6420, 0), [(3222, 3222, 0)], live=copies, most=2000))
    hand("instance, a transport leaving a template tile with copies", find_doc(template, (6420, 6420, 0), [(3203, 3203, 0)], live=copies,
                                                                               edges=[((3205, 3205, 0), (3210, 3210, 0), 3)], most=2000))
    hand("instance, a transport landing on a template tile with copies", find_doc(template, (6402, 6402, 0), [(6420, 6420, 0)], live=copies,
                                                                                  edges=[((3201, 3201, 0), (3203, 3203, 0), 1)], most=2000))
    hand("instance, a transport to another plane", find_doc(template, (6402, 6402, 0), [(3210, 3210, 1)], live=copies,
                                                            edges=[((3201, 3201, 0), (3209, 3209, 1), 1)], most=2000))
    hand("instance, no template chunks", find_doc(template, (6402, 6402, 0), [(3210, 3210, 0)], most=500,
                                                  live=open_live({0: inst_open}, 6400, 6400, 24, 24, margins=(0, 0, 0, 0), instanced=True, inst_base=(6400, 6400), chunk_dims=[], chunks=[]),
                                                  edges=[((6402, 6402, 0), (3210, 3210, 0), 1)]))
    hand("not an instance whatever the chunks say", find_doc(template, (6402, 6402, 0), [(3210, 3210, 0)], most=500,
                                                             live=open_live({0: inst_open}, 6400, 6400, 24, 24, margins=(0, 0, 0, 0), instanced=False, inst_base=(6400, 6400), chunk_dims=[(3, 3)], chunks=chunks[:9]),
                                                             edges=[((6402, 6402, 0), (3210, 3210, 0), 1)]))
    # tiles west or south of the instance's own origin lie at a negative scene offset and were copied from nowhere
    for base in ((6401, 6400), (6400, 6401)):
        off = open_live({0: inst_open}, 6400, 6400, 24, 24, margins=(0, 0, 0, 0), instanced=True, inst_base=base, chunk_dims=[(3, 3)],
                        chunks=[chunk(3200, 3200, 0, 0)] + [-1] * 8)
        for edge_from, start in (((3207, 3202, 0), (6400, 6402, 0)), ((3202, 3207, 0), (6402, 6400, 0))):
            hand(f"instance, a tile before the instance base {base}, {start}", find_doc(template, start, [(6420, 6420, 0)], live=off,
                                                                                  edges=[(edge_from, (6419, 6420, 0), 1)], most=800))
    # template chunks with high x, y and plane bits, every rotation: a transport leaves the template tile the start stands on
    def inverse(x, y, r):
        return [(x, y), (7 - y, x), (7 - x, 7 - y), (y, 7 - x)][r]
    for k, (tx, ty, tp) in enumerate([(4800, 3200, 0), (8184, 3200, 0), (3200, 9600, 0), (8184, 16376, 3), (4800, 9600, 2), (3200, 3200, 3), (3200, 3200, 2), (5000, 12000, 1)]):
        lx, ly = inverse(2, 1, k % 4)
        tall = open_live({0: inst_open}, 6400, 6400, 8, 8, margins=(0, 0, 0, 0), instanced=True, inst_base=(6400, 6400), chunk_dims=[(1, 1)], chunks=[chunk(tx, ty, tp, k % 4)])
        hand(f"instance, template chunk {tx},{ty} plane {tp} rotation {k % 4}", find_doc(template, (6402, 6401, 0), [(6407, 6406, 0)], live=tall,
                                                                                         edges=[((tx + lx, ty + ly, tp), (6407, 7 + 6400, 0), 0)], most=300))
    # a goal on each corner of its template chunk is found at its copy, whatever the rotation
    for rotation in range(4):
        corner = open_live({0: inst_open}, 6400, 6400, 8, 8, margins=(0, 0, 0, 0), instanced=True, inst_base=(6400, 6400), chunk_dims=[(1, 1)],
                           chunks=[chunk(3200, 3200, 0, rotation)])
        for cx, cy in ((0, 0), (7, 0), (0, 7), (7, 7)):
            hand(f"instance, a goal on the template chunk corner {cx},{cy}, rotation {rotation}",
                 find_doc(template, (6403, 6404, 0), [(3200 + cx, 3200 + cy, 0)], live=corner, most=300))
    # every copy of the goal is solid but the template tile itself can be stood on: the single target is not blocked
    solid_copies = open_live({0: inst_open}, 6400, 6400, 8, 8, margins=(0, 0, 0, 0), instanced=True, inst_base=(6400, 6400), chunk_dims=[(1, 1)],
                             chunks=[chunk(3200, 3200, 0, 0)], solid=[bytearray([1] * 64)])
    hand("instance, every copy of the goal is solid, single", find_doc(template, (3204, 3203, 0), [(3203, 3203, 0)], live=solid_copies, single=True, most=300))
    hand("instance, every copy of the goal is solid, areas", find_doc(template, (3204, 3203, 0), [(3203, 3203, 0)], live=solid_copies, most=300))
    # a chunk copied from nowhere (-1) is not the template chunk its bits would name
    nowhere = open_live({0: inst_open}, 6400, 6400, 8, 8, margins=(0, 0, 0, 0), instanced=True, inst_base=(6400, 6400), chunk_dims=[(1, 1)], chunks=[-1])
    lx, ly = inverse(1, 1, 3)
    hand("instance, a chunk copied from nowhere", find_doc(template, (6401, 6401, 0), [(6406, 6406, 0)], live=nowhere,
                                                           edges=[((8184 + lx, 16376 + ly, 3), (6406, 6406, 0), 0)], most=300))
    # a tile on plane 4 is never covered by a scene, whatever its x and y
    four = World((3200, 3200, 3211, 3200), (4,))
    four.tiles = {(x, 3200, 4) for x in range(3200, 3212)}
    under = open_live({0: lambda x, y, z: 3200 <= x < 3216 and 3200 <= y < 3216}, 3200, 3200, 16, 16, margins=(0, 0, 0, 0))
    hand("a route on plane 4 under a scene", find_doc(four, (3200, 3200, 4), [(3210, 3200, 4)], live=under))
    hand("a route on plane 4 under a scene, single", find_doc(four, (3200, 3200, 4), [(3210, 3200, 4)], live=under, single=True))
    # --- what the seam still accepts: a raster 512 tiles wide, an empty one, rows of 256 chunks ------------------
    strip = open_live({0: lambda x, y, z: 3200 <= x < 3712 and y == 3200}, 3200, 3200, 512, 1, margins=(0, 0, 0, 0))
    wide = World((3190, 3190, 3720, 3210), default_open=True)
    hand("a raster 512 tiles wide", find_doc(wide, (3200, 3200, 0), [(3711, 3200, 0)], live=strip, most=3000))
    hand("an empty raster", find_doc(wide, (3200, 3200, 0), [(3205, 3200, 0)], live=live_doc(3200, 3200, 0, 0, [], margins=(0, 0, 0, 0)), most=300))
    row = open_live({0: lambda x, y, z: 6400 <= x < 6408 and y == 6400}, 6400, 6400, 8, 1, margins=(0, 0, 0, 0), instanced=True, inst_base=(6400, 6400),
                    chunk_dims=[(256, 1), (1, 256)], chunks=[chunk(3200 + 8 * (i % 4), 3200) for i in range(256)] + [-1] * 256)
    hand("rows of 256 chunks", find_doc(template, (6401, 6400, 0), [(3204, 3200, 0)], live=row, most=300))
    # --- bounded reach -----------------------------------------------------------------------------------------
    w, m = room(30, 30, {"S": (2, 2), "G": (25, 25)}, walls=[(c, 15) for c in range(30)])
    far = ((3210, 3210, 0), (3225, 3225, 0), 1)
    hand_reach(w, m["S"], [m["G"]], edges=[far], west=3200, south=3200, size=104)
    hand_reach(w, m["S"], [m["G"]], edges=[far], west=3200, south=3200, size=104, availability=[False])
    hand_reach(w, m["S"], [m["G"]], edges=[((3210, 3214, 0), (3225, 3216, 0), 1)], west=3200, south=3200, size=104)
    hand_reach(w, m["S"], [m["G"]], edges=[((3210, 3214, 0), (3225, 3216, 0), 1)], west=3200, south=3200, size=16)
    hand_reach(w, m["S"], [m["G"]], edges=[((3210, 3214, 0), (3300, 3216, 0), 1), ((3300, 3216, 0), (3225, 3216, 0), 1)], west=3200, south=3200, size=104)
    hand_reach(w, m["S"], [m["G"]], edges=[((3210, 3214, 0), (3400, 3216, 0), 1), ((3400, 3216, 0), (3225, 3216, 0), 1)], west=3200, south=3200, size=104)
    hand_reach(w, m["S"], [m["G"]], edges=[((3210, 3214, 0), (3400, 3216, 0), 1), ((3400, 3216, 0), (3225, 3216, 0), 1)], west=3200, south=3200, size=300)
    hand_reach(w, m["S"], [m["G"]], edges=[((3210, 3214, 0), (3196, 3216, 0), 1), ((3196, 3216, 0), (3225, 3216, 0), 1)], west=3200, south=3200, size=104)
    hand_reach(w, m["S"], [m["G"]], edges=[((3210, 3214, 0), (3225, 3216, 0), 1)], west=3203, south=3200, size=104)
    hand_reach(w, m["S"], [m["G"]], edges=[((3210, 3214, 0), (3225, 3216, 0), 1)], west=3200, south=3200, size=30)
    hand_reach(w, m["S"], [m["G"]], edges=[((3210, 3214, 0), (3225, 3216, 0), 1)], west=3200, south=3200, size=25)
    hand_reach(w, m["S"], [m["G"], (3202, 3203, 0)], west=3200, south=3200, size=104)
    hand_reach(w, m["S"], [m["S"]], west=3200, south=3200, size=104)
    hand_reach(w, m["S"], [], west=3200, south=3200, size=104)
    hand_reach(w, m["S"], [m["G"]], west=3210, south=3210, size=40)
    hand_reach(w, (3500, 3500, 0), [m["G"]], west=3200, south=3200, size=104)
    hand_reach(w, m["S"], [(3500, 3500, 0)], west=3200, south=3200, size=104)
    hand_reach(w, m["S"], [m["G"]], west=3200, south=3200, size=0)
    hand_reach(w, m["S"], [m["G"]], west=3200, south=3200, size=-5)
    hand_reach(w, m["S"], [m["G"], (3203, 3201, 0)], west=3200, south=3200, size=104)
    hand_reach(w, m["S"], [m["G"]], west=3200, south=3200, size=512)
    two_planes = World((3200, 3200, 3229, 3229), (0, 1))
    two_planes.tiles = {(x, y, z) for x in range(3200, 3230) for y in range(3200, 3230) for z in (0, 1)}
    hand_reach(two_planes, (3202, 3202, 0), [(3225, 3225, 1)], edges=[((3210, 3210, 0), (3225, 3225, 1), 3)], west=3200, south=3200, size=104)
    hand_reach(two_planes, (3202, 3202, 0), [(3225, 3225, 1)], west=3200, south=3200, size=104)
    hand_reach(two_planes, (3202, 3202, 0), [(3225, 3225, 1)], edges=[((3210, 3210, 0), (3225, 3225, 1), 3), ((3210, 3210, 0), (3202, 3202, 0), 1)],
               availability=[True, False], west=3200, south=3200, size=104)
    hand_reach(w, m["S"], [m["G"]], collision=None, west=3200, south=3200, size=104)
    hand_reach(w, m["S"], [m["S"]], collision=None, west=3200, south=3200, size=104)
    hand_reach(w, m["S"], [], collision=None, west=3200, south=3200, size=104)
    hand_reach(w, (3500, 3500, 0), [m["G"]], collision=None, west=3200, south=3200, size=104)
    corner = World((0, 0, 7, 7))
    corner.tiles = {(x, y, 0) for x in range(8) for y in range(8)}
    hand_reach(corner, (1, 1, 0), [(6, 6, 0)], west=0, south=0, size=8)
    hand_reach(corner, (1, 1, 0), [(6, 6, 0)], west=0, south=0, size=6)
    hand_reach(corner, (0, 0, 0), [(7, 7, 0)], west=-3, south=-3, size=20)
    # Instance base near INT_MAX wraps cleanly in Java's InstanceMap.toLive arithmetic.
    wrap_w = World((3200, 3200, 3207, 3207), (0,), default_open=True)
    wrap_flags = [bytearray([0xFF] * 64), None, None, None]
    hand(
        "instance base_x INT_MAX wraps outside",
        find_doc(
            wrap_w,
            (3200, 3200, 0),
            [(3201, 3200, 0)],
            live=live_doc(
                6400,
                6400,
                8,
                8,
                wrap_flags,
                margins=(0, 0, 0, 0),
                instanced=True,
                inst_base=(INT_MAX, 6400),
                chunk_dims=[(1, 1)],
                chunks=[chunk(3200, 3200, 0, 0)],
            ),
            most=100,
        ),
    )
    hand(
        "instance base_x INT_MAX wraps into covered INT_MIN",
        find_doc(
            wrap_w,
            (3200, 3200, 0),
            [(3201, 3200, 0)],
            live=live_doc(
                INT_MIN,
                6400,
                8,
                8,
                wrap_flags,
                margins=(0, 0, 0, 0),
                instanced=True,
                inst_base=(INT_MAX, 6400),
                chunk_dims=[(1, 1)],
                chunks=[chunk(3200, 3200, 0, 0)],
            ),
            most=100,
        ),
    )
    hand(
        "instance base_y INT_MAX wraps",
        find_doc(
            wrap_w,
            (3200, 3200, 0),
            [(3200, 3201, 0)],
            live=live_doc(
                6400,
                6400,
                8,
                8,
                wrap_flags,
                margins=(0, 0, 0, 0),
                instanced=True,
                inst_base=(6400, INT_MAX),
                chunk_dims=[(1, 1)],
                chunks=[chunk(3200, 3200, 0, 0)],
            ),
            most=100,
        ),
    )


def hand_reach(world, start, goals, **kw):
    HAND.append(("boundedReach", reach_doc(world, start, goals, **kw)))


# --------------------------------------------------------------------------------------------------
# Input the seam refuses
# --------------------------------------------------------------------------------------------------


def refused_cases() -> list[tuple[str, object]]:
    w, m = room(6, 3, {"S": (0, 1), "G": (5, 1)})
    base = find_doc(w, m["S"], [m["G"]], edges=[((3201, 3201, 0), (3204, 3201, 0), 2)], teleports=[(3203, 3201, 0)])
    out: list[tuple[str, object]] = []

    def vary(**changes):
        doc = json.loads(json.dumps(base))
        for key, value in changes.items():
            if value is MISSING:
                doc.pop(key, None)
            else:
                doc[key] = value
        return doc

    MISSING = object()
    for text in ["", " ", "x", "{", "[]", "null", "0", "\"{}\"", "{}", "{\"start\":1,}", "{\"start\":01}", "\ufeff{}", "{\"a\":\"\\x\"}", "[1,2", "true"]:
        out.append(("find", text))
        out.append(("boundedReach", text))
    for key in FIND_KEYS:
        out.append(("find", vary(**{key: MISSING})))
    cases = {
        "start": ["1", 1.5, None, True, 2**31, -2**31 - 1, [1]],
        "goals": [1, None, [1.5], ["a"], [None], [2**31], {}],
        "transports": [None, [], {"from": [], "to": []}, {"from": [1], "to": [], "duration": []}, {"from": 1, "to": [], "duration": []},
                       {"from": [1], "to": [2], "duration": [1.0]}, {"from": [1, 2], "to": [2], "duration": [1, 1]},
                       {"from": [1], "to": [2], "duration": []}, {"from": [1], "to": [2], "duration": [1, 2]}],
        "availability": [[], [True, True], [1], None, "true", [None]],
        "teleportDests": [1, None, [0.5], ["x"]],
        "teleportPenalty": ["25", None, 25.0, 1e3, True],
        "mostTiles": [None, 1.5, "5", True, [5], 2**40],
        "single": [0, 1, None, "false", []],
        "live": [True, 0, "none", [], {}, {"baseX": 0}],
        "collision": [True, 0, "x", "Walker", [], {}, {"table": []}, {"defaultAll": 0, "defaultWalkable": 0},
                      {"table": [[1, 2]], "defaultAll": 0, "defaultWalkable": 0},
                      {"table": [[1, 2, 3, 4]], "defaultAll": 0, "defaultWalkable": 0},
                      {"table": [[1, 255, 1, 0]], "defaultAll": 0, "defaultWalkable": 0},
                      {"table": [[1, 256, 0]], "defaultAll": 0, "defaultWalkable": 0},
                      {"table": [[1, -1, 0]], "defaultAll": 0, "defaultWalkable": 0},
                      {"table": [[1, 255, 2]], "defaultAll": 0, "defaultWalkable": 0},
                      {"table": [[1, 255, 1]], "defaultAll": 256, "defaultWalkable": 0},
                      {"table": [[1, 255, 1]], "defaultAll": 0, "defaultWalkable": 2},
                      {"table": [[1, 255, 1]], "defaultAll": 0, "defaultWalkable": True},
                      {"table": [1], "defaultAll": 0, "defaultWalkable": 0},
                      {"table": "x", "defaultAll": 0, "defaultWalkable": 0}],
    }
    for key, values in cases.items():
        for value in values:
            out.append(("find", vary(**{key: value})))
    live_ok = open_live({0: lambda x, y, z: 3200 <= x < 3208 and 3200 <= y < 3208}, 3200, 3200, 8, 8)

    def resized(text, delta):
        """The Base64 of the same bytes with `delta` bytes more (zeros) or fewer."""
        raw = base64.b64decode(text)
        return base64.b64encode(raw + bytes(delta) if delta > 0 else raw[:delta]).decode()
    live_cases = {
        "baseX": ["0", None, 1.5], "sizeX": [-1, 513, 8.0, "8"], "sizeY": [-1, 513], "margins": [[0, 0, 0], [0, 0, 0, -1], [0, 0, 0, 0, 0], "x"],
        "flagsB64": ["!!", "", 5, None, live_ok["flagsB64"][:-4], live_ok["flagsB64"] + "AAAA", resized(live_ok["flagsB64"], 3), resized(live_ok["flagsB64"], -1), resized(live_ok["flagsB64"], -3)],
        "solidB64": ["!!", "", live_ok["solidB64"] + "AAAA", live_ok["solidB64"][:-4], resized(live_ok["solidB64"], 3), resized(live_ok["solidB64"], -1), resized(live_ok["solidB64"], -3)],
        "instanced": [0, "true", None], "instBaseX": ["x"], "instBaseY": [None], "chunkDims": [None, 1, [[1]], [[1, 2, 3]], [[257, 1]], [[-1, 1]], [[1, 1]] * 5, [["a", 1]]],
        "chunksB64": ["AAAA", 5, None, "!"],
    }
    for key, values in live_cases.items():
        for value in values:
            live = json.loads(json.dumps(live_ok))
            live[key] = value
            out.append(("find", vary(live=live)))
    live = json.loads(json.dumps(live_ok))
    live.pop("margins")
    out.append(("find", vary(live=live)))
    # chunks of five planes with the bytes to match (refused), and of four planes (taken)
    for planes in (5, 4):
        live = json.loads(json.dumps(live_ok))
        live["chunkDims"] = [[1, 1]] * planes
        live["chunksB64"] = base64.b64encode(struct.pack(f">{planes}i", *[-1] * planes)).decode()
        out.append(("find", vary(live=live)))
    # base64 the JDK's decoder takes or refuses: padding left off, spare bits set, a dangling unit, a space
    inst = open_live({0: lambda x, y, z: 3200 <= x < 3208 and 3200 <= y < 3208}, 3200, 3200, 8, 8, margins=(0, 0, 0, 0), instanced=True,
                     inst_base=(3200, 3200), chunk_dims=[(1, 1)], chunks=[chunk(3200, 3200)])
    canon = inst["chunksB64"]
    alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
    spare = alphabet[(alphabet.index(canon[-3]) + 1) % 64]
    for text in [canon, canon.rstrip("="), canon[:-1], canon + "=", canon[:-3] + spare + "==", canon[:-3] + spare, canon[:4] + " " + canon[4:],
                 canon + "\n", canon.replace("=", "A"), "=" + canon, canon[:-2], canon[:-4], canon[:-4] + "=" * 4, canon.replace("g", "-"),
                 canon[:-3], canon[:-3] + "=", canon + "AAAA", canon[:-4] + "=", canon[:2] + "=" + canon[2:]]:
        live = json.loads(json.dumps(inst))
        live["chunksB64"] = text
        out.append(("find", vary(live=live)))
    # three chunks make whole groups: a stray character or padding after them
    inst3 = open_live({0: lambda x, y, z: 3200 <= x < 3208 and 3200 <= y < 3208}, 3200, 3200, 8, 8, margins=(0, 0, 0, 0), instanced=True,
                      inst_base=(3200, 3200), chunk_dims=[(3, 1)], chunks=[chunk(3200, 3200), -1, chunk(3208, 3200)])
    c3 = inst3["chunksB64"]
    for text in [c3, c3 + "A", c3 + "=", c3 + "AA", c3 + "AAA", c3 + "A=", c3 + "AA==", c3 + "AAA=", c3[:-1], c3[:-2] + "=="]:
        live = json.loads(json.dumps(inst3))
        live["chunksB64"] = text
        out.append(("find", vary(live=live)))
    for text in [live_ok["flagsB64"].rstrip("="), live_ok["flagsB64"] + "\n", live_ok["flagsB64"][:-4] + "A" + live_ok["flagsB64"][-3:]]:
        live = json.loads(json.dumps(live_ok))
        live["flagsB64"] = text
        out.append(("find", vary(live=live)))
    rbase = reach_doc(w, m["S"], [m["G"]])

    def rvary(**changes):
        doc = json.loads(json.dumps(rbase))
        for key, value in changes.items():
            if value is MISSING:
                doc.pop(key, None)
            else:
                doc[key] = value
        return doc

    for key in rbase:
        out.append(("boundedReach", rvary(**{key: MISSING})))
    for key, values in {"west": ["0", None, 1.5], "south": [[1]], "size": [513, 2**31 - 1, "104", None, 1e2], "start": [None],
                        "goals": [None, [1.0]], "collision": ["walker1", 3, {"table": []}], "availability": [[], [None]]}.items():
        for value in values:
            out.append(("boundedReach", rvary(**{key: value})))
    # two faults at once: the seam names the field it checks first
    bad = {"start": "1", "goals": 1, "transports": None, "availability": [None], "teleportDests": 1, "teleportPenalty": "25",
           "mostTiles": 1.5, "single": 1, "live": True, "collision": True}
    for i, first in enumerate(bad):
        for second in list(bad)[i + 1:]:
            out.append(("find", vary(**{first: bad[first], second: bad[second]})))
    bad = {"start": None, "goals": None, "transports": None, "availability": [None], "west": "0", "south": [1], "size": 513, "collision": True}
    for i, first in enumerate(bad):
        for second in list(bad)[i + 1:]:
            out.append(("boundedReach", rvary(**{first: bad[first], second: bad[second]})))
    return out


# --------------------------------------------------------------------------------------------------
# Random cases
# --------------------------------------------------------------------------------------------------

DURATIONS = [-1, 0, 1, 1, 1, 2, 2, 3, 5, 12]
PENALTIES = [-3, 0, 1, 5, 24, 25, 25, 26, 40, 90]
LIMITS = [1, 2, 7, 40, 300, 1500, 4000]


def random_world(rng: random.Random, planes=(0,)) -> World:
    """A small box: random blocked tiles of some density, derived flags or raw random ones."""
    side_x, side_y = (rng.randint(4, 12), rng.randint(4, 12)) if rng.random() < 0.9 else (rng.randint(12, 24), rng.randint(12, 24))
    base_x = rng.choice([3200, 3200, 3000, 2600, 3500, 100, 0, 1, 2, 16300, 6400])
    base_y = rng.choice([3200, 3200, 3400, 2900, 9500, 100, 0, 1, 2, 32700, 4100])
    world = World((base_x, base_y, base_x + side_x - 1, base_y + side_y - 1), planes, default_open=False)
    density = rng.choice([0.0, 0.1, 0.2, 0.3, 0.45])
    default_open = density < 0.5 and rng.random() < 0.7
    world.default_open = default_open
    for z in planes:
        for x in range(base_x, base_x + side_x):
            for y in range(base_y, base_y + side_y):
                blocked = rng.random() < density
                if default_open and blocked:
                    world.tiles.add((x, y, z))
                elif not default_open and not blocked:
                    world.tiles.add((x, y, z))
    style = rng.choice(["derived", "derived", "derived", "raw", "mixed"])
    if style != "derived":
        for z in planes:
            for x in range(base_x, base_x + side_x):
                for y in range(base_y, base_y + side_y):
                    if rng.random() < (0.25 if style == "mixed" else 0.6):
                        walk = 1 if rng.random() < 0.8 else 0
                        flags = rng.choice([255, 255, 0, rng.randrange(256), rng.randrange(256)])
                        world.raw[(x, y, z)] = (flags, walk)
    return world


def long_world(rng: random.Random, planes=(0,)) -> World:
    """An open plane with a few wall segments, so that routes are 12 to 40 steps long."""
    side = rng.randint(20, 40)
    base_x = rng.choice([3200, 3000, 2600, 100, 6400])
    base_y = rng.choice([3200, 3400, 4100, 100])
    world = World((base_x, base_y, base_x + side - 1, base_y + side - 1), planes, default_open=True)
    for z in planes:
        for _ in range(rng.randint(2, 4)):
            length = rng.randint(5, side - 3)
            gaps = {rng.randrange(length) for _ in range(rng.randint(1, 2))}
            if rng.random() < 0.5:
                y = base_y + rng.randint(3, side - 4)
                x = base_x + rng.randint(0, side - length)
                world.tiles |= {(x + i, y, z) for i in range(length) if i not in gaps}
            else:
                x = base_x + rng.randint(3, side - 4)
                y = base_y + rng.randint(0, side - length)
                world.tiles |= {(x, y + i, z) for i in range(length) if i not in gaps}
    return world


def tile_in(rng, world: World, z=None):
    x0, y0, x1, y1 = world.rect
    return (rng.randint(x0 - 1, x1 + 1), rng.randint(y0 - 1, y1 + 1), z if z is not None else rng.choice(world.planes))


def walkable_tiles(world: World) -> list[tuple[int, int, int]]:
    x0, y0, x1, y1 = world.rect
    return [(x, y, z) for z in world.planes for x in range(x0, x1 + 1) for y in range(y0, y1 + 1) if world.answer(x, y, z)[1]]


def pick(rng, world: World, tiles, outside=0.04):
    """A walkable tile of the world, now and then any tile at all."""
    if tiles and rng.random() >= outside:
        return rng.choice(tiles)
    return tile_in(rng, world)


def random_edges(rng, world: World, tiles, count: int):
    edges = []
    for _ in range(count):
        a = pick(rng, world, tiles)
        if rng.random() < 0.3 and edges:
            a = rng.choice(edges)[0]
        roll = rng.random()
        if roll < 0.7:
            b = pick(rng, world, tiles)
        elif roll < 0.85:
            b = (a[0] + rng.randint(-3, 3), a[1] + rng.randint(-3, 3), rng.choice(world.planes + (0, 1)))
        else:
            b = (rng.randint(0, 16383), rng.randint(0, 32767), rng.randint(0, 3))
        edges.append((a, b, rng.choice(DURATIONS)))
    return edges


def random_live(rng, world: World):
    """A layer over (part of) the world's rectangle: rasters derived from a random subset of it."""
    x0, y0, x1, y1 = world.rect
    size_x, size_y = rng.randint(4, 14), rng.randint(4, 14)
    base_x, base_y = x0 + rng.randint(-3, 3), y0 + rng.randint(-3, 3)
    if base_x < 0 or base_y < 0:
        base_x, base_y = max(base_x, 0), max(base_y, 0)
    holes = {(rng.randint(base_x, base_x + size_x - 1), rng.randint(base_y, base_y + size_y - 1)) for _ in range(rng.randint(0, size_x * size_y // 4))}

    def is_open(x, y, z):
        return base_x <= x < base_x + size_x and base_y <= y < base_y + size_y and (x, y) not in holes

    planes = []
    solid = []
    for z in range(4):
        if z not in world.planes and rng.random() < 0.7:
            planes.append(None)
            solid.append(None)
            continue
        flags = live_flags(is_open, base_x, base_y, size_x, size_y, z)
        for _ in range(rng.randint(0, 3)):
            straighten(flags, size_x, size_y, rng.randrange(size_x), rng.randrange(size_y))
        if rng.random() < 0.15:
            for i in range(len(flags)):
                if rng.random() < 0.1:
                    flags[i] = rng.randrange(256)
        planes.append(flags)
        s = bytearray(size_x * size_y)
        for i in range(len(s)):
            if rng.random() < 0.08:
                s[i] = 1
        solid.append(s)
    margins = tuple(rng.choice([0, 0, 1, 1, 2, 5]) for _ in range(4))
    instanced = rng.random() < 0.35
    kwargs = {}
    if instanced:
        margins = (0, 0, 0, 0) if rng.random() < 0.8 else margins
        dims = [(rng.randint(1, 3), rng.randint(1, 3)) for _ in range(rng.randint(0, 3))]
        chunks = []
        for plane, (dx, dy) in enumerate(dims):
            for _ in range(dx * dy):
                if rng.random() < 0.15:
                    chunks.append(-1)
                else:
                    tx = (x0 + rng.randint(-8, 16)) // 8 * 8
                    ty = (y0 + rng.randint(-8, 16)) // 8 * 8
                    chunks.append(chunk(max(tx, 0), max(ty, 0), rng.choice(world.planes + (0,)), rng.randrange(4)))
        kwargs = dict(instanced=True, inst_base=(base_x + rng.choice([0, 0, 1, -1]), base_y + rng.choice([0, 0, 2])), chunk_dims=dims, chunks=chunks)
    return live_doc(base_x, base_y, size_x, size_y, planes, solid=solid, margins=margins, **kwargs)


def near(rng, tiles, tile, radius=3):
    """A walkable tile within `radius` of `tile`, or the tile itself."""
    close = [t for t in tiles if t[2] == tile[2] and max(abs(t[0] - tile[0]), abs(t[1] - tile[1])) <= radius]
    return rng.choice(close) if close else tile


def random_find(rng: random.Random):
    long_route = rng.random() < 0.3
    planes = rng.choice([(0,), (0,), (0,), (0, 1), (0, 1, 2), (1,)])
    world = long_world(rng, planes) if long_route else random_world(rng, planes)
    tiles = walkable_tiles(world)
    start = pick(rng, world, tiles)
    if long_route:
        far = [t for t in tiles if t[2] == start[2] and 12 <= max(abs(t[0] - start[0]), abs(t[1] - start[1])) <= 40]
        goals = [rng.choice(far)] if far else [pick(rng, world, tiles)]
        goals += [pick(rng, world, tiles) for _ in range(rng.choice([0, 0, 1]))]
    else:
        goals = [pick(rng, world, tiles) for _ in range(rng.choice([0, 1, 1, 1, 1, 2, 3, 5]))]
        if goals and rng.random() < 0.4:
            goals[0] = start if rng.random() < 0.15 else near(rng, tiles, start, 6)
    edges = random_edges(rng, world, tiles, rng.choice([0, 0, 1, 2, 3, 6, 10] if not long_route else [0, 1, 2, 4]))
    if goals and rng.random() < 0.55:
        # a shortcut from near the start to near the goal, now and then twice from the same tile
        a, b = near(rng, tiles, start), near(rng, tiles, goals[0])
        edges.append((a, b, rng.choice([1, 1, 2, 3, 4])))
        if rng.random() < 0.4:
            edges.append((a, b if rng.random() < 0.6 else near(rng, tiles, goals[0]), rng.choice([1, 2, 2, 3])))
    if edges and rng.random() < 0.3:
        edges.append((edges[0][0], edges[0][1], rng.choice(DURATIONS)))
    availability = [rng.random() < 0.85 for _ in edges]
    if goals and rng.random() < (0.6 if long_route else 0.35):
        teleports = [(goals[0][0] + rng.randint(-10, 10), goals[0][1] + rng.randint(-10, 10), goals[0][2]) for _ in range(rng.choice([1, 1, 2]))]
    else:
        teleports = [pick(rng, world, tiles) for _ in range(rng.choice([0, 0, 0, 1, 2]))]
    if teleports and rng.random() < 0.2:
        teleports.append(teleports[0])
    live = random_live(rng, world) if rng.random() < (0.2 if long_route else 0.3) else None
    single = rng.random() < 0.3
    most = rng.choice([3000, 6000, 6000, 6000, 40, 300]) if long_route else rng.choice([2, 12, 12, 60, 150, 1500, 1500, 4000, 4000, 4000])
    if rng.random() < 0.03:
        most = rng.choice([0, -1])
    collision = "table"
    if rng.random() < 0.02:
        collision = None
    return find_doc(world, start, goals, edges=edges, availability=availability, teleports=teleports, penalty=rng.choice(PENALTIES),
                    most=most, single=single, live=live, collision=collision)


def random_reach(rng: random.Random):
    planes = rng.choice([(0,), (0,), (0, 1)])
    world = random_world(rng, planes)
    tiles = walkable_tiles(world)
    x0, y0, x1, y1 = world.rect
    start = pick(rng, world, tiles)
    goals = [pick(rng, world, tiles) for _ in range(rng.choice([0, 1, 1, 2, 4]))]
    edges = random_edges(rng, world, tiles, rng.choice([0, 1, 2, 4, 8]))
    availability = [rng.random() < 0.8 for _ in edges]
    side = max(x1 - x0, y1 - y0) + 1
    west = x0 + rng.choice([0, 0, 0, 1, -1, 3])
    south = y0 + rng.choice([0, 0, 0, 1, -1, 3])
    size = rng.choice([side, side, side + 2, side - 2, side // 2, 0, 1, 40])
    collision = None if rng.random() < 0.03 else "table"
    return reach_doc(world, start, goals, edges=edges, availability=availability, west=west, south=south, size=size, collision=collision)


def reach_replica(doc: dict):
    """True or false as `BoundedReach.anyReachable` answers for a table document; only used to balance the random cases."""
    table = doc["collision"]
    if not isinstance(table, dict):
        return None
    rows = {t: a for t, a, _w in table["table"]}
    west, south, size = doc["west"], doc["south"], doc["size"]

    def inside(tile):
        x, y, _z = unpack(tile)
        return 0 <= x - west < size and 0 <= y - south < size

    goals = {g for g in doc["goals"] if inside(g)}
    if not goals or not inside(doc["start"]):
        return False
    leaving: dict = {}
    for f, t, ok in zip(doc["transports"]["from"], doc["transports"]["to"], doc["availability"]):
        if ok:
            leaving.setdefault(f, []).append(t)
    seen, todo = {doc["start"]}, [doc["start"]]
    while todo:
        node = todo.pop()
        if node in goals:
            return True
        x, y, z = unpack(node)
        open_ = rows.get(node, table["defaultAll"])
        nexts = [pack(x + dx, y + dy, z) for dx, dy, bit in STEPS if open_ & bit] + leaving.get(node, [])
        for n in nexts:
            if inside(n) and n not in seen:
                seen.add(n)
                todo.append(n)
    return False


# --------------------------------------------------------------------------------------------------
# Real routes: transports.json and the real collision map
# --------------------------------------------------------------------------------------------------

# Where the real routes go: a name, the planes of the table, then (start, goal, ...) anchors that are snapped to
# the nearest walkable tile. `teleports` are landing tiles of real teleports that lie in the box.
REAL_TELEPORTS = [(3222, 3218, 0), (3213, 3424, 0), (2964, 3379, 0), (2757, 3478, 0), (2662, 3307, 0), (3093, 3244, 0), (3164, 3487, 0), (3094, 3491, 0)]


def load_transports():
    edges = json.loads((RESOURCES / "transports.json").read_text(encoding="utf-8"))
    out = []
    for e in edges:
        loc, dest = e["location"], e["destination"]
        out.append({
            "from": (loc["worldX"], loc["worldY"], loc["plane"]), "to": (dest["worldX"], dest["worldY"], dest["plane"]),
            "duration": e["duration"], "name": e["name"], "requirements": "requirements" in e,
        })
    return out


def dump_boxes(boxes: list[tuple[int, int, int, int, int]]) -> dict:
    """{(plane, x0, y0, x1, y1): {(x, y): (all, walkable)}} from the real map, via PathfinderDump.java."""
    text = "".join(f"{p} {x0} {y0} {x1} {y1}\n" for p, x0, y0, x1, y1 in boxes)
    run = subprocess.run(["java", "-cp", os.environ["CLASSPATH"], str(DUMP)], input=text.encode(), capture_output=True, check=False)
    if run.returncode != 0:
        sys.exit(f"PathfinderDump failed:\n{run.stderr.decode()}")
    lines = run.stdout.decode().splitlines()
    out = {}
    i = 0
    while i < len(lines):
        head = lines[i].split()
        assert head[0] == "B"
        plane, x0, y0, x1, y1 = map(int, head[1:])
        cells = {}
        for x in range(x0, x1 + 1):
            values = list(map(int, lines[i + 1 + x - x0].split()))
            assert len(values) == y1 - y0 + 1
            for y, v in zip(range(y0, y1 + 1), values):
                cells[(x, y)] = (v & 0xFF, 1 if v & 256 else 0)
        out[(plane, x0, y0, x1, y1)] = cells
        i += 1 + (x1 - x0 + 1)
    return out


MARGIN = 32


def route(name, start, goal, *, planes=(0,), boxes=None, **options):
    return dict(name=name, start=start, goal=goal, planes=planes, boxes=boxes, **options)


# `boxes` (lists of anchors, one box round each list) is for routes whose ends are far apart; otherwise one box
# round the start and the goal. Options: most, teleports (real teleport landings inside the boxes), stairs (take
# every transport leaving the box), all_available (ignore the transports' requirements), single, reverse,
# blocked_goal (the goal is a tile nobody can stand on).
REAL_ROUTES = [
    route("lumbridge castle, across the courtyard", (3222, 3218, 0), (3205, 3230, 0)),
    route("lumbridge, to the river road", (3222, 3218, 0), (3262, 3226, 0)),
    route("lumbridge castle, up the stairs", (3222, 3218, 0), (3207, 3214, 1), planes=(0, 1), stairs=True),
    route("lumbridge castle, up the stairs, short limit", (3222, 3218, 0), (3207, 3214, 1), planes=(0, 1), stairs=True, most=3000),
    route("lumbridge castle, up the stairs, every transport allowed, single", (3222, 3218, 0), (3207, 3214, 1), planes=(0, 1), stairs=True, all_available=True, single=True),
    route("lumbridge castle, up two floors", (3222, 3218, 0), (3207, 3214, 2), planes=(0, 1, 2), stairs=True, most=3000),
    route("lumbridge, a wall as the single target", (3222, 3218, 0), (3213, 3222, 0), single=True, blocked_goal=True),
    route("lumbridge, a wall as an area target", (3222, 3218, 0), (3213, 3222, 0), blocked_goal=True, most=3000),
    route("varrock, the square to the east bank", (3213, 3428, 0), (3253, 3420, 0)),
    route("varrock, the square to the west bank, back again", (3213, 3428, 0), (3185, 3436, 0), reverse=True),
    route("varrock, a teleport lands beside the goal", (3170, 3462, 0), (3218, 3430, 0), teleports=True),
    route("varrock, with the teleport and a short limit", (3190, 3440, 0), (3240, 3410, 0), most=900, teleports=True),
    route("falador, the square to the east gate", (2964, 3379, 0), (3012, 3355, 0)),
    route("draynor village, the bank to the market", (3092, 3243, 0), (3083, 3260, 0)),
    route("draynor manor, to the front door", (3100, 3280, 0), (3108, 3354, 0)),
    route("edgeville, the bank to the monastery road", (3094, 3491, 0), (3055, 3470, 0)),
    route("al kharid, the palace to the gate", (3293, 3174, 0), (3267, 3227, 0)),
    route("wizards tower, up the ladder", (3109, 3165, 0), (3105, 3161, 1), planes=(0, 1), stairs=True),
    route("camelot castle, up the stairs", (2757, 3478, 0), (2751, 3463, 1), planes=(0, 1), stairs=True, all_available=True),
    route("ardougne market, a teleport lands beside the goal", (2625, 3285, 0), (2662, 3300, 0), teleports=True),
    route("port sarim to rimmington", (3029, 3217, 0), (2957, 3214, 0)),
    route("taverley and the road west", (2930, 3450, 0), (2890, 3430, 0)),
    route("seers village", (2725, 3490, 0), (2700, 3470, 0)),
    route("yanille", (2612, 3093, 0), (2570, 3100, 0)),
    route("catherby shore", (2808, 3440, 0), (2840, 3430, 0)),
    route("swamp boaty, across the swamp", (3500, 3380, 0), (3522, 3285, 0), stairs=True),
    route("rowboat, two boxes", (3583, 3973, 0), (3660, 3849, 0), boxes=[[(3583, 3973)], [(3660, 3849)]], stairs=True),
    route("a cave and the tunnels under it, two boxes", (3361, 3149, 0), (3366, 11483, 0), boxes=[[(3361, 3149)], [(3366, 11483)]], stairs=True, all_available=True),
    route("stairs between two halls, two boxes", (1630, 4957, 0), (1761, 4964, 0), boxes=[[(1630, 4957)], [(1761, 4964)]], stairs=True),
    route("unreachable goal in a real box, short limit", (3222, 3218, 0), (3222, 3270, 3), most=1200),
]


def snap(cells, x, y, z, radius=8, walkable=True):
    """The nearest tile to (x, y) in a dump that can (or cannot) be stood on (Chebyshev rings, scan order x then y)."""
    for r in range(0, radius + 1):
        for dx in range(-r, r + 1):
            for dy in range(-r, r + 1):
                if max(abs(dx), abs(dy)) != r:
                    continue
                c = cells.get((x + dx, y + dy))
                if c is not None and bool(c[1]) == walkable:
                    return (x + dx, y + dy, z)
    return None


def search_levels(lookup, edges, availability, teleports, start, goal, penalty=25, cap=150000):
    """The tiles the search visits: Dijkstra over walking (1 a step), transports (their steps) and teleports (the penalty)
    from the start, up to the level of the goal. Returns (goal level or None, {tile: level} up to that level)."""
    import heapq
    by_from: dict = {}
    for e, ok in zip(edges, availability):
        if ok:
            by_from.setdefault(e["from"], []).append((e["to"], max(1, e["duration"] * 2)))
    dist = {start: 0}
    heap = [(0, start)]
    for t in teleports:
        if t not in dist and lookup(*t)[1]:
            dist[t] = penalty
            heap.append((penalty, t))
    heapq.heapify(heap)
    goal_level = None
    while heap and len(dist) < cap:
        d, t = heapq.heappop(heap)
        if d > dist.get(t, d):
            continue
        if goal_level is not None and d > goal_level:
            break
        if t == goal and goal_level is None:
            goal_level = d
        a = lookup(*t)[0]
        for dx, dy, bit in STEPS:
            if a & bit:
                n = (t[0] + dx, t[1] + dy, t[2])
                if d + 1 < dist.get(n, 1 << 60):
                    dist[n] = d + 1
                    heapq.heappush(heap, (d + 1, n))
        for to, steps in by_from.get(t, ()):
            if d + steps < dist.get(to, 1 << 60):
                dist[to] = d + steps
                heapq.heappush(heap, (d + steps, to))
    limit = goal_level if goal_level is not None else max(dist.values())
    return goal_level, {t: d for t, d in dist.items() if d <= limit}


def real_cases() -> list[tuple[str, dict]]:
    edges_all = load_transports()
    plans = []
    dumps_wanted = []
    for spec in REAL_ROUTES:
        anchor_sets = spec["boxes"] or [[(spec["start"][0], spec["start"][1]), (spec["goal"][0], spec["goal"][1])]]
        rects = []
        for anchors in anchor_sets:
            xs, ys = [a[0] for a in anchors], [a[1] for a in anchors]
            x0, x1, y0, y1 = min(xs) - MARGIN, max(xs) + MARGIN, min(ys) - MARGIN, max(ys) + MARGIN
            assert x1 - x0 + 1 <= 162 and y1 - y0 + 1 <= 162, spec["name"]
            rects.append((max(x0, 1), max(y0, 1), x1, y1))
        plans.append((spec, rects))
        for rect in rects:
            for p in spec["planes"]:
                dumps_wanted.append((p, rect[0] - 1, rect[1] - 1, rect[2] + 1, rect[3] + 1))
    dumps = dump_boxes(sorted(set(dumps_wanted)))
    cases = []
    report = []
    for spec, rects in plans:
        planes = spec["planes"]
        cells: dict = {}
        ring = []
        for (x0, y0, x1, y1) in rects:
            for p in planes:
                for (x, y), v in dumps[(p, x0 - 1, y0 - 1, x1 + 1, y1 + 1)].items():
                    if x0 <= x <= x1 and y0 <= y <= y1:
                        cells[(x, y, p)] = v
                    else:
                        ring.append(v)
        counts: dict = {}
        for v in ring:
            counts[v] = counts.get(v, 0) + 1
        default = max(sorted(counts), key=lambda v: counts[v])

        def lookup(x, y, z, cells=cells, default=default):
            return cells.get((x, y, z), default)

        def in_box(x, y, z, rects=rects, planes=planes):
            return z in planes and any(x0 <= x <= x1 and y0 <= y <= y1 for (x0, y0, x1, y1) in rects)

        by_plane = {p: {(x, y): v for (x, y, pp), v in cells.items() if pp == p} for p in planes}
        start, goal = spec["start"], spec["goal"]
        s = snap(by_plane[start[2]], *start)
        if spec.get("unreachable") or goal[2] not in planes:
            g = goal
        elif spec.get("blocked_goal"):
            g = snap(by_plane[goal[2]], *goal, walkable=False)
        else:
            g = snap(by_plane[goal[2]], *goal)
        assert s and g, (spec["name"], s, g)
        if spec.get("reverse"):
            s, g = g, s
        table = sorted([pack(x, y, z), v[0], v[1]] for (x, y, z), v in cells.items() if v != default)
        edges = [e for e in edges_all if in_box(*e["from"])]
        if not spec.get("stairs"):
            edges = [e for e in edges if e["to"][2] in planes]
        teleports = []
        if spec.get("teleports"):
            teleports = [t for t in REAL_TELEPORTS if in_box(*t) and lookup(*t)[1]]
        availability = [True if spec.get("all_available") else not e["requirements"] for e in edges]
        doc = {
            "start": pack(*s), "goals": [pack(*g)],
            "transports": {"from": [pack(*e["from"]) for e in edges], "to": [pack(*e["to"]) for e in edges], "duration": [e["duration"] for e in edges]},
            "availability": availability,
            "teleportDests": [pack(*t) for t in teleports], "teleportPenalty": 25, "mostTiles": spec.get("most", 60000), "single": bool(spec.get("single")), "live": None,
            "collision": {"table": table, "defaultAll": default[0], "defaultWalkable": default[1]},
        }
        cases.append((spec["name"], doc))
        # How near to the edge of a box does the search get? The tiles the search visits, level by level up to the level
        # that holds the goal (a replica of the search's levels, not of its tie order), measured against the boxes.
        goal_level, region = search_levels(lookup, edges, availability, teleports, tuple(s), tuple(g))

        def outside_by(x, y, z):
            """How many tiles the tile lies from the nearest box (0 inside one), or None on a plane the table has not."""
            if z not in planes:
                return None
            return min(max(x0 - x, x - x1, y0 - y, y - y1, 0) for (x0, y0, x1, y1) in rects)

        def depth(x, y, z):
            """How deep inside the nearest box the tile lies (negative outside)."""
            inside = [min(x - x0, x1 - x, y - y0, y1 - y) for (x0, y0, x1, y1) in rects if x0 <= x <= x1 and y0 <= y <= y1]
            return max(inside) if inside and z in planes else -(outside_by(x, y, z) or 0)

        near = [t for t in region if outside_by(*t) is not None and outside_by(*t) <= 200]
        margin = min(depth(*t) for t in near) if near else None
        outside = sum(1 for t in near if not in_box(*t))
        report.append(f"  {spec['name']}: {len(rects)} box(es) of {', '.join(f'{x1 - x0 + 1}x{y1 - y0 + 1}' for x0, y0, x1, y1 in rects)} on planes {list(planes)}, "
                      f"{len(table)} table rows (default {default}), {len(edges)} transports, {len(teleports)} teleports; "
                      f"search to level {goal_level} visits about {len(region)} tiles ({len(region) - len(near)} far off, {outside} outside the boxes), "
                      f"nearest to a box edge: {margin}")
    print("real routes:\n" + "\n".join(report), file=sys.stderr)
    return cases


# --------------------------------------------------------------------------------------------------


def main():
    hand_cases()
    # `rust-anything record` changes the first values of the first lines: those are the small hand cases, each
    # with another key first. The big hand cases (rasters, instances) follow the random ones.
    small, big = [], []
    for fn, doc in HAND:
        (small if len(json.dumps(doc, separators=(",", ":"))) < 6000 else big).append((fn, doc))
    lines: list[str] = []
    for i, (fn, doc) in enumerate(small):
        if i < 200:
            keys = FIND_KEYS if fn == "find" else list(doc.keys())
            doc = rotated(doc, keys[(i * 7) % len(keys)])
        lines.append(line(fn, doc))
    rng = random.Random(f"{SEED}-random")
    for _ in range(1000):
        lines.append(line("find", random_find(rng)))
    # About 45% of the random bounded-reach documents are reachable (a replica of `BoundedReach` decides), so that a
    # port that always answered false fails the recording.
    reachable = unreachable = 0
    while reachable + unreachable < 250:
        doc = random_reach(rng)
        if reach_replica(doc) is True:
            if reachable == 115:
                continue
            reachable += 1
        else:
            if unreachable == 135:
                continue
            unreachable += 1
        lines.append(line("boundedReach", doc))
    for fn, doc in big:
        lines.append(line(fn, doc))
    for fn, doc in refused_cases():
        lines.append(line(fn, doc))
    if not os.environ.get("PATHFINDER_SKIP_REAL"):
        for name, doc in real_cases():
            lines.append(line("find", doc))
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text("\n".join(lines) + "\n", encoding="utf-8")
    size = sum(len(l) + 1 for l in lines)
    print(f"wrote {len(lines)} cases ({len(small)} small and {len(big)} big hand cases), {size / 1048576:.2f} MiB to {OUT}", file=sys.stderr)


if __name__ == "__main__":
    main()

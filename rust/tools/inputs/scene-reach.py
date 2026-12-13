#!/usr/bin/env python3
"""Deterministic input generator for the `scene-reach` unit.

Covers the three exports of `com.tonic.seams.SceneReachSeam` (`flood`, `walkDistances`,
`strategicPath`) and writes `rust/inputs/scene-reach.jsonl`, one `{"fn", "args"}` per line, in
compact JSON. Everything is seeded: two runs write identical bytes.

Scene arrays are `x * height + y` ("column then row"), as the seam reads them. Coordinates of
the strategic search are world tiles; a goal, dangerous or impassible tile is written as the
packed long `((long) x << 32) | ((long) y & 0xFFFFFFFFL)` the original builds with `packCoords`.
"""

from __future__ import annotations

import json
import random
from pathlib import Path

SEED = 20261213

# net.runelite.api.CollisionDataFlag
NW, N, NE, E, SE, S, SW, W = 0x1, 0x2, 0x4, 0x8, 0x10, 0x20, 0x40, 0x80
OBJECT, FLOOR_DECORATION, FLOOR = 0x100, 0x40000, 0x200000
LOS_N, LOS_E, LOS_S, LOS_W, LOS_FULL = 0x400, 0x1000, 0x4000, 0x10000, 0x20000
BLOCK_FULL = OBJECT | FLOOR_DECORATION | FLOOR

DIR_BITS = [NW, N, NE, E, SE, S, SW, W]
FULL_PARTS = [OBJECT, FLOOR_DECORATION, FLOOR]
# Bits no movement rule reads: line of sight (with the 0x20000 "full" one) and unused bits,
# up to the sign bit.
NO_EFFECT = [
    LOS_FULL, LOS_N, LOS_E, LOS_S, LOS_W,
    0x200, 0x800, 0x2000, 0x8000, 0x80000, 0x100000, 0x400000, 0x800000, 0x1000000,
    0x40000000, -0x80000000,
]  # fmt: skip
ALL_BITS = DIR_BITS + FULL_PARTS + NO_EFFECT

STEP = {N: (0, 1), S: (0, -1), E: (1, 0), W: (-1, 0), NE: (1, 1), NW: (-1, 1), SE: (1, -1), SW: (-1, -1)}
OPPOSITE = {N: S, S: N, E: W, W: E, NE: SW, SW: NE, NW: SE, SE: NW}

# StrategicPathing.DIRECTIONS_MAP, in order.
MOVES = [
    (-2, 0), (0, 2), (2, 0), (0, -2),
    (1, 0), (0, 1), (-1, 0), (0, -1),
    (1, 1), (-1, -1), (-1, 1), (1, -1),
    (-2, 2), (-2, -2), (2, 2), (2, -2),
    (-2, -1), (-2, 1), (-1, -2), (-1, 2), (1, -2), (1, 2), (2, -1), (2, 1),
]  # fmt: skip

FULL_CHOICES = [
    OBJECT,
    FLOOR_DECORATION,
    FLOOR,
    OBJECT | FLOOR,
    BLOCK_FULL,
    FLOOR_DECORATION | N,
]
GARBAGE = [0, 0xFFFFFF, -1, BLOCK_FULL, OBJECT, N | S | E | W]

INT_MAX = 2147483647
INT_MIN = -2147483648


def i32(v: int) -> int:
    v &= 0xFFFFFFFF
    return v - (1 << 32) if v & 0x80000000 else v


def pack(x: int, y: int) -> int:
    v = ((x & 0xFFFFFFFF) << 32) | (y & 0xFFFFFFFF)
    return v - (1 << 64) if v >= (1 << 63) else v


def blocked(v: int) -> bool:
    return (v & BLOCK_FULL) != 0


def grid(w: int, h: int, fill: int = 0) -> list[list[int]]:
    return [[fill] * h for _ in range(w)]


def flat(cols: list[list[int]]) -> list[int]:
    return [i32(v) for col in cols for v in col]


def row(fn: str, *args) -> dict:
    return {"fn": fn, "args": list(args)}


def noise(rng: random.Random) -> int:
    v = 0
    for bit in rng.sample(NO_EFFECT, rng.randint(1, 3)):
        v |= bit
    return v


def wall(cols: list[list[int]], w: int, h: int, x: int, y: int, d: int) -> None:
    """A two-sided wall: `d` on (x, y) and its opposite on the tile across."""
    cols[x][y] |= d
    dx, dy = STEP[d]
    nx, ny = x + dx, y + dy
    if 0 <= nx < w and 0 <= ny < h:
        cols[nx][ny] |= OPPOSITE[d]


def scatter(rng: random.Random, w: int, h: int, density: float, style: str) -> list[list[int]]:
    """Random obstacles: whole tiles, two-sided walls (edges and corners) or both, plus bits
    that change nothing."""
    cols = grid(w, h)
    if style in ("tiles", "mixed"):
        p = density if style == "tiles" else density / 2
        for x in range(w):
            for y in range(h):
                if rng.random() < p:
                    cols[x][y] = rng.choice(FULL_CHOICES)
    if style in ("walls", "mixed"):
        q = density if style == "walls" else density / 2
        for _ in range(round(q * w * h)):
            wall(cols, w, h, rng.randrange(w), rng.randrange(h), rng.choice(DIR_BITS))
    for x in range(w):
        for y in range(h):
            if rng.random() < 0.06:
                cols[x][y] |= noise(rng)
    return cols


def serpentine(w: int, h: int, kind: str) -> list[list[int]]:
    """Walls across every other row, each with one gap, the gaps alternating sides."""
    cols = grid(w, h)
    for y in range(1, h, 2):
        gap = w - 1 if (y // 2) % 2 == 0 else 0
        for x in range(w):
            if x == gap:
                continue
            if kind == "tiles":
                cols[x][y] = OBJECT
            elif kind == "floor":
                cols[x][y] = FLOOR
            else:
                wall(cols, w, h, x, y - 1, N)
    return cols


def pick_tile(rng: random.Random, cols: list[list[int]], w: int, h: int, kind: str) -> tuple[int, int]:
    every = [(x, y) for x in range(w) for y in range(h)]
    if kind == "open":
        return rng.choice([t for t in every if not blocked(cols[t[0]][t[1]])] or [(w // 2, h // 2)])
    if kind == "blocked":
        return rng.choice([t for t in every if blocked(cols[t[0]][t[1]])] or [(w // 2, h // 2)])
    if kind == "border":
        return rng.choice([t for t in every if t[0] in (0, w - 1) or t[1] in (0, h - 1)])
    if kind == "outside":
        return rng.choice([(-1, rng.randrange(h)), (w, rng.randrange(h)), (rng.randrange(w), -1), (rng.randrange(w), h)])
    return rng.choice(every)


# ---------------------------------------------------------------------------------------------
# flood(int[] flags, width, height, inset, sizeX, sizeY, startX, startY)
# ---------------------------------------------------------------------------------------------

SIZES = [(8, 8), (10, 10), (12, 9), (9, 12), (16, 16), (20, 11), (11, 20), (24, 24), (32, 9), (9, 32), (17, 23), (32, 32)]


def padded(rng, cols, w, h, inset, hi_x, hi_y, garbage):
    """The scene inside a flag array padded `inset` tiles before and `hi` tiles after, the
    padding filled with obstacles the flood must never read."""
    width, height = w + inset + hi_x, h + inset + hi_y
    out = [[rng.choice(GARBAGE) if garbage else 0 for _ in range(height)] for _ in range(width)]
    for x in range(w):
        for y in range(h):
            out[x + inset][y + inset] = cols[x][y]
    return flat(out), width, height


def flood_row(rng, cols, w, h, sx, sy, inset=0, hi_x=0, hi_y=0, garbage=False):
    flags, width, height = padded(rng, cols, w, h, inset, hi_x, hi_y, garbage)
    return row("flood", flags, width, height, inset, w, h, sx, sy)


def gen_flood() -> list[dict]:
    rows: list[dict] = []
    rng = random.Random(f"scene-reach:{SEED}:flood")

    # Each bit alone, on each tile of a 5x5 scene, flooding from the middle.
    for bit in ALL_BITS:
        for tx in range(5):
            for ty in range(5):
                cols = grid(5, 5)
                cols[tx][ty] = bit
                rows.append(flood_row(rng, cols, 5, 5, 2, 2))
    # The same behind an inset with obstacles in the padding.
    for bit in (N, S, E, W, NE, SW, OBJECT, FLOOR):
        for tx in range(5):
            for ty in range(5):
                cols = grid(5, 5)
                cols[tx][ty] = bit
                rows.append(flood_row(rng, cols, 5, 5, 2, 2, inset=1, hi_x=1, hi_y=1, garbage=True))
    # Each bit on every tile.
    for bit in ALL_BITS:
        for w, h in [(3, 4), (8, 8), (1, 6), (6, 1)]:
            rows.append(flood_row(rng, [[bit] * h for _ in range(w)], w, h, w // 2, h // 2))
    # Each bit as a wall across the scene, flooded from either side.
    for bit in DIR_BITS + FULL_PARTS + [LOS_FULL]:
        for w, h in [(9, 7), (16, 16)]:
            cols = grid(w, h)
            for x in range(w):
                cols[x][h // 2] = bit
            rows.append(flood_row(rng, cols, w, h, w // 2, 0))
            rows.append(flood_row(rng, cols, w, h, w // 2, h - 1))
            cols = grid(w, h)
            for y in range(h):
                cols[w // 2][y] = bit
            rows.append(flood_row(rng, cols, w, h, 0, h // 2))
            rows.append(flood_row(rng, cols, w, h, w - 1, h // 2))
    # Random obstacles at 10, 30 and 60 percent, square and rectangular, inset 0 and 1.
    kinds = ["open", "blocked", "border", "outside", "any"]
    n = 0
    for w, h in SIZES:
        for density in (0.1, 0.3, 0.6):
            for style in ("tiles", "walls", "mixed"):
                cols = scatter(rng, w, h, density, style)
                for inset in (0, 1):
                    sx, sy = pick_tile(rng, cols, w, h, kinds[n % len(kinds)])
                    n += 1
                    rows.append(
                        flood_row(
                            rng, cols, w, h, sx, sy,
                            inset=inset,
                            hi_x=rng.choice([0, 1, 2]) if inset else rng.choice([0, 0, 1]),
                            hi_y=rng.choice([0, 1, 3]),
                            garbage=rng.random() < 0.5,
                        )
                    )  # fmt: skip
    # Starts inside, on every border, outside and far outside.
    cols = scatter(rng, 9, 7, 0.2, "mixed")
    starts = [
        (0, 0), (8, 0), (0, 6), (8, 6), (4, 0), (4, 6), (0, 3), (8, 3), (4, 3),
        (-1, 3), (9, 3), (4, -1), (4, 7), (-1, -1), (9, 7), (-1, 7), (9, -1),
        (INT_MAX, 3), (INT_MIN, 3), (4, INT_MAX), (4, INT_MIN), (INT_MAX, INT_MAX), (INT_MIN, INT_MIN),
        (65536, 3), (3, 65536),
    ]  # fmt: skip
    for inset in (0, 1):
        for sx, sy in starts:
            rows.append(flood_row(rng, cols, 9, 7, sx, sy, inset=inset, hi_x=inset, hi_y=inset, garbage=True))
    # Corridors a long way round.
    for kind in ("tiles", "floor", "edges"):
        for w, h in [(9, 9), (16, 17), (32, 31)]:
            cols = serpentine(w, h, kind)
            rows.append(flood_row(rng, cols, w, h, 0, 0))
            rows.append(flood_row(rng, cols, w, h, w // 2, h - 1, inset=1, hi_x=1, hi_y=1, garbage=True))
    # 104 x 104 scenes, as the client keeps them (some padded by one tile on each side).
    big = [
        (grid(104, 104), 52, 52, 0),
        (scatter(rng, 104, 104, 0.1, "tiles"), None, "open", 0),
        (scatter(rng, 104, 104, 0.3, "walls"), None, "open", 1),
        (scatter(rng, 104, 104, 0.3, "mixed"), None, "open", 1),
        (scatter(rng, 104, 104, 0.6, "tiles"), None, "open", 0),
        (serpentine(104, 104, "edges"), 0, 0, 0),
        (scatter(rng, 104, 104, 0.1, "mixed"), None, "blocked", 0),
        (scatter(rng, 104, 104, 0.6, "walls"), None, "open", 1),
    ]  # fmt: skip
    for cols, sx, sy, inset in big:
        if sx is None:
            sx, sy = pick_tile(rng, cols, 104, 104, sy)
        rows.append(flood_row(rng, cols, 104, 104, sx, sy, inset=inset, hi_x=inset, hi_y=inset, garbage=inset == 1))
    cols = scatter(rng, 104, 64, 0.2, "mixed")
    rows.append(flood_row(rng, cols, 104, 64, *pick_tile(rng, cols, 104, 64, "open")))
    # Empty and tiny scenes.
    rows += [
        row("flood", [], 0, 0, 0, 0, 0, 0, 0),
        row("flood", [], 0, 5, 0, 0, 5, 0, 0),
        row("flood", [], 5, 0, 0, 5, 0, 0, 0),
        row("flood", [0], 1, 1, 0, 1, 1, 0, 0),
        row("flood", [OBJECT], 1, 1, 0, 1, 1, 0, 0),
        row("flood", [0] * 6, 3, 2, 1, 2, 1, 0, 0),
        row("flood", [0] * 4, 2, 2, 1, 1, 1, 0, 0),
        row("flood", [0] * 4, 2, 2, 2, 0, 0, 0, 0),
        row("flood", [0] * 4, 2, 2, 0, 2, 2, 5, 5),
    ]
    # Dimensions the seam rejects.
    for args in [
        ([0] * 4, -1, -4, 0, 1, 1, 0, 0),
        ([0] * 4, 2, 2, -1, 1, 1, 0, 0),
        ([0] * 4, 2, 2, 0, -1, 1, 0, 0),
        ([0] * 4, 2, 2, 0, 1, -1, 0, 0),
        ([0] * 5, 2, 2, 0, 2, 2, 0, 0),
        ([0] * 3, 2, 2, 0, 2, 2, 0, 0),
        ([0] * 4, 2, 2, 1, 2, 2, 0, 0),
        ([0] * 4, 2, 2, 0, 3, 2, 0, 0),
        ([0] * 4, 2, 2, 0, 2, 3, 0, 0),
        ([0] * 4, 2, 2, 2, 1, 1, 0, 0),
        ([], 0, 0, 0, 0, -1, 0, 0),
    ]:
        rows.append(row("flood", *args))
    return rows


# ---------------------------------------------------------------------------------------------
# walkDistances(int[] flags, sizeX, sizeY, startX, startY)
# ---------------------------------------------------------------------------------------------


def walk_row(cols, w, h, sx, sy):
    return row("walkDistances", flat(cols), w, h, sx, sy)


def gen_walk() -> list[dict]:
    rows: list[dict] = []
    rng = random.Random(f"scene-reach:{SEED}:walk")

    for bit in ALL_BITS:
        for tx in range(5):
            for ty in range(5):
                cols = grid(5, 5)
                cols[tx][ty] = bit
                rows.append(walk_row(cols, 5, 5, 2, 2))
    # A bit on two tiles at once (the two tiles beside a diagonal step, and a tile and its neighbour).
    for bit in DIR_BITS + FULL_PARTS:
        for (ax, ay), (bx, by) in [((1, 2), (2, 1)), ((3, 2), (2, 3)), ((2, 1), (2, 3)), ((1, 2), (3, 2)), ((1, 1), (3, 3))]:
            cols = grid(5, 5)
            cols[ax][ay] = bit
            cols[bx][by] = bit
            rows.append(walk_row(cols, 5, 5, 2, 2))
    for bit in ALL_BITS:
        for w, h in [(3, 4), (8, 8), (1, 6), (6, 1)]:
            rows.append(walk_row([[bit] * h for _ in range(w)], w, h, w // 2, h // 2))
    for bit in DIR_BITS + FULL_PARTS + [LOS_FULL]:
        for w, h in [(9, 7), (16, 16)]:
            cols = grid(w, h)
            for x in range(w):
                cols[x][h // 2] = bit
            rows.append(walk_row(cols, w, h, w // 2, 0))
            rows.append(walk_row(cols, w, h, w // 2, h - 1))
            cols = grid(w, h)
            for y in range(h):
                cols[w // 2][y] = bit
            rows.append(walk_row(cols, w, h, 0, h // 2))
            rows.append(walk_row(cols, w, h, w - 1, h // 2))
    kinds = ["open", "blocked", "border", "any", "open"]
    n = 0
    for _ in range(2):
        for w, h in SIZES:
            for density in (0.1, 0.3, 0.6):
                for style in ("tiles", "walls", "mixed"):
                    cols = scatter(rng, w, h, density, style)
                    sx, sy = pick_tile(rng, cols, w, h, kinds[n % len(kinds)])
                    n += 1
                    rows.append(walk_row(cols, w, h, sx, sy))
    cols = scatter(rng, 9, 7, 0.2, "mixed")
    for sx, sy in [(0, 0), (8, 0), (0, 6), (8, 6), (4, 0), (4, 6), (0, 3), (8, 3), (4, 3)]:
        rows.append(walk_row(cols, 9, 7, sx, sy))
    for kind in ("tiles", "floor", "edges"):
        for w, h in [(9, 9), (16, 17), (32, 31)]:
            cols = serpentine(w, h, kind)
            rows.append(walk_row(cols, w, h, 0, 0))
            rows.append(walk_row(cols, w, h, w // 2, h - 1))
    big = [
        (grid(104, 104), 52, 52),
        (scatter(rng, 104, 104, 0.1, "tiles"), None, "open"),
        (scatter(rng, 104, 104, 0.3, "walls"), None, "open"),
        (scatter(rng, 104, 104, 0.3, "mixed"), None, "open"),
        (scatter(rng, 104, 104, 0.6, "tiles"), None, "open"),
        (serpentine(104, 104, "edges"), 0, 0),
        (scatter(rng, 104, 104, 0.1, "mixed"), None, "blocked"),
        (scatter(rng, 104, 104, 0.6, "walls"), None, "open"),
    ]  # fmt: skip
    for cols, sx, sy in big:
        if sx is None:
            sx, sy = pick_tile(rng, cols, 104, 104, sy)
        rows.append(walk_row(cols, 104, 104, sx, sy))
    cols = scatter(rng, 104, 64, 0.2, "mixed")
    rows.append(walk_row(cols, 104, 64, *pick_tile(rng, cols, 104, 64, "open")))
    rows += [
        row("walkDistances", [0], 1, 1, 0, 0),
        row("walkDistances", [OBJECT], 1, 1, 0, 0),
        row("walkDistances", [0, 0], 1, 2, 0, 1),
        row("walkDistances", [0, 0], 2, 1, 1, 0),
    ]
    # Dimensions and starts the seam rejects.
    for args in [
        ([], 0, 0, 0, 0),
        ([0] * 4, 0, 4, 0, 0),
        ([0] * 4, 4, 0, 0, 0),
        ([0] * 4, -2, -2, 0, 0),
        ([0] * 4, 2, 2, -1, 0),
        ([0] * 4, 2, 2, 0, -1),
        ([0] * 4, 2, 2, 2, 0),
        ([0] * 4, 2, 2, 0, 2),
        ([0] * 4, 2, 2, INT_MAX, 0),
        ([0] * 4, 2, 2, 0, INT_MIN),
        ([0] * 5, 2, 2, 0, 0),
        ([0] * 3, 2, 2, 0, 0),
        ([0] * 4, 2, 3, 0, 0),
    ]:
        rows.append(row("walkDistances", *args))
    return rows


# ---------------------------------------------------------------------------------------------
# strategicPath(sceneSize, baseX, baseY, plane, localFlags, localW, localH, localBaseX,
#               localBaseY, localPlane, startX, startY, goals, dangerous, impassible)
# ---------------------------------------------------------------------------------------------


def strat(n, bx, by, plane, view, sx, sy, goals, dangerous, impassible):
    """`view` is None (no local flags) or (flags, w, h, baseX, baseY, plane)."""
    if view is None:
        lf, lw, lh, lbx, lby, lpl = [], -1, 0, bx, by, plane
    else:
        lf, lw, lh, lbx, lby, lpl = view

    def packed(items):
        return [pack(*t) if isinstance(t, tuple) else t for t in items]

    return row(
        "strategicPath",
        n, bx, by, plane, lf, lw, lh, lbx, lby, lpl, sx, sy,
        packed(goals), packed(dangerous), packed(impassible),
    )  # fmt: skip


class World:
    """Tiles of the world around a scene, from which the player's view is cut."""

    def __init__(self, rng, ox, oy, w, h, density, style):
        self.ox, self.oy, self.w, self.h = ox, oy, w, h
        self.cols = scatter(rng, w, h, density, style) if density > 0 else grid(w, h)

    def at(self, x, y):
        return self.cols[x - self.ox][y - self.oy]

    def slice(self, rng, x0, y0, w, h, plane):
        flags = []
        for x in range(x0, x0 + w):
            for y in range(y0, y0 + h):
                inside = 0 <= x - self.ox < self.w and 0 <= y - self.oy < self.h
                flags.append(i32(self.at(x, y)) if inside else rng.choice(GARBAGE))
        return flags, w, h, x0, y0, plane


VIEWS = [
    "equal", "shift_x+", "shift_x-", "shift_y+", "shift_y-", "shift_xy+", "shift_xy-",
    "smaller", "smaller_x", "larger", "wide", "tall", "plane+1", "plane-1", "none", "w0", "h0",
    "plane_alias_up", "plane_alias_down",
]  # fmt: skip


def make_view(rng, world, variant, bx, by, n, plane):
    """(the view, the plane the search asks about)."""
    q = plane
    if variant == "equal":
        view = world.slice(rng, bx, by, n, n, plane)
    elif variant.startswith("shift"):
        dx = 1 if "x+" in variant or "xy+" in variant else -1 if "x-" in variant or "xy-" in variant else 0
        dy = 1 if "y+" in variant or "xy+" in variant else -1 if "y-" in variant or "xy-" in variant else 0
        view = world.slice(rng, bx + dx, by + dy, n, n, plane)
    elif variant == "smaller":
        view = world.slice(rng, bx + 1, by + 1, n - 2, n - 2, plane)
    elif variant == "smaller_x":
        view = world.slice(rng, bx, by, n - 3, n, plane)
    elif variant == "larger":
        view = world.slice(rng, bx - 2, by - 2, n + 4, n + 4, plane)
    elif variant == "wide":
        view = world.slice(rng, bx - 1, by, n + 3, n - 2, plane)
    elif variant == "tall":
        view = world.slice(rng, bx, by - 1, n - 2, n + 3, plane)
    elif variant == "plane+1":
        view = world.slice(rng, bx, by, n, n, plane + 1)
    elif variant == "plane-1":
        view = world.slice(rng, bx, by, n, n, plane - 1)
    elif variant == "none":
        view = None
    elif variant == "w0":
        view = ([], 0, 5, bx, by, plane)
    elif variant == "h0":
        view = ([], 5, 0, bx, by, plane)
    elif variant == "plane_alias_up":
        view, q = world.slice(rng, bx, by, n, n, plane), plane + 8
    else:  # plane_alias_down
        view, q = world.slice(rng, bx, by, n, n, plane), plane - 8
    return view, q


def scene_tiles(bx, by, n):
    return [(bx + x, by + y) for x in range(n) for y in range(n)]


def random_search(rng, n, density, style, variant, bx, by, plane):
    world = World(rng, bx - 4, by - 4, n + 8, n + 8, density, style)
    view, q = make_view(rng, world, variant, bx, by, n, plane)
    tiles = scene_tiles(bx, by, n)
    open_tiles = [t for t in tiles if not blocked(world.at(*t))] or tiles
    start = rng.choice(open_tiles)
    far = max(2, min(n - 1, 14))
    near = [t for t in tiles if t != start and max(abs(t[0] - start[0]), abs(t[1] - start[1])) <= far]
    goals = [rng.choice(near) for _ in range(rng.choice([1, 1, 1, 2, 3, 4]))]
    if rng.random() < 0.2:
        goals.append((bx + n + rng.randrange(1, 5), by + rng.randrange(n)))
    pool = [t for t in tiles if t != start]
    dangerous = rng.sample(pool, rng.randint(0, max(1, n * n // 10)))
    impassible = rng.sample(pool, rng.randint(0, max(1, n * n // 10)))
    if rng.random() < 0.15:
        impassible.append(start)
    return strat(n, bx, by, q, view, start[0], start[1], goals, dangerous, impassible)


def gen_strategic() -> list[dict]:
    rows: list[dict] = []
    rng = random.Random(f"scene-reach:{SEED}:strategic")

    # Each of the 24 moves, over an otherwise open 7x7 scene, with a bit on one tile of the
    # moves' box and a margin of one tile (every tile a check can read), and with one tile
    # dangerous or impassible there. The goal is the move's destination.
    n, bx, by = 7, 3200, 3100
    sx, sy = bx + 3, by + 3

    def box(mx, my):
        return [(3 + dx, 3 + dy) for dx in range(min(0, mx) - 1, max(0, mx) + 2) for dy in range(min(0, my) - 1, max(0, my) + 2)]

    def view_of(cols):
        return flat(cols), n, n, bx, by, 0

    extra_moves = [(1, 0), (0, 1), (-1, 0), (0, -1), (1, 1), (-1, -1), (-1, 1), (1, -1), (2, 0), (0, 2), (2, 2), (-2, -2), (2, 1), (-1, 2)]
    extra_bits = [FLOOR_DECORATION, FLOOR, LOS_FULL, LOS_N | LOS_E | LOS_S | LOS_W]
    open_view = view_of(grid(n, n))
    for mx, my in MOVES:
        goal = (sx + mx, sy + my)
        for tx, ty in box(mx, my):
            for bit in DIR_BITS + [OBJECT]:
                cols = grid(n, n)
                cols[tx][ty] = bit
                rows.append(strat(n, bx, by, 0, view_of(cols), sx, sy, [goal], [], []))
            if (mx, my) in extra_moves:
                for bit in extra_bits:
                    cols = grid(n, n)
                    cols[tx][ty] = bit
                    rows.append(strat(n, bx, by, 0, view_of(cols), sx, sy, [goal], [], []))
            tile = (bx + tx, by + ty)
            rows.append(strat(n, bx, by, 0, open_view, sx, sy, [goal], [tile], []))
            rows.append(strat(n, bx, by, 0, open_view, sx, sy, [goal], [], [tile]))

    # The start's own surroundings: starts on blocked and one-sided tiles, goals one step away.
    for bit in DIR_BITS + FULL_PARTS:
        for mx, my in MOVES:
            cols = grid(n, n)
            cols[3][3] = bit
            rows.append(strat(n, bx, by, 0, view_of(cols), sx, sy, [(sx + mx, sy + my)], [], []))

    # Start equal to a goal, with the start blocked, dangerous or impassible, and with others.
    cols = grid(n, n)
    cols[3][3] = OBJECT
    rows.append(strat(n, bx, by, 0, view_of(cols), sx, sy, [(sx, sy)], [], []))
    rows.append(strat(n, bx, by, 0, open_view, sx, sy, [(sx, sy)], [(sx, sy)], [(sx, sy)]))
    rows.append(strat(n, bx, by, 0, open_view, sx, sy, [(sx, sy), (sx + 2, sy)], [], []))
    rows.append(strat(n, bx, by, 0, open_view, sx, sy, [(sx + 2, sy), (sx, sy), (sx, sy)], [], []))
    rows.append(strat(n, bx, by, 0, None, sx, sy, [(sx, sy)], [], []))
    rows.append(strat(n, bx, by, 0, view_of(grid(n, n)), sx, sy, [(sx, sy)], [], []))
    rows.append(strat(n, bx, by, 3, open_view, sx, sy, [(sx, sy)], [], []))

    # Goals nobody reaches: walled in, dangerous, impassible, off the scene, none at all.
    ring = grid(n, n)
    for x in range(1, 6):
        for y in range(1, 6):
            if max(abs(x - 3), abs(y - 3)) == 2:
                ring[x][y] = OBJECT
    rows.append(strat(n, bx, by, 0, view_of(ring), 0 + bx, 0 + by, [(sx, sy)], [], []))
    rows.append(strat(n, bx, by, 0, view_of(ring), bx + 3, by + 1 - 1 + 3, [(bx, by)], [], []))
    rows.append(strat(n, bx, by, 0, open_view, sx, sy, [(sx + 2, sy + 2)], [(sx + 2, sy + 2)], []))
    rows.append(strat(n, bx, by, 0, open_view, sx, sy, [(sx + 2, sy + 2)], [], [(sx + 2, sy + 2)]))
    rows.append(strat(n, bx, by, 0, open_view, sx, sy, [(bx + n, by + 3)], [], []))
    rows.append(strat(n, bx, by, 0, open_view, sx, sy, [(bx - 1, by + 3), (bx + 3, by - 1), (bx + 3, by + n)], [], []))
    rows.append(strat(n, bx, by, 0, open_view, sx, sy, [], [], []))
    rows.append(strat(n, bx, by, 0, open_view, sx, sy, [(sx + 1, sy)], [(sx + 1, sy)], [(sx, sy + 1), (sx - 1, sy), (sx, sy - 1)]))
    # Several goals: the nearest in the search's order wins, whatever the order of the list.
    for goals in [
        [(sx + 2, sy), (sx - 2, sy)],
        [(sx - 2, sy), (sx + 2, sy)],
        [(sx, sy + 2), (sx + 2, sy), (sx - 2, sy), (sx, sy - 2)],
        [(sx + 1, sy + 1), (sx - 1, sy - 1), (sx + 1, sy - 1), (sx - 1, sy + 1)],
        [(sx + 3, sy + 3), (sx - 3, sy - 3), (bx + 100, by + 100), (bx - 100, by)],
        [(sx + 2, sy + 1), (sx + 1, sy + 2), (sx + 2, sy - 1), (sx - 2, sy + 1)],
    ]:
        rows.append(strat(n, bx, by, 0, open_view, sx, sy, goals, [], []))
    # Packed values at the edges of what a long holds, next to a goal that can be reached.
    for odd in [0, -1, INT_MAX, INT_MIN, (1 << 63) - 1, -(1 << 63), pack(INT_MAX, INT_MAX), pack(INT_MIN, INT_MIN), pack(sx, INT_MIN), pack(INT_MIN, sy)]:
        rows.append(strat(n, bx, by, 0, open_view, sx, sy, [odd, pack(sx + 2, sy + 1)], [odd, pack(sx + 1, sy)], [odd]))
    rows.append(strat(n, bx, by, 0, open_view, sx, sy, [pack(sx + 2, sy)] * 4, [pack(sx + 1, sy)] * 3, [pack(sx + 1, sy + 1)] * 3))

    # Starts off the scene, on either axis, off both, and where the start's offset wraps.
    for stx, sty in [
        (bx - 1, by + 3), (bx + n, by + 3), (bx + 3, by - 1), (bx + 3, by + n), (bx - 1, by - 1), (bx + n, by + n),
        (bx - 100, by + 3), (bx + 3, by + 1000), (INT_MAX, by + 3), (INT_MIN, by + 3), (bx + 3, INT_MAX), (bx + 3, INT_MIN),
        (INT_MAX, INT_MAX), (INT_MIN, INT_MIN), (bx - 1, by + n), (0, 0), (-1, -1),
    ]:  # fmt: skip
        rows.append(strat(n, bx, by, 0, open_view, stx, sty, [(sx, sy)], [], []))
    for base, stx in [(-5, INT_MIN), (5, INT_MIN), (INT_MIN, INT_MAX), (INT_MAX - 3, INT_MIN), (INT_MAX, 0), (-5, INT_MAX)]:
        rows.append(strat(n, base, by, 0, open_view, stx, by + 3, [(sx, sy)], [], []))
        rows.append(strat(n, bx, base, 0, open_view, bx + 3, stx, [(sx, sy)], [], []))
    # Scenes whose far edge overflows an int: nothing but the start can be searched.
    for base in [INT_MAX, INT_MAX - 3, INT_MAX - 6, INT_MAX - 7, INT_MAX - 8]:
        for goal_offset in (0, 1, 2):
            rows.append(
                strat(n, base, by, 0, (flat(grid(n, n)), n, n, base, by, 0), base, by + 3, [(base + goal_offset if base + goal_offset <= INT_MAX else INT_MAX, by + 3)], [], [])
            )
            rows.append(
                strat(n, bx, base, 0, (flat(grid(n, n)), n, n, bx, base, 0), bx + 3, base, [(bx + 3, base + goal_offset if base + goal_offset <= INT_MAX else INT_MAX)], [], [])
            )
    # Dimensions the seam rejects, and what it hands on.
    flags49 = flat(grid(7, 7))
    for args in [
        (0, bx, by, 0, flags49, 7, 7, bx, by, 0, sx, sy, [], [], []),
        (-1, bx, by, 0, flags49, 7, 7, bx, by, 0, sx, sy, [], [], []),
        (INT_MIN, bx, by, 0, flags49, 7, 7, bx, by, 0, sx, sy, [], [], []),
        (n, bx, by, 0, flags49, -2, 7, bx, by, 0, sx, sy, [], [], []),
        (n, bx, by, 0, flags49, INT_MIN, 7, bx, by, 0, sx, sy, [], [], []),
        (n, bx, by, 0, flags49, 7, -1, bx, by, 0, sx, sy, [], [], []),
        (n, bx, by, 0, flags49, 7, 6, bx, by, 0, sx, sy, [], [], []),
        (n, bx, by, 0, flags49, 6, 7, bx, by, 0, sx, sy, [], [], []),
        (n, bx, by, 0, flags49, 0, 7, bx, by, 0, sx, sy, [], [], []),
        (n, bx, by, 0, [], 1, 0, bx, by, 0, sx, sy, [pack(sx, sy)], [], []),
        (n, bx, by, 0, flags49, -1, -5, bx, by, 0, sx, sy, [pack(sx + 1, sy)], [], []),
        (n, bx, by, 0, flags49, -1, 100, 0, 0, 5, sx, sy, [pack(sx + 1, sy)], [], []),
        (n, bx, by, 0, [], -1, INT_MIN, INT_MAX, INT_MIN, INT_MAX, sx, sy, [pack(sx + 1, sy)], [], []),
        (n, bx, by, 0, [], 0, 0, bx, by, 0, sx, sy, [pack(sx + 1, sy)], [], []),
        (n, bx, by, 0, [], 0, 12345, bx, by, 0, sx, sy, [pack(sx + 1, sy)], [], []),
        (n, bx, by, 0, [], 3, 0, bx, by, 0, sx, sy, [pack(sx + 1, sy)], [], []),
    ]:
        rows.append(row("strategicPath", *args))
    # Sizes beyond what an array can have: the allocation fails before anything is read.
    rows.append(row("strategicPath", INT_MAX, bx, by, 0, flags49, 7, 7, bx, by, 0, sx, sy, [], [], []))
    rows.append(row("strategicPath", INT_MAX - 1, bx, by, 0, flags49, 7, 7, bx, by, 0, sx, sy, [], [], []))
    rows.append(row("strategicPath", n, bx, by, 0, [], INT_MAX, 0, bx, by, 0, sx, sy, [], [], []))
    rows.append(row("strategicPath", INT_MAX, bx, by, 0, [], INT_MAX, 0, bx, by, 0, sx, sy, [], [], []))

    # The player's view against the scene: equal, shifted, smaller, larger, on another plane,
    # absent, empty, with the query's plane aliasing the view's.
    shapes = [(9, 0.0, "tiles"), (11, 0.1, "tiles"), (13, 0.3, "mixed"), (16, 0.45, "walls")]
    for variant in VIEWS:
        for k, (size, density, style) in enumerate(shapes):
            plane = (k + len(variant)) % 4
            rows.append(random_search(rng, size, density, style, variant, 3200 + 3 * k, 3100 - 5 * k, plane))

    # compress() wraps: x past 16383 spills into y, y past 32767 into the plane, negative
    # coordinates smear over the rest.
    bases = [
        (16380, 3200), (16376, 3200), (16383, 3200), (16384, 3200), (16385, 100), (3200, 32764),
        (3200, 32767), (3200, 32768), (16380, 32764), (16383, 32767), (0, 0), (0, 5), (5, 0), (1, 1),
        (-2, 3200), (-3, -3), (3200, -2), (-1, -1), (-8, 3200), (3200, -8), (16372, 3200), (3200, 32760),
    ]  # fmt: skip
    for i, (wx, wy) in enumerate(bases):
        for variant, density, style in [("equal", 0.1, "tiles"), ("equal", 0.25, "mixed"), ("plane+1", 0.1, "tiles"), ("plane_alias_up", 0.1, "tiles"), ("shift_x+", 0.1, "tiles")]:
            rows.append(random_search(rng, 8, density, style, variant, wx, wy, i % 4))
    # A view that is inside the range compress() keeps apart, searched for tiles beyond it:
    # x >= 16384 reads the tile at x - 16384 one row up.
    flags = [[0] * 3 for _ in range(16384)]
    flags[0][1] = OBJECT
    flags[2][1] = N | E
    flags[3][1] = OBJECT
    flags[1][1] = W
    flags[1][2] = FLOOR
    for gx, gy, bxx in [(16387, 0, 16380), (16386, 2, 16380), (16385, 1, 16380), (16383, 2, 16376)]:
        rows.append(strat(8, bxx, 0, 0, (flat(flags), 16384, 3, 0, 0, 0), 16381, 0, [(gx, gy)], [], []))
    # A view too wide for compress(): tiles of x = 16384 land on the keys of x = 0 one row up.
    flags = [[0] * 2 for _ in range(16385)]
    flags[16384][1] = OBJECT
    flags[16384][0] = N
    flags[3][1] = OBJECT
    for start, goal in [((0, 0), (0, 3)), ((0, 0), (2, 1)), ((1, 0), (0, 2))]:
        rows.append(strat(8, 0, 0, 0, (flat(flags), 16385, 2, 0, 0, 0), start[0], start[1], [goal], [], []))

    # Random scenes, 8 to 32 tiles, 10, 30 and 60 percent obstacles.
    sizes = [8, 9, 10, 12, 14, 16, 20, 24, 32]
    for rep in range(2):
        for size in sizes:
            for density in (0.1, 0.3, 0.6):
                for style in ("tiles", "walls", "mixed"):
                    variant = "equal" if rng.random() < 0.7 else rng.choice(VIEWS)
                    rows.append(random_search(rng, size, density, style, variant, 3000 + rng.randrange(400), 2900 + rng.randrange(400), rng.randrange(4)))
    # Open and nearly open fields: many shortest paths tie, so the order of the moves decides.
    for size in (9, 12, 16, 21):
        for density in (0.0, 0.0, 0.05):
            for _ in range(4):
                rows.append(random_search(rng, size, density, "tiles", "equal", 3100 + rng.randrange(50), 3100 + rng.randrange(50), rng.randrange(4)))

    # Corridors a long way round (cross walls are tiles, water and two-sided edges).
    for kind in ("tiles", "floor", "edges"):
        for size in (9, 15, 21, 31):
            cols = serpentine(size, size, kind)
            last = size - 1
            rows.append(strat(size, 3200, 3100, 0, (flat(cols), size, size, 3200, 3100, 0), 3200, 3100, [(3200 + size // 2, 3100 + last)], [], []))
            rows.append(strat(size, 3200, 3100, 0, (flat(cols), size, size, 3200, 3100, 0), 3200, 3100, [(3200 + last, 3100)], [], []))
            rows.append(
                strat(
                    size, 3200, 3100, 0, (flat(cols), size, size, 3200, 3100, 0), 3200, 3100,
                    [(3200 + size // 2, 3100 + last)], [(3200 + size - 1, 3100 + 1)], [(3200, 3100 + 2)],
                )
            )  # fmt: skip

    # 104 x 104 scenes, as the client keeps them.
    n = 104
    bx, by = 3200, 3100

    def big(cols, view_kind, start, goals, dangerous=(), impassible=(), plane=0):
        view = {
            "equal": (flat(cols), n, n, bx, by, plane),
            "shift": (flat(cols), n, n, bx + 1, by, plane),
            "none": None,
            "plane": (flat(cols), n, n, bx, by, plane + 1),
        }[view_kind]
        return strat(n, bx, by, plane, view, bx + start[0], by + start[1], [(bx + g[0], by + g[1]) for g in goals], [(bx + d[0], by + d[1]) for d in dangerous], [(bx + i[0], by + i[1]) for i in impassible])

    def many(count, margin=0):
        return [(rng.randrange(margin, n - margin), rng.randrange(margin, n - margin)) for _ in range(count)]

    rows.append(big(grid(n, n), "equal", (52, 52), [(82, 69)], many(20), many(20)))
    rows.append(big(grid(n, n), "equal", (10, 90), [(95, 12), (90, 20)], many(60), many(60)))
    cols = scatter(rng, n, n, 0.1, "tiles")
    rows.append(big(cols, "equal", pick_tile(rng, cols, n, n, "open"), [(80, 80), (20, 75)], many(100), many(100), plane=1))
    cols = scatter(rng, n, n, 0.3, "walls")
    rows.append(big(cols, "equal", pick_tile(rng, cols, n, n, "open"), [(60, 60), (30, 90), (90, 30)], many(150), many(150), plane=2))
    cols = scatter(rng, n, n, 0.3, "mixed")
    rows.append(big(cols, "shift", pick_tile(rng, cols, n, n, "open"), [(70, 50)], many(80), many(80), plane=3))
    rows.append(big(serpentine(n, n, "tiles"), "equal", (0, 0), [(52, 103)], [(103, 1)], [(0, 2)]))
    cols = scatter(rng, n, n, 0.6, "tiles")
    rows.append(big(cols, "equal", pick_tile(rng, cols, n, n, "open"), [(50, 50), (51, 50)]))
    rows.append(big(grid(n, n), "equal", (40, 40), [(40, 40), (41, 40)], many(10), many(10)))
    rows.append(big(grid(n, n), "none", (40, 40), [(60, 60)]))
    rows.append(big(grid(n, n), "plane", (40, 40), [(60, 60)]))
    return rows


def main() -> None:
    repo_root = Path(__file__).resolve().parents[3]
    out_path = repo_root / "rust" / "inputs" / "scene-reach.jsonl"
    out_path.parent.mkdir(parents=True, exist_ok=True)

    groups = [("flood", gen_flood()), ("walkDistances", gen_walk()), ("strategicPath", gen_strategic())]
    total = 0
    with out_path.open("w", encoding="utf-8", newline="\n") as fh:
        for _, rows in groups:
            for case in rows:
                line = json.dumps(case, separators=(",", ":"))
                fh.write(line + "\n")
                total += len(line) + 1
    for name, rows in groups:
        print(f"{name}: {len(rows)} cases")
    print(f"Wrote {sum(len(r) for _, r in groups)} cases ({total} bytes) to {out_path}")


if __name__ == "__main__":
    main()

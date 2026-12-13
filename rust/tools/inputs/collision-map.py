#!/usr/bin/env python3
"""Deterministic input generator for the `collision-map` unit (CollisionMapSeam).

Writes rust/inputs/collision-map.jsonl, one `{"fn": ..., "args": [...]}` per line, for the three seam
exports `probeFile`, `probeBytes` and `nearest`, and refreshes the byte-identical copy of the real
`collision.dat` that the port embeds (rust/collision-map-rs/fixtures/collision.dat).

Every case is a large batch: a `probeFile` case queries hundreds to a thousand tiles of the real vcol map
(every 37th tile of the inhabited boxes on all four planes, blocked-edge tiles, square borders, solid tiles,
tiles beyond the data, the map corners and the outside); a `probeBytes` case is one crafted gzip stream (a
vcol stream with a specific writer path to exercise, or a stream that fails in a specific way) with the tiles
around what it sets; a `nearest` case is one ring search over the real map.

The recorded outputs of the real-file cases carry the SHA-256 of the whole format-2 payload, so one case is
enough to pin the byte-identity of the writer on the real data; the other cases pin the query surface.
"""

from __future__ import annotations

import base64
import gzip
import json
import random
import shutil
import struct
import zlib
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
RESOURCE = REPO / "api" / "src" / "main" / "resources" / "com" / "tonic" / "services" / "pathfinder" / "collision.dat"
FIXTURE = REPO / "rust" / "collision-map-rs" / "fixtures" / "collision.dat"
OUT = REPO / "rust" / "inputs" / "collision-map.jsonl"

MAGIC = 0x56434F4C
W_FLAG = 1 << 30
INT_MAX = 2**31 - 1
INT_MIN = -(2**31)

Case = tuple[str, list]


def bit(x: int, y: int, z: int = 0, east: bool = False) -> int:
    """The collision map's bit index of the north (or east) edge of a tile."""
    return x | (y << 13) | (z << 28) | (W_FLAG if east else 0)


def flat(tiles) -> list[int]:
    return [v for tile in tiles for v in tile]


# --------------------------------------------------------------------------------------------------
# The real map, read in Python only to choose interesting tiles
# --------------------------------------------------------------------------------------------------


class RealMap:
    def __init__(self, gz: bytes) -> None:
        data = gzip.decompress(gz)
        magic, version = struct.unpack(">IB", data[:5])
        assert magic == MAGIC and version == 1
        (count,) = struct.unpack(">i", data[5:9])
        self.pages: dict[int, tuple[int, ...]] = {}
        pos = 9
        for _ in range(count):
            (index,) = struct.unpack(">i", data[pos : pos + 4])
            pos += 4
            self.pages[index] = struct.unpack(">512Q", data[pos : pos + 4096])
            pos += 4096
        self.occupied: set[tuple[int, int, int]] = set()
        for index, words in self.pages.items():
            base = index << 15
            for w, word in enumerate(words):
                if word:
                    b = base + (w << 6)
                    self.occupied.add(((b >> 28) & 3, (b & 8191) >> 6, ((b >> 13) & 0x7FFF) >> 6))
        self.squares = sorted(self.occupied)

    def get(self, i: int) -> bool:
        page = self.pages.get(i >> 15)
        return page is not None and (page[(i >> 6) & 511] >> (i & 63)) & 1 == 1

    @staticmethod
    def outside(x: int, y: int, z: int) -> bool:
        return x < 0 or x > 8191 or y < 0 or z < 0 or z > 3

    def n_open(self, x: int, y: int, z: int) -> int:
        return 0 if self.outside(x, y, z) else (0 if self.get(bit(x, y, z)) else 1)

    def e_open(self, x: int, y: int, z: int) -> int:
        return 0 if self.outside(x, y, z) else (0 if self.get(bit(x, y, z, True)) else 1)

    def edges(self, x: int, y: int, z: int) -> tuple[int, int, int, int]:
        return self.n_open(x, y, z), self.e_open(x, y, z), self.n_open(x, y - 1, z), self.e_open(x - 1, y, z)

    def solid(self, x: int, y: int, z: int) -> bool:
        return not any(self.edges(x, y, z))

    def walkable(self, x: int, y: int, z: int) -> bool:
        return any(self.edges(x, y, z))

    def has_table(self, x: int, y: int, z: int) -> bool:
        return (z, x >> 6, y >> 6) in self.occupied


# --------------------------------------------------------------------------------------------------
# vcol streams
# --------------------------------------------------------------------------------------------------


def pages_of(bits) -> list[tuple[int, list[int]]]:
    pages: dict[int, list[int]] = {}
    for b in bits:
        words = pages.setdefault(b >> 15, [0] * 512)
        words[(b >> 6) & 511] |= 1 << (b & 63)
    return sorted(pages.items())


def vcol(pages=(), *, magic: int = MAGIC, version: int = 1, count: int | None = None) -> bytes:
    out = bytearray(struct.pack(">IB", magic, version))
    out += struct.pack(">i", len(pages) if count is None else count)
    for index, words in pages:
        out += struct.pack(">i", index)
        out += struct.pack(">512Q", *words)
    return bytes(out)


def vcol_of(bits, **kw) -> bytes:
    return vcol(pages_of(bits), **kw)


def gz(content: bytes) -> bytes:
    return gzip.compress(content, 9, mtime=0)


def raw_deflate(content: bytes) -> bytes:
    comp = zlib.compressobj(9, zlib.DEFLATED, -15)
    return comp.compress(content) + comp.flush()


def gzip_member(content: bytes, *, flags: int = 0, extra: bytes = b"", name: bytes = b"", comment: bytes = b"",
                header_crc: int | None = None, method: int = 8, crc: int | None = None, isize: int | None = None,
                body: bytes | None = None) -> bytes:
    head = bytearray([0x1F, 0x8B, method, flags, 0, 0, 0, 0, 2, 255])
    if flags & 4:
        head += struct.pack("<H", len(extra)) + extra
    if flags & 8:
        head += name + b"\0"
    if flags & 16:
        head += comment + b"\0"
    if flags & 2:
        head += struct.pack("<H", (zlib.crc32(bytes(head)) & 0xFFFF) if header_crc is None else header_crc)
    deflated = raw_deflate(content) if body is None else body
    trailer = struct.pack("<II", (zlib.crc32(content) if crc is None else crc) & 0xFFFFFFFF,
                          (len(content) if isize is None else isize) & 0xFFFFFFFF)
    return bytes(head) + deflated + trailer


def b64(data: bytes) -> str:
    return base64.b64encode(data).decode("ascii")


# --------------------------------------------------------------------------------------------------
# Real-file cases
# --------------------------------------------------------------------------------------------------

BOXES = {
    "lumbridge": (3190, 3260, 3190, 3260),
    "varrock": (3170, 3290, 3380, 3500),
    "draynor": (3070, 3140, 3230, 3300),
    "falador": (2930, 3070, 3320, 3400),
}

# Doors the walker opens or cannot open: Draynor Manor, the Al Kharid toll gate, Lumbridge Castle, the Varrock
# museum, the Wizards' Guild, the Witch's house shed and the West Ardougne stew door.
DOORS = [(3108, 3353), (3268, 3227), (3212, 3219), (3256, 3447), (2593, 3085), (2900, 3466), (2535, 3305)]


def box_tiles(box, stride: int = 37) -> list[tuple[int, int, int]]:
    x0, x1, y0, y1 = box
    tiles = []
    for z in range(4):
        index = 0
        for x in range(x0, x1 + 1):
            for y in range(y0, y1 + 1):
                if index % stride == 0:
                    tiles.append((x, y, z))
                index += 1
    return tiles


def door_tiles(radius: int = 3) -> list[tuple[int, int, int]]:
    return [
        (cx + dx, cy + dy, z)
        for cx, cy in DOORS
        for z in range(3)
        for dx in range(-radius, radius + 1)
        for dy in range(-radius, radius + 1)
    ]


def pick_in_squares(rng: random.Random, real: RealMap, plane: int, count: int, accept) -> list[tuple[int, int, int]]:
    squares = [s for s in real.squares if s[0] == plane]
    out: list[tuple[int, int, int]] = []
    seen: set[tuple[int, int, int]] = set()
    attempts = 0
    while len(out) < count and attempts < count * 400:
        attempts += 1
        _, sx, sy = rng.choice(squares)
        x = (sx << 6) + rng.randrange(64)
        y = (sy << 6) + rng.randrange(64)
        if (x, y, plane) in seen or not accept(x, y, plane):
            continue
        seen.add((x, y, plane))
        out.append((x, y, plane))
    return out


def real_cases(real: RealMap) -> list[Case]:
    rng = random.Random(20261213)
    cases: list[Case] = []

    def add(tiles) -> None:
        cases.append(("probeFile", ["collision.dat", flat(tiles)]))

    for name in ("lumbridge", "varrock", "draynor", "falador"):
        add(box_tiles(BOXES[name]))
    add(door_tiles())

    def partly_blocked(x: int, y: int, z: int) -> bool:
        return 0 < sum(real.edges(x, y, z)) < 4

    for z in range(4):
        add(pick_in_squares(rng, real, z, 2000, partly_blocked))

    # Tiles with no way out and the eight tiles around each of them.
    solids = pick_in_squares(rng, real, 0, 110, lambda x, y, z: real.solid(x, y, z))
    solids += pick_in_squares(rng, real, 1, 70, lambda x, y, z: real.solid(x, y, z))
    solids += pick_in_squares(rng, real, 3, 50, lambda x, y, z: real.solid(x, y, z))
    add([(x + dx, y + dy, z) for x, y, z in solids for dx in (-1, 0, 1) for dy in (-1, 0, 1)])

    for z in range(4):
        add(pick_in_squares(rng, real, z, 2000, lambda x, y, z: True))

    # The first and last row and column of squares, where the halo of a table reaches into the next one.
    border: list[tuple[int, int, int]] = []
    for z, sx, sy in rng.sample(real.squares, 45):
        for k in range(64):
            border += [((sx << 6) + k, sy << 6, z), ((sx << 6) + k, (sy << 6) + 63, z)]
            border += [(sx << 6, (sy << 6) + k, z), ((sx << 6) + 63, (sy << 6) + k, z)]
    rng.shuffle(border)
    add(border[:1800])

    # Squares without a table: the answer comes from the edge bits alone, next to squares that have one.
    quiet: list[tuple[int, int, int]] = []
    while len(quiet) < 1300:
        z, sx, sy = rng.choice(real.squares)
        for dsx, dsy in ((1, 0), (-1, 0), (0, 1), (0, -1)):
            qx, qy = sx + dsx, sy + dsy
            if qx < 0 or qy < 0 or real.has_table(qx << 6, qy << 6, z):
                continue
            quiet += [((qx << 6) + rng.randrange(64), (qy << 6) + rng.randrange(64), z) for _ in range(3)]
    add(quiet[:1300])

    # Far beyond the data (it ends below x 4224 and y 12544), where every tile is open, and the high rows of
    # plane 3 whose east bits lie past the last slot of the index.
    far = [(rng.randrange(4224, 8192), rng.randrange(0, 32768), rng.randrange(4)) for _ in range(800)]
    far += [(rng.randrange(0, 4224), rng.randrange(12544, 32768), rng.randrange(4)) for _ in range(400)]
    add(far)
    high = [(rng.randrange(0, 8192), rng.randrange(12000, 32768), 3) for _ in range(650)]
    high += [(rng.randrange(0, 8192), rng.randrange(12000, 32768), rng.randrange(3)) for _ in range(350)]
    add(high)

    corners = [
        (0, 0, 0), (8191, 0, 0), (0, 32767, 0), (8191, 32767, 0), (0, 0, 3), (8191, 0, 3), (0, 32767, 3), (8191, 32767, 3),
        (1, 1, 0), (8190, 1, 0), (0, 32766, 0), (63, 63, 0), (64, 64, 0), (8128, 32704, 3),
        # outside: x, y or plane out of range, and an x that wraps to a valid one when cast to a short
        (-1, 100, 0), (8192, 100, 0), (100, -1, 0), (100, 100, 4), (100, 100, -1), (40000, 100, 0), (8193, 100, 0),
        (-1, -1, 0), (8192, -1, 0), (8192, 0, 0), (8192, 3, 3), (-32768, 5, 0), (32767, 5, 0), (65536 + 3222, 3222, 0),
        (3222, 65536 + 3222, 0), (3222, 3222, 256), (3222, 3222, 255), (3222, 3222, 4), (3222, 3222, -255), (3222, 3222, 1),
        (3222, 3222, 2), (3222, 3222, 3), (3222, 3222, 0), (3222, 3223, 0), (3223, 3222, 0), (3221, 3222, 0), (3222, 3221, 0),
    ]
    add(corners)
    return cases


def real_edge_cases() -> list[Case]:
    return [
        ("probeFile", ["missing.dat", flat([(3222, 3222, 0), (0, 0, 0)])]),
        ("probeFile", ["collision.dat", [3222, 3222, 0, 7]]),
    ]


# --------------------------------------------------------------------------------------------------
# Crafted streams
# --------------------------------------------------------------------------------------------------

GENERIC = [(0, 0, 0), (1, 0, 0), (0, 1, 0), (63, 63, 0), (64, 64, 0), (100, 100, 1), (8191, 0, 0), (8191, 8191, 3),
           (8192, 0, 0), (-1, 0, 0), (0, -1, 0), (5, 5, 4), (5, 5, -1), (4000, 40, 2), (3000, 300, 3)]


def around(points, radius: int = 1) -> list[tuple[int, int, int]]:
    out: list[tuple[int, int, int]] = []
    for x, y, z in points:
        for dx in range(-radius, radius + 1):
            for dy in range(-radius, radius + 1):
                out.append((x + dx, y + dy, z))
    return out


def probes(points, radius: int = 1) -> list[int]:
    return flat(around(points, radius) + GENERIC)


def decode_bit(b: int) -> tuple[int, int, int, bool]:
    return b & 8191, (b >> 13) & 0x7FFF, (b >> 28) & 3, bool(b & W_FLAG)


def crafted_cases() -> list[Case]:
    cases: list[Case] = []

    def add(data: bytes, points=(), radius: int = 1) -> None:
        cases.append(("probeBytes", [b64(data), probes(points, radius)]))

    rng = random.Random(20261214)

    # --- writer paths ------------------------------------------------------------------------------
    # One north edge and one east edge at the south west corner of the map; edges on the last column of the map.
    add(gz(vcol_of({bit(0, 0), bit(3, 3, 0, True)})), [(0, 0, 0), (1, 1, 0), (0, 1, 0), (1, 0, 0), (3, 3, 0), (4, 3, 0), (3, 4, 0)])
    add(gz(vcol_of({bit(8191, 50), bit(8191, 50, 0, True), bit(8190, 49, 0, True)})), [(8191, 50, 0), (8190, 50, 0)], 2)

    # Three squares each holding a wall: the first two the same one (one table, shared), the third another.
    wall = {bit(138, y, 0, True) for y in range(64, 128)} | {bit(202, y, 0, True) for y in range(64, 128)}
    wall |= {bit(268, y, 0, True) for y in range(64, 128)}
    add(gz(vcol_of(wall)), [(138, 64, 0), (138, 100, 0), (202, 100, 0), (139, 127, 0), (203, 64, 0), (268, 100, 0), (267, 70, 0)], 2)

    # A square every edge of which (halo included) is shut: a table of zeros, stored as the shut table.
    solid = {bit(x, y, 0, east) for x in range(127, 193) for y in range(63, 129) for east in (False, True)}
    add(gz(vcol_of(solid)), [(128, 64, 0), (150, 90, 0), (191, 127, 0), (127, 63, 0), (192, 128, 0), (126, 70, 0)], 2)

    # Edges on planes 1 to 3, and squares that hold east edges only.
    add(gz(vcol_of({bit(10, 10, 1), bit(70, 70, 2), bit(70, 71, 2, True), bit(5, 5, 3), bit(6, 5, 3, True),
                    bit(300, 300, 3, True), bit(301, 300, 3, True), bit(302, 301, 3, True)})),
        [(10, 10, 1), (70, 70, 2), (70, 71, 2), (5, 5, 3), (6, 5, 3), (10, 10, 0), (10, 10, 2), (300, 300, 3), (302, 301, 3)], 2)

    # The last row of a table reads one row past the data: the east bit of that row aliases the next plane.
    add(gz(vcol_of({bit(5, 32760, 0), bit(5, 0, 1, True), bit(9, 0, 1, True), bit(6, 32767, 0, True), bit(4, 32767, 0)})),
        [(5, 32767, 0), (5, 32766, 0), (4, 32767, 0), (6, 32767, 0), (9, 32767, 0), (10, 32767, 0), (5, 0, 1), (5, 1, 1), (4, 0, 1)], 2)
    # A square whose table reads the bit with index 2^31 - 1, which the bit set refuses.
    add(gz(vcol_of({bit(8130, 32710, 3)})), [(8130, 32710, 3), (8191, 32767, 3)])

    # Blocks: slots 1, 5, 4 * 7 + 1 and 4 * 40 + 0 of a sparse index, two of them equal (one block, shared).
    add(gz(vcol_of({bit(2050, 0), bit(2050, 1), bit(2050, 7, 1, True), bit(5, 40, 2)})),
        [(2050, 0, 0), (2050, 1, 0), (2050, 7, 1), (5, 40, 2)])

    # A page of ones: every north edge of four rows shut.
    add(gz(vcol([(0, [0xFFFFFFFFFFFFFFFF] * 512)])), [(0, 0, 0), (63, 3, 0), (64, 4, 0), (8191, 1, 0), (4000, 2, 0)], 2)

    # Two pages of the same index with disjoint words merge; an index above 2^16 wraps onto a lower page.
    words_a = [0] * 512
    words_a[3] = 0xF0
    words_b = [0] * 512
    words_b[4] = 0x0F0F
    add(gz(vcol([(7, words_a), (7, words_b)])), [(196, 28, 0), (198, 28, 0), (256, 28, 0), (264, 28, 0)], 3)
    words_c = [0] * 512
    words_c[1] = 1 << 5
    add(gz(vcol([(0x20000, words_c)])), [(69, 0, 0), (70, 0, 0)], 2)

    # Many pages of sparse random bits on every plane: many squares, mostly distinct tables.
    scattered = set()
    for _ in range(3000):
        scattered.add(bit(rng.randrange(0, 8192), rng.randrange(0, 600), rng.randrange(4), rng.random() < 0.5))
    sample = rng.sample(sorted(scattered), 25)
    add(gz(vcol_of(scattered)), [decode_bit(b)[:3] for b in sample], 1)

    # --- page indices ---------------------------------------------------------------------------------
    # A negative page without bits is fine; with a bit, or past the last index, the bit set refuses the index.
    add(gz(vcol([(-1, [0] * 512)])), [(0, 0, 0)])
    one_word = [0] * 512
    one_word[0] = 1 << 3
    add(gz(vcol([(-1, one_word)])))
    top = [0] * 512
    top[511] = 1 << 63
    add(gz(vcol([(65535, top)])))
    near_top = [0] * 512
    near_top[510] = 1 << 62
    page_bit = (65535 << 15) + 510 * 64 + 62
    add(gz(vcol([(65535, near_top)])), [decode_bit(page_bit)[:3], (8191, 32767, 3)], 1)

    # --- header and version ---------------------------------------------------------------------------
    add(gz(vcol(magic=0x00001234)))
    add(gz(vcol(version=2)))

    # --- the stream ends early --------------------------------------------------------------------------
    full = vcol_of({bit(0, 0), bit(100, 100), bit(2050, 5, 1, True)})
    add(gz(full[:4]))
    add(gz(vcol(count=1)))
    add(gz(vcol([(0, [0x8000000000000001] * 512)])[:9 + 4 + 100 * 8 + 3]))
    packed = gz(full)
    add(packed[:5])
    add(packed[: len(packed) // 2])
    add(gz(b""))
    cases.append(("probeBytes", ["", probes([])]))
    cases.append(("probeBytes", [b64(b"hello world, this is not a gzip stream"), probes([])]))
    cases.append(("probeBytes", ["AAAA!", probes([])]))

    # --- gzip framing ---------------------------------------------------------------------------------
    body = vcol_of({bit(0, 0), bit(100, 100)})
    add(gzip_member(body, method=7))
    add(gzip_member(body, flags=2 | 4 | 8 | 16, extra=b"xy", name=b"vcol.bin", comment=b"c"), [(0, 0, 0), (100, 100, 0)])
    add(gzip_member(body, flags=2, header_crc=0x1234))
    add(gzip_member(body, crc=0xDEADBEEF, isize=12345), [(0, 0, 0), (100, 100, 0)])
    half = vcol_of({bit(0, 0), bit(100, 100)}, count=3)
    add(gzip_member(half, crc=1))
    add(gzip_member(half)[:-5])
    add(gzip_member(body[:20]) + gzip_member(body[20:]), [(0, 0, 0), (100, 100, 0)])
    add(gzip_member(body) + b"garbage after the member", [(0, 0, 0), (100, 100, 0)])
    corrupt = bytearray(gzip_member(body))
    corrupt[12] ^= 0xFF
    add(bytes(corrupt))

    # --- page count ------------------------------------------------------------------------------------
    add(gz(vcol_of({bit(0, 0)}, count=5)))
    add(gz(vcol_of({bit(0, 0), bit(3000, 3000)}, count=1)), [(0, 0, 0), (3000, 3000, 0)])
    add(gz(vcol(count=-1)))
    return cases


# --------------------------------------------------------------------------------------------------
# Ring searches
# --------------------------------------------------------------------------------------------------


def ring_distance(real: RealMap, x: int, y: int, z: int, limit: int) -> int | None:
    """The smallest square ring around a solid tile that holds a walkable tile, if one lies within `limit`."""
    for r in range(1, limit + 1):
        for dx in range(-r, r + 1):
            for dy in range(-r, r + 1):
                if max(abs(dx), abs(dy)) == r and real.walkable(x + dx, y + dy, z):
                    return r
    return None


def nearest_cases(real: RealMap) -> list[Case]:
    rng = random.Random(20261215)
    cases: list[Case] = []

    def add(x: int, y: int, z: int, radius: int) -> None:
        cases.append(("nearest", ["collision.dat", x, y, z, radius]))

    # A walkable start answers itself, at any radius.
    for x, y, z, r in [(3222, 3222, 0, 5), (3230, 3215, 1, 3), (3100, 3250, 2, 0)]:
        add(x, y, z, r)

    # Solid tiles of the towns and of the rest of the map; pillars (solid tiles with two walkable neighbours) tie.
    solids: list[tuple[int, int, int]] = []
    for x0, x1, y0, y1 in BOXES.values():
        solids += [(x, y, 0) for x in range(x0, x1 + 1) for y in range(y0, y1 + 1) if real.solid(x, y, 0)]
    rng.shuffle(solids)
    pillars = [
        (x, y, z)
        for x, y, z in solids
        if sum(real.walkable(x + dx, y + dy, z) for dx, dy in ((-1, 0), (1, 0), (0, -1), (0, 1))) >= 2
    ]
    for x, y, z in pillars[:2]:
        add(x, y, z, 1)
    solids = [tile for tile in solids if tile not in pillars[:2]]
    solids += pick_in_squares(rng, real, 0, 300, lambda x, y, z: real.solid(x, y, z))

    # A radius that just reaches the nearest walkable tile; one a tile short of it finds nothing.
    wanted = {1: 2, 2: 1, 3: 1, 4: 1}
    short: tuple[int, int, int, int] | None = None
    deep: tuple[int, int, int] | None = None
    for x, y, z in solids:
        r = ring_distance(real, x, y, z, 6)
        if r is None:
            deep = deep or (x, y, z)
            continue
        if wanted.get(r, 0) > 0:
            wanted[r] -= 1
            add(x, y, z, r)
        if r >= 2 and short is None:
            short = (x, y, z, r - 1)
    if short is not None:
        add(*short)
    # Radius zero and below: only the start itself can answer. A start deep in rock: the rings keep growing.
    add(*(solids[0] + (0,)))
    add(*(solids[1] + (-3,)))
    add(*((deep or solids[2]) + (40,)))

    # Outside the map: rings that reach in, tiles whose short-cast wraps onto the map, the quirk past x 8191.
    for x, y, z, r in [(-5, 100, 0, 10), (8195, 100, 0, 3), (8192, 100, 0, 3), (3222, -3, 0, 5), (3222, 3222, 4, 5),
                       (3222 + 65536, 3222, 0, 2)]:
        add(x, y, z, r)
    return cases


# --------------------------------------------------------------------------------------------------


def dedupe(cases: list[Case]) -> list[Case]:
    seen: set[str] = set()
    out: list[Case] = []
    for fn, args in cases:
        line = json.dumps({"fn": fn, "args": args}, separators=(",", ":"))
        if line not in seen:
            seen.add(line)
            out.append((fn, args))
    return out


def refresh_fixture() -> None:
    if FIXTURE.exists() and FIXTURE.read_bytes() == RESOURCE.read_bytes():
        return
    FIXTURE.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(RESOURCE, FIXTURE)


def main() -> None:
    refresh_fixture()
    real = RealMap(RESOURCE.read_bytes())
    cases = dedupe(real_cases(real) + real_edge_cases() + crafted_cases() + nearest_cases(real))
    OUT.parent.mkdir(parents=True, exist_ok=True)
    size = 0
    with OUT.open("w", encoding="utf-8", newline="\n") as fh:
        for fn, args in cases:
            line = json.dumps({"fn": fn, "args": args}, separators=(",", ":")) + "\n"
            size += len(line)
            fh.write(line)
    counts = {name: sum(1 for fn, _ in cases if fn == name) for name in ("probeFile", "probeBytes", "nearest")}
    tiles = sum(len(args[1]) // 3 for fn, args in cases if fn in ("probeFile", "probeBytes"))
    print(f"Wrote {len(cases)} cases ({tiles} tiles, {size} bytes of inputs) to {OUT}: {counts}")


if __name__ == "__main__":
    main()

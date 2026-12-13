#!/usr/bin/env python3
"""Deterministic input generator for the `sea-map` unit (SeaMapSeam).

Writes rust/inputs/sea-map.jsonl, one `{"fn": ..., "args": [...]}` per line, for the two seam exports
`probe(vseaBase64, xyzFlat, blockRects)` and `loadErrors(badBase64)`, and refreshes the byte-identical copy of the
bundled sea-242.dat that the port embeds (rust/sea-map-rs/fixtures/sea-242.dat, git-ignored). Run it before
`rust-anything build` or `record`.

Hand cases (small VSEA files built here, every field written explicitly):
  layout        every info byte (families 0 to 15, walk-blocked, clearance 0 to 7), partial cell masks (all-water,
                all-land, the sign bit, keys no tile reads, repeated keys, masks on land), docks with and without
                tiles, regions twice in one file, region ids at both ends of the table
  coordinates   region and block edges, negative and huge coordinates, the ones that alias (y >= 16384 reaches the
                next column of regions, x = 2^30 and Integer.MIN_VALUE wrap to column 0), the plane ignored
  blocks        empty, inverted, one tile, rows and columns, across region borders, the size limit
  load errors   every header and body field truncated, every count wrong, bad magic and versions, region ids the
                table cannot hold, GZIP framing (header fields, trailer, several members), a deflate stream that
                is cut, flipped or has each error zlib reports, in front of, at and after what the reader needs
Real data (the bundled file, named instead of carried as Base64): every one of its 1,652 regions probed with sampled
tiles and a block, whole regions, every dock's tiles, strips across region borders, seeded random tiles.
Random maps (seeded): structured random info bytes, partial masks and docks, with tiles and blocks to match.
"""

from __future__ import annotations

import base64
import collections
import filecmp
import gzip
import json
import random
import shutil
import struct
import zlib
from pathlib import Path

SEED = 20261213
REPO = Path(__file__).resolve().parents[3]
RESOURCE = REPO / "api/src/main/resources/com/tonic/services/pathfinder/sea-242.dat"
FIXTURE = REPO / "rust/sea-map-rs/fixtures/sea-242.dat"
OUT = REPO / "rust/inputs/sea-map.jsonl"
BUNDLED = "sea-242.dat"

MAGIC = 0x56534541
INT_MIN = -(2**31)
INT_MAX = 2**31 - 1

Case = tuple[str, list]

# Cell masks that tell a mask from its sign extension, its halves and its neighbours.
MASKS = [0x0000, 0xFFFF, 0x8000, 0x0001, 0x7FFF, 0x00FF, 0xFF00, 0xAAAA, 0x5555, 0x8001, 0xFFFE, 0x1234, 0xF0F0,
         0x0F0F, 0xCAFE, 0x8888, 0x4000, 0x0100]
# The ids of regions that the sea can hold: both ends of the table, neighbours across a column, aliases of each other.
ID_POOL = [0, 1, 2, 63, 64, 255, 256, 257, 511, 512, 513, 3872, 3873, 4000, 15937, 16384, 32767, 32768, 65279, 65280,
           65534, 65535, 4173]


# ───────────────────────────── encoding ─────────────────────────────


def s16(value: int) -> int:
    value &= 0xFFFF
    return value - 0x10000 if value >= 0x8000 else value


def region_id(rx: int, ry: int) -> int:
    return rx << 8 | ry


def info_byte(family: int = 1, blocked: bool = False, clearance: int = 0) -> int:
    return (family & 15) | (0x10 if blocked else 0) | (clearance << 5)


def grid(fn) -> bytes:
    """The 4096 info bytes of a region from fn(tx, ty): the index of the tile (tx, ty) is tx * 64 + ty."""
    return bytes(fn(tx, ty) & 0xFF for tx in range(64) for ty in range(64))


def uniform(byte: int) -> bytes:
    return bytes([byte]) * 4096


class Region:
    def __init__(self, rid: int, info: bytes, partial=(), count: int | None = None) -> None:
        assert len(info) == 4096
        self.id = rid
        self.info = info
        self.partial = list(partial)
        self.count = count  # a partial count that the file declares instead of the number of entries

    @property
    def base(self) -> tuple[int, int]:
        return (self.id >> 8) * 64, (self.id & 255) * 64


def tile_bytes(tile) -> bytes:
    x, y, plane = (-1, -1, 0) if tile is None else tile
    return struct.pack(">hhB", s16(x), s16(y), plane & 0xFF)


def build_vsea(regions=(), docks=(), *, magic: int = MAGIC, version: int = 1, region_count: int | None = None,
               dock_count: int | None = None, tail: bytes = b"") -> tuple[bytes, list[int]]:
    """A VSEA file's plaintext and the offsets at which its fields begin and end."""
    out = bytearray()
    marks = [0]

    def put(data: bytes) -> None:
        out.extend(data)
        marks.append(len(out))

    put(struct.pack(">I", magic & 0xFFFFFFFF))
    put(struct.pack(">B", version))
    put(struct.pack(">i", len(regions) if region_count is None else region_count))
    for r in regions:
        put(struct.pack(">i", r.id))
        put(r.info)
        put(struct.pack(">i", len(r.partial) if r.count is None else r.count))
        for key, mask in r.partial:
            put(struct.pack(">hh", s16(key), s16(mask)))
    put(struct.pack(">i", len(docks) if dock_count is None else dock_count))
    for dock_id, loc_id, land, approach in docks:
        put(struct.pack(">Bi", dock_id, loc_id))
        put(tile_bytes(land))
        put(tile_bytes(approach))
    out.extend(tail)
    return bytes(out), marks


def vsea(*args, **kwargs) -> bytes:
    return build_vsea(*args, **kwargs)[0]


def raw_deflate(content: bytes, level: int = 9, strategy: int = zlib.Z_DEFAULT_STRATEGY) -> bytes:
    comp = zlib.compressobj(level, zlib.DEFLATED, -15, 9, strategy)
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


def gz(content: bytes) -> bytes:
    return gzip_member(content)


def b64(data: bytes) -> str:
    return base64.b64encode(data).decode("ascii")


def flat(rows) -> list[int]:
    return [v for row in rows for v in row]


def probe(arg: str, tiles=(), rects=()) -> Case:
    return "probe", [arg, flat(tiles), flat(rects)]


def load_errors(data: bytes) -> Case:
    return "loadErrors", [b64(data)]


class Planes:
    """The plane of each tile asked about: the map is the ground plane only, so every value must give the same answer."""

    VALUES = (0, 0, 0, 1, 2, 3, 7, 255, -1, 1000, INT_MAX, INT_MIN)

    def __init__(self, rng: random.Random) -> None:
        self.rng = rng

    def tiles(self, points) -> list[tuple[int, int, int]]:
        return [(x, y, self.rng.choice(self.VALUES)) for x, y in points]


# ───────────────────────────── deflate crafting ─────────────────────────────

LEN_BASE = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195,
            227, 258]
LEN_EXTRA = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0]
DIST_BASE = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097,
             6145, 8193, 12289, 16385, 24577]
DIST_EXTRA = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13]
CODE_LENGTH_ORDER = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15]


class Bits:
    """A deflate bit stream: fields least significant bit first, Huffman codes most significant bit first."""

    def __init__(self) -> None:
        self.out = bytearray()
        self.acc = 0
        self.n = 0

    def bit(self, b: int) -> None:
        self.acc |= (b & 1) << self.n
        self.n += 1
        if self.n == 8:
            self.out.append(self.acc)
            self.acc = 0
            self.n = 0

    def put(self, value: int, count: int) -> None:
        for i in range(count):
            self.bit(value >> i)

    def huff(self, code: int, count: int) -> None:
        for i in range(count - 1, -1, -1):
            self.bit(code >> i)

    def align(self) -> None:
        while self.n:
            self.bit(0)

    def data(self) -> bytes:
        self.align()
        return bytes(self.out)


def fixed_symbol(w: Bits, sym: int) -> None:
    if sym < 144:
        w.huff(0x30 + sym, 8)
    elif sym < 256:
        w.huff(0x190 + sym - 144, 9)
    elif sym < 280:
        w.huff(sym - 256, 7)
    else:
        w.huff(0xC0 + sym - 280, 8)


def fixed_match(w: Bits, length: int, dist: int) -> None:
    li = max(i for i in range(29) if LEN_BASE[i] <= length)
    fixed_symbol(w, 257 + li)
    w.put(length - LEN_BASE[li], LEN_EXTRA[li])
    di = max(i for i in range(30) if DIST_BASE[i] <= dist)
    w.huff(di, 5)
    w.put(dist - DIST_BASE[di], DIST_EXTRA[di])


def rle_items(data: bytes) -> list[tuple]:
    """Literals and distance-one matches that spell data, which is compact for the runs of a region's info bytes."""
    items: list[tuple] = []
    i = 0
    while i < len(data):
        b = data[i]
        run = 1
        while i + run < len(data) and data[i + run] == b:
            run += 1
        items.append(("lit", b))
        left = run - 1
        while left >= 3:
            n = min(left, 258)
            items.append(("match", n, 1))
            left -= n
        items += [("lit", b)] * left
        i += run
    return items


def fixed_block(w: Bits, items, *, final: bool, eob: bool = True) -> None:
    """A fixed-Huffman block. Items: ("lit", byte), ("match", length, distance), ("sym", symbol), ("dist", code)."""
    w.put(1 if final else 0, 1)
    w.put(1, 2)
    for item in items:
        if item[0] == "lit" or item[0] == "sym":
            fixed_symbol(w, item[1])
        elif item[0] == "match":
            fixed_match(w, item[1], item[2])
        elif item[0] == "dist":
            w.huff(item[1], 5)
    if eob:
        fixed_symbol(w, 256)


def stored_block(w: Bits, data: bytes, *, final: bool, nlen: int | None = None) -> None:
    w.put(1 if final else 0, 1)
    w.put(0, 2)
    w.align()
    w.put(len(data), 16)
    w.put((~len(data) & 0xFFFF) if nlen is None else nlen, 16)
    for b in data:
        w.put(b, 8)


def canonical(lengths: dict[int, int]) -> dict[int, tuple[int, int]]:
    counts = collections.Counter(v for v in lengths.values() if v)
    codes: dict[int, tuple[int, int]] = {}
    next_code: dict[int, int] = {}
    code = 0
    for bits in range(1, max(counts, default=0) + 1):
        code = (code + counts.get(bits - 1, 0)) << 1
        next_code[bits] = code
    for sym in sorted(lengths):
        n = lengths[sym]
        if n:
            codes[sym] = (next_code[n], n)
            next_code[n] += 1
    return codes


def dynamic_block(w: Bits, *, hlit: int, hdist: int, cl_lengths: dict[int, int], sequence, final: bool = False,
                  hclen: int = 15) -> None:
    """A dynamic block header: the code-length code's lengths and then the code lengths as (symbol, extra) pairs."""
    w.put(1 if final else 0, 1)
    w.put(2, 2)
    w.put(hlit, 5)
    w.put(hdist, 5)
    w.put(hclen, 4)
    for sym in CODE_LENGTH_ORDER[: hclen + 4]:
        w.put(cl_lengths.get(sym, 0), 3)
    codes = canonical(cl_lengths)
    for sym, extra in sequence:
        code, n = codes[sym]
        w.huff(code, n)
        if sym == 16:
            w.put(extra, 2)
        elif sym == 17:
            w.put(extra, 3)
        elif sym == 18:
            w.put(extra, 7)


def zeros(count: int) -> list[tuple[int, int]]:
    """Symbol 18 runs (11 to 138 zeros each) that make count zeros; count must be at least 11."""
    out = []
    while count > 0:
        n = min(count, 138)
        if 0 < count - n < 11:
            n = count - 11
        assert n >= 11
        out.append((18, n - 11))
        count -= n
    return out


# What each kind makes zlib say, and a block that does it.
BAD_KINDS = {
    "invalid block type": "invalid block type",
    "invalid stored block lengths": "invalid stored block lengths",
    "too many length or distance symbols": "too many length or distance symbols",
    "too many distance symbols": "too many length or distance symbols",
    "invalid code lengths set": "invalid code lengths set",
    "invalid bit length repeat": "invalid bit length repeat",
    "invalid code -- missing end-of-block": "invalid code -- missing end-of-block",
    "invalid literal/lengths set": "invalid literal/lengths set",
    "invalid distances set": "invalid distances set",
    "invalid literal/length code (dynamic)": "invalid literal/length code",
    "invalid literal/length code": "invalid literal/length code",
    "invalid literal/length code 287": "invalid literal/length code",
    "invalid distance code": "invalid distance code",
    "invalid distance code 31": "invalid distance code",
    "invalid distance too far back": "invalid distance too far back",
}


def craft_bad_block(kind: str, w: Bits) -> None:
    if kind == "invalid block type":
        w.put(0, 1)
        w.put(3, 2)
    elif kind == "invalid stored block lengths":
        stored_block(w, b"abc", final=False, nlen=0x1234)
    elif kind == "too many length or distance symbols":
        dynamic_block(w, hlit=30, hdist=0, cl_lengths={0: 1, 1: 1}, sequence=[], hclen=0)
    elif kind == "too many distance symbols":
        dynamic_block(w, hlit=0, hdist=30, cl_lengths={0: 1, 1: 1}, sequence=[], hclen=0)
    elif kind == "invalid code lengths set":
        dynamic_block(w, hlit=0, hdist=0, cl_lengths={16: 1, 17: 1, 18: 1, 0: 1}, sequence=[], hclen=0)
    elif kind == "invalid bit length repeat":
        dynamic_block(w, hlit=0, hdist=0, cl_lengths={0: 1, 16: 1}, sequence=[(16, 0)], hclen=0)
    elif kind == "invalid code -- missing end-of-block":
        dynamic_block(w, hlit=0, hdist=0, cl_lengths={18: 1, 0: 2, 1: 2},
                      sequence=[(1, 0), (1, 0)] + zeros(255) + [(1, 0)])
    elif kind == "invalid literal/lengths set":
        dynamic_block(w, hlit=0, hdist=0, cl_lengths={18: 1, 0: 2, 1: 2},
                      sequence=[(1, 0)] * 3 + zeros(253) + [(1, 0), (1, 0)])
    elif kind == "invalid distances set":
        dynamic_block(w, hlit=0, hdist=2, cl_lengths={18: 1, 0: 2, 1: 2}, sequence=[(1, 0)] + zeros(255) + [(1, 0)] * 4)
    elif kind == "invalid literal/length code (dynamic)":
        # only the end-of-block code, of length 1: the bit 1 is no code
        dynamic_block(w, hlit=0, hdist=0, cl_lengths={18: 1, 0: 2, 1: 2}, sequence=zeros(256) + [(1, 0), (0, 0)])
        w.bit(1)
    elif kind in ("invalid literal/length code", "invalid literal/length code 287"):
        w.put(0, 1)
        w.put(1, 2)
        fixed_symbol(w, 286 if kind == "invalid literal/length code" else 287)
    elif kind in ("invalid distance code", "invalid distance code 31"):
        w.put(0, 1)
        w.put(1, 2)
        fixed_symbol(w, 257)
        w.huff(30 if kind == "invalid distance code" else 31, 5)
    elif kind == "invalid distance too far back":
        w.put(0, 1)
        w.put(1, 2)
        fixed_match(w, 3, 30000)
    else:
        raise AssertionError(kind)


def check_crafting() -> None:
    """Every crafted block must be refused by zlib with its message, and the valid streams must decode."""
    for kind, message in BAD_KINDS.items():
        w = Bits()
        craft_bad_block(kind, w)
        try:
            zlib.decompressobj(-15).decompress(w.data() + b"\0" * 8)
        except zlib.error as e:
            assert message in str(e), (kind, str(e))
        else:
            raise AssertionError(f"zlib accepted {kind}")
    data = b"A" * 100 + bytes(range(256)) + b"B" * 700
    w = Bits()
    fixed_block(w, rle_items(data), final=True)
    assert zlib.decompressobj(-15).decompress(w.data()) == data
    w = Bits()
    stored_block(w, data[:50], final=False)
    stored_block(w, data[50:], final=True)
    assert zlib.decompressobj(-15).decompress(w.data()) == data
    for n in (253, 255, 256, 150, 11, 138, 149):
        assert sum(e + 11 for _, e in zeros(n)) == n


# ───────────────────────────── the real map, read here only to choose tiles ─────────────────────────────


class Real:
    def __init__(self, gz_bytes: bytes) -> None:
        data = gzip.decompress(gz_bytes)
        magic, version, count = struct.unpack_from(">IBi", data, 0)
        assert magic == MAGIC and version == 1
        pos = 9
        self.info: dict[int, bytes] = {}
        self.partial: dict[int, dict[int, int]] = {}
        for _ in range(count):
            (rid,) = struct.unpack_from(">i", data, pos)
            pos += 4
            self.info[rid] = data[pos : pos + 4096]
            pos += 4096
            (n,) = struct.unpack_from(">i", data, pos)
            pos += 4
            entries: dict[int, int] = {}
            for _ in range(n):
                key, mask = struct.unpack_from(">hh", data, pos)
                pos += 4
                entries[key] = mask & 0xFFFF
            if n > 0:
                self.partial[rid] = entries
        (docks,) = struct.unpack_from(">i", data, pos)
        pos += 4
        self.docks = []
        for _ in range(docks):
            dock_id, loc = struct.unpack_from(">Bi", data, pos)
            pos += 5
            tiles = []
            for _ in range(2):
                x, y, plane = struct.unpack_from(">hhB", data, pos)
                pos += 5
                tiles.append(None if x == -1 else (x, y, plane))
            self.docks.append((dock_id, loc, tiles[0], tiles[1]))
        assert pos == len(data)
        self.ids = sorted(self.info)


# ───────────────────────────── hand cases ─────────────────────────────


def layout_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []
    planes = Planes(rng)

    # Every info byte once, on the first 256 tiles of a region, and the cell masks of one tile in 37.
    every = grid(lambda tx, ty: tx * 64 + ty)
    partial = [(i, MASKS[(i // 37) % len(MASKS)]) for i in range(0, 4096, 37)]
    r = Region(region_id(20, 40), every, partial)
    bx, by = r.base
    tiles = [(bx + tx, by + ty) for tx in range(4) for ty in range(64)] + [(bx + i // 64, by + i % 64) for i, _ in partial]
    cases.append(probe(b64(gz(vsea([r]))), planes.tiles(tiles)))

    # The same bytes in another order, a column and a row of the region, and a mask for every fifth tile.
    shuffled = bytes(every[(i * 37) % 4096] for i in range(4096))
    r2 = Region(region_id(1, 2), shuffled, [(i, MASKS[i % len(MASKS)]) for i in range(0, 4096, 5)])
    bx, by = r2.base
    cases.append(probe(b64(gz(vsea([r2]))), planes.tiles([(bx + 17, by + ty) for ty in range(64)] + [(bx + tx, by + 9) for tx in range(64)])))

    # Each family on its own, and the walk-blocked bit and each clearance next to it.
    fam = Region(region_id(3, 3), grid(lambda tx, ty: info_byte(tx % 16, ty % 2 == 1, ty // 8)))
    bx, by = fam.base
    cases.append(probe(b64(gz(vsea([fam]))), planes.tiles([(bx + tx, by + ty) for tx in range(16) for ty in range(0, 64, 3)]),
                       [(bx, by, bx + 15, by + 7)]))

    # Cells: a region that is all water with a mask on a few tiles, one that has no mask, one with masks for land only.
    water = grid(lambda tx, ty: info_byte(1, False, 3))
    masked = Region(region_id(5, 5), water, [(0, 0x0000), (1, 0xFFFF), (2, 0x8000), (3, 0x0001), (4, 0x7FFF), (5, 0xFFFE),
                                             (64, 0xAAAA), (65, 0x5555), (4095, 0x8001), (63, 0x00FF), (3000, 0xF0F0)])
    plain = Region(region_id(5, 6), water)
    land = Region(region_id(5, 7), uniform(0), [(0, 0xFFFF), (1, 0x1234), (100, 0x0001)])
    mixed = Region(region_id(5, 8), grid(lambda tx, ty: info_byte(1 if (tx + ty) % 3 else 0, False, 1)),
                   [(i, MASKS[i % len(MASKS)]) for i in range(0, 300)])
    bx, by = masked.base
    tiles = [(bx + i // 64, by + i % 64) for i in (0, 1, 2, 3, 4, 5, 64, 65, 4095, 63, 3000, 6, 66, 4094)]
    for other in (plain, land, mixed):
        ox, oy = other.base
        tiles += [(ox + tx, oy + ty) for tx in (0, 1, 2, 3) for ty in (0, 1, 2, 3, 62, 63)]
    cases.append(probe(b64(gz(vsea([masked, plain, land, mixed]))), planes.tiles(tiles), [(bx, by, bx + 5, by + 2)]))

    # Keys no tile reads (4096 and up, negative), a key twice (the last mask wins), a mask for the key of a tile in water.
    odd = Region(region_id(6, 1), water, [(4096, 0x1111), (5000, 0x2222), (-1, 0x3333), (-32768, 0x4444), (32767, 0x5555),
                                          (7, 0x00F0), (7, 0x0F00), (8, 0x0000), (8, 0xFFFF), (9, 0x0001), (9, 0x8000),
                                          (0xFFFF - 0x10000, 0x6666)])
    bx, by = odd.base
    cases.append(probe(b64(gz(vsea([odd]))), planes.tiles([(bx, by + k) for k in (0, 1, 2, 7, 8, 9, 10, 63)] + [(bx + 1, by + k) for k in (0, 63)]),
                       [(bx, by, bx + 1, by + 9)]))

    # A partial count that is zero or negative reads no entry (and a negative count is not read as a count of entries).
    for count in (0, -1, -7, INT_MIN):
        quiet = Region(region_id(7, 7), water, [], count)
        bx, by = quiet.base
        cases.append(probe(b64(gz(vsea([quiet, Region(region_id(7, 8), every, [(5, 0x0001)])]))),
                           planes.tiles([(bx, by), (bx + 63, by + 63), (bx + 5, by + 9), (bx, by + 64), (bx + 1, by + 69)])))

    # A region twice: the second one's info, and the first one's masks when the second has none (the masks are kept by id).
    a = Region(region_id(9, 9), water, [(0, 0x0001), (1, 0x0002), (2, 0x0003)])
    b = Region(region_id(9, 9), grid(lambda tx, ty: info_byte((tx + ty) % 3, ty % 2 == 0, tx % 8)))
    b_masked = Region(region_id(9, 9), b.info, [(0, 0xFFF0), (3, 0x000F)])
    bx, by = a.base
    probes = [(bx + i // 64, by + i % 64) for i in (0, 1, 2, 3, 4, 65, 130, 4000)]
    for regions in ([a, b], [b, a], [a, b_masked], [b_masked, a], [a, a], [b, b_masked, a]):
        cases.append(probe(b64(gz(vsea(regions))), planes.tiles(probes)))
        cases.append(load_errors(gz(vsea(regions))))

    # Region ids at both ends of the table and next to each other: each tile answers from its own region.
    ids = [0, 1, 255, 256, 257, 65535, 65280, 65279, region_id(1, 255), region_id(254, 0)]
    regions = [Region(i, uniform(info_byte(1 + k % 13, k % 2 == 1, k % 8)), [(0, MASKS[k % len(MASKS)])]) for k, i in enumerate(ids)]
    tiles = []
    for r in regions:
        bx, by = r.base
        tiles += [(bx, by), (bx + 63, by + 63), (bx + 63, by), (bx, by + 63), (bx - 1, by), (bx, by - 1), (bx + 64, by + 3), (bx + 2, by + 64)]
    cases.append(probe(b64(gz(vsea(regions))), planes.tiles(tiles)))
    cases.append(probe(b64(gz(vsea(list(reversed(regions))))), planes.tiles(tiles)))

    # Region ids the table cannot hold: the load ends in an ArrayIndexOutOfBoundsException, after the rest has been read.
    for bad in (-1, 65536, 65537, INT_MIN, INT_MAX, 1 << 24, -65536, 70000):
        fine = Region(region_id(1, 1), water)
        for regions in ([Region(bad, water)], [fine, Region(bad, water)], [Region(bad, water), fine]):
            cases.append(load_errors(gz(vsea(regions, [(1, 2, (3, 4, 0), None)]))))
        cases.append(probe(b64(gz(vsea([Region(bad, water)]))), [(0, 0, 0)]))
    # ... which is not reached when the dock list is cut: that is an EOFException.
    cases.append(load_errors(gz(vsea([Region(-1, water)])[:-2])))
    cases.append(load_errors(gz(vsea([Region(65536, water)], [(1, 2, (3, 4, 0), None)])[:-3])))
    return cases


def dock_cases() -> list[Case]:
    cases: list[Case] = []
    base = [Region(region_id(2, 2), uniform(info_byte(1)))]
    docks = [
        (0, 59835, (3051, 3193, 0), (3053, 3191, 0)),
        (1, 1, None, (5, 6, 1)),
        (2, -1, (7, 8, 2), None),
        (3, INT_MAX, None, None),
        (127, INT_MIN, (-5, -6, 3), (32767, -32768, 255)),
        (128, 0, (0, 0, 0), (0, 0, 0)),
        (255, 12345, (-2, -1, 9), (-1, -1, 0)),  # x = -2 is a tile, x = -1 is none
        (4, 4, (-1, 77, 5), (77, -1, 5)),  # x = -1 is none whatever y and the plane say; y = -1 is a tile
        (5, 5, (-1, -1, 200), (-1, 0, 1)),
        (6, 6, (1, 2, 128), (3, 4, 129)),  # the plane is an unsigned byte
        (255, -2, (32767, 32767, 255), (-32768, -32768, 0)),
    ]
    cases.append(probe(b64(gz(vsea(base, docks))), [(128, 128, 0)]))
    cases.append(load_errors(gz(vsea(base, docks))))
    for dock in docks:
        cases.append(probe(b64(gz(vsea(base, [dock]))), [(128, 128, 0)]))
    cases.append(probe(b64(gz(vsea([], []))), [(0, 0, 0)]))
    cases.append(probe(b64(gz(vsea([], docks[:1]))), [(0, 0, 0)]))
    cases.append(probe(b64(gz(vsea([], [(i & 255, 100 + i, (i, i + 1, 0), (i + 2, i + 3, 0)) for i in range(300)]))), [(0, 0, 0)]))
    # The dock count: negative is an ArrayList capacity the JDK refuses, too many for the data is an EOFException, and
    # the largest ints are lists no JVM can make.
    for count in (-1, -2, INT_MIN, 1, 2, 11, 12, 100, 70000):
        cases.append(load_errors(gz(vsea(base, docks, dock_count=count))))
        cases.append(load_errors(gz(vsea([], [], dock_count=count))))
    for count in (INT_MAX, INT_MAX - 1):
        cases.append(load_errors(gz(vsea(base, [], dock_count=count))))
    # Bytes after the last dock are never read.
    cases.append(probe(b64(gz(vsea(base, docks, tail=b"\x01\x02\x03trailing"))), [(128, 128, 0)]))
    cases.append(probe(b64(gz(vsea(base, docks, tail=bytes(5000)))), [(128, 128, 0)]))
    # Docks like the real file's, on every plane.
    cases.append(probe(b64(gz(vsea(base, [(i, 6000 + i, (3000 + i, 3100 + i, i % 4), (3002 + i, 3102 + i, i % 4)) for i in range(0, 60, 7)]))),
                       [(3000, 3100, 0)]))
    return cases


def coordinate_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []
    planes = Planes(rng)
    ids = [0, 1, 255, 256, 257, 65535, region_id(255, 0), region_id(3, 4)]
    regions = []
    for k, i in enumerate(ids):
        regions.append(Region(i, grid(lambda tx, ty, k=k: info_byte(1 + (tx + ty + k) % 13, (tx + k) % 5 == 0, (ty + k) % 8)),
                              [(j, MASKS[(j + k) % len(MASKS)]) for j in range(k, 4096, 211)]))
    data = b64(gz(vsea(regions)))

    xs = [INT_MIN, INT_MIN + 1, -(1 << 30), -16385, -16384, -65, -64, -63, -1, 0, 1, 62, 63, 64, 65, 127, 128, 129, 255, 256,
          16319, 16320, 16383, 16384, 16385, 16447, 16448, 32767, 32768, 65535, 65536, (1 << 24) - 1, 1 << 24, (1 << 24) + 1,
          (1 << 25) - 1, 1 << 25, (1 << 25) + 64, (1 << 26) + 3, (1 << 29) + 127, (1 << 30) - 1, 1 << 30, (1 << 30) + 64,
          (1 << 30) + 255 * 64 + 7, 3 << 29, INT_MAX - 1, INT_MAX]
    ys = [INT_MIN, -1, 0, 1, 63, 64, 255, 256, 4095, 16319, 16320, 16383, 16384, 16385, 16447, 16448, 16449, 20000, 32767,
          32768, 65535, 65536, 1 << 24, 1 << 30, (1 << 30) + 5, INT_MAX]
    pairs = [(x, y) for x in xs for y in (0, 1, 63, 64, 16384, -1)] + [(x, y) for y in ys for x in (0, 1, 63, 64, 64 * 255, -1)]
    pairs += [(x, y) for x in (INT_MIN, INT_MAX, 1 << 30, -1) for y in ys]
    rng.shuffle(pairs)
    for part in range(0, len(pairs), 110):
        cases.append(probe(data, planes.tiles(pairs[part : part + 110])))
    # Tiles of every region at the edges of its 64 x 64 and one tile outside, and the same tiles shifted by the aliases.
    tiles = []
    for r in regions:
        bx, by = r.base
        for dx, dy in ((0, 0), (63, 0), (0, 63), (63, 63), (-1, 0), (0, -1), (64, 0), (0, 64), (31, 32)):
            tiles.append((bx + dx, by + dy))
            tiles.append((bx + dx, by + dy + (256 << 6)))  # the same region of the next column, by the alias
            tiles.append((bx + dx + (1 << 30), by + dy))  # x wraps around the region id
    cases.append(probe(data, planes.tiles(tiles)))
    # waterAt reads the tile of its fine position: a tile whose x shifted left by 7 wraps is another tile.
    wraps = [((1 << 25) + k, k) for k in range(0, 70, 3)] + [(-(1 << 24) + k, k) for k in range(0, 70, 7)] + [(1 << 24, 5), ((1 << 24) + 100, 5)]
    cases.append(probe(data, planes.tiles(wraps)))
    # Tiles asked together with block rectangles at the ends of the int range.
    cases.append(probe(data, planes.tiles([(0, 0), (63, 63)]), [(INT_MAX - 2, INT_MAX - 2, INT_MAX, INT_MAX),
                                                               (INT_MIN, INT_MIN, INT_MIN + 2, INT_MIN + 2),
                                                               (1 << 30, 0, (1 << 30) + 3, 3), (-3, -3, 3, 3)]))
    return cases


def block_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []
    planes = Planes(rng)
    regions = [Region(region_id(4, 4), grid(lambda tx, ty: info_byte(1 + (tx // 8 + ty // 8) % 13, tx % 7 == 0, ty // 8)),
                      [(i, MASKS[i % len(MASKS)]) for i in range(0, 4096, 9)]),
               Region(region_id(5, 4), uniform(info_byte(2, False, 7))),
               Region(region_id(4, 5), uniform(info_byte(1)), [(0, 0x00F0)])]
    data = b64(gz(vsea(regions)))
    bx, by = 4 * 64, 4 * 64
    rects = [
        (bx, by, bx, by),  # one tile
        (bx, by, bx + 7, by),  # a row
        (bx, by, bx, by + 9),  # a column
        (bx + 60, by + 60, bx + 68, by + 68),  # across the corner of four regions
        (bx - 3, by - 3, bx + 3, by + 3),
        (bx + 63, by, bx + 64, by + 1),
        (bx + 10, by + 10, bx + 9, by + 20),  # inverted in x: empty
        (bx + 10, by + 10, bx + 20, by + 9),  # inverted in y
        (bx + 10, by + 10, bx + 9, by + 9),
        (5, 5, 4, 4),
        (bx, by, bx + 63, by + 63),  # a whole region
        (-5, -5, 5, 5),
        (INT_MAX - 1, INT_MAX - 1, INT_MAX, INT_MAX),
        (INT_MIN, INT_MIN, INT_MIN + 1, INT_MIN + 1),
        (5, 0, 4, INT_MAX),  # w = 0: empty whatever the height
        (INT_MAX, 0, INT_MIN, 5),  # w = -2^32 + 2
        (-100, 0, 100, 0),
    ]
    for rect in rects:
        cases.append(probe(data, planes.tiles([(bx + 3, by + 3)]), [rect]))
    cases.append(probe(data, [], rects[:6]))
    cases.append(probe(data, [], rects[6:12]))
    cases.append(probe(data, planes.tiles([(bx, by)]), rects[12:]))
    cases.append(probe(data, [], [(0, 0, 0, INT_MAX)]))  # w = 1 and h = 2^31: past the limit
    # The size limit: the most tiles one block may hold is allowed, one more is refused (the whole probe).
    empty = b64(gz(vsea([], [])))
    for w, h in ((128, 128), (16384, 1), (16385, 1), (1, 16385), (129, 128), (128, 129), (1 << 20, 1 << 20), (INT_MAX, 1), (1, INT_MAX)):
        cases.append(probe(empty, [], [(-5, -5, -5 + w - 1, -5 + h - 1)]))
    cases.append(probe(empty, planes.tiles([(1, 1)]), [(0, 0, 3, 3), (0, 0, 199, 199)]))
    # A rectangle that is wide but empty is not counted against the limit.
    cases.append(probe(empty, [], [(0, 0, 100000, -1), (0, 0, -1, 100000), (3, 3, 2, INT_MAX)]))
    # Several blocks, each answered on its own.
    cases.append(probe(data, [], [(bx + k * 10, by + k * 10, bx + k * 10 + 4, by + k * 10 + 4) for k in range(6)]))
    return cases


def invalid_input_cases() -> list[Case]:
    good = b64(gz(vsea([Region(region_id(1, 1), uniform(info_byte(1)))])))
    return [
        ("probe", [good, [1], []]),
        ("probe", [good, [1, 2, 3, 4], []]),
        ("probe", [good, [1, 2, 3, 4, 5], []]),
        ("probe", [good, [], [1, 2, 3]]),
        ("probe", [good, [], [1, 2, 3, 4, 5]]),
        ("probe", [good, [1, 2], [1, 2, 3]]),
        ("probe", ["not base 64!", [], []]),
        ("probe", ["not base 64!", [1], []]),
        ("probe", [good + "\n", [64, 64, 0], []]),
        ("probe", [good[:4] + " " + good[4:], [64, 64, 0], []]),
        ("probe", [good.rstrip("="), [64, 64, 0], []]),
        ("probe", [good + "=", [64, 64, 0], []]),
        ("probe", [good[:-1], [64, 64, 0], []]),
        ("probe", [good[:2] + "=" + good[3:], [64, 64, 0], []]),
        ("probe", [good.replace("+", "-").replace("/", "_") + "-", [64, 64, 0], []]),
        ("probe", ["", [0, 0, 0], []]),
        ("probe", ["A", [0, 0, 0], []]),
        ("probe", ["AA", [0, 0, 0], []]),
        ("probe", ["AAAA", [0, 0, 0], []]),
        ("probe", ["\u00e9\u00e9\u00e9\u00e9", [0, 0, 0], []]),
        ("probe", [BUNDLED + " ", [0, 0, 0], []]),
        ("probe", [" " + BUNDLED, [0, 0, 0], []]),
        ("probe", ["SEA-242.DAT", [0, 0, 0], []]),
        ("probe", ["sea-241.dat", [0, 0, 0], []]),
        ("probe", ["sea-243.dat", [0, 0, 0], []]),
        ("probe", ["/com/tonic/services/pathfinder/sea-242.dat", [0, 0, 0], []]),
        ("probe", [BUNDLED, [1, 2, 3, 4], []]),
        ("probe", [BUNDLED, [], [1, 2, 3]]),
        ("loadErrors", ["not base 64!"]),
        ("loadErrors", [good + "\n"]),
        ("loadErrors", [good.rstrip("=")]),
        ("loadErrors", [""]),
        ("loadErrors", ["A"]),
        ("loadErrors", ["AA"]),
        ("loadErrors", [BUNDLED]),
    ]


# ───────────────────────────── load errors ─────────────────────────────


def small_map() -> list[Region]:
    return [Region(region_id(10, 11), grid(lambda tx, ty: info_byte(1 + (tx // 16 + ty // 16) % 4, tx == 5, ty // 8)),
                   [(3, 0x00FF), (70, 0x8000), (4000, 0x0001)]),
            Region(region_id(10, 12), uniform(info_byte(2)))]


SMALL_DOCKS = [(7, 70001, (700, 800, 0), (702, 802, 0)), (8, 70002, None, (5, 6, 0))]


def header_cases() -> list[Case]:
    cases: list[Case] = []
    regions, docks = small_map(), SMALL_DOCKS
    plain, marks = build_vsea(regions, docks)
    cases.append(load_errors(gz(plain)))
    cases.append(probe(b64(gz(plain)), [(10 * 64, 11 * 64)]))
    # Magic: every value reports itself in lower-case hex without leading zeros.
    for magic in (0, 1, 0x1234, 0x56534540, 0x56534542, 0x41455356, 0xFFFFFFFF, 0x7FFFFFFF, 0x80000000, 0xDEADBEEF, 0x00010000,
                  0x0A0B0C0D, 0x56534500, 0x00534541, 0x45415356):
        cases.append(load_errors(gz(vsea(regions, docks, magic=magic))))
    cases.append(probe(b64(gz(vsea(regions, docks, magic=0x1234))), [(0, 0, 0)]))
    # Version: an unsigned byte.
    for version in (0, 2, 3, 7, 127, 128, 129, 255):
        cases.append(load_errors(gz(vsea(regions, docks, version=version))))
    cases.append(probe(b64(gz(vsea(regions, docks, version=9))), [(0, 0, 0)]))
    # Counts that do not match what follows.
    for count in (-1, -100, INT_MIN, 0, 1, 3, 100, 70000, INT_MAX):
        cases.append(load_errors(gz(vsea(regions, docks, region_count=count))))
    cases.append(load_errors(gz(vsea([], [], region_count=5))))
    cases.append(load_errors(gz(vsea([], [(1, 2, None, None)], region_count=0))))
    for count in (1, 2, 3):
        cases.append(probe(b64(gz(vsea(regions + regions, docks, region_count=count))), [(10 * 64, 11 * 64)]))
    # The partial count: more than the entries there are, and counts no hash map can be made for (fastutil refuses
    # more than 2^30 slots of 0.75 load: 805,306,368 entries).
    for count in (-1, 0, 1, 2, 3, 4, 5, 4097, 70000, 0x7FFF0000, 0x40000000, 0x7FFFFFFF, 0x50000000, 0x60000000, 0x70000000,
                  0x30000100, 0x3FFFFFFF):
        cases.append(load_errors(gz(vsea([Region(region_id(1, 1), uniform(info_byte(1)), [(1, 0x00F0)], count)], docks))))
    # Truncated at every field boundary and one byte either side of it, and inside the tile bytes.
    cuts = sorted({m + d for m in marks for d in (-1, 0, 1) if 0 <= m + d < len(plain)} | {100, 2000, 4100, 4108})
    for cut in cuts:
        cases.append(load_errors(gz(plain[:cut])))
    cases.append(probe(b64(gz(plain[:100])), [(0, 0, 0)]))
    cases.append(probe(b64(gz(plain[: marks[-3]])), [(0, 0, 0)]))
    # Bytes after the docks are not read.
    cases.append(load_errors(gz(plain + b"x")))
    cases.append(load_errors(gz(plain + bytes(100))))
    cases.append(load_errors(gz(b"")))
    cases.append(load_errors(b""))
    return cases


def framing_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []
    plain = vsea(small_map(), SMALL_DOCKS)
    packed = gz(plain)
    # The header: every cut of it, magic, method, flags and their fields.
    for k in range(0, 14):
        cases.append(load_errors(packed[:k]))
    for pos in (0, 1):
        bad = bytearray(packed)
        bad[pos] ^= 1
        cases.append(load_errors(bytes(bad)))
    for method in (0, 1, 7, 9, 255):
        cases.append(load_errors(gzip_member(plain, method=method)))
    for flags in (1, 2, 4, 8, 16, 2 | 4, 4 | 8, 8 | 16, 2 | 4 | 8 | 16, 32, 64, 128, 0xE0):
        cases.append(load_errors(gzip_member(plain, flags=flags, extra=b"xy", name=b"vsea.bin", comment=b"c")))
        if flags & 2:
            cases.append(load_errors(gzip_member(plain, flags=flags, extra=b"xy", name=b"vsea.bin", comment=b"c", header_crc=0x1234)))
    cases.append(load_errors(gzip_member(plain, flags=2, header_crc=0)))
    cases.append(load_errors(gzip_member(plain, flags=2, header_crc=0xFFFF)))
    # A header cut inside each optional field.
    full = gzip_member(plain, flags=2 | 4 | 8 | 16, extra=b"extra!", name=b"name", comment=b"comment")
    for cut in range(10, 10 + 2 + 6 + 5 + 8 + 2):
        cases.append(load_errors(full[:cut]))
    cases.append(load_errors(gzip_member(plain, flags=4, extra=b"x" * 300)))
    cases.append(load_errors(gzip_member(plain, flags=4, extra=b"")))
    cases.append(load_errors(gzip_member(plain, flags=8, name=b"")))
    cases.append(load_errors(gzip_member(plain, flags=8, name=b"n" * 1000)))
    cases.append(load_errors(gzip_member(plain, flags=16, comment=b"\xff\xfe" * 50)))
    # The trailer: wrong values are noticed only when the reader reads past the data.
    cases.append(load_errors(gzip_member(plain, crc=0xDEADBEEF, isize=1)))
    cases.append(load_errors(gzip_member(plain, crc=0, isize=0)))
    short = plain[:200]
    for kwargs in ({}, dict(crc=1), dict(isize=1), dict(crc=1, isize=1), dict(isize=len(short) + (1 << 32)), dict(crc=zlib.crc32(short) ^ 1)):
        cases.append(load_errors(gzip_member(short, **kwargs)))
    member = gzip_member(short)
    for cut in range(0, 9):
        cases.append(load_errors(member[: len(member) - cut]))
    # The file is cut inside the deflate stream: every length near the end and a few before.
    for cut in sorted({len(packed) - k for k in range(0, 14)} | {len(packed) // 2, len(packed) // 3, 11, 12, 15, 20, 30}):
        cases.append(load_errors(packed[:cut]))
    cases.append(probe(b64(packed[: len(packed) - 10]), [(0, 0, 0)]))
    # Several members: the map split across them, where Java reads on (it does when it finds a header behind the trailer).
    for cut in (1, 4, 5, 8, 9, 12, 13, 100, 4108, 4109, 4115, len(plain) - 1):
        cases.append(load_errors(gzip_member(plain[:cut]) + gzip_member(plain[cut:])))
    cases.append(load_errors(gzip_member(plain[:9]) + gzip_member(plain[9:4000]) + gzip_member(plain[4000:])))
    cases.append(load_errors(gzip_member(b"") + gzip_member(plain)))
    cases.append(load_errors(gzip_member(plain[:50]) + gzip_member(b"") + gzip_member(plain[50:])))
    cases.append(probe(b64(gzip_member(plain[:300]) + gzip_member(plain[300:])), [(10 * 64, 11 * 64)]))
    # What follows the first member decides whether Java looks at it: more than 26 bytes behind the trailer, or more input.
    for junk in (0, 1, 8, 9, 10, 11, 12, 17, 18, 19, 20, 24, 26, 27, 28, 40, 200, 600):
        tail = b"\x1f\x8b\x08\x00" + bytes(6) + bytes(rng.randrange(256) for _ in range(junk))
        cases.append(load_errors(gzip_member(plain[:60]) + tail))
        cases.append(load_errors(gzip_member(plain[:60]) + bytes(rng.randrange(256) for _ in range(junk))))
        cases.append(load_errors(gzip_member(plain) + tail))
    # A second member whose own header is cut or whose body is cut, behind a first member that ends the map early.
    second = gzip_member(plain[60:])
    for cut in (1, 5, 9, 10, 11, 12, 20, len(second) - 9, len(second) - 1):
        cases.append(load_errors(gzip_member(plain[:60]) + second[:cut]))
    return cases


def fill_cases(rng: random.Random) -> list[Case]:
    """A first member that ends the map early, then a header cut short, placed so that the trailer and the rest end at,
    before and after the end of a fill of 512 bytes of input: Java looks at the rest when it leaves the fill or is more
    than 26 bytes, so which fill the rest is in decides what the load ends in."""
    cases: list[Case] = []
    plain = vsea(small_map(), SMALL_DOCKS)
    for boundary in (10 + 512, 10 + 1024, 10 + 1536, 10 + 2048):
        for offset in (-3, -2, -1, 0, 1, 2, 3):
            for junk in (4, 6, 7, 8, 9, 12):
                tail = b"\x1f\x8b\x08\x00" + bytes(6) + bytes(rng.randrange(256) for _ in range(junk))
                length = boundary + offset - len(tail) - 23  # 10 of header, 5 of stored block header, 8 of trailer
                w = Bits()
                stored_block(w, plain[:length], final=True)
                member = gzip_member(plain[:length], body=w.data())
                assert len(member) == length + 23
                cases.append(load_errors(member + tail))
    return cases


def deflate_cases() -> list[Case]:
    """Deflate streams that are cut, or hold what zlib refuses, in front of, at and past what the reader asks for."""
    cases: list[Case] = []
    tiny = vsea([], [(9, 99, (1, 2, 0), (3, 4, 0))])  # 28 bytes, read a byte at a time
    one_region = vsea([Region(region_id(2, 3), grid(lambda tx, ty: info_byte(1 + tx // 8, False, ty // 8)), [(1, 0x00FF)])],
                      [(9, 99, (1, 2, 0), None)])  # the 4096 tile bytes are one read
    after_last = {
        "invalid literal/length code": [("sym", 286)],
        "invalid literal/length code 287": [("sym", 287)],
        "invalid distance code": [("sym", 257), ("dist", 30)],
        "invalid distance code 31": [("sym", 258), ("dist", 31)],
        "invalid distance too far back": [("match", 3, 30000)],
    }
    for plain in (tiny, one_region):
        n = len(plain)

        def add(body: bytes, plain: bytes = plain) -> None:
            cases.append(load_errors(gzip_member(plain, body=body)))

        # Valid streams that end exactly where the map does: the reader never asks for more.
        w = Bits()
        fixed_block(w, rle_items(plain), final=True)
        add(w.data())
        add(w.data()[:-1])
        w = Bits()
        fixed_block(w, rle_items(plain), final=False, eob=False)
        add(w.data())
        # A symbol that is not a code, straight after the last byte read, one literal later, and before it.
        for tail in after_last.values():
            for items in (rle_items(plain) + tail, rle_items(plain) + [("lit", 0)] + tail,
                          rle_items(plain) + [("lit", 0), ("lit", 1)] + tail, rle_items(plain[:-1]) + tail,
                          rle_items(plain[:-5]) + tail, rle_items(plain[: n // 2]) + tail):
                w = Bits()
                fixed_block(w, items, final=True)
                add(w.data())
        # A block that ends and the next one that zlib refuses: after what is read, one byte short of it, and before it.
        for kind in BAD_KINDS:
            for keep in (n, n - 1, n - 2, n // 2, 1):
                w = Bits()
                fixed_block(w, rle_items(plain[:keep]), final=False)
                craft_bad_block(kind, w)
                add(w.data())
            w = Bits()
            craft_bad_block(kind, w)
            add(w.data())
        # Stored blocks that end the map, and a block after them whose length fields disagree or that holds a bad code.
        w = Bits()
        stored_block(w, plain[:7], final=False)
        stored_block(w, plain[7:], final=True)
        add(w.data())
        for split in (1, 4, 5, 9, n - 1, n):
            w = Bits()
            stored_block(w, plain[:split], final=False)
            stored_block(w, b"zzz", final=True, nlen=0)
            add(w.data())
            w = Bits()
            stored_block(w, plain[:split], final=False)
            fixed_block(w, [("lit", 0), ("sym", 286)], final=True, eob=False)
            add(w.data())
        # The library's own full flush (a block of the map and an empty stored block), then a refused block or an end.
        comp = zlib.compressobj(9, zlib.DEFLATED, -15)
        data = comp.compress(plain[: n - 3]) + comp.flush(zlib.Z_FULL_FLUSH)
        for kind in ("invalid block type", "invalid distance too far back", "invalid literal/length code"):
            w = Bits()
            craft_bad_block(kind, w)
            add(data + w.data())
        add(data)
        add(data + bytes([0x03, 0x00]))
    return cases


def corruption_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []
    plain = vsea(small_map(), SMALL_DOCKS)
    for strategy, level in ((zlib.Z_DEFAULT_STRATEGY, 9), (zlib.Z_FIXED, 9), (zlib.Z_DEFAULT_STRATEGY, 1), (zlib.Z_DEFAULT_STRATEGY, 0)):
        body = raw_deflate(plain, level, strategy)
        good = gzip_member(plain, body=body)
        cases.append(load_errors(good))
        positions = list(range(10, 10 + len(body)))
        for _ in range(40):
            data = bytearray(good)
            pos = rng.choice(positions)
            data[pos] ^= (1 << rng.randrange(8)) if rng.random() < 0.6 else rng.randrange(1, 256)
            cases.append(load_errors(bytes(data)))
        # Two bytes changed, and a run of bytes zeroed.
        for _ in range(8):
            data = bytearray(good)
            for pos in rng.sample(positions, 2):
                data[pos] = rng.randrange(256)
            cases.append(load_errors(bytes(data)))
        for _ in range(4):
            data = bytearray(good)
            pos = rng.choice(positions[:-8])
            data[pos : pos + 6] = bytes(6)
            cases.append(load_errors(bytes(data)))
    # A flipped byte of the trailer is not read; of a map that stops early it is.
    good = gz(plain)
    for k in range(1, 9):
        data = bytearray(good)
        data[-k] ^= 0x40
        cases.append(load_errors(bytes(data)))
        short = bytearray(gz(plain[:300]))
        short[-k] ^= 0x40
        cases.append(load_errors(bytes(short)))
    # A larger map, whose input is read in several fills of 512 bytes: flipped across them, and cut at their edges.
    rich = Region(region_id(8, 8), bytes(rng.choice((1, 17, 33, 65, 129, 0xE1, 0x0E, 0x0F)) for _ in range(4096)),
                  [(i, rng.randrange(65536)) for i in range(0, 4096, 11)])
    other = Region(region_id(8, 9), rich.info[::-1], [(i, rng.randrange(65536)) for i in range(0, 4096, 17)])
    big = gz(vsea([rich, other], SMALL_DOCKS))
    cases.append(load_errors(big))
    for _ in range(40):
        data = bytearray(big)
        data[rng.randrange(10, len(big) - 8)] ^= 1 << rng.randrange(8)
        cases.append(load_errors(bytes(data)))
    for cut in (len(big) - 9, len(big) - 20, len(big) // 2, 511 + 10, 512 + 10, 513 + 10, 1024 + 10, 3 * 512 + 10 + 7):
        cases.append(load_errors(big[:cut]))
    return cases


# ───────────────────────────── random maps ─────────────────────────────


def structured_info(rng: random.Random, rare: bool = False) -> bytes:
    out = bytearray()
    families = (0, 0, 1, 1, 1, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13) + ((14, 15) if rare else ())
    while len(out) < 4096:
        run = rng.choice((1, 2, 3, 8, 25, 64, 300))
        out += bytes([info_byte(rng.choice(families), rng.random() < 0.25, rng.randrange(8))]) * run
    return bytes(out[:4096])


def random_partial(rng: random.Random) -> list[tuple[int, int]]:
    entries = []
    for _ in range(rng.choice((0, 0, 1, 3, 10, 40, 200))):
        key = rng.randrange(4096) if rng.random() < 0.92 else rng.choice((4096, 4097, 5000, -1, -32768, 32767))
        entries.append((key, rng.choice(MASKS) if rng.random() < 0.6 else rng.randrange(65536)))
    return entries


def random_tile(rng: random.Random):
    if rng.random() < 0.25:
        return None
    x = rng.randrange(-32768, 32768) if rng.random() < 0.2 else rng.randrange(0, 5000)
    return x, rng.randrange(-5, 12000), rng.randrange(256)


def random_cases(rng: random.Random, count: int) -> list[Case]:
    cases: list[Case] = []
    planes = Planes(rng)
    for k in range(count):
        n = rng.choice((1, 1, 2, 3, 5))
        ids = rng.sample(ID_POOL, n) if k % 4 else [rng.randrange(65536) for _ in range(n)]
        regions = [Region(rid, structured_info(rng, rare=k % 9 == 0), random_partial(rng)) for rid in ids]
        if k % 7 == 0:
            regions.append(Region(regions[0].id, structured_info(rng), random_partial(rng)))  # the first one again
        docks = [(rng.randrange(256), rng.randrange(INT_MIN, INT_MAX), random_tile(rng), random_tile(rng))
                 for _ in range(rng.choice((0, 0, 1, 2, 5)))]
        tiles: list[tuple[int, int]] = []
        for _ in range(rng.choice((10, 25, 40))):
            bx, by = rng.choice(regions).base
            pick = rng.random()
            if pick < 0.55:
                tx, ty = rng.randrange(64), rng.randrange(64)
            elif pick < 0.8:
                tx, ty = rng.choice((0, 63)), rng.randrange(64)
                if rng.random() < 0.5:
                    tx, ty = ty, tx
            else:
                tx, ty = rng.randrange(-70, 134), rng.randrange(-70, 134)
            tiles.append((bx + tx, by + ty))
        if k % 5 == 0:
            tiles += [(rng.randrange(INT_MIN, INT_MAX), rng.randrange(INT_MIN, INT_MAX)) for _ in range(4)]
        rects = []
        for _ in range(rng.choice((0, 1, 2))):
            bx, by = rng.choice(regions).base
            x0, y0 = bx + rng.randrange(-10, 70), by + rng.randrange(-10, 70)
            rects.append((x0, y0, x0 + rng.randrange(0, 12), y0 + rng.randrange(0, 12)))
        cases.append(probe(b64(gz(vsea(regions, docks))), planes.tiles(tiles), rects))
    return cases


# ───────────────────────────── the real map ─────────────────────────────


def real_cases(real: Real, rng: random.Random) -> list[Case]:
    cases: list[Case] = []
    planes = Planes(rng)
    ids = list(real.ids)
    rng.shuffle(ids)

    def sample_tiles(rid: int) -> list[tuple[int, int]]:
        bx, by = (rid >> 8) * 64, (rid & 255) * 64
        spots = [(0, 0), (63, 0), (0, 63), (63, 63), (31, 0), (0, 31), (63, 32), (32, 63), (-1, 5), (64, 5), (5, -1), (5, 64)]
        spots += [(rng.randrange(64), rng.randrange(64)) for _ in range(5)]
        partial = real.partial.get(rid)
        if partial:
            for key in rng.sample(sorted(partial), min(3, len(partial))):
                spots.append((key // 64, key % 64))
        info = real.info[rid]
        # A tile of land, a tile with the highest clearance and a walk-blocked tile, when the region has them.
        for want in (lambda b: b & 15 == 0, lambda b: b & 0xE0 == 0xE0, lambda b: b & 0x10 != 0):
            for _ in range(40):
                i = rng.randrange(4096)
                if want(info[i]):
                    spots.append((i // 64, i % 64))
                    break
        return [(bx + tx, by + ty) for tx, ty in spots]

    # Every region: sampled tiles and one block, four regions to a case.
    for part in range(0, len(ids), 4):
        group = ids[part : part + 4]
        tiles = [t for rid in group for t in sample_tiles(rid)]
        rects = []
        for rid in group:
            bx, by = (rid >> 8) * 64, (rid & 255) * 64
            x0, y0 = bx + rng.randrange(-6, 56), by + rng.randrange(-6, 56)
            rects.append((x0, y0, x0 + 9, y0 + 9))
        cases.append(probe(BUNDLED, planes.tiles(tiles), rects))

    # Whole regions: the ones with the most masks, the ones with most of each rarer family, and random ones.
    whole = sorted(real.partial, key=lambda r: -len(real.partial[r]))[:10]
    for family in (2, 7, 13, 3, 4, 8):
        drop = bytes(v for v in range(256) if v & 15 == family)
        counts = {rid: 4096 - len(real.info[rid].translate(None, drop)) for rid in real.ids}
        whole += sorted(counts, key=lambda r: -counts[r])[:2]
    whole += rng.sample(real.ids, 10)
    for rid in dict.fromkeys(whole):
        bx, by = (rid >> 8) * 64, (rid & 255) * 64
        cases.append(probe(BUNDLED, [], [(bx, by, bx + 63, by + 63)]))

    # Every dock's tiles and the ring around them.
    ring = []
    for _, _, land, approach in real.docks:
        for tile in (land, approach):
            if tile:
                ring += [(tile[0] + dx, tile[1] + dy) for dx in (-1, 0, 1) for dy in (-1, 0, 1)]
    for part in range(0, len(ring), 300):
        cases.append(probe(BUNDLED, planes.tiles(ring[part : part + 300])))

    # Strips across the borders of regions, along both axes.
    for _ in range(6):
        x, y = rng.randrange(1000, 4000), rng.randrange(2100, 10300)
        cases.append(probe(BUNDLED, [], [(x, y, x, y + 200), (x, y, x + 200, y)]))
    cases.append(probe(BUNDLED, [], [(960, 2048, 960 + 127, 2048), (4031 - 127, 10367, 4031, 10367)]))

    # Seeded random tiles over the whole extent of the map, and over a space far beyond it.
    for _ in range(26):
        cases.append(probe(BUNDLED, planes.tiles([(rng.randrange(900, 4100), rng.randrange(2000, 10450)) for _ in range(300)])))
    for _ in range(4):
        cases.append(probe(BUNDLED, planes.tiles([(rng.randrange(-100, 17000), rng.randrange(-100, 17000)) for _ in range(200)])))
    # Tiles that do not answer from their own region: the aliases of real tiles.
    alias = []
    for _ in range(60):
        rid = rng.choice(real.ids)
        bx, by = (rid >> 8) * 64, (rid & 255) * 64
        tx, ty = rng.randrange(64), rng.randrange(64)
        alias += [(bx + tx, by + ty + (1 << 14)), (bx + tx + (1 << 30), by + ty), (bx + tx + (1 << 24), by + ty)]
    cases.append(probe(BUNDLED, planes.tiles(alias)))
    return cases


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
    FIXTURE.parent.mkdir(parents=True, exist_ok=True)
    if not FIXTURE.exists() or not filecmp.cmp(RESOURCE, FIXTURE, shallow=False):
        shutil.copyfile(RESOURCE, FIXTURE)


def main() -> None:
    check_crafting()
    refresh_fixture()
    real = Real(RESOURCE.read_bytes())
    cases = dedupe(
        layout_cases(random.Random(SEED + 1))
        + dock_cases()
        + coordinate_cases(random.Random(SEED + 3))
        + block_cases(random.Random(SEED + 4))
        + invalid_input_cases()
        + header_cases()
        + framing_cases(random.Random(SEED + 5))
        + fill_cases(random.Random(SEED + 9))
        + deflate_cases()
        + corruption_cases(random.Random(SEED + 6))
        + random_cases(random.Random(SEED + 7), 450)
        + real_cases(real, random.Random(SEED + 8))
    )
    OUT.parent.mkdir(parents=True, exist_ok=True)
    size = 0
    with OUT.open("w", encoding="utf-8", newline="\n") as fh:
        for fn, args in cases:
            line = json.dumps({"fn": fn, "args": args}, separators=(",", ":")) + "\n"
            size += len(line)
            fh.write(line)
    counts = {name: sum(1 for fn, _ in cases if fn == name) for name in ("probe", "loadErrors")}
    tiles = sum(len(args[1]) // 3 for fn, args in cases if fn == "probe")
    print(f"Wrote {len(cases)} cases ({tiles} tiles, {size / 1e6:.2f} MB of inputs) to {OUT}: {counts}")


if __name__ == "__main__":
    main()

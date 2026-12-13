#!/usr/bin/env python3
"""Deterministic input generator for the `object-map` unit (ObjectMapSeam).

Writes rust/inputs/object-map.jsonl, one `{"fn": ..., "args": [...]}` per line, for the three seam exports
`probeFile(resourceName, xyzFlat)`, `probeBytes(datBase64, xyzFlat)` and `openPayload(payloadBase64, xyzFlat)`, and
refreshes rust/object-map-rs/fixtures/objects.dat (a byte-identical, git-ignored copy of the walker's objects.dat,
22 MB) that the port's `probeFile` embeds (`fixtures` feature). Run it before `rust-anything build` or `record`.

Real data (`probeFile("objects.dat", ...)`): every tile of the 64x64 squares that hold tiles with several
objects (the generator scans the decoded map for them), array ends, random exact hits and near misses, the
tiles with several ids at both ends of the extra-id table, and coordinates that alias real tiles through the
`(short)`, `(short)`, `(byte)` casts. Maps cut from the real file and prefixes of it go through `probeBytes`.

Crafted maps (`probeBytes`): versions, entry counts, object counts, ten-byte and wrapping varints, a count-0
tile, an id of -1 (`NO_OBJECT`) with and without more ids, duplicate and unsorted coordinates, coordinates
that run past Integer.MAX_VALUE or wrap the long, truncation at every byte, bytes after the last entry.

Payloads of the shared file (`openPayload`), which go to the `ObjectMap` constructor as they are, so they can be
ones `write` never makes: headers the constructor refuses (too short, negative or too large counts), headers whose
`count * 4` wraps to 0 and which it accepts, and tables that disagree, which open and then fail a query.
The cases are appended after all the others, so the recording of the others does not move.
"""

from __future__ import annotations

import array
import base64
import collections
import filecmp
import json
import random
import shutil
import struct
from pathlib import Path

SEED = 20261213
REPO = Path(__file__).resolve().parents[3]
RESOURCE = REPO / "api/src/main/resources/com/tonic/services/pathfinder/objects.dat"
FIXTURE = REPO / "rust/object-map-rs/fixtures/objects.dat"
OUT = REPO / "rust/inputs/object-map.jsonl"

INT_MIN = -(2**31)
INT_MAX = 2**31 - 1
LONG_MAX = 2**63 - 1
MASK64 = (1 << 64) - 1

Case = tuple[str, list]
Tile = tuple[int, int, int, list[int]]  # x, y, z, ids

# Entries kept when a map is cut from the start of the real file.
MINI_SIZES = (50, 1000, 20000)


# ───────────────────────────── encoding ─────────────────────────────


def varlong(value: int) -> bytes:
    """VarInt.writeVarLong: LEB128 of the 64-bit pattern, so a negative value takes ten bytes."""
    value &= MASK64
    out = bytearray()
    while value & ~0x7F:
        out.append((value & 0x7F) | 0x80)
        value >>= 7
    out.append(value)
    return bytes(out)


def varint(value: int) -> bytes:
    """VarInt.writeVarInt."""
    return varlong(value & 0xFFFFFFFF)


def pack(x: int, y: int, z: int) -> int:
    return (x & 8191) | ((y & 32767) << 13) | ((z & 15) << 28)


def unpack(packed: int) -> tuple[int, int, int]:
    return packed & 8191, (packed >> 13) & 32767, (packed >> 28) & 15


def be_int(value: int) -> bytes:
    return struct.pack(">i", value)


def entry(delta: int, ids: list[int]) -> bytes:
    return varlong(delta) + varint(len(ids)) + b"".join(varint(i) for i in ids)


def dat(entries: list[tuple[int, list[int]]], *, version: int = 2, count: int | None = None, tail: bytes = b"") -> bytes:
    """A saved object map: entries are (packed coordinate, ids), written as deltas from the one before."""
    out = bytearray(be_int(version))
    out += varint(len(entries) if count is None else count)
    previous = 0
    for packed, ids in entries:
        out += entry(packed - previous, ids)
        previous = packed
    return bytes(out) + tail


def dat_of_tiles(tiles: list[Tile], **kwargs) -> bytes:
    return dat(sorted(((pack(x, y, z), ids) for x, y, z, ids in tiles), key=lambda e: e[0]), **kwargs)


def b64(data: bytes) -> str:
    return base64.b64encode(data).decode("ascii")


def flat(tiles) -> list[int]:
    return [v for tile in tiles for v in tile[:3]]


# ───────────────────────────── the real file ─────────────────────────────


class Real:
    """objects.dat decoded: packed coordinates, which entries hold several ids, byte offsets of short prefixes."""

    def __init__(self, data: bytes) -> None:
        self.data = data
        assert struct.unpack(">i", data[:4])[0] == 2
        pos = 4

        def read(at: int) -> tuple[int, int]:
            result = shift = 0
            while True:
                byte = data[at]
                at += 1
                result |= (byte & 0x7F) << shift
                if not byte & 0x80:
                    return result, at
                shift += 7

        self.entries, pos = read(pos)
        self.start = pos
        self.coords = array.array("i")
        self.multi: list[int] = []  # entry index of every tile with several ids
        self.mini_end: dict[int, int] = {}
        current = 0
        for i in range(self.entries):
            if i in MINI_SIZES:
                self.mini_end[i] = pos
            byte = data[pos]
            pos += 1
            if byte < 0x80:
                delta = byte
            else:
                delta, pos = read(pos - 1)
            current += delta
            self.coords.append(current)
            count = data[pos]
            pos += 1
            if count >= 0x80:
                count, pos = read(pos - 1)
            if count == 0:
                continue
            if count > 1:
                self.multi.append(i)
            for _ in range(count):
                byte = data[pos]
                pos += 1
                while byte & 0x80:
                    byte = data[pos]
                    pos += 1
        assert pos == len(data), (pos, len(data))
        for size in MINI_SIZES:
            self.mini_end.setdefault(size, pos)

    def tile(self, index: int) -> tuple[int, int, int]:
        return unpack(self.coords[index])

    def mini_body(self, size: int) -> bytes:
        """The entries of the first `size`, without the version or the count."""
        return self.data[self.start : self.mini_end[size]]

    def mini(self, size: int) -> bytes:
        """The first `size` entries as a saved object map of their own."""
        return be_int(2) + varint(size) + self.mini_body(size)


def square_tiles(sx: int, sy: int, z: int) -> list[tuple[int, int, int]]:
    return [(sx * 64 + dx, sy * 64 + dy, z) for dy in range(64) for dx in range(64)]


def real_squares(real: Real, rng: random.Random) -> list[tuple[int, int, int]]:
    """64x64 squares (x // 64, y // 64, plane) that hold a tile with several ids, picked to span the map."""
    multi = collections.Counter()
    density = collections.Counter()
    for c in real.coords:
        x, y, z = unpack(c)
        density[(x >> 6, y >> 6, z)] += 1
    for index in real.multi:
        x, y, z = real.tile(index)
        multi[(x >> 6, y >> 6, z)] += 1
    keys = sorted(multi)
    picks: list[tuple[int, int, int]] = []

    def take(candidates: list, count: int) -> None:
        for key in rng.sample(candidates, min(count, len(candidates))):
            if key not in picks:
                picks.append(key)

    by_multi = sorted(keys, key=lambda k: (-multi[k], k))
    picks.extend(by_multi[:2])
    take([k for k in keys if density[k] == 4096], 3)
    take([k for k in keys if density[k] <= 6], 3)
    for plane in (1, 2, 3):
        take([k for k in keys if k[2] == plane and 100 <= density[k] <= 3000], 1)
    for index in (real.multi[0], real.multi[-1]):
        x, y, z = real.tile(index)
        key = (x >> 6, y >> 6, z)
        if key not in picks:
            picks.append(key)
    for extreme in (min(keys), max(keys), min(keys, key=lambda k: (k[1], k)), max(keys, key=lambda k: (k[1], k))):
        if extreme not in picks:
            picks.append(extreme)
    return picks


def real_cases(real: Real, rng: random.Random) -> list[Case]:
    cases: list[Case] = []

    def case(tiles) -> None:
        cases.append(("probeFile", ["objects.dat", flat(tiles)]))

    case([])  # the payload digest alone
    case([(0, 0, 0), (8192, 100, 0), (-1, 0, 0), (3200, 3200, 3), (3200, 3200, 0)])
    for square in real_squares(real, rng):
        case(square_tiles(*square))

    tile = real.tile
    # exact hits across the whole array, in coordinate order
    hits = sorted(rng.sample(range(real.entries), 4000))
    case([tile(i) for i in hits])
    # near misses and neighbours on the other planes
    near = []
    for i in sorted(rng.sample(range(real.entries), 3000)):
        x, y, z = tile(i)
        near.append((x + rng.choice((-1, 0, 1)), y + rng.choice((-1, 0, 1)), z + rng.choice((0, 0, 0, 1, -1))))
    case(near)
    # tiles with several ids: both ends of the extra-id table, then a sample
    multi = real.multi[:25] + real.multi[-25:] + sorted(rng.sample(real.multi, 2000))
    case([tile(i) for i in multi])
    # the ends of the array, and just outside them
    ends = list(range(8)) + list(range(real.entries - 8, real.entries))
    edge = []
    for i in ends:
        x, y, z = tile(i)
        edge += [(x, y, z), (x - 1, y, z), (x + 1, y, z), (x, y - 1, z), (x, y + 1, z), (x, y, z + 1)]
    case(edge + [(1011, 3000, 0), (4224, 3000, 0), (3000, 1224, 0), (3000, 12591, 0), (0, 0, 15), (8191, 32767, 7)])
    # coordinates the casts fold onto real tiles
    folded = []
    for i in rng.sample(range(real.entries), 150):
        x, y, z = tile(i)
        folded += [
            (x, y, z),
            (x + 8192, y, z),
            (x - 8192, y, z),
            (x + 8192 * 7, y, z),
            (x, y + 32768, z),
            (x, y - 32768, z),
            (x, y, z + 16),
            (x, y, z - 16),
            (x + 65536, y + 65536, z + 256),
            (x - 65536, y - 65536, z - 256),
            (x + 8192, y + 32768, z + 16),
            (x - 8192, y - 32768, z - 16),
            (x | INT_MIN, y, z),
            (x, y | INT_MIN, z),
            (x, y, z + 0x7FFFFFF0),
        ]
    case(folded)
    # planes 0-3 of one dense spot, and every plane value
    dense = tile(real.multi[1000])
    case([(dense[0], dense[1], z) for z in range(-17, 34)])
    case([(x, y, z) for x in (INT_MIN, -8193, -8192, -1, 0, 1, 8191, 8192, INT_MAX) for y in (INT_MIN, -32769, -1, 0, 32767, 32768, INT_MAX) for z in (0, 7, 8, 15, 16, INT_MIN, INT_MAX)])
    return cases


def derived_cases(real: Real, rng: random.Random) -> list[Case]:
    """Maps cut from the real file, and prefixes of it that end in the middle of something."""
    cases: list[Case] = []
    for size in MINI_SIZES:
        mini = real.mini(size)
        picks = sorted(rng.sample(range(size), min(size, 1500)))
        probes = []
        for i in picks:
            x, y, z = real.tile(i)
            probes += [(x, y, z), (x + rng.choice((-1, 1)), y + rng.choice((-1, 0, 1)), z)]
        cases.append(("probeBytes", [b64(mini), flat(probes)]))
        # the same map claiming one entry more, or one fewer
        cases.append(("probeBytes", [b64(be_int(2) + varint(size + 1) + real.mini_body(size)), flat(probes[:20])]))
        cases.append(("probeBytes", [b64(be_int(2) + varint(size - 1) + real.mini_body(size)), flat(probes[:20])]))
    first = real.mini(50)
    for cut in (1000, 60000):  # the real header, claiming every entry, with only the first bytes
        cases.append(("probeBytes", [b64(be_int(2) + varint(real.entries) + real.data[real.start : real.start + cut]), []]))
    cases.append(("probeBytes", [b64(be_int(2) + varint(real.entries)), []]))
    cases.append(("probeBytes", [b64(first), [0, 0, 0]]))
    return cases


# ───────────────────────────── crafted maps ─────────────────────────────


def probes_for(tiles: list[Tile], rng: random.Random, extra: int = 12) -> list[int]:
    """Every listed tile, its neighbours, and a few tiles elsewhere."""
    out: list[tuple[int, int, int]] = []
    for x, y, z, _ in tiles:
        out += [(x, y, z), (x + 1, y, z), (x - 1, y, z), (x, y + 1, z), (x, y - 1, z), (x, y, z + 1), (x, y, z - 1)]
    out += [(rng.randrange(0, 9000), rng.randrange(0, 33000), rng.randrange(0, 9)) for _ in range(extra)]
    out += [(0, 0, 0), (8192, 100, 0), (-1, 0, 0), (3, 3, 3)]
    return flat(out)


def random_tiles(rng: random.Random, count: int, box: int, planes: tuple[int, ...], base=(3000, 3000)) -> list[Tile]:
    seen: dict[tuple[int, int, int], list[int]] = {}
    while len(seen) < count:
        key = (base[0] + rng.randrange(box), base[1] + rng.randrange(box), rng.choice(planes))
        kind = rng.random()
        if kind < 0.1:
            ids = []
        elif kind < 0.75:
            ids = [rng.randrange(0, 65536)]
        elif kind < 0.97:
            ids = [rng.randrange(0, 65536) for _ in range(rng.randrange(2, 6))]
        else:
            ids = [rng.randrange(INT_MIN, INT_MAX) for _ in range(rng.randrange(1, 4))]
        seen[key] = ids
    return [(x, y, z, ids) for (x, y, z), ids in seen.items()]


def crafted_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []

    def case(data: bytes, xyz: list[int] | None = None) -> None:
        cases.append(("probeBytes", [b64(data), [3, 4, 0] if xyz is None else xyz]))

    # valid maps: empty, one tile, several ids
    case(dat([]))
    case(dat([]), [])
    for ids in ([], [5], [-1], [0], [INT_MAX], [INT_MIN], [7, 8], [-1, 5, 6], [5, -1], [9, 9, 9]):
        tiles = [(3, 4, 0, ids)]
        case(dat_of_tiles(tiles), probes_for(tiles, rng, 4))

    # NO_OBJECT: a tile the map lists but that answers with no ids
    quirk: list[Tile] = [
        (10, 10, 0, []),
        (11, 10, 0, [-1]),
        (12, 10, 0, [-1, 5, 6]),
        (13, 10, 0, [5, -1]),
        (14, 10, 0, [5]),
        (10, 11, 0, [-1, -1]),
        (11, 11, 1, []),
        (12, 11, 2, [7, 7]),
    ]
    case(dat_of_tiles(quirk), probes_for(quirk, rng))

    # extra-id rows: first, middle, last tile with several ids, and the largest allowed row
    rows: list[Tile] = [(20 + i, 20, 0, list(range(100 * i, 100 * i + n))) for i, n in enumerate((3, 1, 2, 1, 4, 1000, 1, 2, 5))]
    case(dat_of_tiles(rows), probes_for(rows, rng))
    case(dat_of_tiles(rows[:1]), probes_for(rows[:1], rng))
    case(dat_of_tiles(rows[-1:]), probes_for(rows[-1:], rng))
    case(dat_of_tiles(rows[:3] + [(30, 20, 0, [1])]), probes_for(rows[:3], rng))

    # duplicate coordinates (delta 0): the binary search answers with whichever copy it meets first
    for copies in (2, 3, 4, 5, 6):
        tiles = [(40, 40, 0, [1])] + [(41, 40, 0, [100 + j] * (j % 3)) for j in range(copies)] + [(42, 40, 0, [2, 3])]
        case(dat_of_tiles(tiles), probes_for(tiles, rng, 2))
    dupes = dat([(pack(5, 5, 0), [1]), (pack(5, 5, 0), [2, 3]), (pack(5, 5, 0), []), (pack(6, 5, 0), [4]), (pack(6, 5, 0), [5])])
    case(dupes, [5, 5, 0, 6, 5, 0, 7, 5, 0, 4, 5, 0])
    case(dat([(0, [1]), (0, [2]), (0, [3])]), [0, 0, 0, 1, 0, 0])

    # coordinates out of order (a negative delta), which the search does not expect
    order = [100, 50, 200, 10, 300, 5, 400, 1, 60]
    unsorted = dat([(pack(c, 7, 0), [c]) for c in order])
    case(unsorted, flat([(c, 7, 0) for c in range(0, 410, 5)] + [(c + 1, 7, 0) for c in order]))
    case(dat([(pack(9, 9, 1), [1]), (pack(9, 9, 0), [2]), (pack(1, 1, 0), [3])]), [9, 9, 1, 9, 9, 0, 1, 1, 0])

    # the ends of the coordinate range
    top = pack(8191, 32767, 7)
    case(dat([(0, [1]), (top, [2])]), [0, 0, 0, 8191, 32767, 7, 8191, 32767, 15, 8191, 32767, 8, 8191, 32767, 23])
    case(dat([(top, [])]), [8191, 32767, 7])
    case(dat([(0, [])]), [0, 0, 0, 8192, 0, 0, 0, 32768, 0, 0, 0, 16])
    for z in range(8):
        case(dat([(pack(100, 200, z), [z])]), [100, 200, z, 100, 200, z + 8, 100, 200, z + 16, 100, 200, z - 8])

    # random maps, dense and sparse, over one or more planes
    for i, (count, box, planes) in enumerate(((30, 12, (0,)), (200, 24, (0, 1)), (60, 200, (0, 1, 2, 3)), (600, 30, (0,)), (40, 8, (0, 3)), (900, 40, (0, 1, 2)))):
        tiles = random_tiles(random.Random(SEED + i), count, box, planes)
        probes = probes_for(tiles, rng, 20)
        if box <= 30:
            probes += flat([(3000 + dx, 3000 + dy, z) for z in planes for dx in range(box) for dy in range(box)][:1500])
        case(dat_of_tiles(tiles), probes)
    return cases


def error_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []
    good: list[Tile] = [(5, 6, 0, [1]), (7, 6, 0, [2, 3]), (9, 6, 1, [])]
    good_dat = dat_of_tiles(good)
    probe = [5, 6, 0, 7, 6, 0, 9, 6, 1, 8, 6, 0]

    def case(data: bytes, xyz: list[int] | None = None) -> None:
        cases.append(("probeBytes", [b64(data), probe if xyz is None else xyz]))

    # truncated at every byte
    for cut in range(len(good_dat)):
        case(good_dat[:cut])
    bigger: list[Tile] = [(5 + i, 6 + i // 7, i % 4, list(range(i % 5))) for i in range(40)]
    big_dat = dat_of_tiles(bigger)
    for cut in range(0, len(big_dat), 3):
        case(big_dat[:cut])
    case(good_dat + b"\x01\x02\x03")  # bytes after the last entry are ignored
    case(good_dat + b"\x80" * 12)
    case(good_dat[:-1] + b"\x80")  # the last id's byte becomes a continuation: ends mid-varint

    # the version
    for version in (0, 1, 3, -1, 255, 256, 0x02000000, INT_MAX, INT_MIN, 0x0200):
        case(dat([(pack(5, 6, 0), [1])], version=version))
    case(be_int(2))
    case(be_int(1))

    def raw(count: bytes, *entries: bytes, version: int = 2) -> bytes:
        return be_int(version) + count + b"".join(entries)

    one = entry(pack(5, 6, 0), [1])
    # the entry count: out of range, wrapping, a varint that is too long or ends
    for count in (-1, INT_MIN, 10_000_001, INT_MAX, 2**31, 2**32 - 1, 20_000_000, 123_456_789, LONG_MAX):
        case(raw(varint(count) if count < 2**32 else varlong(count), one), probe)
    for count in (2**32, 2**32 + 1, 2**33 + 1, 2**32 + 2, 2**40 + 1):
        case(raw(varlong(count), one), probe)
    case(raw(varlong(2**32 + 1), one, entry(1, [9])), probe)
    case(raw(varlong(-1), one))  # ten bytes: the long is -1
    case(raw(b"\xff" * 9 + b"\x01", one))
    case(raw(b"\xff" * 9 + b"\x7f", one))
    case(raw(b"\x80" * 10, one))  # VarLong too long
    case(raw(b"\xff" * 10, one))
    case(raw(b"\x80" * 9 + b"\x00", one))  # nine continuations then a zero: a count of 0
    case(raw(b"\x80" * 4 + b"\x08", one))  # 2**31: wraps to INT_MIN
    case(raw(b"\x80"))
    case(raw(b""))
    for count in (10_000_000, 9_999_999, 4_618_618):
        case(raw(varint(count), one), probe)  # claims more entries than it holds: ends
        case(raw(varint(count)), probe)

    # coordinates: past Integer.MAX_VALUE, negative, wrapping the long
    case(raw(varint(1), entry(INT_MAX, [1])), probe)
    case(raw(varint(2), entry(INT_MAX, [1]), entry(1, [2])))
    case(raw(varint(2), entry(INT_MAX, [1]), entry(LONG_MAX, [2])))
    case(raw(varint(2), entry(INT_MAX, [1]), entry(LONG_MAX - INT_MAX, [2])))
    case(raw(varint(2), entry(INT_MAX, [1]), entry(LONG_MAX - INT_MAX + 1, [2])))
    case(raw(varint(2), entry(1, [1]), entry(-2, [2])))
    case(raw(varint(2), entry(5, [1]), entry(-5, [2])), [0, 0, 0, 5, 0, 0])
    case(raw(varint(1), entry(-1, [1])))
    case(raw(varint(1), varlong(2**31 + 5) + varint(1) + varint(1)))
    case(raw(varint(1), varlong(2**63) + varint(1)))
    case(raw(varint(1), varlong(2**62) + varint(1)))
    case(raw(varint(1), varlong(2**33) + varint(1)))
    case(raw(varint(2), entry(2**30, [1]), entry(2**30 - 1, [2])), [0, 0, 0, 8191, 32767, 7, 0, 0, 4])
    case(raw(varint(3), entry(2**30, [1]), entry(2**30, [2]), entry(2**30, [3])))
    case(raw(varint(1), b"\x80" * 10))
    case(raw(varint(1), b"\xff" * 9 + b"\x01"))
    case(raw(varint(1), b"\x80" * 9 + b"\x01" + varint(1) + varint(1)))  # 2**63 as a delta
    case(raw(varint(1), b"\x80" * 9 + b"\x00" + varint(0)), [0, 0, 0])  # ten bytes, value 0
    case(raw(varint(1), b"\x80" * 5 + b"\x00" + varint(0)), [0, 0, 0])

    # object counts
    for count in (1001, 1002, 2**31, INT_MIN, -1, -2, 2**32 - 1, 100_000, INT_MAX):
        case(raw(varint(1), varlong(pack(5, 6, 0)) + (varint(count) if count < 2**32 else varlong(count)) + varint(1)), probe)
    for count in (1000, 999):
        case(raw(varint(1), varlong(pack(5, 6, 0)) + varint(count) + b"".join(varint(i) for i in range(count))), [5, 6, 0])
    case(raw(varint(1), varlong(pack(5, 6, 0)) + varint(1000) + b"".join(varint(i) for i in range(999))), [5, 6, 0])
    for count, ids in ((2**32, []), (2**32 + 1, [7]), (2**32 + 2, [7, 8]), (2**33, []), (2**40 + 3, [1, 2, 3])):
        case(raw(varint(1), varlong(pack(5, 6, 0)) + varlong(count) + b"".join(varint(i) for i in ids)), [5, 6, 0])
    case(raw(varint(2), entry(pack(5, 6, 0), [1]), varlong(1) + varint(1001) + varint(1)), probe)
    case(raw(varint(3), entry(pack(5, 6, 0), [1]), entry(1, [2]), varlong(1) + varint(-1)), probe)
    case(raw(varint(1), varlong(pack(5, 6, 0)) + b"\x80" * 10))
    case(raw(varint(1), varlong(pack(5, 6, 0)) + varint(2) + varint(1) + b"\x80" * 10))
    case(raw(varint(1), varlong(pack(5, 6, 0)) + varint(2) + varint(1)))
    case(raw(varint(1), varlong(pack(5, 6, 0)) + varint(1)))
    case(raw(varint(1), varlong(pack(5, 6, 0))))

    # ids: wrapping and ten-byte varints
    for ident in (2**32, 2**32 + 7, 2**31, 2**31 - 1, 2**32 - 1, LONG_MAX, 2**63, -1, -2):
        case(raw(varint(1), varlong(pack(5, 6, 0)) + varint(2) + varlong(ident) + varlong(ident)), [5, 6, 0])
    case(raw(varint(1), varlong(pack(5, 6, 0)) + varint(2) + varint(4) + b"\xff" * 10))
    return cases


# ───────────────────────────── the rest ─────────────────────────────


def seam_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []
    probe = [3200, 3200, 0, 3201, 3200, 0]
    # a resource that does not exist is the same missing-resource error, whatever its name
    for name in ("missing.dat", "", " ", "objects.DAT", "Objects.dat", "/objects.dat", "../objects.dat", "objects.dat ", "objects.dat\u0000", "objects", "collision.dat", "graph.dat", "transports.json", "\u00e9\u4e2d", "a" * 300):
        cases.append(("probeFile", [name, probe]))
        cases.append(("probeFile", [name, []]))
    # a probe list that is not whole triples is refused before anything else
    for length in (1, 2, 4, 5, 7, 11):
        xyz = [rng.randrange(0, 9000) for _ in range(length)]
        cases.append(("probeFile", ["objects.dat", xyz]))
        cases.append(("probeFile", ["missing.dat", xyz]))
        cases.append(("probeBytes", [b64(dat([])), xyz]))
        cases.append(("probeBytes", ["!", xyz]))
    # base64 the way Base64.getDecoder() takes it
    header = be_int(2) + varint(0)
    sample = b64(header)
    texts = [
        "", "A", "AA", "AAA", "AAAA", "AA=", "AA==", "AAA=", "AAA==", "A===", "====", "=", "AAAA=", "AAAA====", "AB==", "AAAAAg==", "AAAAAg=", "AAAAAg", "AAAAAAA", "AAAAAAA=", "AAAAAAAA",
        "AAAAAg==\n", "AAAA Ag==", " AAAAAg==", "AAAA\nAg==", "AAAA\r\nAg==", "AA-_", "AA+/", "A\u00e9==", "\u4e2d\u6587", "AAAAAg==AAAA", "AAAAAg==\u0000", "!!!!", "AAAA!AAA", "AAAAAA==", "AAAAAAA==",
        sample, sample.rstrip("="), sample + "=", sample + "==", sample + "A", "A" + sample, sample.replace("=", "") + "====",
        b64(be_int(2) + varint(1) + entry(pack(3, 4, 0), [9])), b64(be_int(2) + varint(1) + entry(pack(3, 4, 0), [9])).rstrip("="),
        b64(be_int(2) + varint(1) + entry(pack(3, 4, 0), [9]) + b"\x01"),
    ]
    for text in texts:
        cases.append(("probeBytes", [text, [3, 4, 0, 4, 4, 0]]))
    return cases


# ───────────────────────────── payloads of the shared file ─────────────────────────────


def le(*ints: int) -> bytes:
    """Little-endian ints, as a shared file's payload holds them (signed or unsigned 32-bit values)."""
    return b"".join(struct.pack("<I", value & 0xFFFFFFFF) for value in ints)


def sections(coords: list[int], first: list[int], extra_tiles: list[int], extra_offsets: list[int], extra_ids: list[int], version: int = 2) -> bytes:
    """A payload from its five sections, the header counts taken from their lengths."""
    return le(version, len(coords), len(extra_tiles), len(extra_ids), *coords, *first, *extra_tiles, *extra_offsets, *extra_ids)


def payload_of(tiles: list[Tile], version: int = 2) -> bytes:
    """The payload `ObjectMap.write` makes of these tiles."""
    ordered = sorted(((pack(x, y, z), ids) for x, y, z, ids in tiles), key=lambda e: e[0])
    extra_tiles = [i for i, (_, ids) in enumerate(ordered) if len(ids) > 1]
    extra_ids: list[int] = []
    extra_offsets: list[int] = []
    for i in extra_tiles:
        extra_offsets.append(len(extra_ids))
        extra_ids.extend(ordered[i][1][1:])
    return sections([c for c, _ in ordered], [ids[0] if ids else -1 for _, ids in ordered], extra_tiles, extra_offsets, extra_ids, version)


def payload_cases() -> list[Case]:
    cases: list[Case] = []

    def case(data: bytes, xyz: list[int] | None = None) -> None:
        cases.append(("openPayload", [b64(data), [] if xyz is None else xyz]))

    tiles: list[Tile] = [(5, 6, 0, [1]), (7, 6, 0, [2, 3]), (9, 6, 1, []), (11, 6, 0, [4, 5, 6])]
    probe = [5, 6, 0, 7, 6, 0, 9, 6, 1, 11, 6, 0, 8, 6, 0]
    good = payload_of(tiles)
    one = [pack(5, 0, 0)]  # the coordinates of a map with one tile
    at5 = [5, 0, 0]

    # what `write` makes: it opens and answers
    case(good, probe)
    case(good + b"\x01\x02\x03", probe)  # bytes after the last section are ignored
    case(payload_of([]), probe)
    case(payload_of(tiles[:1]), probe)
    for version in (0, 1, 3, -1, INT_MIN, INT_MAX):
        case(payload_of(tiles, version), probe)
    # cut at every byte: a header that is too short, then sections that run past the end
    for cut in range(len(good)):
        case(good[:cut], probe)

    # the payloads that a review of the port found it opened where the original throws, and the other way round
    for text, xyz in (
        ("02000000", [3, 0, 0]),
        ("02000000020000000000000000000000", [3, 0, 0, 4, 0, 0]),
        ("02000000ffffffff0000000000000000", []),
        ("02000000000000200000000000000000", []),
        ("02000000000000400000000000000000", []),
        ("02000000010000000100000002000000050000000700000000000000090000000100000002000000", at5),
        ("02000000010000000100000002000000050000000700000000000000ffffffff0100000002000000", at5),
    ):
        case(bytes.fromhex(text), xyz)

    # a header that is too short for its four counts
    for length in range(16):
        case(le(2, 0, 0, 0)[:length], at5)

    # counts the constructor refuses: negative or past the end of the payload (cut to a limit that is negative or too large)
    for count in (-1, -2, INT_MIN + 1, INT_MAX, 0x1FFFFFFF, 0x20000001, 0x3FFFFFFF, 0x40000001, 0x7FFFFFFE, 1, 5, 21):
        for slot in (1, 2, 3):
            header = [2, 0, 0, 0]
            header[slot] = count
            case(le(*header) + bytes(64), at5)

    # `count * 4` wraps to 0 in an int: the header fits, and the section is empty
    for wrapping in (0x40000000, 0x80000000, 0xC0000000):
        for slot in (1, 2, 3):
            header = [2, 0, 0, 0]
            header[slot] = wrapping
            case(le(*header) + bytes(32), [3, 0, 0, 5, 0, 0])
        case(le(2, 0, wrapping, wrapping) + bytes(8), at5)
        case(le(2, wrapping, 0, wrapping) + bytes(8), at5)
        case(le(2, wrapping, wrapping, 0) + bytes(8), at5)
        case(le(2, wrapping, wrapping, wrapping) + bytes(40), [3, 0, 0, 5, 0, 0])
    case(le(2, 1, 0, 0x40000000) + le(one[0], 7), [5, 0, 0, 6, 0, 0])  # one tile whose extra ids wrap away
    case(le(2, 1, 0x40000000, 0) + le(one[0], 7), at5)
    case(le(2, 0x40000000, 1, 1) + bytes(24), at5)  # no tiles, but one extra row of one id

    # they open, and the tables disagree: a query throws, or answers from what is there
    case(sections(one, [7], [0], [9], [1, 2]), [6, 0, 0])  # the broken tile is not asked
    case(sections(one, [7], [0], [9], [1, 2]), [])
    case(sections(one, [7], [0], [-1], [1, 2]), [6, 0, 0, 5, 0, 1])
    for start in (3, 4, 5, 100, INT_MAX, INT_MIN, INT_MIN + 1, -2, -3, 0, 1, 2):
        case(sections(one, [7], [0], [start], [1, 2]), at5)
    # a list no JVM can make: the capacity is Integer.MAX_VALUE and one less, and wraps to negative one more
    for start in (3 - INT_MAX, 4 - INT_MAX, 2 - INT_MAX):
        case(sections(one, [7], [0], [start], [1, 2]), at5)
    two = [pack(5, 0, 0), pack(6, 0, 0)]
    for offsets in ([0, 5], [0, 1], [1, 0], [2, 0], [3, 0], [0, 2], [2, 2], [-1, 0], [0, -1]):
        case(sections(two, [7, 8], [0, 1], offsets, [1, 2]), [5, 0, 0, 6, 0, 0])
        case(sections(two, [7, 8], [0, 1], offsets, [1, 2]), [6, 0, 0])
        case(sections(two, [7, 8], [0, 1], offsets, [1, 2]), [5, 0, 0])
    # no first id, extra rows for tiles that are not there, tiles listed twice or out of order
    case(sections(one, [-1], [0], [0], [1, 2]), [5, 0, 0, 6, 0, 0])
    case(sections(one, [7], [3], [0], [1, 2]), at5)
    case(sections(one, [7], [-1], [0], [1, 2]), at5)
    case(sections(one, [7], [0, 0], [0, 1], [1, 2]), at5)
    case(sections([5, 5], [7, 8], [], [], []), at5)
    case(sections([9, 5], [7, 8], [], [], []), [5, 0, 0, 9, 0, 0])
    case(sections([5, 5, 5], [7, 8, 9], [0, 2], [0, 1], [1, 2]), at5)
    case(sections(one, [7], [0], [0], [1, 2]), [5, 0, 0, 6, 0, 0, -1, 0, 0])
    # the sections are cut out by their lengths and not looked at
    case(le(2, 3, 0, 0) + bytes(24), [0, 0, 0])
    case(le(2, 3, 1, 1) + bytes(12 + 12 + 4 + 4 + 4), [0, 0, 0])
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


def self_check() -> None:
    assert varlong(0) == b"\x00" and varlong(127) == b"\x7f" and varlong(128) == b"\x80\x01"
    assert varint(-1) == b"\xff\xff\xff\xff\x0f" and len(varlong(-1)) == 10
    assert varlong(2**63) == b"\x80" * 9 + b"\x01"
    assert unpack(pack(8191, 32767, 7)) == (8191, 32767, 7) and pack(8191, 32767, 7) == INT_MAX
    assert dat([(5, [9])]) == bytes([0, 0, 0, 2, 1, 5, 1, 9])
    assert dat([(5, []), (5, [1, 2])]) == bytes([0, 0, 0, 2, 2, 5, 0, 0, 2, 1, 2])
    assert varlong(-1) == b"\xff" * 9 + b"\x01"


def main() -> None:
    self_check()
    refresh_fixture()
    real = Real(RESOURCE.read_bytes())
    assert real.entries == len(real.coords)
    rng = random.Random(SEED)
    cases = dedupe(
        real_cases(real, random.Random(SEED + 1))
        + derived_cases(real, random.Random(SEED + 2))
        + crafted_cases(random.Random(SEED + 3))
        + error_cases(random.Random(SEED + 4))
        + seam_cases(rng)
        + payload_cases()
    )
    OUT.parent.mkdir(parents=True, exist_ok=True)
    with OUT.open("w", encoding="utf-8", newline="\n") as fh:
        for fn, args in cases:
            fh.write(json.dumps({"fn": fn, "args": args}, separators=(",", ":")) + "\n")
    counts = {name: sum(1 for fn, _ in cases if fn == name) for name in ("probeFile", "probeBytes", "openPayload")}
    print(f"Wrote {len(cases)} cases ({OUT.stat().st_size / 1e6:.2f} MB) to {OUT}: {counts}")


if __name__ == "__main__":
    main()

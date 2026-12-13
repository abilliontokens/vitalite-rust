#!/usr/bin/env python3
"""Deterministic input generator for the `sea-graph` unit (SeaGraphSeam).

Writes rust/inputs/sea-graph.jsonl, one `{"fn": ..., "args": [...]}` per line, for the seam exports `stats(avoidedMask)`,
`pack(x, y, plane)`, `nearest(x, y, plane, radius)`, `neighbours(packed)`, `edgeMask(from, to)`,
`path(from, to, avoidedMask)` and `loadErrors(hexV)`, and refreshes the converted web that the port embeds
(rust/sea-graph-rs/fixtures/graph-v2.dat, git-ignored). Run it before `rust-anything build` or `record`, with JDK 11 on
the recording classpath (it calls rust/tools/GraphV2Converter.java, which also proves the conversion):

    export CLASSPATH="$(cmd.exe /c 'gradlew.bat -q -I rust\\tools\\print-classpath.gradle printAllDepCp --no-daemon' | tr -d '\\r')"
    python rust/tools/inputs/sea-graph.py

Java runs the v1 parser on the repository's graph.dat and Rust runs the v2 file made from it. The cases carry no file
format: a packed key, a mask, a radius are the same ints in both, and every answer is about the web they describe, so
the answers can only agree if the v2 file rebuilds the v1 web (the node set, each node's neighbours in file order, each
edge's mask). `stats` makes that explicit: it digests all of the web, in a form that both sides can write.

stats       the families to avoid as masks: none, all, each family alone, all but each, the 32 sets WaterFamily.avoided
            makes (its seven families, with each of the five a boat's resistances can add), seeded masks; and the masks
            the seam refuses (negative, above bit 12)
pack        coordinates at and around the 13-bit x, 15-bit y and 4-bit plane edges (negative, wrapping, Integer.MIN_VALUE
            and MAX_VALUE), every one varying alone against the others, seeded ints, every real node and dock tile
nearest     both tiles of every dock at radii 0, 1, 3 and 100, the corners (0, 0) and (8191, 32767), every node's tile
            and the tiles around it, seeded tiles over the web's extent at radii up to 1000, keys that alias a node
            (x + 8192, y + 32768, plane + 16), planes 1 to 7 (no node), planes the bit set cannot hold (7 at the corner,
            8 and above, negative), negative radii, radii above the seam's limit
neighbours  every node, the three edge ends that are not nodes, the three nodes with no edge, keys beside nodes, keys
            the bit set refuses
edgeMask    every edge of the file in file order, a third of them reversed, node pairs no edge joins, a node with itself,
            keys that are no nodes
path        pairs of the dock approaches' nearest nodes under no avoided families, the 32 production sets, each family
            alone and all of them; seeded pairs of any two nodes under seeded masks; the two ends of an edge with and
            without the edge's own families avoided (a detour); a node with itself; the nodes with no edge and the edge
            ends that are no nodes; keys that are no nodes
loadErrors  v1 files that fail, each at a different read: cut in the magic and after it, bad magic at each byte, every
            version but 1 (2 is the v2 version, read in v1 framing), cut in the node blob's length, a negative length,
            a blob cut anywhere in its last bytes, then the real blob (so Java gets past it) followed by an edge count
            that is cut, 10 bytes long, or larger than the edges that follow, and edges cut at every byte of one and
            two records. None succeeds: what Java makes of a v1 file that loads needs the serialized node set, which
            the port does not read (the web the real file makes is what `stats` and the rest compare).
"""

from __future__ import annotations

import gzip
import json
import os
import random
import struct
import subprocess
import sys
from pathlib import Path

SEED = 20261213
REPO = Path(__file__).resolve().parents[3]
RESOURCES = REPO / "api/src/main/resources/com/tonic/services/pathfinder"
GRAPH = RESOURCES / "graph.dat"
SEA = RESOURCES / "sea-242.dat"
FIXTURE = REPO / "rust/sea-graph-rs/fixtures/graph-v2.dat"
CONVERTER = REPO / "rust/tools/GraphV2Converter.java"
OUT = REPO / "rust/inputs/sea-graph.jsonl"

INT_MIN = -(2**31)
INT_MAX = 2**31 - 1
ALL = (1 << 13) - 1  # families 1 to 13: bits 0 to 12
MAX_RADIUS = 1000
NODE_RADIUS = 100  # SeaPlanner.NODE_RADIUS

Case = tuple[str, list]

# The families a boat always avoids, and the five its resistances can add (WaterFamily.avoided), by number.
BASE_FAMILIES = [13, 2, 7, 6, 10, 11, 12]
OPTIONAL_FAMILIES = [3, 8, 5, 9, 4]


def wrap32(value: int) -> int:
    return (value + 2**31) % 2**32 - 2**31


def pack(x: int, y: int, plane: int) -> int:
    return wrap32((x & 0x1FFF) | (y & 0x7FFF) << 13 | (plane & 0xF) << 28)


def unpack(key: int) -> tuple[int, int, int]:
    return key & 0x1FFF, (key >> 13) & 0x7FFF, (key >> 28) & 0xF


def mask_of(numbers) -> int:
    return sum(1 << (n - 1) for n in numbers)


def production_masks() -> list[int]:
    base = mask_of(BASE_FAMILIES)
    return [base | mask_of(n for i, n in enumerate(OPTIONAL_FAMILIES) if bits >> i & 1) for bits in range(32)]


# ───────────────────────────── the real data, read here only to choose inputs ─────────────────────────────


def convert() -> None:
    """Writes the v2 web the port embeds from graph.dat; the converter checks that it rebuilds the v1 web."""
    classpath = os.environ.get("CLASSPATH")
    if not classpath:
        sys.exit("CLASSPATH is not set: see the docstring")
    run = subprocess.run(["java", "-cp", classpath, str(CONVERTER), str(GRAPH), str(FIXTURE)], capture_output=True, text=True)
    if run.returncode != 0:
        sys.exit(f"GraphV2Converter failed:\n{run.stdout}{run.stderr}")
    print(run.stdout.strip())


class Web:
    """The web, from its v2 file: nodes ascending, the edge records in file order."""

    def __init__(self, data: bytes) -> None:
        assert data[:4] == b"GWEB" and data[4] == 2
        (count,) = struct.unpack_from(">i", data, 5)
        self.nodes = list(struct.unpack_from(f">{count}i", data, 9))
        pos = 9 + 4 * count
        (edges,) = struct.unpack_from(">i", data, pos)
        pos += 4
        self.edges: list[tuple[int, int, int]] = []
        for _ in range(edges):
            a, b, mask = struct.unpack_from(">iih", data, pos)
            pos += 10
            self.edges.append((a, b, mask & 0xFFFF))
        assert pos == len(data)
        self.node_set = set(self.nodes)
        self.adjacent: dict[int, list[int]] = {}
        for a, b, _ in self.edges:
            self.adjacent.setdefault(a, []).append(b)
            self.adjacent.setdefault(b, []).append(a)
        self.isolated = [n for n in self.nodes if n not in self.adjacent]
        self.outside = sorted(set(self.adjacent) - self.node_set)
        self.connected = [n for n in self.nodes if n in self.adjacent]


def read_docks() -> list[tuple[int, int, tuple | None, tuple | None]]:
    """The docks of the bundled sea map: (dock id, loc id, land tile, approach tile)."""
    data = gzip.decompress(SEA.read_bytes())
    magic, version, count = struct.unpack_from(">IBi", data, 0)
    assert magic == 0x56534541 and version == 1
    pos = 9
    for _ in range(count):
        pos += 4 + 4096
        (partial,) = struct.unpack_from(">i", data, pos)
        pos += 4 + 4 * partial
    (docks,) = struct.unpack_from(">i", data, pos)
    pos += 4
    out = []
    for _ in range(docks):
        dock_id, loc = struct.unpack_from(">Bi", data, pos)
        pos += 5
        tiles = []
        for _ in range(2):
            x, y, plane = struct.unpack_from(">hhB", data, pos)
            pos += 5
            tiles.append(None if x == -1 else (x, y, plane))
        out.append((dock_id, loc, tiles[0], tiles[1]))
    assert pos == len(data)
    return out


def nearest_node(nodes: set[int], x: int, y: int, plane: int, radius: int) -> int:
    """SeaGraph.nearestNode, to pick the nodes a boat starting at a tile would be given."""
    key = pack(x, y, plane)
    if key in nodes:
        return key
    for r in range(1, radius + 1):
        for dx in range(-r, r + 1):
            for dy in range(-r, r + 1) if abs(dx) == r else (-r, r):
                key = pack(x + dx, y + dy, plane)
                if key in nodes:
                    return key
    return -1


# ───────────────────────────── stats ─────────────────────────────


def stats_cases(rng: random.Random) -> list[Case]:
    masks = {0, ALL, *production_masks()}
    masks.update(1 << b for b in range(13))
    masks.update(ALL ^ 1 << b for b in range(13))
    masks.update(rng.randrange(ALL + 1) for _ in range(12))
    masks.update(rng.randrange(ALL + 1) & rng.randrange(ALL + 1) & rng.randrange(ALL + 1) for _ in range(8))
    cases: list[Case] = [("stats", [m]) for m in sorted(masks)]
    # What the seam refuses: a mask that names no family it can build.
    cases += [("stats", [m]) for m in (-1, ALL + 1, 1 << 13, 1 << 16, 1 << 30, INT_MIN, INT_MAX, INT_MIN + 5)]
    return cases


# ───────────────────────────── pack ─────────────────────────────

X_VALUES = [0, 1, 2, 100, 1000, 3450, 4095, 4096, 8190, 8191, 8192, 8193, 16383, 16384, 65535, 65536, -1, -2, -4096,
            -8191, -8192, -8193, 1 << 20, 1 << 30, INT_MAX, INT_MIN, INT_MIN + 1, INT_MAX - 1]
Y_VALUES = [0, 1, 2, 100, 2142, 4157, 16383, 16384, 32766, 32767, 32768, 32769, 65535, 65536, 1 << 20, 1 << 30, -1, -2,
            -16384, -32767, -32768, -32769, INT_MAX, INT_MIN, INT_MIN + 1, INT_MAX - 1]
PLANE_VALUES = [0, 1, 2, 3, 4, 7, 8, 9, 15, 16, 17, 31, 32, -1, -2, -8, -16, INT_MAX, INT_MIN, INT_MIN + 1, 1 << 28]


def pack_cases(rng: random.Random, web: Web, docks) -> list[Case]:
    cases: list[Case] = []
    for x in X_VALUES:
        cases += [("pack", [x, y, p]) for y, p in ((0, 0), (5, 1), (32767, 7), (-1, 15), (12345, 3))]
    for y in Y_VALUES:
        cases += [("pack", [x, y, p]) for x, p in ((0, 0), (5, 1), (8191, 7), (-1, 15), (2222, 3))]
    for p in PLANE_VALUES:
        cases += [("pack", [x, y, p]) for x, y in ((0, 0), (8191, 32767), (1234, 3456), (-1, -1), (INT_MAX, INT_MIN))]
    for _ in range(150):
        cases.append(("pack", [rng.randint(INT_MIN, INT_MAX), rng.randint(INT_MIN, INT_MAX), rng.randint(INT_MIN, INT_MAX)]))
    for _ in range(60):
        cases.append(("pack", [rng.randrange(0, 8192), rng.randrange(0, 32768), rng.randrange(0, 16)]))
    for _ in range(40):
        cases.append(("pack", [rng.randint(-20000, 20000), rng.randint(-70000, 70000), rng.randint(-40, 40)]))
    for node in web.nodes[:: max(1, len(web.nodes) // 120)]:
        cases.append(("pack", list(unpack(node))))
    for _, _, land, approach in docks:
        cases += [("pack", list(tile)) for tile in (land, approach) if tile]
    return cases


# ───────────────────────────── nearest ─────────────────────────────


def nearest_cases(rng: random.Random, web: Web, docks) -> list[Case]:
    cases: list[Case] = []
    for _, _, land, approach in docks:
        for tile in (land, approach):
            if tile:
                cases += [("nearest", [tile[0], tile[1], tile[2], r]) for r in (0, 1, 3, 100)]
    for corner in ((0, 0), (8191, 32767)):
        cases += [("nearest", [corner[0], corner[1], 0, r]) for r in (0, 1, 3, 100)]
    for node in web.nodes[:: max(1, len(web.nodes) // 150)] + web.isolated + web.outside:
        x, y, p = unpack(node)
        cases.append(("nearest", [x, y, p, 0]))
        cases.append(("nearest", [x, y, p, 3]))
        for dx, dy in ((1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-2, 3), (5, -4), (-9, 7), (13, 13)):
            cases.append(("nearest", [x + dx, y + dy, p, rng.choice((1, 2, 3, 5, 10, 25))]))
    xs = [unpack(n)[0] for n in web.nodes]
    ys = [unpack(n)[1] for n in web.nodes]
    for _ in range(220):
        x = rng.randint(min(xs) - 250, max(xs) + 250)
        y = rng.randint(min(ys) - 250, max(ys) + 250)
        cases.append(("nearest", [x, y, 0, rng.choice((0, 1, 2, 3, 5, 10, 25, 50, 100, 300))]))
    for _ in range(30):
        cases.append(("nearest", [rng.randint(0, 8191), rng.randint(0, 32767), 0, rng.choice((100, 300, 1000))]))
    # Keys that alias a node: the key keeps 13 bits of x, 15 of y and 4 of plane.
    for node in web.nodes[:: max(1, len(web.nodes) // 20)]:
        x, y, p = unpack(node)
        cases += [("nearest", [x + 8192, y, p, 0]), ("nearest", [x, y + 32768, p, 0]), ("nearest", [x, y, p + 16, 0]),
                  ("nearest", [x - 8192, y - 32768, p - 16, 0]), ("nearest", [x + 8192, y + 32768, p + 16, 1])]
    # No node on these planes; the scan runs its whole radius. The corner of plane 7 packs to Integer.MAX_VALUE, which
    # the bit set refuses; planes 8 to 15 pack negative.
    for plane in range(1, 8):
        cases.append(("nearest", [1234, 3456, plane, 100]))
        cases.append(("nearest", [2525, 3681, plane, 0]))
    for plane in (7, 8, 9, 12, 15, -1, -8, INT_MIN, INT_MAX):
        cases += [("nearest", [8191, 32767, plane, 0]), ("nearest", [2525, 3681, plane, 3]),
                  ("nearest", [0, 0, plane, 100]), ("nearest", [8190, 32766, plane, 3])]
    cases += [("nearest", [8190, 32766, 7, 3]), ("nearest", [8191, 32766, 7, 1]), ("nearest", [8190, 32767, 7, 1])]
    # The ring scan around the coordinates' wrap, and arithmetic that overflows.
    cases += [("nearest", [0, 0, 0, 3]), ("nearest", [8191, 0, 0, 3]), ("nearest", [0, 32767, 0, 3]),
              ("nearest", [INT_MAX, INT_MAX, 0, 3]), ("nearest", [INT_MIN, INT_MIN, 0, 3]), ("nearest", [INT_MAX - 2, 0, 0, 5]),
              ("nearest", [-1, -1, 0, 100]), ("nearest", [-5000, -5000, 0, 10])]
    # Radii: negative ones scan nothing, and the seam's limit.
    for radius in (-1, -100, INT_MIN, 0):
        cases += [("nearest", [2525, 3681, 0, radius]), ("nearest", [2530, 3685, 0, radius]), ("nearest", [0, 0, 0, radius])]
    for radius in (MAX_RADIUS - 1, MAX_RADIUS):
        cases += [("nearest", [8191, 32767, 0, radius]), ("nearest", [2600, 3700, 0, radius])]
    for radius in (MAX_RADIUS + 1, 5000, 1 << 20, INT_MAX):
        cases += [("nearest", [2600, 3700, 0, radius]), ("nearest", [0, 0, 0, radius])]
    return cases


# ───────────────────────────── neighbours and edgeMask ─────────────────────────────


def neighbour_cases(rng: random.Random, web: Web) -> list[Case]:
    cases: list[Case] = [("neighbours", [n]) for n in web.nodes]
    cases += [("neighbours", [n]) for n in web.outside + web.isolated]
    near = []
    for node in web.nodes[:: max(1, len(web.nodes) // 120)]:
        near += [node + 1, node - 1, node ^ (1 << 28), node ^ (1 << 13), node ^ 1, pack(unpack(node)[0] + 1, unpack(node)[1], 0)]
    cases += [("neighbours", [k]) for k in near]
    cases += [("neighbours", [k]) for k in (0, 1, 2, 17549011, 17549013, 34055944, 1 << 20, 1 << 27, 1 << 28, (1 << 28) | 5,
                                           (7 << 28) | 7, INT_MAX - 1, INT_MAX, -1, -2, -17549012, INT_MIN, INT_MIN + 1)]
    cases += [("neighbours", [rng.randrange(0, 1 << 31)]) for _ in range(40)]
    cases += [("neighbours", [rng.randint(INT_MIN, -1)]) for _ in range(6)]
    return cases


def edge_mask_cases(rng: random.Random, web: Web) -> list[Case]:
    cases: list[Case] = [("edgeMask", [a, b]) for a, b, _ in web.edges]
    cases += [("edgeMask", [b, a]) for a, b, _ in web.edges[::3]]
    others = web.connected
    for _ in range(300):
        a, b = rng.choice(others), rng.choice(others)
        cases.append(("edgeMask", [a, b]))
    for node in others[::40]:
        cases += [("edgeMask", [node, node]), ("edgeMask", [node, node + 1]), ("edgeMask", [node - 1, node])]
    for node in web.isolated + web.outside:
        cases += [("edgeMask", [node, node]), ("edgeMask", [node, web.nodes[0]]), ("edgeMask", [web.nodes[-1], node])]
    for a, b in ((0, 0), (0, 1), (-1, -1), (-1, 0), (INT_MIN, INT_MAX), (INT_MAX, INT_MIN), (INT_MAX, INT_MAX),
                 (INT_MIN, INT_MIN), (web.nodes[0], INT_MIN), (INT_MAX, web.nodes[-1])):
        cases.append(("edgeMask", [a, b]))
    for _ in range(20):
        cases.append(("edgeMask", [rng.randint(INT_MIN, INT_MAX), rng.randint(INT_MIN, INT_MAX)]))
    return cases


# ───────────────────────────── path ─────────────────────────────


def path_cases(rng: random.Random, web: Web, docks) -> list[Case]:
    approaches = []
    for _, _, _, approach in docks:
        if approach:
            node = nearest_node(web.node_set, approach[0], approach[1], 0, NODE_RADIUS)
            if node != -1 and node not in approaches:
                approaches.append(node)
    assert len(approaches) > 20, "too few docks have a node in reach"
    pairs = [(a, b) for a in approaches for b in approaches if a != b]
    rng.shuffle(pairs)
    cases: list[Case] = []

    def add(pair, mask):
        cases.append(("path", [pair[0], pair[1], mask]))

    for pair in pairs[:500]:
        add(pair, 0)
    for pair in pairs[:60]:
        add((pair[1], pair[0]), 0)  # both directions of the same pair
    masks = production_masks()
    for i, mask in enumerate(masks):
        for pair in pairs[500 + i * 8:508 + i * 8]:
            add(pair, mask)
    for bit in range(13):
        for pair in pairs[800 + bit * 10:810 + bit * 10]:
            add(pair, 1 << bit)
    for pair in pairs[950:965]:
        add(pair, ALL)
    for pair in pairs[965:990]:
        add(pair, ALL ^ 1)  # every family but plain water: only the edges that cross nothing else stay open
    everything = web.connected
    for _ in range(150):
        add((rng.choice(everything), rng.choice(everything)), rng.choice((0, 0, masks[0], masks[31], rng.choice(masks))))
    for _ in range(80):
        bits = rng.sample(range(13), rng.randint(1, 3))
        add((rng.choice(everything), rng.choice(everything)), mask_of(b + 1 for b in bits))
    for _ in range(40):
        add((rng.choice(everything), rng.choice(everything)), rng.randrange(ALL + 1))
    # An edge's two ends, with its own families open and avoided: the way round when the edge is shut.
    for a, b, mask in rng.sample(web.edges, 90):
        add((a, b), 0)
        add((a, b), mask & ALL)
        add((b, a), mask & ALL)
    # One node, no way, and a way that is not there.
    for node in rng.sample(everything, 12) + web.isolated + web.outside + [0, -1, INT_MAX, INT_MIN]:
        add((node, node), 0)
    add((web.nodes[0], web.nodes[0]), masks[5])
    others = rng.sample(everything, 4)
    # The key that means no parent: a goal of -1 is never reached, and a start of -1 touches no edge.
    for other in others[:2]:
        add((other, -1), 0)
        add((-1, other), masks[4])
    add((-1, -1), masks[9])
    for node in web.isolated + [0, 12345, INT_MAX, -7]:
        for other in others:
            add((node, other), 0)
            add((other, node), 0)
    add((web.isolated[0], web.isolated[1]), 0)
    add((web.isolated[1], web.isolated[0]), masks[3])
    for node in web.outside:
        for other in rng.sample(everything, 6):
            add((node, other), 0)
            add((other, node), masks[7])
    add((web.outside[0], web.outside[1]), 0)
    add((web.outside[2], web.outside[0]), masks[20])
    # What the seam refuses.
    for bad in (-1, 1 << 13, 1 << 30, INT_MIN, INT_MAX):
        add((approaches[0], approaches[1]), bad)
    return cases


# ───────────────────────────── loadErrors ─────────────────────────────


def hexed(data: bytes) -> str:
    return data.hex()


def varint(value: int) -> bytes:
    out = bytearray()
    while True:
        part = value & 0x7F
        value >>= 7
        if value:
            out.append(part | 0x80)
        else:
            out.append(part)
            return bytes(out)


def load_error_cases(web: Web) -> list[Case]:
    v1 = GRAPH.read_bytes()
    assert v1[:5] == b"GWEB\x01"
    (blob_length,) = struct.unpack_from(">i", v1, 5)
    head = v1[: 9 + blob_length]  # the magic, the version, the node blob's length and the blob: Java reads past it
    blob = head[9:]
    pos = 9 + blob_length
    while v1[pos] & 0x80:
        pos += 1
    pos += 1
    edges = v1[pos : pos + 10 * len(web.edges)]
    assert pos + len(edges) == len(v1)
    cases: list[Case] = []

    def add(data: bytes) -> None:
        cases.append(("loadErrors", [hexed(data)]))

    def length(n: int) -> bytes:
        return struct.pack(">i", n)

    # Cut in the magic, and at the version.
    for n in range(0, 5):
        add(b"GWEB\x01"[:n])
    # The magic wrong at each byte and in kind, with a good header behind it.
    for i in range(4):
        wrong = bytearray(b"GWEB")
        wrong[i] ^= 0x20
        add(bytes(wrong) + v1[4:40])
        wrong[i] = 0
        add(bytes(wrong) + v1[4:12])
    for magic in (b"gweb", b"BEWG", b"\0\0\0\0", b"\xff\xff\xff\xff", b"GWEC", b"WEBG", b"PK\x03\x04", b"\x89PNG"):
        add(magic + v1[4:12])
        add(magic)
    # Every version but the 1 that v1 reads, the 2 that the port's format has among them.
    for version in (0, 2, 3, 4, 5, 9, 16, 100, 127, 128, 129, 200, 254, 255):
        add(b"GWEB" + bytes([version]))
        add(b"GWEB" + bytes([version]) + v1[5:60])
    add(b"GWEB\x02" + length(3) + b"\x00\x00\x00\x01\x00\x00\x00\x02\x00\x00\x00\x03" + length(0))
    add(b"GWEB\x02" + head[5:])
    # Cut in the length of the node blob, and a length that cannot be one.
    for n in range(0, 4):
        add(b"GWEB\x01" + length(12030)[:n])
    for negative in (-1, -2, -12030, -65536, INT_MIN, INT_MIN + 1):
        add(b"GWEB\x01" + length(negative))
        add(b"GWEB\x01" + length(negative) + blob[:64])
    # A node blob that is longer than the file, and one that is cut a byte or more short of its length.
    for claimed in (1, 100, 5000, 12031, 12030 + 4, 1 << 16, 1 << 20):
        add(b"GWEB\x01" + length(claimed) + blob[: min(len(blob), claimed - 1)] if claimed <= len(blob) else b"GWEB\x01" + length(claimed) + blob)
    for cut in (1, 2, 3, 7, 100, 4096):
        add(head[: len(head) - cut])
    add(head[:9] + blob[: len(blob) // 2])
    add(head[:9])
    # The real blob, so that Java gets past it, then the edge count.
    add(head)
    for partial in (b"\x80", b"\x80\x80", b"\xff\xff\xff\xff", b"\x80" * 4, b"\x80" * 8, b"\x80" * 9, b"\xff" * 9):
        add(head + partial)
    # A varint that is too long: ten bytes with the continuation bit, whatever follows.
    add(head + b"\x80" * 10 + b"\x01")
    add(head + b"\x80" * 10)
    add(head + b"\x80" * 11 + b"\x01")
    add(head + b"\xff" * 10)
    add(head + b"\xff" * 10 + b"\x7f" * 4)
    add(head + b"\x81" * 12 + edges[:10])
    add(head + b"\x80" * 10 + b"\x01" + edges[:20])
    add(head + b"\xff" * 9 + b"\xff" + b"\x01")
    # A count with fewer edges than it says, and edges cut at every byte of the first record and of the second.
    first, second = edges[:10], edges[10:20]
    add(head + varint(1))
    add(head + varint(2) + first)
    add(head + varint(len(web.edges)) + edges[:30])
    add(head + varint(len(web.edges) + 1) + edges)
    add(head + varint(1000000) + edges[:40])
    add(head + varint(INT_MAX) + edges[:10])
    add(head + varint(INT_MAX) + edges[:10 * 50])
    add(head + varint(1 << 32 | 1))  # the high bits are cut off: a count of 1
    add(head + varint(1 << 32 | 5) + first)
    add(head + varint((1 << 40) + 3) + first + second)
    for cut in range(0, 10):
        add(head + varint(1) + first[:cut])
    for cut in range(0, 10):
        add(head + varint(2) + first + second[:cut])
    for cut in (0, 1, 4, 5, 8, 9):
        add(head + varint(300) + edges[: 10 * 150 + cut])
        add(head + varint(len(web.edges)) + edges[: 10 * (len(web.edges) - 1) + cut])
    return cases


def check_load_error_cases(cases: list[Case]) -> None:
    """Every case must fail in v1 framing before the node blob is looked at or the real blob: the port cannot answer one
    that loads, and none may (the model below is the port's, the recording is Java's)."""
    for _, (text,) in cases:
        data = bytes.fromhex(text)
        assert reads_to_error(data), text[:40]


def reads_to_error(data: bytes) -> bool:
    at = 0

    def take(n: int) -> bytes | None:
        nonlocal at
        if at + n > len(data):
            return None
        out = data[at : at + n]
        at += n
        return out

    magic = take(4)
    if magic is None or magic != b"GWEB":
        return True
    version = take(1)
    if version is None or version[0] != 1:
        return True
    size = take(4)
    if size is None:
        return True
    (n,) = struct.unpack(">i", size)
    if n < 0 or take(n) is None:
        return True
    # The blob is skipped, as the port skips it: it must be the real one for Java to read past it.
    if data[9 : 9 + n] != GRAPH.read_bytes()[9 : 9 + n]:
        return False
    count = 0
    shift = 0
    while True:
        b = take(1)
        if b is None:
            return True
        count |= (b[0] & 0x7F) << shift
        if not b[0] & 0x80:
            break
        shift += 7
        if shift >= 64:
            return True
    count = wrap32(count & 0xFFFFFFFF)
    for _ in range(max(0, count)):
        if take(10) is None:
            return True
    return False


# ───────────────────────────── main ─────────────────────────────


def dedupe(cases: list[Case]) -> list[Case]:
    seen: set[str] = set()
    out: list[Case] = []
    for fn, args in cases:
        line = json.dumps({"fn": fn, "args": args}, separators=(",", ":"))
        if line not in seen:
            seen.add(line)
            out.append((fn, args))
    return out


def main() -> None:
    convert()
    web = Web(FIXTURE.read_bytes())
    docks = read_docks()
    assert len(web.nodes) > 1000 and len(web.isolated) == 3 and len(web.outside) == 3 and len(docks) > 20
    load_errors = load_error_cases(web)
    check_load_error_cases(load_errors)
    cases = dedupe(
        stats_cases(random.Random(SEED + 1))
        + pack_cases(random.Random(SEED + 2), web, docks)
        + nearest_cases(random.Random(SEED + 3), web, docks)
        + neighbour_cases(random.Random(SEED + 4), web)
        + edge_mask_cases(random.Random(SEED + 5), web)
        + path_cases(random.Random(SEED + 6), web, docks)
        + load_errors
    )
    OUT.parent.mkdir(parents=True, exist_ok=True)
    size = 0
    with OUT.open("w", encoding="utf-8", newline="\n") as fh:
        for fn, args in cases:
            line = json.dumps({"fn": fn, "args": args}, separators=(",", ":")) + "\n"
            size += len(line)
            fh.write(line)
    counts = {name: sum(1 for fn, _ in cases if fn == name)
              for name in ("stats", "pack", "nearest", "neighbours", "edgeMask", "path", "loadErrors")}
    print(f"Wrote {len(cases)} cases ({size / 1e6:.2f} MB of inputs) to {OUT}: {counts}")


if __name__ == "__main__":
    main()

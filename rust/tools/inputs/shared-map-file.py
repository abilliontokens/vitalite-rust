#!/usr/bin/env python3
"""Deterministic input generator for the `shared-map-file` unit (SharedMapFileSeam).

Writes rust/inputs/shared-map-file.jsonl, one `{"fn": ..., "args": [...]}` per line, for the three
seam exports `keyFromBytes`, `openInfo` and `sweep`.

Every file the planted-file JSON names lives in a fresh temporary folder, so the cases stay free of
platform quirks: names are plain ASCII of three or more characters, never differ only in case and never
hold characters Windows refuses. Ages are given as `now - mtime` so the `.tmp` boundary cases read as
the ages they test (`3_599_999` kept, `3_600_000` kept because the comparison is strict, `3_600_001`
deleted). The only files without a planted mtime get the real clock, so the cases that use them pick a
`nowMillis` that makes the answer independent of it.
"""

from __future__ import annotations

import base64
import json
import random
import struct
import zlib
from pathlib import Path

MAGIC = 0x56504D46
HEADER = 8
STALE_MS = 3_600_000
INT_MIN = -(2**31)
INT_MAX = 2**31 - 1
LONG_MIN = -(2**63)
LONG_MAX = 2**63 - 1
MASK64 = (1 << 64) - 1

# 2023-11-14T22:13:20Z: far before the real clock, so a file without a planted mtime is "in the future".
NOW = 1_700_000_000_000
# 2100-01-01T00:00:00Z: far after the real clock, so a file without a planted mtime is ancient.
FAR_NOW = 4_102_444_800_000

FORMATS = [0, 1, 2, -1, INT_MAX, INT_MIN]
NAMES = ["collision", "objects", "sea", "seamtest", "a_b", "x", "map.v2", "Map"]
KEYS = [
    "0",
    "1",
    "7c",
    "deadbeef",
    "ffffffffffffffff",
    "ffffffff80000000",
    "8000007b",
    "7fffffff",
    "0123456789abcdef",
    "a.b",
    "k_1",
    "key-1",
    "DEADBEEF",
    "e" * 100,
]

# CRC-32 (IEEE) table, to forge payloads whose CRC is a chosen value.
_TABLE: list[int] = []
for _i in range(256):
    _c = _i
    for _ in range(8):
        _c = (_c >> 1) ^ 0xEDB88320 if _c & 1 else _c >> 1
    _TABLE.append(_c)
_REV = {t >> 24: i for i, t in enumerate(_TABLE)}


def forge(prefix: bytes, target: int) -> bytes:
    """Four bytes that make crc32(prefix + suffix) == target."""
    state = zlib.crc32(prefix) ^ 0xFFFFFFFF
    want = target ^ 0xFFFFFFFF
    idx: list[int] = []
    w = want
    for _ in range(4):
        i = _REV[w >> 24]
        idx.append(i)
        w = ((w ^ _TABLE[i]) << 8) & 0xFFFFFFFF
    idx.reverse()
    out = bytearray()
    for i in idx:
        b = (state ^ i) & 0xFF
        out.append(b)
        state = _TABLE[(state ^ b) & 0xFF] ^ (state >> 8)
    suffix = bytes(out)
    assert zlib.crc32(prefix + suffix) == target, (prefix, target)
    return suffix


def resource_key(data: bytes) -> int:
    """SharedMapFile.resourceKeyBytes as a signed 64-bit value."""
    rk = ((zlib.crc32(data) << 32) ^ len(data)) & MASK64
    return rk - (1 << 64) if rk >= 1 << 63 else rk


def file_key(rk: int, fmt: int) -> str:
    """SharedMapFile.fileKey: Long.toHexString(rk * 31 + fmt) with 64-bit wrapping."""
    return format((rk * 31 + fmt) & MASK64, "x")


def self_check() -> None:
    assert resource_key(b"") == 0
    assert file_key(0, 0) == "0"
    assert file_key(0, 2) == "2"
    assert file_key(0, -1) == "f" * 16
    assert file_key(0, INT_MAX) == "7fffffff"
    assert file_key(0, INT_MIN) == "ffffffff80000000"
    zero4 = forge(b"", 0)
    assert zlib.crc32(zero4) == 0 and resource_key(zero4) == 4
    assert file_key(resource_key(zero4), 0) == "7c"
    assert resource_key(b"abc") == (0x352441C2 << 32) ^ 3
    assert resource_key(forge(b"", 0x80000000)) == ((0x80000000 << 32) ^ 4) - (1 << 64)


def b64(data: bytes) -> str:
    return base64.b64encode(data).decode("ascii")


def header(fmt: int) -> bytes:
    return struct.pack("<Ii", MAGIC, fmt)


def bin_file(fmt: int, body: bytes = b"") -> bytes:
    return header(fmt) + body


def item(name: str, body: bytes | None = None, mtime: int | None = None) -> dict:
    out: dict = {"name": name}
    if body is not None:
        out["bodyBase64"] = b64(body)
    if mtime is not None:
        out["mtimeMillis"] = mtime
    return out


def plant(items: list[dict], style: str = "compact") -> str:
    if style == "compact":
        return json.dumps(items, separators=(",", ":"))
    if style == "spaced":
        return json.dumps(items, separators=(", ", ": "))
    if style == "pretty":
        return "\n" + json.dumps(items, indent=2) + "\n"
    if style == "tabs":
        return "\t" + json.dumps(items, indent="\t") + " \r\n"
    raise ValueError(style)


Case = tuple[str, list]


# ───────────────────────────── keyFromBytes ─────────────────────────────


def key_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []

    def add(data: bytes, fmt: int) -> None:
        cases.append(("keyFromBytes", [b64(data), fmt]))

    payloads: list[bytes] = [
        b"",
        b"\x00",
        b"\xff",
        b"a",
        bytes([0, 1, 2, 3]),
        b"abcd",
        b"\xde\xad\xbe\xef",
        b"hello",
        b"collision.dat",
        bytes(range(256)),
        bytes(256),
        rng.randbytes(31),
        rng.randbytes(64),
        rng.randbytes(1000),
        rng.randbytes(1024),
        rng.randbytes(2048),
        rng.randbytes(4095),
        rng.randbytes(4096),
        rng.randbytes(4097),
        rng.randbytes(8192),
        rng.randbytes(16384),
        rng.randbytes(65536),
        b"\x00" * 4096,
        b"\xff" * 5000,
    ]
    # payloads whose CRC is a chosen value: small positive keys (crc 0), and the sign edges of the shifted CRC
    for target in (0, 1, 0x7FFFFFFF, 0x80000000, 0xFFFFFFFF, 0x12345678, 0xDEADBEEF):
        payloads.append(forge(b"", target))
        prefix = rng.randbytes(10) if target == 0 else b"vita"
        payloads.append(prefix + forge(prefix, target))
    for size, target in ((4096, 0), (2048, 0xFFFFFFFF), (300, 0x80000000)):
        prefix = rng.randbytes(size)
        payloads.append(prefix + forge(prefix, target))

    for data in payloads:
        for fmt in FORMATS:
            add(data, fmt)
    # more formats on a few payloads: the keys must not depend on anything but crc, length and format
    for fmt in (3, 7, 255, 65535, 1 << 20, INT_MAX - 1, INT_MIN + 1, -2, -255):
        for data in (b"", b"\x00", bytes([0, 1, 2, 3]), payloads[13]):
            add(data, fmt)
    for _ in range(40):
        add(rng.randbytes(rng.randint(0, 600)), rng.choice(FORMATS + [rng.randint(INT_MIN, INT_MAX)]))

    # the standard decoder: padded and unpadded text, non-canonical trailing bits are accepted
    for text in ("QQ==", "QQ", "QUI=", "QUI", "QUJD", "QUJDRA==", "QUJDRA", "QR==", "QUJ=", "+/+/", "////", "AAAA", "AA", "AAA"):
        for fmt in (0, 1, -1):
            cases.append(("keyFromBytes", [text, fmt]))
    # invalid texts: one unit of one character, padding anywhere but the end, characters outside the alphabet
    invalid = [
        "A", "x", "=", "==", "===", "====", "QQ=", "QQ===", "QUJD=", "QUJD==", "QUJDQQ=", "QUJDQ", "Q=JD", "AA==AAAA",
        "QUJD\n", "QUJD RA==", " QUJD", "QUJD ", "QU\tJD", "-_-_", "QUJD\u00e9", "\u00e9\u00e9", "\u0100AAA", "!", "!!!!", "abc$",
        "ab=c", "abcde", "abc=d", "=QUJ", "QUJ==", "QUJDRA===", "QUJDRA=", "@@@@", "AAA*", "AAA?", "\u2603\u2603\u2603\u2603",
        "QUJD\u0000", "a b c d",
    ]
    for text in invalid:
        cases.append(("keyFromBytes", [text, 0]))
    for text in ("A", "QUJD=", "!!!!"):
        for fmt in (1, INT_MAX, INT_MIN):
            cases.append(("keyFromBytes", [text, fmt]))
    return cases


# ───────────────────────────── openInfo ─────────────────────────────


def open_case(
    name: str,
    key: str,
    fmt: int,
    payload: bytes | None,
    planted: list[dict] | None,
    now: int = NOW,
    *,
    payload_text: str | None = None,
    planted_text: str | None = None,
) -> Case:
    pb = payload_text if payload_text is not None else b64(payload if payload is not None else b"")
    pj = planted_text if planted_text is not None else plant(planted or [])
    return ("openInfo", [name, key, fmt, pb, pj, now])


def open_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []
    add = cases.append

    # 1. fresh builds
    sizes = [0, 4, 16, 4096]
    for i, size in enumerate(sizes):
        for j, fmt in enumerate(FORMATS):
            name = NAMES[(i + j) % len(NAMES)]
            key = KEYS[(i * 3 + j * 2) % len(KEYS)]
            add(open_case(name, key, fmt, rng.randbytes(size), []))
    for i, size in enumerate([8, 12, 20, 64, 100, 256, 1024, 2048, 8192, 16384, 65536]):
        add(open_case(NAMES[i % len(NAMES)], KEYS[i % len(KEYS)], FORMATS[i % len(FORMATS)], rng.randbytes(size), []))
    # every key spelling on one payload
    for key in KEYS:
        add(open_case("collision", key, 2, rng.randbytes(32), []))
    # payload text spellings: unpadded, empty, standard alphabet characters
    add(open_case("collision", "aaaa", 2, None, [], payload_text="AAAAAA"))
    add(open_case("collision", "aaab", 2, None, [], payload_text="AAAAAAAA"))
    add(open_case("collision", "aaac", 2, None, [], payload_text="+/+/+/+/"))
    add(open_case("collision", "aaad", 2, None, [], payload_text=""))
    add(open_case("collision", "aaae", 2, None, [], payload_text="QUJDRA=="))
    add(open_case("collision", "aaaf", 2, None, [], payload_text="QUJDRA"))
    # the payload is everything after the header, so equal payloads under different formats give equal digests
    same = rng.randbytes(64)
    for fmt in FORMATS:
        add(open_case("collision", "5a5a", fmt, same, []))

    # 2. an existing complete .bin is reused, whatever the request says (isComplete wins)
    for i, fmt in enumerate(FORMATS):
        body = rng.randbytes(16 * (i + 1))
        add(open_case("collision", "c0ffee", fmt, rng.randbytes(40), [item("collision-c0ffee.bin", bin_file(fmt, body))]))
    existing = rng.randbytes(256)
    add(open_case("objects", "beef", 2, existing, [item("objects-beef.bin", bin_file(2, existing))]))
    add(open_case("objects", "beef", 2, rng.randbytes(4), [item("objects-beef.bin", bin_file(2, existing))]))
    add(open_case("objects", "beef", 3, rng.randbytes(12), [item("objects-beef.bin", bin_file(2, b""))]))
    add(open_case("objects", "beef", 2, rng.randbytes(4096), [item("objects-beef.bin", bin_file(2, rng.randbytes(4096)))]))
    add(open_case("objects", "beef", 2, b"", [item("objects-beef.bin", bin_file(2, rng.randbytes(1 << 16)))]))
    for age in (0, STALE_MS + 1, 86_400_000 * 365):
        add(open_case("objects", "beef", 2, rng.randbytes(8), [item("objects-beef.bin", bin_file(2, rng.randbytes(8)), NOW - age)]))
    add(open_case("objects", "beef", 2, rng.randbytes(8), [item("objects-beef.bin", bin_file(2, rng.randbytes(8)), NOW + STALE_MS * 24)]))

    # 3. valid magic and a short body: 8 bytes in total is accepted as complete (quirk), so is 9..12
    for total_body in (0, 1, 2, 3, 4, 5, 7, 8):
        add(open_case("collision", "c0de", 2, rng.randbytes(16), [item("collision-c0de.bin", bin_file(2, rng.randbytes(total_body)))]))
    add(open_case("collision", "c0de", 2, rng.randbytes(16), [item("collision-c0de.bin", header(2))]))
    add(open_case("collision", "c0de", 0, rng.randbytes(16), [item("collision-c0de.bin", header(0))]))
    # valid magic and a wrong format int: still complete
    for stored in (0, 1, 3, -1, INT_MAX, INT_MIN, 0x56504D46):
        add(open_case("collision", "face", 2, rng.randbytes(16), [item("collision-face.bin", bin_file(stored, rng.randbytes(20)))]))

    # 4. an incomplete .bin is rebuilt: bad magic, fewer than eight bytes (even with the right magic)
    short_magic = struct.pack("<I", MAGIC)
    bad: list[tuple[str, bytes]] = [
        ("empty", b""),
        ("one", b"\x46"),
        ("three", b"\x46\x4d\x50"),
        ("magic only", short_magic),
        ("magic and one", short_magic + b"\x02"),
        ("magic and three", short_magic + b"\x02\x00\x00"),
        ("big-endian magic", struct.pack(">Ii", MAGIC, 2)),
        ("big-endian magic long", struct.pack(">Ii", MAGIC, 2) + rng.randbytes(64)),
        ("zeros", bytes(8)),
        ("zeros long", bytes(4096)),
        ("ones", b"\xff" * 12),
        ("off by one", struct.pack("<Ii", MAGIC + 1, 2) + b"body"),
        ("off by high bit", struct.pack("<Ii", MAGIC ^ 0x80000000, 2) + b"body"),
        ("magic second", b"\x00\x00\x00\x00" + short_magic + b"body"),
        ("text", b"this is not a map file at all"),
        ("seven", b"\x46\x4d\x50\x56\x02\x00\x00"),
    ]
    for label, data in bad:
        payload = rng.randbytes(24)
        add(open_case("collision", "ba5e", 2, payload, [item("collision-ba5e.bin", data)]))
    add(open_case("collision", "ba5e", 2, b"", [item("collision-ba5e.bin", b"")]))
    add(open_case("collision", "ba5e", -1, rng.randbytes(4096), [item("collision-ba5e.bin", bytes(7))]))

    # 5. stale .bin of other keys with the same prefix are swept whatever their age or content
    for count in (1, 2, 5):
        planted = [item(f"collision-{'abcdef'[i]}{i}.bin", bin_file(i, rng.randbytes(8))) for i in range(count)]
        add(open_case("collision", "c0ffee", 2, rng.randbytes(16), planted))
    for age in (0, 1, STALE_MS, STALE_MS + 1, 86_400_000, NOW):
        add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-0ld0.bin", bin_file(2, b"old"), NOW - age)]))
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-fut.bin", bin_file(2, b"new"), NOW + 86_400_000)]))
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-junk.bin", b"not a map"), item("collision-empty.bin", b"")]))
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-c0ffee.bin", bin_file(2, b"keepme")), item("collision-0ther.bin", bin_file(2, b"x"))]))
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-c0ffee.bin", b"bad"), item("collision-0ther.bin", bin_file(2, b"x"))]))
    # the same file twice: the last write wins
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-c0ffee.bin", bin_file(2, b"first body")), item("collision-c0ffee.bin", bin_file(2, b"second body!"))]))
    # prefixes are `<name>-`: other names and other prefixes of the same letters are not swept
    unrelated = [
        item("objects-c0ffee.bin", bin_file(2, b"obj")),
        item("objects-0ther.bin", bin_file(2, b"obj")),
        item("sea-0ther.bin", bin_file(2, b"sea")),
        item("collision2-0ther.bin", bin_file(2, b"c2")),
        item("collisio-0ther.bin", bin_file(2, b"c1")),
        item("my-collision-0ther.bin", bin_file(2, b"c3")),
        item("collision0ther.bin", bin_file(2, b"c4")),
    ]
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), unrelated))
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), unrelated + [item("collision-0ld1.bin", bin_file(2, b"gone"))]))
    # a name that is itself `<other name>-<something>` shares the other name's files
    add(open_case("a", "c0ffee", 2, rng.randbytes(16), [item("a-b-1234.bin", bin_file(2, b"ab")), item("a-1234.bin", bin_file(2, b"a")), item("ab-1234.bin", bin_file(2, b"x"))]))
    add(open_case("a-b", "c0ffee", 2, rng.randbytes(16), [item("a-b-1234.bin", bin_file(2, b"ab")), item("a-1234.bin", bin_file(2, b"a")), item("a-b.bin", bin_file(2, b"x"))]))

    # 6. .tmp files: stale once `now - mtime` is above one hour; the comparison is strict
    tmp_ages = [0, 1, STALE_MS - 2, STALE_MS - 1, STALE_MS, STALE_MS + 1, STALE_MS + 2, 2 * STALE_MS, 86_400_000, 10**12, NOW, NOW + 1, -1, -1000, -STALE_MS, -86_400_000]
    for age in tmp_ages:
        add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-c0ffee.4242.tmp", b"half a file", NOW - age)]))
        add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-0ther.4242.tmp", b"half a file", NOW - age), item("objects-0ther.4242.tmp", b"theirs", NOW - age)]))
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [
        item("collision-t1.tmp", b"", NOW - (STALE_MS - 1)),
        item("collision-t2.tmp", b"", NOW - STALE_MS),
        item("collision-t3.tmp", b"", NOW - (STALE_MS + 1)),
        item("collision-t4.tmp", b"", NOW - 0),
        item("collision-t5.tmp", b"", NOW + STALE_MS * 2),
        item("objects-t3.tmp", b"", NOW - (STALE_MS + 1)),
    ]))
    # a temp file without a planted mtime has the real clock's time
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-0ther.4242.tmp", b"fresh")]))
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-0ther.4242.tmp", b"fresh")], FAR_NOW))
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-0ther.4242.tmp")], NOW))
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-0ther.4242.tmp")], FAR_NOW))
    # the subtraction wraps like Java's long arithmetic
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-w.4242.tmp", b"", NOW)], LONG_MAX))
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-w.4242.tmp", b"", NOW)], LONG_MIN))
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-w.4242.tmp", b"", 0)], LONG_MIN))
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-w.4242.tmp", b"", 0)], LONG_MAX))
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-w.4242.tmp", b"", 1)], STALE_MS + 1))
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-w.4242.tmp", b"", 1)], STALE_MS + 2))
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-w.4242.tmp", b"", 0)], STALE_MS))
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-w.4242.tmp", b"", 0)], STALE_MS + 1))
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-w.4242.tmp", b"", -1)], STALE_MS - 1))
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), [item("collision-w.4242.tmp", b"", -1)], STALE_MS))

    # 7. files that are neither .bin nor .tmp are kept, and so are names that only look like them
    odd = [
        item("collision-c0ffee.txt", b"t"),
        item("collision-c0ffee.bin.bak", b"b"),
        item("collision-0ther.BIN", b"B"),
        item("collision-c0ffee.TMP", b"T", 0),
        item("collision-c0ffee", b"n"),
        item("collision-c0ffee.bin.1", b"1"),
        item("collision-c0ffee.tmp.1", b"2", 0),
        item("collision-", b"p"),
        item("collision-xbin", b"x"),
        item("collision-x.tmpx", b"y", 0),
        item("readme.txt", b"r"),
    ]
    add(open_case("collision", "d00d", 2, rng.randbytes(16), odd))
    add(open_case("collision", "c0ffee", 2, rng.randbytes(16), odd))
    # suffix order decides the kind
    add(open_case("collision", "d00d", 2, rng.randbytes(16), [item("collision-a.bin.tmp", b"", NOW - 2 * STALE_MS), item("collision-b.bin.tmp", b"", NOW), item("collision-c.tmp.bin", b"", NOW), item("collision-.bin", b""), item("collision-.tmp", b"", 0)]))
    # directory and key spellings the swept name can take
    add(open_case("collision", "d00d", 2, rng.randbytes(16), [item("collision-d00d.bin", bin_file(2, b"here")), item("collision-d00d.1.tmp", b"", 0), item("collision-d00e.bin", bin_file(2, b"gone"))]))

    # 8. planted JSON spellings: whitespace, escapes, null members
    body = bin_file(2, b"spelled")
    for style in ("compact", "spaced", "pretty", "tabs"):
        add(open_case("collision", "5e11", 2, rng.randbytes(8), None, planted_text=plant([item("collision-5e11.bin", body), item("collision-old1.bin", body, NOW - 5)], style)))
    add(open_case("collision", "5e11", 2, rng.randbytes(8), None, planted_text='[{"name":"coll\\u0069sion-old1.bin","bodyBase64":null,"mtimeMillis":null}]'))
    add(open_case("collision", "5e11", 2, rng.randbytes(8), None, planted_text='[{"mtimeMillis":0,"name":"collision-old1.bin","extra":{"a":[1,2,{"b":null}],"c":true,"d":-1.5e3}}]'))
    add(open_case("collision", "5e11", 2, rng.randbytes(8), None, planted_text='[{"name":"collision-old1.bin","name":"collision-old2.bin"}]'))
    add(open_case("collision", "5e11", 2, rng.randbytes(8), None, planted_text='[{"name":"collision-old1.bin"},{"name":"objects-old1.bin"}]'))
    add(open_case("collision", "5e11", 2, rng.randbytes(8), None, planted_text='  [  ]  '))
    add(open_case("collision", "5e11", 2, rng.randbytes(8), None, planted_text='[\n]'))
    add(open_case("collision", "5e11", 2, rng.randbytes(8), None, planted_text='[{"name":"collision-old1.bin","bodyBase64":""}]'))
    add(open_case("collision", "5e11", 2, rng.randbytes(8), None, planted_text='[{"name":"collision-old1.bin","bodyBase64":"AA"}]'))
    add(open_case("collision", "5e11", 2, rng.randbytes(8), None, planted_text='[{"name":"collision-tt.1.tmp","mtimeMillis":1700000000000.0}]'))
    add(open_case("collision", "5e11", 2, rng.randbytes(8), None, planted_text='[{"name":"collision-tt.1.tmp","mtimeMillis":1.6999999e12}]', now=NOW + STALE_MS + 1))
    add(open_case("collision", "5e11", 2, rng.randbytes(8), None, planted_text='[{"name":"collision-tt.1.tmp","mtimeMillis":-0}]'))

    # 9. invalid inputs
    payload = rng.randbytes(8)
    for bad_name in ("", "a/b", "a\\b", "..", "a..b", "/", "\\", "name/", "../name", "x\\y\\z"):
        add(open_case(bad_name, "c0ffee", 2, payload, []))
    for bad_key in ("", "a/b", "a\\b", "..", "k..k", "/", "key/", "../key"):
        add(open_case("collision", bad_key, 2, payload, []))
    for text in ("!!!!", "a", "ab=c", "abcde", "QUJD=", "-_-_", "QUJD\n", "QQ=", "=", "====", "\u00e9\u00e9\u00e9\u00e9", "QUJD RA=="):
        add(open_case("collision", "c0ffee", 2, None, [], payload_text=text))
    for n in (1, 2, 3, 5, 6, 7, 9, 10, 11, 13):
        add(open_case("collision", "c0ffee", 2, rng.randbytes(n), []))
    add(open_case("collision", "c0ffee", 2, None, [], payload_text="QQ"))
    add(open_case("collision", "c0ffee", 2, None, [], payload_text="QUI"))
    add(open_case("collision", "c0ffee", 2, None, [], payload_text="QUJDRAA"))
    bad_planted = [
        "", " ", "nope", "[1,2", "[1,2,]", "[,]", "[", "]", "{}", '{"name":"collision-a.bin"}', "null", "true", "5", '"str"',
        "[null]", "[1]", '["a"]', "[[]]", "[{}]", '[{"name":""}]', '[{"name":"a/b"}]', '[{"name":"a\\\\b"}]', '[{"name":"a..b"}]', '[{"name":".."}]',
        '[{"name":5}]', '[{"name":null}]', '[{"name":["a"]}]', '[{"name":true}]', '[{"nme":"collision-a.bin"}]', '[{"Name":"collision-a.bin"}]',
        '[{"name":"collision-a.bin","bodyBase64":"!!"}]', '[{"name":"collision-a.bin","bodyBase64":5}]', '[{"name":"collision-a.bin","bodyBase64":true}]',
        '[{"name":"collision-a.bin","bodyBase64":{}}]', '[{"name":"collision-a.bin","bodyBase64":"QUJD="}]',
        '[{"name":"collision-a.bin","mtimeMillis":"5"}]', '[{"name":"collision-a.bin","mtimeMillis":true}]', '[{"name":"collision-a.bin","mtimeMillis":[]}]',
        '[{"name":"collision-a.bin","mtimeMillis":{}}]', "['collision-a.bin']", "[/*c*/]", "[NaN]", "[01]", "[.5]", "[1.]", "[+1]", "[1e]", "[-]", "[1,2]x",
        '[{"name":"collision-a.bin"},]', '[{"name":"collision-a.bin",}]', '[{"name":"collision-a.bin" "x":1}]', '[{"name" "collision-a.bin"}]', '[{name:"collision-a.bin"}]',
        '[{"name":"coll\\u002fision-a.bin"}]', '[{"name":"coll\\/ision-a.bin"}]', '[{"name":"coll\\u005cision-a.bin"}]', '[{"name":"collision-a.bin\tx"}]',
        '[{"name":"collision-a.bin\\x"}]', '[{"name":"collision-a.bin\\u12"}]', '[{"name":"collision-a.bin\\u12G4"}]', '[{"name":"collision-a.bin', "\ufeff[]",
        "[] []", "[]]", "[tru]", "[truee]", "[nul]", '[{"name":"collision-a.bin"}] x',
    ]
    for text in bad_planted:
        add(open_case("collision", "c0ffee", 2, payload, None, planted_text=text))
    return cases


# ───────────────────────────── sweep ─────────────────────────────


def sweep_case(prefix: str, current: str, planted: list[dict] | None, now: int = NOW, *, planted_text: str | None = None) -> Case:
    pj = planted_text if planted_text is not None else plant(planted or [])
    return ("sweep", [prefix, current, pj, now])


def sweep_cases(rng: random.Random) -> list[Case]:
    cases: list[Case] = []
    add = cases.append

    # empty folder
    for prefix in ("collision-", "objects-", "a-", "x", "a-b-", "map.v2-"):
        for current in ("", f"{prefix}abc.bin", "zzz"):
            add(sweep_case(prefix, current, []))
    for style in ("spaced", "pretty", "tabs"):
        add(sweep_case("collision-", "collision-abc.bin", None, planted_text=plant([], style)))
    add(sweep_case("collision-", "collision-abc.bin", None, planted_text="  [  ]  "))

    # several stale .bin around the current one
    stale = [item(f"collision-{k}.bin", bin_file(2, rng.randbytes(8))) for k in ("aaa", "bbb", "ccc", "ddd")]
    for current in ("collision-ccc.bin", "collision-zzz.bin", "", "collision-ccc", "ccc.bin"):
        add(sweep_case("collision-", current, stale))
    add(sweep_case("collision-", "collision-ccc.bin", stale + [item("collision-ccc.bin", bin_file(2, b"dup"))]))
    add(sweep_case("collision-", "collision-ccc.bin", [item(f"collision-{i:03d}.bin", b"") for i in range(40)] + [item("collision-ccc.bin", b"")]))
    for age in (0, STALE_MS + 1, NOW):
        add(sweep_case("collision-", "collision-ccc.bin", [item("collision-old.bin", b"", NOW - age), item("collision-ccc.bin", b"", NOW - age)]))
    add(sweep_case("collision-", "collision-ccc.bin", [item("collision-fut.bin", b"", NOW + 10**9), item("collision-ccc.bin", b"", NOW + 10**9)]))

    # other prefixes: .bin and .tmp are kept, however old
    other = [
        item("objects-aaa.bin", bin_file(2, b"o")),
        item("objects-aaa.1.tmp", b"o", 0),
        item("sea-aaa.bin", b"s"),
        item("sea-aaa.1.tmp", b"s", NOW - 10 * STALE_MS),
        item("collision2-aaa.bin", b"c"),
        item("collisio-aaa.bin", b"c"),
        item("collision_aaa.bin", b"c"),
        item("xcollision-aaa.bin", b"c"),
        item("xcollision-aaa.1.tmp", b"c", 0),
        item("collision", b"c"),
    ]
    add(sweep_case("collision-", "collision-ccc.bin", other))
    add(sweep_case("collision-", "collision-ccc.bin", other + [item("collision-aaa.bin", b""), item("collision-aaa.1.tmp", b"", 0)]))
    add(sweep_case("objects-", "objects-aaa.bin", other))
    add(sweep_case("sea-", "", other))
    add(sweep_case("collision", "collision-ccc.bin", other + [item("collision-aaa.bin", b"")]))  # no dash: matches `collision2-` and `collision_` too
    add(sweep_case("collisio", "collision-ccc.bin", other + [item("collision-aaa.bin", b"")]))
    add(sweep_case("co", "", other + [item("collision-aaa.bin", b"")]))

    # .tmp boundaries
    ages = [0, 1, STALE_MS - 2, STALE_MS - 1, STALE_MS, STALE_MS + 1, STALE_MS + 2, 2 * STALE_MS, 86_400_000, 10**12, NOW, NOW + 1, -1, -2, -1000, -STALE_MS, -STALE_MS - 1, -(10**12)]
    for age in ages:
        add(sweep_case("collision-", "collision-ccc.bin", [item("collision-aaa.1.tmp", b"half", NOW - age)]))
        add(sweep_case("collision-", "collision-ccc.bin", [item("collision-aaa.1.tmp", b"half", NOW - age), item("collision-ccc.bin", b"keep"), item("objects-aaa.1.tmp", b"theirs", NOW - age)]))
    add(sweep_case("collision-", "collision-ccc.bin", [
        item("collision-t0.tmp", b"", NOW),
        item("collision-t1.tmp", b"", NOW - (STALE_MS - 1)),
        item("collision-t2.tmp", b"", NOW - STALE_MS),
        item("collision-t3.tmp", b"", NOW - (STALE_MS + 1)),
        item("collision-t4.tmp", b"", NOW + 1),
        item("collision-t5.tmp", b"", NOW + 2 * STALE_MS),
        item("collision-t6.tmp", b"", 0),
    ]))
    # the current name is a .tmp: .tmp files are judged by age only
    add(sweep_case("collision-", "collision-t3.tmp", [item("collision-t3.tmp", b"", NOW - 2 * STALE_MS), item("collision-t4.tmp", b"", NOW)]))
    # a temp file without a planted mtime has the real clock's time
    add(sweep_case("collision-", "collision-ccc.bin", [item("collision-t.1.tmp", b"fresh")], NOW))
    add(sweep_case("collision-", "collision-ccc.bin", [item("collision-t.1.tmp", b"fresh")], FAR_NOW))
    add(sweep_case("collision-", "collision-ccc.bin", [item("collision-t.1.tmp")], NOW))
    add(sweep_case("collision-", "collision-ccc.bin", [item("collision-t.1.tmp")], FAR_NOW))
    # wrapping subtraction
    for now in (LONG_MAX, LONG_MIN, LONG_MAX - 1, LONG_MIN + 1, 0, -1, STALE_MS, STALE_MS + 1, STALE_MS + 2):
        for mtime in (0, 1, -1, NOW):
            add(sweep_case("collision-", "collision-ccc.bin", [item("collision-w.1.tmp", b"", mtime)], now))

    # not .bin and not .tmp
    odd = [
        item("collision-aaa.txt", b"t"),
        item("collision-aaa.bin.bak", b"b"),
        item("collision-aaa.BIN", b"B"),
        item("collision-aaa.TMP", b"T", 0),
        item("collision-aaa", b"n"),
        item("collision-aaa.bin.1", b"1"),
        item("collision-aaa.tmp.1", b"2", 0),
        item("collision-", b"p"),
        item("collision-xbin", b"x"),
        item("collision-x.tmpx", b"y", 0),
        item("collision-x.bi", b"z"),
        item("collision-x.tm", b"z", 0),
        item("readme.txt", b"r"),
        item("collision-a.bin.tmp", b"", 0),
        item("collision-b.bin.tmp", b"", NOW),
        item("collision-c.tmp.bin", b"", NOW),
        item("collision-.bin", b""),
        item("collision-.tmp", b"", 0),
        item("collision-.tmp", b"", NOW),
    ]
    add(sweep_case("collision-", "collision-ccc.bin", odd))
    add(sweep_case("collision-", "collision-.bin", odd))
    add(sweep_case("collision-", "collision-c.tmp.bin", odd))
    for k in range(0, len(odd), 5):
        add(sweep_case("collision-", "", odd[k:k + 5]))

    # empty prefix matches every name
    mixed = [
        item("aaa-1.bin", b""),
        item("bbb-1.bin", b""),
        item("bbb-2.bin", b""),
        item("ccc-1.1.tmp", b"", 0),
        item("ccc-2.1.tmp", b"", NOW),
        item("notes.txt", b"n"),
        item("data", b"d"),
    ]
    add(sweep_case("", "bbb-2.bin", mixed))
    add(sweep_case("", "", mixed))
    add(sweep_case("", "notes.txt", mixed, FAR_NOW))
    add(sweep_case("-", "bbb-2.bin", mixed))
    add(sweep_case("bbb-", "bbb-2.bin", mixed))
    add(sweep_case("bbb", "bbb-2.bin", mixed))
    add(sweep_case("bbb-2.bin", "bbb-2.bin", mixed))
    add(sweep_case("bbb-2.bi", "bbb-2.bin", mixed))
    add(sweep_case("bbb-2.bin", "", mixed))

    # planted JSON spellings
    add(sweep_case("collision-", "collision-ccc.bin", None, planted_text='[{"name":"coll\\u0069sion-aaa.bin","bodyBase64":null,"mtimeMillis":null}]'))
    add(sweep_case("collision-", "collision-ccc.bin", None, planted_text='[{"mtimeMillis":0,"name":"collision-aaa.1.tmp","extra":{"a":[1,2,{"b":null}],"c":true,"d":-1.5e3}}]'))
    add(sweep_case("collision-", "collision-ccc.bin", None, planted_text='[{"name":"collision-aaa.bin","name":"collision-bbb.bin"}]'))
    add(sweep_case("collision-", "collision-ccc.bin", None, planted_text='[{"name":"collision-aaa.bin"},{"name":"collision-aaa.bin"}]'))
    add(sweep_case("collision-", "collision-ccc.bin", None, planted_text='[{"name":"collision-aaa.1.tmp","mtimeMillis":1699996399999.5}]', now=NOW))
    add(sweep_case("collision-", "collision-ccc.bin", None, planted_text='[{"name":"collision-aaa.1.tmp","mtimeMillis":1.6999964e12}]', now=NOW))
    add(sweep_case("collision-", "collision-ccc.bin", None, planted_text='[{"name":"collision-aaa.1.tmp","mtimeMillis":-0}]', now=3_600_000))
    add(sweep_case("collision-", "collision-ccc.bin", None, planted_text='[{"name":"collision-aaa.1.tmp","bodyBase64":"AAAA","mtimeMillis":0}]', now=3_600_001))

    # invalid inputs
    for bad in ("a/b", "a\\b", "..", "a..b", "/", "\\", "collision-/", "../collision-", "x\\y"):
        add(sweep_case(bad, "collision-ccc.bin", []))
        add(sweep_case("collision-", bad, []))
        add(sweep_case(bad, bad, []))
    bad_planted = [
        "", " ", "nope", "[1,2", "[1,2,]", "[,]", "{}", '{"name":"collision-a.bin"}', "null", "true", "5", '"str"', "[null]", "[1]", '["a"]', "[[]]",
        "[{}]", '[{"name":""}]', '[{"name":"a/b"}]', '[{"name":"a\\\\b"}]', '[{"name":"a..b"}]', '[{"name":5}]', '[{"name":null}]',
        '[{"name":"collision-a.bin","bodyBase64":"!!"}]', '[{"name":"collision-a.bin","bodyBase64":5}]', '[{"name":"collision-a.bin","bodyBase64":"A"}]',
        '[{"name":"collision-a.bin","mtimeMillis":"5"}]', '[{"name":"collision-a.bin","mtimeMillis":false}]', "[01]", "[1.]", "[{\"name\":\"collision-a.bin\"},]",
        '[{"name":"collision-a.bin\\u12"}]', "\ufeff[]", "[] []", "[]]",
    ]
    for text in bad_planted:
        add(sweep_case("collision-", "collision-ccc.bin", None, planted_text=text))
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


def main() -> None:
    self_check()
    repo_root = Path(__file__).resolve().parents[3]
    out_path = repo_root / "rust" / "inputs" / "shared-map-file.jsonl"
    out_path.parent.mkdir(parents=True, exist_ok=True)

    cases = dedupe(
        key_cases(random.Random(20261213))
        + open_cases(random.Random(20261214))
        + sweep_cases(random.Random(20261215))
    )
    with out_path.open("w", encoding="utf-8", newline="\n") as fh:
        for fn, args in cases:
            fh.write(json.dumps({"fn": fn, "args": args}, separators=(",", ":")) + "\n")
    counts = {name: sum(1 for fn, _ in cases if fn == name) for name in ("keyFromBytes", "openInfo", "sweep")}
    print(f"Wrote {len(cases)} cases to {out_path}: {counts}")


if __name__ == "__main__":
    main()

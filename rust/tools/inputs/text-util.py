#!/usr/bin/env python3
"""Inputs for the Phase 7 TextUtil codec seam.

Deterministic (seed 42). Decode corpora cover every cp1252 byte, UTF-8
valid/truncated/overlong/invalid sequences and mid-sequence windows;
encode corpora cover ASCII, the cp1252 extension chars and boundary
code units. Window edges (negative length, offset past the array, end
past the string) exercise the originals' exception points. Lone
surrogates and huge allocations stay out of the gate inputs (they
cannot cross the JSON wire / would OOM the recorder) and are covered
by the facade differential instead. Inputs only: outputs are recorded
from the Java originals by rust-anything record into
rust/text-util-rs/cases.jsonl.
"""

import json
import random
import sys


def main(out_path):
    rng = random.Random(42)
    cases = []

    def dec(fn, bs, off, ln):
        # JSON numbers must fit Java byte (-128..127) for the recorder;
        # bytes >= 128 travel as their negative signed value.
        signed = [b - 256 if b >= 128 else b for b in bs]
        cases.append({"fn": fn, "args": [signed, off, ln]})

    all_bytes = list(range(256))
    for bs, off, ln in [
        (all_bytes, 0, 256), (all_bytes, 0, 0), (all_bytes, 128, 32),
        (all_bytes, 255, 1), ([0, 65, 0, 0, 66], 0, 5), ([], 0, 0),
        ([65, 66, 67], 0, -1), ([65, 66, 67], 0, -5), ([65, 66, 67], 3, 1),
        ([65, 66, 67], -1, 2), ([65, 66, 67], 1, 5), ([65], 2147483647, 1),
        ([65], 0, 1000),
    ]:
        dec("decodeCp1252", bs, off, ln)
    for b in range(256):
        dec("decodeCp1252", [b], 0, 1)
    for _ in range(120):
        n = rng.randint(0, 40)
        bs = [rng.randint(0, 255) for _ in range(n)]
        off = rng.randint(0, n) if n else 0
        ln = rng.randint(0, n - off) if n > off else 0
        dec("decodeCp1252", bs, off, ln)

    utf8_corpus = [
        b"hello", "é".encode(), "€".encode(), "😀".encode(),
        b"\xc0\x80", b"\xc1\xbf", b"\xc2\x80", b"\xdf\xbf",
        b"\xe0\x80\x80", b"\xe0\xa0\x80", b"\xef\xbf\xbf",
        b"\xf0\x80\x80\x80", b"\xf0\x9f\x98\x80", b"\xf4\x8f\xbf\xbf",
        b"\xf5\x80\x80\x80", b"\x80", b"\xbf\x80", b"\xff", b"\xfe",
        b"\xc3", b"\xe2\x82", b"\xf0\x9f\x98", b"\xc3\x28", b"\xe2\x28\xa1",
        b"a\xc3\xa9b\xe2\x82\xacc\xf0\x9f\x98\x80d", b"\xed\xa0\x80",
    ]
    for bs in utf8_corpus:
        dec("decodeUtf8", list(bs), 0, len(bs))
        if len(bs) > 2:
            dec("decodeUtf8", list(bs), 1, len(bs) - 1)
            dec("decodeUtf8", list(bs), 0, len(bs) - 1)
    dec("decodeUtf8", [], 0, 0)
    dec("decodeUtf8", [65], 0, -2)
    dec("decodeUtf8", [65, 66], 5, 1)
    dec("decodeUtf8", [65, 66], -1, 1)
    for _ in range(150):
        n = rng.randint(0, 40)
        bs = [rng.randint(0, 255) for _ in range(n)]
        off = rng.randint(0, n) if n else 0
        ln = rng.randint(0, n - off) if n > off else 0
        dec("decodeUtf8", bs, off, ln)

    ext_chars = "".join(chr(c) for c in [
        0x20AC, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6,
        0x2030, 0x0160, 0x2039, 0x0152, 0x017D, 0x2018, 0x2019, 0x201C,
        0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A,
        0x0153, 0x017E, 0x0178,
    ])
    enc_strings = [
        "hello", "", ext_chars, "\x00\x01\x7f\x80\x9f\xa0\xffĀ",
        "€‚ƒ„…†‡ˆ‰Š‹ŒŽ''\"\"•–—˜™š›œžŸ",
        "é€😀\u07ff\u0800\uffff",
    ]
    for s in enc_strings:
        cases.append({"fn": "encodeCp1252", "args": [s, 0, len(s)]})
        cases.append({"fn": "encodeUtf8", "args": [s]})
        if len(s) > 2:
            cases.append({"fn": "encodeCp1252", "args": [s, 1, len(s) - 1]})
        cases.append({"fn": "encodeCp1252", "args": [s, 0, len(s) + 3]})
        cases.append({"fn": "encodeCp1252", "args": [s, -1, len(s)]})
        cases.append({"fn": "encodeCp1252", "args": [s, 2, 1]})
    for _ in range(80):
        n = rng.randint(0, 30)
        s = "".join(chr(rng.choice([rng.randint(0, 0x2FFF), rng.randint(0, 127)])) for _ in range(n))
        cases.append({"fn": "encodeCp1252", "args": [s, 0, len(s)]})
        cases.append({"fn": "encodeUtf8", "args": [s]})
    cases.append({"fn": "encodeCp1252", "args": ["x", 0, 2000000]})

    # Extra seeded families (seed 43, appended after the seed-42
    # stream): restoring the coverage the first recording's temp
    # input file carried. No lone surrogates (they cannot cross the
    # JSON wire into the Rust port) and no huge allocations.
    rng2 = random.Random(43)
    for _ in range(120):
        n = rng2.randint(0, 40)
        bs = [rng2.randint(0, 255) for _ in range(n)]
        off = rng2.randint(0, n) if n else 0
        ln = rng2.randint(0, n - off) if n > off else 0
        dec("decodeCp1252", bs, off, ln)
    for _ in range(120):
        n = rng2.randint(0, 40)
        bs = [rng2.randint(0, 255) for _ in range(n)]
        off = rng2.randint(0, n) if n else 0
        ln = rng2.randint(0, n - off) if n > off else 0
        dec("decodeUtf8", bs, off, ln)

    def rand_str(max_unit):
        n = rng2.randint(0, 30)
        chars = []
        for _ in range(n):
            u = rng2.randint(0, max_unit)
            while 0xD800 <= u <= 0xDFFF:  # lone surrogates stay out
                u = rng2.randint(0, max_unit)
            chars.append(chr(u))
        return "".join(chars)

    for _ in range(200):
        s = rand_str(0x2FFF)
        cases.append({"fn": "encodeCp1252", "args": [s, 0, len(s)]})
    for _ in range(220):
        s = rand_str(0x10FFFF)
        cases.append({"fn": "encodeUtf8", "args": [s]})
    # The recorder deduplicates; emit each distinct input once, in order.
    seen = set()
    unique = []
    for case in cases:
        key = json.dumps(case, separators=(",", ":"), ensure_ascii=True)
        if key not in seen:
            seen.add(key)
            unique.append(case)
    cases = unique

    with open(out_path, "w", encoding="utf-8") as fh:
        for case in cases:
            fh.write(json.dumps(case, separators=(",", ":"), ensure_ascii=True) + "\n")
    print(f"text-util: wrote {len(cases)} inputs to {out_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1] if len(sys.argv) > 1 else "rust/inputs/text-util.jsonl"))

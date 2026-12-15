#!/usr/bin/env python3
"""Inputs for the Phase 7 VarInt seam.

Deterministic (seed 42). Encode/size values at every LEB128 boundary
(0, 127/128, 255/256, 16383/16384, 2^21/2^28/2^31-1 edges, -1, MIN/MAX);
decode inputs are the canonical unsigned encodings of those values plus
truncated prefixes, the empty input, non-canonical overlong forms the
original accepts, and 10/11-byte forms around the shift-64 throw.
Inputs only: outputs (and thrown errors) are recorded from the Java
originals by rust-anything record into rust/varint-rs/cases.jsonl.
"""

import json
import random
import sys

I32_MIN = -2147483648
I64_MIN = -9223372036854775808
I64_MAX = 9223372036854775807


def leb128_u(v):
    out = []
    v &= (1 << 64) - 1
    while True:
        if v & ~0x7F == 0:
            out.append(v)
            return out
        out.append((v & 0x7F) | 0x80)
        v >>= 7


def main(out_path):
    rng = random.Random(42)
    cases = []
    int_vals = [0, 1, 127, 128, 255, 256, 16383, 16384, 2097151, 2097152,
                268435455, 268435456, 2147483647, -1, -128, I32_MIN, I32_MIN + 1]
    long_vals = int_vals + [4294967295, 4294967296, 34359738367, 34359738368,
                            9223372036854775807, I64_MIN, I64_MIN + 1, -2, -9223372036854775807]
    for v in int_vals:
        cases.append({"fn": "encodeInt", "args": [v]})
        cases.append({"fn": "varIntSize", "args": [v]})
    for v in long_vals:
        cases.append({"fn": "encodeLong", "args": [v]})
        cases.append({"fn": "varLongSize", "args": [v]})
    for _ in range(250):
        cases.append({"fn": "encodeInt", "args": [rng.randint(I32_MIN, 2147483647)]})
        cases.append({"fn": "encodeLong", "args": [rng.randint(I64_MIN, I64_MAX)]})
        cases.append({"fn": "varIntSize", "args": [rng.randint(I32_MIN, 2147483647)]})
        cases.append({"fn": "varLongSize", "args": [rng.randint(I64_MIN, I64_MAX)]})
    # decode: canonical forms (ints zero-extended to 32 bits as writeVarInt does)
    decodings = []
    for v in int_vals:
        decodings.append(leb128_u(v & 0xFFFFFFFF))
    for v in long_vals:
        decodings.append(leb128_u(v))
    for bs in decodings:
        cases.append({"fn": "decodeLong", "args": [bs]})
        cases.append({"fn": "decodeInt", "args": [bs]})
        # every proper prefix is a truncation case (EOFException path)
        for cut in range(len(bs)):
            cases.append({"fn": "decodeLong", "args": [bs[:cut]]})
    cases.append({"fn": "decodeLong", "args": [[]]})
    cases.append({"fn": "decodeInt", "args": [[]]})
    # overlong-but-accepted forms: value 0 and 1 padded with continuations
    cases.append({"fn": "decodeLong", "args": [[128, 0]]})
    cases.append({"fn": "decodeLong", "args": [[129, 128, 128, 0]]})
    cases.append({"fn": "decodeLong", "args": [[128] * 9 + [0]]})
    # 10-byte maximum forms and the shift-64 throw
    cases.append({"fn": "decodeLong", "args": [[255] * 9 + [127]]})
    cases.append({"fn": "decodeLong", "args": [[255] * 9 + [1]]})
    cases.append({"fn": "decodeLong", "args": [[255] * 10 + [1]]})
    cases.append({"fn": "decodeLong", "args": [[128] * 10 + [0]]})
    cases.append({"fn": "decodeLong", "args": [[255, 255]]})
    with open(out_path, "w", encoding="utf-8") as fh:
        for case in cases:
            fh.write(json.dumps(case, separators=(",", ":")) + "\n")
    print(f"varint: wrote {len(cases)} inputs to {out_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1] if len(sys.argv) > 1 else "rust/inputs/varint.jsonl"))

#!/usr/bin/env python3
"""Inputs for the Phase 7 VarInt seam.

Deterministic (seed 42). Only recordable exports are emitted: the
stream exports (encodeInt/encodeLong/decodeInt/decodeLong) are
refused by the bridge scanner (DataInputStream/DataOutputStream
transitively) and are covered by the facade differential instead;
their scalar steps (encodeByte/encodeNext/decodeStep) are recorded
here. Values sit at every LEB128 boundary (0, 127/128, 255/256,
16383/16384, 2^21/2^28/2^31-1, 2^42/2^49/2^56 and neighbours, -1,
MIN/MAX), plus seeded randoms. decodeStep cases replay the
readVarLong loop step by step over canonical encodings.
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


def signed_byte(b):
    return b - 256 if b >= 128 else b


def main(out_path):
    rng = random.Random(42)
    cases = []
    int_vals = [0, 1, 127, 128, 255, 256, 16383, 16384, 2097151, 2097152,
                268435455, 268435456, 2147483647, -1, -128, I32_MIN, I32_MIN + 1]
    long_vals = int_vals + [4294967295, 4294967296, 34359738367, 34359738368,
                            (1 << 42) - 1, 1 << 42, (1 << 49) - 1, 1 << 49,
                            (1 << 56) - 1, 1 << 56,
                            9223372036854775807, I64_MIN, I64_MIN + 1, -2,
                            -9223372036854775807]
    for v in int_vals:
        cases.append({"fn": "varIntSize", "args": [v]})
    for v in long_vals:
        cases.append({"fn": "varLongSize", "args": [v]})
        cases.append({"fn": "encodeByte", "args": [v]})
        cases.append({"fn": "encodeNext", "args": [v]})
    for _ in range(250):
        cases.append({"fn": "varIntSize", "args": [rng.randint(I32_MIN, 2147483647)]})
        cases.append({"fn": "varLongSize", "args": [rng.randint(I64_MIN, I64_MAX)]})
        cases.append({"fn": "encodeByte", "args": [rng.randint(I64_MIN, I64_MAX)]})
        cases.append({"fn": "encodeNext", "args": [rng.randint(I64_MIN, I64_MAX)]})
    # decodeStep: replay readVarLong over canonical encodings, one
    # recorded step per byte, plus seeded random steps.
    for v in long_vals:
        result = 0
        shift = 0
        for b in leb128_u(v):
            cases.append({"fn": "decodeStep", "args": [result, shift, signed_byte(b)]})
            result |= (b & 0x7F) << shift
            shift += 7
    for _ in range(200):
        cases.append({"fn": "decodeStep", "args": [
            rng.randint(I64_MIN, I64_MAX),
            rng.choice([0, 7, 14, 21, 28, 35, 42, 49, 56, 63]),
            rng.randint(-128, 127)]})
    # The recorder deduplicates; emit each distinct input once, in order.
    seen = set()
    unique = []
    for case in cases:
        key = json.dumps(case, separators=(",", ":"))
        if key not in seen:
            seen.add(key)
            unique.append(case)
    cases = unique
    with open(out_path, "w", encoding="utf-8") as fh:
        for case in cases:
            fh.write(json.dumps(case, separators=(",", ":")) + "\n")
    print(f"varint: wrote {len(cases)} inputs to {out_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1] if len(sys.argv) > 1 else "rust/inputs/varint.jsonl"))

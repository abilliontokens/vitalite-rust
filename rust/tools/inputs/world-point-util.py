#!/usr/bin/env python3
"""Inputs for the Phase 7 WorldPointUtil packing seam.

Deterministic (seed 42). Boundary packing values (x 0/16383, y 0/32767,
plane 0-3 and out-of-range planes), full-range compressed ints, and offset
extremes for dx/dy/dxy. Inputs only: outputs are recorded from the Java
originals by rust-anything record into rust/world-point-util-rs/cases.jsonl.
"""

import json
import random
import sys

I32_MIN = -2147483648
I32_MAX = 2147483647
EDGE = [I32_MIN, I32_MAX, 0, 1, -1, 16383, 16384, 32767, 32768, -16384, 7, 8, 3, 4]


def full(rng):
    return rng.randint(I32_MIN, I32_MAX)


def main(out_path):
    rng = random.Random(42)
    cases = []
    # compress: boundary triples plus random full-range triples
    for x in [0, 1, 16383, 16384, -1, I32_MIN, I32_MAX]:
        for y in [0, 1, 32767, 32768, -1, I32_MIN, I32_MAX]:
            for z in [0, 1, 2, 3, 4, 7, 8, -1, I32_MIN, I32_MAX]:
                cases.append({"fn": "compress", "args": [x, y, z]})
    for _ in range(400):
        cases.append({"fn": "compress", "args": [full(rng), full(rng), full(rng)]})
    # single-int exports over edges and randoms
    # Only recordable exports: fromCompressed/fromJagexCoord return
    # WorldPoint, which the bridge scanner refuses; their scalar
    # steps (the getters above and jagexX/jagexY/jagexPlane, the
    # fromJagexCoord extractions) are recorded instead.
    singles = EDGE + [full(rng) for _ in range(300)]
    for fn in ["compressedX", "compressedY", "compressedPlane",
               "jagexX", "jagexY", "jagexPlane"]:
        for v in singles:
            cases.append({"fn": fn, "args": [v]})
    # dx/dy pairs and dxy triples
    for _ in range(300):
        cases.append({"fn": "dx", "args": [rng.choice(EDGE), rng.choice(EDGE)]})
        cases.append({"fn": "dy", "args": [rng.choice(EDGE), rng.choice(EDGE)]})
        cases.append({"fn": "dxy", "args": [rng.choice(EDGE), rng.choice(EDGE), rng.choice(EDGE)]})
        cases.append({"fn": "dx", "args": [full(rng), full(rng)]})
        cases.append({"fn": "dy", "args": [full(rng), full(rng)]})
        cases.append({"fn": "dxy", "args": [full(rng), full(rng), full(rng)]})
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
    print(f"world-point-util: wrote {len(cases)} inputs to {out_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1] if len(sys.argv) > 1 else "rust/inputs/world-point-util.jsonl"))

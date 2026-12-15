#!/usr/bin/env python3
"""Inputs for the Phase 7 Compass seam.

Deterministic (seed 42). Angle edges around the 2048 turn (0, 63/64/65,
1023/1024/1025, 2047/2048, negatives, MIN/MAX) plus seeded randoms in
angle range and full int range. Inputs only: outputs are recorded from
the Java originals by rust-anything record into rust/compass-rs/cases.jsonl.
"""

import json
import random
import sys

I32_MIN = -2147483648
I32_MAX = 2147483647
EDGE = [I32_MIN, I32_MAX, 0, 1, -1, 63, 64, 65, 127, 128, 511, 512, 1023, 1024, 1025,
        1536, 2047, 2048, -2048, -1024, 16, 15, 17]


def main(out_path):
    rng = random.Random(42)
    cases = []
    for fn in ["of", "bearingOf"]:
        for v in EDGE:
            cases.append({"fn": fn, "args": [v]})
        for _ in range(400):
            mode = rng.randrange(3)
            if mode == 0:
                v = rng.randint(-4096, 4096)
            elif mode == 1:
                v = rng.randint(-16, 32)
            else:
                v = rng.randint(I32_MIN, I32_MAX)
            cases.append({"fn": fn, "args": [v]})
    for a in EDGE:
        for b in EDGE:
            cases.append({"fn": "shortestArc", "args": [a, b]})
    for _ in range(600):
        mode = rng.randrange(3)
        if mode == 0:
            args = [rng.randint(-4096, 4096), rng.randint(-4096, 4096)]
        elif mode == 1:
            args = [rng.randint(0, 2047), rng.randint(0, 2047)]
        else:
            args = [rng.randint(I32_MIN, I32_MAX), rng.randint(I32_MIN, I32_MAX)]
        cases.append({"fn": "shortestArc", "args": args})
    with open(out_path, "w", encoding="utf-8") as fh:
        for case in cases:
            fh.write(json.dumps(case, separators=(",", ":")) + "\n")
    print(f"compass: wrote {len(cases)} inputs to {out_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1] if len(sys.argv) > 1 else "rust/inputs/compass.jsonl"))

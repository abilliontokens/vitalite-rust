#!/usr/bin/env python3
"""Inputs for the Phase 7 Distance seam: {"fn":..., "args":[x1,y1,x2,y2]}.

Deterministic (seed 42). Edge values (MIN/MAX, zero, negatives) are crossed
against each other and against small deltas; the rest is seeded random ints
in three ranges (tiny, coordinate-sized, full int range). Inputs only:
outputs are recorded from the Java originals by the recorder and stored
in rust/bytecode/distance-replay/cases.jsonl.
"""

import json
import random
import sys

FNS = ["euclidean", "manhattan", "chebyshev", "diagonal", "euclideanSquared"]
EDGE = [
    -2147483648, -2147483647, -1073741824, -65536, -46341, -46340, -2, -1,
    0, 1, 2, 46340, 46341, 65536, 1073741824, 2147483646, 2147483647,
]


def main(out_path):
    rng = random.Random(42)
    cases = []
    for fn in FNS:
        # every edge value against every edge value on the x axis, and a
        # diagonal sweep, so MIN/MAX wrap paths are all exercised
        for a in EDGE:
            for b in EDGE:
                cases.append({"fn": fn, "args": [0, 0, a, b]})
                cases.append({"fn": fn, "args": [a, b, 0, 0]})
        for v in EDGE:
            neg = ((-v + 2147483648) % 4294967296) - 2147483648
            cases.append({"fn": fn, "args": [v, v, neg, neg]})
            cases.append({"fn": fn, "args": [v, 0, v, 1]})
        for _ in range(300):
            mode = rng.randrange(3)
            if mode == 0:
                args = [rng.randint(-10, 10) for _ in range(4)]
            elif mode == 1:
                args = [rng.randint(-20000, 40000) for _ in range(4)]
            else:
                args = [rng.randint(-2147483648, 2147483647) for _ in range(4)]
            cases.append({"fn": fn, "args": args})
    # Extra seeded family (seed 43, appended after the seed-42 stream so
    # the original draws above are unchanged): edge-vs-edge crosses and
    # full-range randoms, restoring the coverage the first recording's
    # temp input file carried.
    rng2 = random.Random(43)
    for fn in FNS:
        for _ in range(160):
            mode = rng2.randrange(4)
            if mode == 0:
                args = [rng2.choice(EDGE) for _ in range(4)]
            elif mode == 1:
                args = [rng2.randint(-10, 10) for _ in range(4)]
            elif mode == 2:
                args = [rng2.randint(-20000, 40000) for _ in range(4)]
            else:
                args = [rng2.randint(-2147483648, 2147483647) for _ in range(4)]
            cases.append({"fn": fn, "args": args})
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
    print(f"distance: wrote {len(cases)} inputs to {out_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1] if len(sys.argv) > 1 else "rust/inputs/distance.jsonl"))

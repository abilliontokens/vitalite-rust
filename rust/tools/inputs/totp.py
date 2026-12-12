#!/usr/bin/env python3
"""Deterministic input generator for the `totp` unit (TotpSeam.codeAt)."""

from __future__ import annotations

import json
import random
from pathlib import Path

ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"


def main() -> None:
    repo_root = Path(__file__).resolve().parents[3]
    out_path = repo_root / "rust" / "inputs" / "totp.jsonl"
    out_path.parent.mkdir(parents=True, exist_ok=True)

    cases: list[tuple[str, int]] = [
        # RFC 6238 SHA-1 test vectors (20-byte ASCII "12345678901234567890")
        ("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 59 * 1000),
        ("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 1111111109 * 1000),
        ("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 1111111111 * 1000),
        ("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 1234567890 * 1000),
        ("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 2000000000 * 1000),
        ("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 20000000000 * 1000),
        # Lowercase secret
        ("gezdgnbvgy3tqojqgezdgnbvgy3tqojq", 59 * 1000),
        ("jbswy3dpehpk3pxp", 1700000000000),
        # Spaces, dashes, leading/trailing trim
        ("GEZD-GNBV GY3T-QOJQ GEZD-GNBV GY3T-QOJQ", 1234567890 * 1000),
        ("  JBSW-Y3DP EHPK-3PXP  ", 1700000000000),
        ("\tJBSWY3DP EHPK3PXP\n", 1700000030000),
        # '=' padding (various lengths)
        ("JBSWY3DPEHPK3PXP====", 1700000000000),
        ("MZXW6YTBOI======", 1234567890 * 1000),
        ("MZXW6===", 0),
        ("MY======", 30000),
        # Short secrets: 1 char -> 0 bytes (throws Empty key); 2 chars -> 1 byte (valid)
        ("A", 0),
        ("AA", 0),
        ("77", 1700000000000),
        # Boundary milliseconds around 30s interval
        ("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 0),
        ("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 29999),
        ("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 30000),
        ("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 59999),
        ("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 60000),
        # Negative timestamps (Java signed division toward zero)
        ("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", -1),
        ("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", -999),
        ("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", -1000),
        ("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", -29999),
        ("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", -30000),
        ("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", -30001),
        ("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", -60000),
        ("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", -1234567890000),
        # Long secret (> 64 bytes decoded, exercises HMAC key hashing branch)
        ("GEZDGNBVGY3TQOJQ" * 8, 1234567890 * 1000),
        # Error cases: empty & whitespace/punctuation only (Empty key)
        ("", 1234567890 * 1000),
        ("   ", 1234567890 * 1000),
        ("---", 1234567890 * 1000),
        ("====", 1234567890 * 1000),
        # Error cases: illegal Base32 characters
        ("INVALID!189", 1234567890 * 1000),
        ("GEZD=GNBV", 1234567890 * 1000),
        ("0189", 0),
        ("JBSWY3DP_EHPK3PXP", 0),
        # JDK 11 Locale.US uppercase mappings & Unicode 18 drift case (U+1DF95)
        ("AA\u017fAA", 0),
        ("AA\u0131AA", 0),
        ("AA\u00dfAA", 0),
        ("AA\ufb00\ufb01\ufb02\ufb03\ufb04\ufb05\ufb06", 0),
        ("AA\U0001DF95AA", 0),
        ("\U0001DF95\U0001DF95", 0),
        # HMAC-SHA1 64-byte / 65-byte key-hashing boundary (103 vs 104 Base32 chars)
        ("A" * 102, 1234567890 * 1000),
        ("A" * 103, 1234567890 * 1000),
        ("A" * 104, 1234567890 * 1000),
        ("GEZDGNBV" * 13, 1234567890 * 1000),
    ]
    rng = random.Random(20261212)
    for _ in range(450):
        length = rng.choice([2, 4, 8, 13, 16, 20, 26, 32, 52, 110])
        sec = "".join(rng.choice(ALPHABET) for _ in range(length))
        if rng.random() < 0.3:
            sec = sec.lower()
        if rng.random() < 0.3:
            sec = "-".join(sec[i : i + 4] for i in range(0, len(sec), 4))
        ts = rng.randint(-10_000_000_000, 4_000_000_000_000)
        cases.append((sec, ts))

    with out_path.open("w", encoding="utf-8", newline="\n") as fh:
        for secret, now_ms in cases:
            row = {"fn": "codeAt", "args": [secret, now_ms]}
            fh.write(json.dumps(row) + "\n")

    print(f"Wrote {len(cases)} cases to {out_path}")


if __name__ == "__main__":
    main()

#!/usr/bin/env python3
"""Deterministic input generator for the `rapids` unit (RapidsSeam).

Writes rust/inputs/rapids.jsonl, one `{"fn": ..., "args": [...]}` per line, for the six seam exports
`parseTsv(content)`, `parseTsvUtf8(tsv)`, `lookup(flatPatches, queryXY)`, `entered(flatPatches, queryPairsXY)`,
`enteredPacked(hereBefore)` and `boostNext(stacks, clock, entered)`. Run it before `record`.

parseTsv      the real rapids-242.tsv verbatim and cut up (heads, tails, slices, every other line, reversed, shuffled,
              doubled; LF, CR and CRLF endings; a bad line at several places), then hand cases: blank lines of every Java
              whitespace character and the look-alikes that are not (NBSP, U+2007, U+202F, BOM, NEL, ZWSP, ...), the
              verdict on every BMP control, format and separator character and on a seeded sample, comments at column 0
              and indented, trailing tabs (four fields and a tab is an AIOOBE: String.split drops the empty field), fewer
              and more than five fields, which of two bad fields is reported, signs, spaces, Integer.MIN_VALUE and
              MAX_VALUE and what overflows them, the decimal digits of every script (Integer.parseInt takes them) and
              every other BMP character with a numeric value (it does not), non-BMP text, NUL, long lines and seeded
              random files
parseTsvUtf8  the same files as bytes, and what is not UTF-8: every byte alone, every lead byte with every second byte,
              three and four byte forms with the bytes that make them short, overlong, surrogate or out of range, each of
              them at the end of the input and before a line break, and seeded random bytes
lookup        patches from one tile to the 96 of the real file (tiers as stacks), overlapping in both orders, at negative
              coordinates, where x << 32 | y & 0xFFFFFFFF must not mix a negative y into x, and wrapping at
              Integer.MAX_VALUE; every tile of a patch and the tiles around it; patches Rapids.Patch refuses (each
              bad size and stacks, which of two is reported), flat arrays of the wrong length and patches that cover
              more tiles than the seam builds
entered       the same layouts asked about moves: from nothing into a patch, out of one, along one, from one into
              another (and into one of the same stacks), through overlaps, and seeded moves
enteredPacked patch numbers and stacks as ints, whatever the ints are: the 0..63 square, the negative and the extremes
boostNext     the whole domain, stacks 0..15 x clock 0..14 x entered 0..4 (1,200), entered of every size and sign, and the
              stacks and clocks the boost refuses
"""

from __future__ import annotations

import json
import random
import unicodedata
from pathlib import Path

SEED = 20261213
REPO = Path(__file__).resolve().parents[3]
TSV = REPO / "api/src/main/resources/com/tonic/services/pathfinder/rapids-242.tsv"
OUT = REPO / "rust/inputs/rapids.jsonl"

INT_MIN = -(2**31)
INT_MAX = 2**31 - 1

Case = tuple[str, list]

VALID = "1\t2\t3\t4\t5"
BOM = "\ufeff"


def wrap32(value: int) -> int:
    return (value + 2**31) % 2**32 - 2**31


def signed(data: bytes) -> list[int]:
    return [b - 256 if b > 127 else b for b in data]


def tsv(*rows, end: str = "\n") -> str:
    return "".join("\t".join(str(v) for v in row) + end for row in rows)


def chars(cps) -> list[str]:
    return [chr(c) for c in cps if not 0xD800 <= c <= 0xDFFF]


# ───────────────────────────── the real file ─────────────────────────────


def real_bytes() -> bytes:
    return TSV.read_bytes()


def real_text() -> str:
    return real_bytes().decode("utf-8")


def real_patches() -> list[tuple[int, int, int, int, int]]:
    out = []
    for line in real_text().splitlines():
        if line and not line.startswith("#"):
            x, y, sx, sy, tier = (int(f) for f in line.split("\t"))
            out.append((x, y, sx, sy, tier))
    return out


# ───────────────────────────── parseTsv ─────────────────────────────

# Every character Character.isWhitespace takes except the two line ends (which end the line instead).
JAVA_WS = [0x09, 0x0B, 0x0C, 0x1C, 0x1D, 0x1E, 0x1F, 0x20, 0x1680, *range(0x2000, 0x2007), *range(0x2008, 0x200B),
           0x2028, 0x2029, 0x205F, 0x3000]
# Characters that look like whitespace or nothing and that Java does not call whitespace.
NOT_WS = [0x00, 0x01, 0x08, 0x0E, 0x1B, 0x7F, 0x85, 0x9F, 0xA0, 0xAD, 0x034F, 0x061C, 0x115F, 0x1160, 0x17B4, 0x17B5,
          0x180E, 0x200B, 0x200C, 0x200D, 0x200E, 0x200F, 0x2007, 0x202A, 0x202F, 0x2060, 0x2061, 0x2064, 0x2065, 0x2066,
          0x206F, 0x2800, 0x3164, 0xFEFF, 0xFFA0, 0xFFF9, 0xFFFC, 0xFFFE, 0xFFFF, 0xE000]


def probe_chars(rng: random.Random) -> list[str]:
    """The characters whose blankness is asked: every BMP control, format and separator character, the lists above
    and a seeded sample of the rest."""
    wanted = {c for c in range(0x10000)
              if not 0xD800 <= c <= 0xDFFF and c not in (0x0A, 0x0D)
              and unicodedata.category(chr(c)) in ("Cc", "Cf", "Zs", "Zl", "Zp")}
    wanted.update(JAVA_WS)
    wanted.update(NOT_WS)
    rest = [c for c in range(0x10000) if not 0xD800 <= c <= 0xDFFF and c not in wanted and c not in (0x0A, 0x0D)]
    wanted.update(rng.sample(rest, 300))
    return chars(sorted(wanted))


def decimal_runs() -> list[int]:
    """The first code point of each run of ten decimal digits (category Nd) in the BMP."""
    nd = [c for c in range(0x10000) if not 0xD800 <= c <= 0xDFFF and unicodedata.category(chr(c)) == "Nd"]
    starts = [c for c in nd if c - 1 not in nd]
    assert all(c + i in nd for c in starts for i in range(10))
    return starts


INT_FIELDS = [
    "0", "-0", "+0", "5", "+5", "-5", "00012", "-00012", "+00012", "+", "-", "++5", "+-5", "-+5", "--5", "5-", "5+",
    "", " ", " 5", "5 ", " 5 ", "\t5", "5\u00a0", "\u00a05", "5\u2003", "\u20035", "5\u2007", "\ufeff5", "1_000", "1,000",
    "1.0", ".5", "5.", "1e2", "0x1F", "0b1", "NaN", "abc", "5a", "a5", "\u0000", "5\u0000",
    "\u0665", "5\u0665", "\u06655", "\uff12", "\uff12\uff12", "-\uff12", "+\uff12", "\uff12-", "1\u0662\uff13",
    "2147483647", "+2147483647", "2147483648", "-2147483648", "-2147483649", "4294967295", "4294967296", "-4294967296",
    "99999999999999999999", "-99999999999999999999", "21474836470", "0000000000002147483647",
    "0" * 40 + "2147483648", "-" + "0" * 12 + "2147483648", "9" * 100, "1" + "0" * 50, "0" * 60, "-" + "0" * 60,
    "-\u0662\u0661\u0664\u0667\u0664\u0668\u0663\u0666\u0664\u0668", "\u0662\u0661\u0664\u0667\u0664\u0668\u0663\u0666\u0664\u0668",
    "\U0001f600", "1\U0001f600", "\U0001d7ce", "\U0001d7cf1",
]


def field_cases() -> list[str]:
    """Contents with one odd field among valid ones, in each of the five places."""
    out = []
    for text in INT_FIELDS:
        for place in range(5):
            fields = ["1", "2", "3", "4", "5"]
            fields[place] = text
            out.append("\t".join(fields))
    return out


def count_cases() -> list[str]:
    """Contents by how many fields a line has, how many tabs end it, and which bad field comes first."""
    out = []
    for n in range(0, 9):
        for tabs in range(0, 5):
            out.append("\t".join(str(i + 1) for i in range(n)) + "\t" * tabs)
    out += ["1\t2\t3\t4\t5\tx", "1\t2\t3\t4\t5\tx\ty\tz", "1\t2\t3\t4\t5\t\t\t7", "1\t2\t3\t4\t\t5", "1\t2\t3\t\t4\t5",
            "1\t\t3\t4\t5", "\t2\t3\t4\t5", "\t\t\t\t", "\t1\t2\t3\t4\t5", "x", "x\t2", "x\t2\t3", "1\tx", "1\tx\t3\t4",
            "1\t2\tx", "1\t2\tx\t4", "1\t2\t3\tx", "1\t2\t3\tx\t5", "1\t2\t3\t4\tx", "x\ty\tz", "1\t2\t3\tx\ty",
            "1\t2\t3\t4\t5\n1\t2\t3\t4\n", "1\t2\t3\t4\t5\n1\t2\tx\n", "1\t2\t3\n1\t2\t3\t4\t5\n", "7"]
    return out


def separator_cases() -> list[str]:
    """Line ends (LF, CR, CRLF, and the ones that are not) and the first and last lines of a file."""
    a, b, c = "10\t20\t3\t4\t1", "-11\t21\t2\t2\t2", "12\t22\t1\t5\t3"
    out = []
    for end in ["\n", "\r\n", "\r", "\n\r", "\r\r\n", "\r\n\r\n", "\n\n", "\r\r", "\n\r\n", "\r\n\r"]:
        out += [a + end + b + end + c + end, a + end + b + end + c, end + a + end + b + end + c + end,
                a + end + end + b + end + end + c, end]
    mixed = [a, "\n", b, "\r\n", c, "\r", "# c", "\n", "", "\r", "\t", "\n", a]
    out.append("".join(mixed))
    for odd in ["\u2028", "\u2029", "\u0085", "\u000b", "\u000c", "\u001c", "\u001d", "\u001e", "\u001f"]:
        out += [a + odd + b, a + "\n" + odd + "\n" + b, odd + a, a + odd, a + "\n" + odd + b, "#" + odd + "x\n" + a]
    out += ["", "\n", "\r\n", "\r", " ", "\t", "  \t  \n", "# x", "#", a, a + "\n", "\n" + a, a + "\r", a + "\r\n"]
    return out


def comment_cases() -> list[str]:
    out = []
    for text in ["#", "# x", "##", "#\t1\t1\t1\t1", "#1\t2\t3\t4\t5", "#" + VALID, "# " + VALID, " #", " # x", " #" + VALID,
                 "\t# x", "\t#", "\u00a0#", "\u2003#", "\ufeff#", "\ufeff# x", "x#", "1#", "1\t2\t3\t4\t5#", "#\u2028x",
                 "#\U0001f600", "\U0001f600#", "#\u0000", "#" * 50, "# Rapids on the open sea\t1"]:
        out += [text, text + "\n" + VALID, VALID + "\n" + text + "\n" + VALID, VALID + "\n" + text]
    return out


def unicode_cases(rng: random.Random) -> list[str]:
    out = []
    for c in probe_chars(rng):
        out.append(VALID + "\n" + c + "\n")  # blank: skipped, else the line is an error
        out.append(VALID + "\n" + c + c + "\n" + VALID)
    for c in ["\u0020\u00a0", "\u00a0\u0020", "\u2003\u00a0\u2003", "\u2003\ufeff", "\t\u202f\t", "\u3000\u3000", " \u2028 "]:
        out.append(c + "\n" + VALID)
    # digits of every script
    for start in decimal_runs():
        run = "".join(chr(start + i) for i in range(10))
        out += [run + "\t1\t1\t1\t1", "-" + run + "\t1\t1\t1\t1", "+" + run + "\t1\t1\t1\t1", "1\t" + run[::-1] + "\t1\t1\t1",
                chr(start - 1) + "\t1\t1\t1\t1", "1\t1\t1\t1\t" + chr(start + 10), run[:3] + chr(start + 10) + "\t1\t1\t1\t1",
                "1\t1\t" + chr(start + 9) + "\t" + chr(start) + "\t" + run[4]]
    # every other BMP character that has a numeric value: none of them is a digit to Integer.parseInt
    digits = set()
    for s in decimal_runs():
        digits.update(range(s, s + 10))
    for c in range(0x10000):
        if 0xD800 <= c <= 0xDFFF or c in digits:
            continue
        if unicodedata.numeric(chr(c), None) is not None:
            out.append(chr(c) + "\t1\t1\t1\t1")
    out += ["1\u0662\uff13\t1\t1\t1\t1", "\u0663\u0663\u0663\u0663\u0663\u0663\u0663\u0663\u0663\u0663\u0663\t1\t1\t1\t1",
            "-\u0662\u0661\u0664\u0667\u0664\u0668\u0663\u0666\u0664\u0668\t1\t1\t1\t1"]
    # non-BMP text: surrogate pairs in a field, in a comment, in a blank-looking line, a non-BMP digit
    for text in ["\U0001f600", "1\U0001f600", "\U0001f600\t1\t1\t1\t1", "1\t1\t1\t1\t\U0001f600", "\U0001d7ce\t1\t1\t1\t1",
                 "\U0001d7ce\U0001d7cf", "\U00010000", "\U0010ffff", "#\U0001f600\n" + VALID, "\U000e0001\n" + VALID,
                 "\U0001d173\n" + VALID, "\U0001f600\U0001f600\U0001f600"]:
        out.append(text)
    out += ["\u0000", "\u0000\n" + VALID, "\u00001\t1\t1\t1\t1", "1\u0000\t1\t1\t1\t1", "1\t1\t1\t1\t\u0000"]
    return out


def long_cases(rng: random.Random) -> list[str]:
    lines = [tsv((rng.randint(0, 20000), rng.randint(0, 20000), rng.randint(1, 9), rng.randint(1, 9), rng.randint(1, 4)))
             for _ in range(2000)]
    return ["".join(lines), "\t".join(str(i) for i in range(5000)) + "\n" + VALID, "\t".join(["1"] * 4) + "\t" + "9" * 5000,
            "z" * 20000 + "\t1\t1\t1\t1", "1\t2\t3\t4\t5" + "\t" * 3000, " " * 5000 + "\n" + VALID, "0" * 5000 + "1\t1\t1\t1\t1",
            ("#" + "x" * 1000 + "\r\n" + VALID + "\r\n") * 200]


def random_valid_row(rng: random.Random) -> str:
    def small() -> str:
        return str(rng.choice([rng.randint(-5, 5), rng.randint(2000, 3200), rng.randint(0, 20000), rng.randint(-20000, 0),
                               INT_MIN, INT_MAX, 0]))

    fields = [small(), small(), str(rng.randint(0, 12)), str(rng.randint(0, 12)), str(rng.choice([1, 2, 3, 4, 0, 5, -1]))]
    if rng.random() < 0.1:
        fields[rng.randrange(5)] = "+" + fields[rng.randrange(5)].lstrip("-")
    if rng.random() < 0.1:
        fields[rng.randrange(5)] = "0" * rng.randint(1, 5) + str(rng.randint(0, 99))
    if rng.random() < 0.05:
        fields[rng.randrange(5)] = "".join(chr(0xFF10 + int(d)) for d in str(rng.randint(0, 9999)))
    fields += [str(rng.randint(0, 9)) for _ in range(rng.choice([0, 0, 0, 1, 2]))]
    return "\t".join(fields) + "\t" * rng.choice([0, 0, 0, 0, 1, 2])


def random_bad_row(rng: random.Random) -> str:
    return rng.choice([
        lambda: "\t".join(str(rng.randint(0, 99)) for _ in range(rng.randint(1, 4))),
        lambda: "\t".join(str(rng.randint(0, 99)) for _ in range(4)) + "\t",
        lambda: rng.choice(["x", "1.5", "0x10", "٣٣", "5 ", " 5", "", "+", "-", "2147483648", "-2147483649"]) + "\t1\t1\t1\t1",
        lambda: "1\t1\t1\t1\t" + rng.choice(["x", "1.5", "0x10", "5 ", "2147483648", "+", "\u00a0"]),
        lambda: " #" + VALID,
        lambda: "\u00a0",
        lambda: "q" * rng.randint(1, 30),
    ])()


def random_blank_row(rng: random.Random) -> str:
    return "".join(chr(rng.choice(JAVA_WS)) for _ in range(rng.randint(0, 6)))


def random_files(rng: random.Random, n: int, bad_every: int = 3) -> list[str]:
    out = []
    for i in range(n):
        bad = bad_every > 0 and i % bad_every == 0
        rows = []
        for _ in range(rng.randint(0, 25)):
            kind = rng.random()
            if kind < 0.65:
                rows.append(random_valid_row(rng))
            elif kind < 0.8:
                rows.append(random_blank_row(rng))
            else:
                rows.append("#" + "".join(chr(rng.randint(32, 0x2FF)) for _ in range(rng.randint(0, 20))))
        if bad:
            rows.insert(rng.randint(0, len(rows)), random_bad_row(rng))
        ends = ["\n", "\r\n", "\r"]
        text = "".join(row + rng.choice(ends) for row in rows)
        if rows and rng.random() < 0.4:
            text = text.rstrip("\r\n")
        out.append(text)
    return out


def real_variants(rng: random.Random) -> list[str]:
    text = real_text()
    lines = text.splitlines()
    out = [text, text.replace("\r\n", "\n"), text.replace("\r\n", "\r"), text.rstrip("\r\n"), BOM + text,
           text.replace("\r\n", "\n\n"), "\r\n".join(l + "\t" for l in lines) + "\r\n", "\r\n".join(" " + l for l in lines[:6]),
           "\r\n".join(l + " " for l in lines[:6]), "\r\n".join("+" + l for l in lines[:6]) + "\r\n",
           "\r\n".join(l for l in lines if l.startswith("#")), "\r\n".join(l for l in lines if not l.startswith("#"))]
    for k in [0, 1, 2, 3, 4, 5, 10, 20, 50, 97, 98]:
        out.append("\r\n".join(lines[:k]) + "\r\n" if k else "")
    out += ["\r\n".join(lines[2:]) + "\r\n", "\r\n".join(lines[-1:]) + "\r\n", "\r\n".join(lines[50:60]) + "\r\n",
            "\r\n".join(lines[0::2]) + "\r\n", "\r\n".join(lines[1::2]) + "\r\n", "\r\n".join(reversed(lines)) + "\r\n",
            "\r\n".join(l for l in lines for _ in (0, 1)) + "\r\n"]
    for seed in range(3):
        shuffled = lines[:]
        random.Random(SEED + 100 + seed).shuffle(shuffled)
        out.append("\r\n".join(shuffled) + "\r\n")
    for position in [0, 2, 3, 50, 97, 98]:
        for bad in ["x", "1\t2", "1\t2\t3\t4\t", "1\t2\t3\t4\t99999999999", " #", "\u00a0"]:
            cut = lines[:position] + [bad] + lines[position:]
            out.append("\r\n".join(cut) + "\r\n")
    return out


def parse_text_cases(rng: random.Random) -> list[str]:
    contents = real_variants(rng)
    contents += separator_cases() + comment_cases() + count_cases() + field_cases()
    contents += unicode_cases(rng) + long_cases(rng) + random_files(rng, 260)
    for content in count_cases() + field_cases():
        contents.append(VALID + "\n" + content + "\n" + VALID)
    return contents


# ───────────────────────────── parseTsvUtf8 ─────────────────────────────

S2 = [0x00, 0x41, 0x7F, 0x80, 0x8F, 0x90, 0x9F, 0xA0, 0xBF, 0xC0, 0xFF]
S3 = [0x41, 0x7F, 0x80, 0xBF, 0xC0]
S4 = [0x41, 0x80, 0xBF]


def shown(garbage: bytes, end: bytes = b"\n") -> bytes:
    """A line that the exception shows whole (no tab, a letter first), then a valid line."""
    return b"x" + garbage + end + b"1\t1\t1\t1\t1\n"


def sweep(prefix: bytes, *columns) -> bytes:
    """Every combination of the bytes in the columns after the prefix, each followed by '.', as one line's text."""
    seqs = [prefix]
    for column in columns:
        seqs = [s + bytes([b]) for s in seqs for b in column if b not in (0x0A, 0x0D)]
    return b"x" + b"".join(s + b"." for s in seqs)


def utf8_cases(rng: random.Random, texts: list[str]) -> list[bytes]:
    out = [real_bytes(), b"\xef\xbb\xbf" + real_bytes(), real_bytes().replace(b"\r\n", b"\n"), real_bytes()[:-1],
           real_bytes()[:700], b"", b"\xef\xbb\xbf", b"\xef\xbb\xbf\n" + real_bytes(), real_bytes() + b"\xe2\x82"]
    for text in rng.sample(texts, 120):
        out.append(text.encode("utf-8"))
    for text in random_files(rng, 90, 0):
        out.append(text.encode("utf-8"))
    # whitespace and its look-alikes as UTF-8: a line of one such character, and one of three
    for c in chars(JAVA_WS + NOT_WS):
        out.append(b"1\t1\t1\t1\t1\n" + c.encode("utf-8") + b"\n")
        out.append(b"1\t1\t1\t1\t1\r\n" + (c * 3).encode("utf-8") + b"\r\n1\t1\t1\t1\t2")
    # one byte, then each lead byte with every second byte: what the decoder makes of each, in one line
    out.append(shown(b"".join(bytes([b]) + b"." for b in range(0x80, 0x100)), b"\n"))
    for lead in range(0x80, 0x100):
        out.append(shown(sweep(bytes([lead]), range(256))[1:]))
    for lead in range(0xE0, 0xF0):
        out.append(shown(sweep(bytes([lead]), S2, S3)[1:]))
        out.append(shown(sweep(bytes([lead]), S2, S3)[1:], b""))
    for lead in range(0xF0, 0xF8):
        out.append(shown(sweep(bytes([lead]), S2, S3, S4)[1:]))
        out.append(shown(sweep(bytes([lead]), S2, S3, S4)[1:], b"\r\n"))
    # the end of the input inside a sequence, and a line end inside one
    for b in range(0x80, 0x100):
        out.append(b"x" + bytes([b]))
    for lead in range(0xC0, 0x100):
        for b2 in S2:
            out.append(b"x" + bytes([lead, b2]))
    triples = [bytes([lead, b2, b3]) for lead in range(0xE0, 0xF8) for b2 in S2 for b3 in S3]
    for seq in rng.sample(triples, 320):
        out.append(b"x" + seq)
    for seq in [b"\xe2\x82", b"\xf0\x9f\x98", b"\xf0\x9f", b"\xe2", b"\xc3", b"\xed\xa0", b"\xed\xa0\x80", b"\xf4\x90\x80",
                b"\xe0\x80", b"\xe0\x9f\xbf", b"\xf0\x8f\xbf", b"\xe2\x82\xac", b"\xf0\x9f\x98\x80"]:
        for end in [b"\n", b"\r\n", b"\r", b"\n\n", b"\t", b"\t1\t1\t1\t1\n"]:
            out.append(b"x" + seq + end + b"1\t1\t1\t1\t1\n")
            out.append(b"1\t1\t1\t1\t1\n" + seq + end)
    # valid multi-byte text, and the forms that are never valid
    for text in ["\u00e9", "\u20ac", "\U0001f600", "\u07ff", "\u0800", "\uffff", "\U00010000", "\U0010ffff", "\u0080", "\ud7ff", "\ue000"]:
        out.append(b"x" + text.encode("utf-8") + b"\t1\t1\t1\t1\n")
    for seq in [b"\xc0\x80", b"\xc1\xbf", b"\xe0\x80\x80", b"\xe0\x9f\xbf", b"\xf0\x80\x80\x80", b"\xf0\x8f\xbf\xbf", b"\xed\xa0\x80",
                b"\xed\xbf\xbf", b"\xed\xaf\xbf\xed\xb0\x80", b"\xf4\x90\x80\x80", b"\xf4\xbf\xbf\xbf", b"\xf5\x80\x80\x80",
                b"\xf8\x88\x80\x80\x80", b"\xfc\x84\x80\x80\x80\x80", b"\xfe", b"\xff", b"\x80", b"\xbf", b"\xed\xa0", b"\xed\xa0\x41"]:
        out.append(shown(seq, b"\t1\t1\t1\t1\n"))
        out.append(b"#" + seq + b"\n1\t1\t1\t1\t1\n")
        out.append(b"1\t1\t1\t1\t" + b"5" + seq + b"\n")
    # a sequence that straddles the 8,192 bytes that InputStreamReader reads at a time (valid, refused, and cut by an ASCII byte)
    for seq in [b"\xc3\xa9", b"\xe2\x82\xac", b"\xf0\x9f\x98\x80", b"\xed\xa0\x80", b"\xe2\x82\x41", b"\xf0\x9f\x98\x41"]:
        for pad in range(8192 - len(seq), 8193):
            out.append(b"x" * pad + seq + b"y")
    # seeded random bytes, weighted to the structure of UTF-8
    alphabet = [list(range(0x20, 0x7F)), list(range(0x80, 0xC0)), list(range(0xC2, 0xE0)), list(range(0xE0, 0xF0)),
                list(range(0xF0, 0xF5)), list(range(0xC0, 0xC2)) + list(range(0xF5, 0x100)), [0x00, 0x09, 0x20, 0x23, 0x7F]]
    for _ in range(420):
        n = rng.randint(1, 40)
        body = bytes(rng.choice(alphabet[rng.choice([0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 6])]) for _ in range(n))
        if rng.random() < 0.5:
            out.append(b"x" + body)
        elif rng.random() < 0.5:
            out.append(b"x" + body + b"\n1\t1\t1\t1\t1\n")
        else:
            out.append(body.replace(b"\n", b".").replace(b"\r", b".") + b"\t1\t1\t1\t1\n")
    return out


# ───────────────────────────── lookup and entered ─────────────────────────────

Patch = tuple[int, int, int, int, int]  # x, y, size x, size y, stacks


def flat(patches) -> list[int]:
    return [v for patch in patches for v in patch]


def tiles_of(patch: Patch) -> list[tuple[int, int]]:
    x, y, sx, sy, _ = patch
    return [(wrap32(x + dx), wrap32(y + dy)) for dx in range(max(sx, 0)) for dy in range(max(sy, 0))]


def around(patch: Patch, ring: int = 1) -> list[tuple[int, int]]:
    x, y, sx, sy, _ = patch
    return [(wrap32(x + dx), wrap32(y + dy)) for dx in range(-ring, sx + ring) for dy in range(-ring, sy + ring)]


def window(x0: int, y0: int, x1: int, y1: int) -> list[tuple[int, int]]:
    return [(wrap32(x), wrap32(y)) for x in range(x0, x1 + 1) for y in range(y0, y1 + 1)]


def queries(points) -> list[int]:
    return [v for p in points for v in p]


def moves(points) -> list[int]:
    """Each tile as the boat's, with each of its four neighbours as the tile it came from."""
    out = []
    for x, y in points:
        for dx, dy in ((1, 0), (-1, 0), (0, 1), (0, -1)):
            out += [x, y, wrap32(x + dx), wrap32(y + dy)]
    return out


def layouts(rng: random.Random) -> list[tuple[str, list[Patch]]]:
    real = real_patches()
    as_stacks = [(x, y, sx, sy, min(tier, 3)) for x, y, sx, sy, tier in real]
    out: list[tuple[str, list[Patch]]] = [("empty", [])]
    for patch in [(10, 20, 1, 1, 1), (10, 20, 3, 2, 2), (-5, -5, 4, 4, 3), (0, 0, 2, 2, 1), (-1, -1, 2, 2, 2), (3, -4, 3, 3, 1),
                  (INT_MAX, INT_MAX, 1, 1, 2), (INT_MIN, INT_MIN, 2, 2, 3), (INT_MAX - 1, 5, 4, 1, 2), (7, INT_MAX, 1, 3, 1),
                  (INT_MAX - 1, INT_MAX - 1, 3, 3, 3), (INT_MIN, 0, 2, 2, 1), (0, INT_MIN, 2, 2, 1), (2240, 3016, 5, 5, 2),
                  (-1, 0, 1, 1, 3), (0, -1, 1, 1, 3), (65535, 65535, 3, 3, 1), (65536, -65536, 2, 2, 2), (INT_MAX, 0, 2, 1, 1)]:
        out.append(("single", [patch]))
    out += [
        ("keys", [(1, -1, 1, 1, 1), (2, -1, 1, 1, 2), (0, -1, 1, 1, 3), (-1, -1, 1, 1, 1), (-1, 0, 1, 1, 2), (0, 0, 1, 1, 3),
                  (1, 1, 1, 1, 1), (-2, -2, 1, 1, 2), (-2, -1, 1, 1, 3)]),
        ("keys-min", [(0, INT_MIN, 1, 1, 1), (1, INT_MIN, 1, 1, 2), (-1, INT_MIN, 1, 1, 3), (0, INT_MIN + 1, 1, 1, 2),
                      (INT_MIN, INT_MIN, 1, 1, 1), (INT_MIN, -1, 1, 1, 2), (-1, -1, 1, 1, 3)]),
        ("overlap", [(0, 0, 4, 4, 1), (2, 2, 4, 4, 2)]),
        ("overlap-reversed", [(2, 2, 4, 4, 2), (0, 0, 4, 4, 1)]),
        ("overlap-inside", [(0, 0, 6, 6, 1), (2, 2, 2, 2, 3)]),
        ("overlap-around", [(2, 2, 2, 2, 3), (0, 0, 6, 6, 1)]),
        ("overlap-same", [(0, 0, 3, 3, 2), (0, 0, 3, 3, 2), (0, 0, 3, 3, 1)]),
        ("overlap-chain", [(0, 0, 3, 3, 1), (1, 1, 3, 3, 2), (2, 2, 3, 3, 3), (3, 3, 3, 3, 1), (-1, -1, 3, 3, 2)]),
        ("same-stacks", [(0, 0, 2, 2, 2), (2, 0, 2, 2, 2), (4, 0, 2, 2, 3), (0, 2, 2, 2, 2)]),
        ("touching", [(0, 0, 2, 2, 1), (2, 0, 2, 2, 2), (0, 2, 2, 2, 3), (2, 2, 2, 2, 1)]),
        ("thin", [(0, 0, 1, 7, 1), (3, 0, 7, 1, 2), (-4, -4, 1, 1, 3)]),
        ("wrap-both", [(INT_MAX - 1, INT_MAX - 1, 4, 4, 2), (INT_MIN, INT_MIN, 1, 1, 1)]),
        ("wrap-x", [(INT_MAX, 3, 3, 2, 1), (INT_MIN + 1, 3, 2, 2, 3)]),
        ("big-patch", [(100, 100, 256, 256, 2)]),
        ("big-patch-less", [(100, 100, 257, 255, 3)]),
        ("many-small", [(i * 3, (i * 7) % 50, 2, 2, 1 + i % 3) for i in range(300)]),
        ("sparse", [(i * 1000, -i * 1000, 3, 3, 1 + i % 3) for i in range(40)]),
        ("real-1", as_stacks[:1]), ("real-2", as_stacks[:2]), ("real-5", as_stacks[:5]), ("real-10", as_stacks[:10]),
        ("real-31", as_stacks[:31]), ("real-last-5", as_stacks[-5:]), ("real-96", as_stacks),
        ("real-reversed", as_stacks[::-1]), ("real-doubled", as_stacks[:20] + as_stacks[:20]),
        ("real-tier", [(x, y, sx, sy, tier) for x, y, sx, sy, tier in real[:20]]),
        ("real-merged", [(x, y, sx + 3, sy + 3, min(tier, 3)) for x, y, sx, sy, tier in real[:48]]),
    ]
    for i in range(70):
        count = rng.randint(1, 12)
        span = rng.choice([6, 12, 30])
        patches = [(rng.randint(-span, span), rng.randint(-span, span), rng.randint(1, 5), rng.randint(1, 5), rng.randint(1, 3))
                   for _ in range(count)]
        out.append(("random", patches))
    return out


def probe_points(name: str, patches: list[Patch], rng: random.Random) -> list[tuple[int, int]]:
    pts: list[tuple[int, int]] = []
    if name == "real-96":
        for patch in patches:
            pts += around(patch)
        return pts + [(0, 0), (2239, 3015), (3119, 2919), (INT_MAX, INT_MAX), (INT_MIN, INT_MIN)]
    if len(patches) > 40:
        for patch in patches[:: max(1, len(patches) // 25)]:
            pts += around(patch)
        return pts[:3000] + [(0, 0), (INT_MAX, INT_MIN)]
    for patch in patches[:12]:
        pts += around(patch, 1 if len(patches) > 6 else 2)
    pts += [(0, 0), (-1, -1), (INT_MAX, INT_MAX), (INT_MIN, INT_MIN), (INT_MAX, INT_MIN), (INT_MIN, INT_MAX), (1 << 20, 1 << 20)]
    pts += [(rng.randint(-20, 20), rng.randint(-20, 20)) for _ in range(20)]
    if name.startswith(("keys", "wrap", "single")):
        pts += window(-3, -3, 3, 3)
    return pts[:4500]


def lookup_cases(rng: random.Random) -> list[Case]:
    out: list[Case] = []
    for name, patches in layouts(rng):
        if name.startswith("big-patch"):
            pts = [(100, 100), (355, 355), (356, 355), (355, 356), (99, 99), (200, 200), (100, 355), (355, 100)]
            out.append(("lookup", [flat(patches), queries(pts)]))
            continue
        out.append(("lookup", [flat(patches), queries(probe_points(name, patches, rng))]))
    out.append(("lookup", [[], []]))
    out.append(("lookup", [[5, 5, 1, 1, 1], []]))
    # every tile of five real patches, and of all of them
    real = [(x, y, sx, sy, min(tier, 3)) for x, y, sx, sy, tier in real_patches()]
    for start in (0, 40, 91):
        subset = real[start:start + 5]
        out.append(("lookup", [flat(subset), queries([t for p in subset for t in tiles_of(p)])]))
    out.append(("lookup", [flat(real), queries([t for p in real for t in tiles_of(p)])]))
    # patches that are refused: each bad size and stacks, which is reported, and where in the list
    bad = [(0, 0, 0, 1, 1), (0, 0, 1, 0, 1), (0, 0, 0, 0, 1), (0, 0, -1, 1, 1), (0, 0, 1, -1, 1), (0, 0, -1, -1, 1),
           (0, 0, 1, 1, 0), (0, 0, 1, 1, 4), (0, 0, 1, 1, -1), (0, 0, 1, 1, 5), (0, 0, 1, 1, INT_MAX), (0, 0, 1, 1, INT_MIN),
           (0, 0, INT_MIN, 1, 1), (0, 0, 1, INT_MIN, 1), (0, 0, INT_MAX, INT_MIN, 4), (0, 0, 0, 1, 0), (0, 0, 2, -3, 9),
           (INT_MIN, INT_MAX, 0, 0, 0), (5, 5, -7, -8, -9)]
    good = (3, 3, 2, 2, 1)
    for patch in bad:
        out.append(("lookup", [flat([patch]), [0, 0]]))
        out.append(("lookup", [flat([good, patch]), [3, 3, 4, 4]]))
        out.append(("lookup", [flat([patch, good]), [3, 3]]))
        out.append(("lookup", [flat([good, patch, (0, 0, 1, 1, 0)]), [3, 3]]))
        out.append(("entered", [flat([patch]), [0, 0, 1, 1]]))
    # wrong shapes, and more tiles than the seam builds
    for n in (1, 2, 3, 4, 6, 7, 9):
        out.append(("lookup", [[1] * n, [0, 0]]))
        out.append(("entered", [[1] * n, [0, 0, 0, 0]]))
    for n in (1, 3):
        out.append(("lookup", [[0, 0, 1, 1, 1], [0] * n]))
    for n in (1, 2, 3, 5, 6, 7):
        out.append(("entered", [[0, 0, 1, 1, 1], [0] * n]))
    for sizes in [(100000, 100000), (65537, 1), (1, 65537), (257, 256), (INT_MAX, 1), (INT_MAX, INT_MAX), (46341, 46341), (256, 257)]:
        out.append(("lookup", [flat([(0, 0, *sizes, 1)]), [0, 0]]))
        out.append(("entered", [flat([(0, 0, *sizes, 1)]), [0, 0, 0, 0]]))
    out.append(("lookup", [flat([(0, 0, 200, 200, 1), (300, 0, 160, 160, 2)]), [0, 0, 300, 0]]))
    out.append(("lookup", [flat([(i * 20, 0, 10, 10, 1) for i in range(700)]), [0, 0, 20, 0]]))
    out.append(("lookup", [flat([(i * 20, 0, 10, 10, 1) for i in range(655)] + [(0, 100, 6, 6, 2)]), [0, 100, 20, 0, 12980, 5, 5, 105]]))
    out.append(("lookup", [flat([(i * 20, 0, 10, 10, 1) for i in range(655)] + [(0, 100, 7, 6, 2)]), [0, 100, 20, 0]]))
    out.append(("lookup", [flat([(INT_MAX, INT_MAX, INT_MAX, INT_MAX, 1)] * 5), [0, 0]]))
    out.append(("lookup", [flat([(0, 0, INT_MAX, INT_MAX, 1), (0, 0, 0, 1, 1)]), [0, 0]]))
    return out


def entered_cases(rng: random.Random) -> list[Case]:
    out: list[Case] = []
    for name, patches in layouts(rng):
        if name.startswith("big-patch"):
            out.append(("entered", [flat(patches), [99, 99, 100, 100, 100, 100, 99, 99, 355, 355, 356, 355, 356, 355, 355, 355]]))
            continue
        pts = probe_points(name, patches, rng)
        if len(pts) > 700:
            pts = pts[:700]
        pairs = moves(pts[: 400 if len(patches) > 6 else 700])
        random_pairs = []
        for _ in range(40):
            a, b = rng.choice(pts), rng.choice(pts)
            random_pairs += [*a, *b]
        out.append(("entered", [flat(patches), pairs + random_pairs]))
    out.append(("entered", [[], []]))
    out.append(("entered", [[5, 5, 1, 1, 1], []]))
    # the transitions by name, on two patches of the same stacks and one other
    layout = [(0, 0, 3, 3, 2), (10, 0, 3, 3, 2), (20, 0, 3, 3, 3), (1, 1, 3, 3, 1)]
    cases = {
        "nothing to a patch": [(0, 0), (-1, 0)], "patch to nothing": [(-1, 0), (0, 0)], "nothing to nothing": [(50, 50), (51, 51)],
        "along a patch": [(1, 0), (0, 0)], "same tile": [(0, 0), (0, 0)], "same tile out": [(60, 0), (60, 0)],
        "patch to patch": [(10, 0), (0, 0)], "patch to patch, other stacks": [(20, 0), (10, 0)],
        "into the overlap": [(1, 1), (0, 0)], "out of the overlap": [(0, 0), (1, 1)], "along the overlap": [(2, 2), (1, 1)],
        "overlap to its patch": [(3, 3), (2, 2)], "diagonal": [(3, 3), (4, 4)],
    }
    for (here, before) in cases.values():
        out.append(("entered", [flat(layout), [*here, *before]]))
    out.append(("entered", [flat(layout), [c for (h, b) in cases.values() for c in (*h, *b)]]))
    out.append(("entered", [flat(layout), [c for (h, b) in cases.values() for c in (*b, *h)]]))
    # walks along rows and columns through the real patches, every step as a move
    real = [(x, y, sx, sy, min(tier, 3)) for x, y, sx, sy, tier in real_patches()]
    for start in (0, 7, 33, 60, 90):
        subset = real[start:start + 6]
        path = []
        for patch in subset:
            x, y, sx, sy, _ = patch
            path += [(x + i, y + 2) for i in range(-2, sx + 2)] + [(x + 2, y + j) for j in range(-2, sy + 2)]
        pairs = [c for a, b in zip(path[1:], path) for c in (*a, *b)]
        out.append(("entered", [flat(subset), pairs]))
    # a patch to a patch next to it, one tile at a time, both ways
    a, b = (100, 100, 5, 5, 2), (105, 100, 5, 5, 2)
    row = [(x, 102) for x in range(98, 112)]
    out.append(("entered", [flat([a, b]), [c for p, q in zip(row[1:], row) for c in (*p, *q)]]))
    out.append(("entered", [flat([a, b]), [c for p, q in zip(row, row[1:]) for c in (*p, *q)]]))
    return out


def packed(patch: int, stacks: int) -> int:
    return wrap32(patch << 2 | stacks)


def entered_packed_cases(rng: random.Random) -> list[Case]:
    out: list[Case] = []
    grid = [(h, b) for h in range(64) for b in range(64)]
    for i in range(0, len(grid), 128):
        out.append(("enteredPacked", [[v for pair in grid[i:i + 128] for v in pair]]))
    specials = [0, 1, 2, 3, 4, 5, 7, 8, 11, 12, 15, 16, 17, 19, 100, 255, 256, 1 << 20, (1 << 29) - 1, 1 << 29, (1 << 30) - 1, 1 << 30,
                INT_MAX, INT_MAX - 1, INT_MAX - 3, -1, -2, -3, -4, -5, -8, -100, INT_MIN, INT_MIN + 1, INT_MIN + 3, INT_MIN + 4]
    out.append(("enteredPacked", [[v for h in specials for b in specials for v in (h, b)]]))
    for h in specials:
        out.append(("enteredPacked", [[h, 0, 0, h, h, h, h, h ^ 1, h ^ 3, h ^ 4]]))
    out += [("enteredPacked", [[]]), ("enteredPacked", [[0, 0]]), ("enteredPacked", [[17, 19]]), ("enteredPacked", [[17, 16]]),
            ("enteredPacked", [[packed(1, 1), packed(2, 1), packed(2, 1), packed(1, 1), packed(3, 3), packed(3, 2)]])]
    for _ in range(40):
        out.append(("enteredPacked", [[rng.choice([rng.randint(INT_MIN, INT_MAX), rng.randint(-40, 40), packed(rng.randint(0, 9), rng.randint(0, 3))])
                                       for _ in range(2 * rng.randint(1, 60))]]))
    return out


# ───────────────────────────── boostNext ─────────────────────────────


def boost_cases() -> list[Case]:
    out: list[Case] = []
    for stacks in range(16):
        for clock in range(15):
            for entered in range(5):
                out.append(("boostNext", [stacks, clock, entered]))
    entered_values = [-100, -2, -1, 0, 1, 2, 3, 4, 5, 6, 14, 15, 16, 17, 100, 255, 256, INT_MAX - 1, INT_MAX, INT_MIN + 1, INT_MIN]
    for stacks in range(16):
        for clock in (0, 1, 7, 13, 14):
            for entered in entered_values:
                out.append(("boostNext", [stacks, clock, entered]))
    bad_stacks = [-1, 16, 17, 100, -100, 255, 256, INT_MAX, INT_MIN, INT_MAX - 1, INT_MIN + 1]
    bad_clock = [-1, 15, 16, 100, -100, 255, INT_MAX, INT_MIN, INT_MAX - 1, INT_MIN + 1]
    for stacks in bad_stacks + [0, 7, 15]:
        for clock in bad_clock + [0, 7, 14]:
            if stacks in (0, 7, 15) and clock in (0, 7, 14):
                continue
            for entered in (0, 1, -1, 5, INT_MAX):
                out.append(("boostNext", [stacks, clock, entered]))
    return out


# ───────────────────────────── output ─────────────────────────────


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
    texts = parse_text_cases(random.Random(SEED + 1))
    cases: list[Case] = [("parseTsv", [content]) for content in texts]
    cases += [("parseTsvUtf8", [signed(data)]) for data in utf8_cases(random.Random(SEED + 2), texts)]
    cases += lookup_cases(random.Random(SEED + 3))
    cases += entered_cases(random.Random(SEED + 4))
    cases += entered_packed_cases(random.Random(SEED + 5))
    cases += boost_cases()
    cases = dedupe(cases)
    OUT.parent.mkdir(parents=True, exist_ok=True)
    size = 0
    with OUT.open("w", encoding="utf-8", newline="\n") as fh:
        for fn, args in cases:
            line = json.dumps({"fn": fn, "args": args}, separators=(",", ":")) + "\n"
            size += len(line)
            fh.write(line)
    counts = {name: sum(1 for fn, _ in cases if fn == name)
              for name in ("parseTsv", "parseTsvUtf8", "lookup", "entered", "enteredPacked", "boostNext")}
    print(f"Wrote {len(cases)} cases ({size / 1e6:.2f} MB of inputs) to {OUT}: {counts}")


if __name__ == "__main__":
    main()

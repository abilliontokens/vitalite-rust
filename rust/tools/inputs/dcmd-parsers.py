#!/usr/bin/env python3
"""Deterministic input generator for the `dcmd-parsers` unit (DcmdParsersSeam).

Covers (`CodeList.parse`, `CodeCache.parse`, `VmFlags.parse`): `matches` (whole line)
in CodeList/VmFlags against `find` in CodeCache; Java's ASCII classes (`\\d`, `\\s`,
`\\S` -- a no-break space is `\\S`, probed against JDK 11); the lazy groups `(\\S.*?)`
and `(.*?)` (a fake bracket inside a CodeList name, a `{…}` inside a VmFlags value);
`String.split("\\\\R")` dropping trailing empty strings and every Java line terminator;
`String.trim()` removing code units up to U+0020; `Integer.parseInt`,
`Long.parseLong` and `Long.parseUnsignedLong(…, 16)` overflow with JDK 11's exact
messages (those cases throw); upper/lowercase hex; a name without `(`; a negative
tier; the `CodeHeap '<name>'` and `CodeCache:` forms; a missing totals or compilation
line; `:=` and `=` flags; empty values; one or two `{…}` groups; `codeSize` as a
wrapping 64-bit subtraction. Plus the real `Compiler.codelist`,
`Compiler.codecache` and `VM.flags -all` outputs captured once on this machine
(`dcmd-codelist.txt`, `dcmd-codecache.txt`, `dcmd-vmflags.txt` beside this file).

The mirrors below recompute the three parses in Python for self-checks; the recording
against the real Java originals is the authority every port is judged by.
"""

from __future__ import annotations

import json
import re
from pathlib import Path

LONG_MIN = -(2**63)
LONG_MAX = 2**63 - 1
INT_MIN = -(2**31)
INT_MAX = 2**31 - 1
U64_MAX = 2**64 - 1

CL_RE = re.compile(r"^(\d+) (-?\d+) (\d+) (\S.*?) \[0x([0-9a-fA-F]+), 0x([0-9a-fA-F]+) - 0x([0-9a-fA-F]+)]\s*$", re.ASCII)
VF_RE = re.compile(r"^\s*(\S+)\s+(\S+)\s+:?=\s*(.*?)\s*\{([^}]*)\}\s*(?:\{([^}]*)\})?\s*$", re.ASCII)
SEG_RE = re.compile(r"(?:CodeHeap '([^']+)'|CodeCache):\s*size=(\d+)Kb used=(\d+)Kb max_used=(\d+)Kb free=(\d+)Kb", re.ASCII)
TOT_RE = re.compile(r"total_blobs=(\d+) nmethods=(\d+) adapters=(\d+)", re.ASCII)
COMP_RE = re.compile(r"compilation: (\S+)", re.ASCII)
TERMINATORS = ["\r\n", "\n", "\r", "\x0b", "\x0c", "\u0085", "\u2028", "\u2029"]


def wrap(value: int) -> int:
    return (value + 2**63) % 2**64 - 2**63


def split_lines(text: str) -> list[str]:
    parts: list[str] = []
    start = 0
    i = 0
    found = False
    while i < len(text):
        if text[i] == "\r" and i + 1 < len(text) and text[i + 1] == "\n":
            parts.append(text[start:i])
            i += 2
            start = i
            found = True
        elif text[i] in "\n\x0b\x0c\r\u0085\u2028\u2029":
            parts.append(text[start:i])
            i += 1
            start = i
            found = True
        else:
            i += 1
    if not found:
        return [text]
    parts.append(text[start:])
    while parts and parts[-1] == "":
        parts.pop()
    return parts


def parse_int(text: str) -> int:
    value = int(text)
    if value < INT_MIN or value > INT_MAX:
        raise ValueError(f'NumberFormatException: For input string: "{text}"')
    return value


def parse_long(text: str) -> int:
    value = int(text)
    if value > LONG_MAX:
        raise ValueError(f'NumberFormatException: For input string: "{text}"')
    return value


def parse_unsigned_hex(text: str) -> int:
    value = int(text, 16)
    if value > U64_MAX:
        raise ValueError(f"NumberFormatException: String value {text} exceeds range of unsigned long.")
    return wrap(value)


def java_trim(text: str) -> str:
    start = 0
    end = len(text)
    while start < end and ord(text[start]) <= 0x20:
        start += 1
    while end > start and ord(text[end - 1]) <= 0x20:
        end -= 1
    return text[start:end]


def mirror_code_list(output: str) -> list[dict]:
    methods = []
    for line in split_lines(output):
        match = CL_RE.match(line)
        if not match:
            continue
        method = match.group(4)
        parenthesis = method.find("(")
        name = method if parenthesis < 0 else method[:parenthesis]
        signature = "" if parenthesis < 0 else method[parenthesis:]
        code_size = wrap(parse_unsigned_hex(match.group(7)) - parse_unsigned_hex(match.group(6)))
        methods.append({
            "compileId": parse_int(match.group(1)),
            "tier": parse_int(match.group(2)),
            "state": parse_int(match.group(3)),
            "name": name,
            "signature": signature,
            "codeSize": code_size,
        })
    return methods


def mirror_code_cache(output: str) -> dict:
    segments = []
    for match in SEG_RE.finditer(output):
        segments.append({
            "name": match.group(1) or "CodeCache",
            "sizeKb": parse_long(match.group(2)),
            "usedKb": parse_long(match.group(3)),
            "maxUsedKb": parse_long(match.group(4)),
            "freeKb": parse_long(match.group(5)),
        })
    totals = TOT_RE.search(output)
    compilation = COMP_RE.search(output)
    return {
        "segments": segments,
        "blobs": parse_int(totals.group(1)) if totals else -1,
        "nmethods": parse_int(totals.group(2)) if totals else -1,
        "adapters": parse_int(totals.group(3)) if totals else -1,
        "compilation": compilation.group(1) if compilation else "unknown",
    }


def mirror_vm_flags(output: str) -> list[dict]:
    flags = []
    for line in split_lines(output):
        match = VF_RE.match(line)
        if match:
            flags.append({
                "type": match.group(1),
                "name": match.group(2),
                "value": match.group(3),
                "kinds": java_trim(match.group(4)),
                "origin": java_trim(match.group(5)) if match.group(5) is not None else "",
            })
    return flags


def self_check() -> None:
    line = "7 4 0 com.example.Foo.bar(int) [0x00007f00, 0x00007f10 - 0x00007f40]"
    assert mirror_code_list(line) == [{
        "compileId": 7, "tier": 4, "state": 0, "name": "com.example.Foo.bar",
        "signature": "(int)", "codeSize": 0x30,
    }]
    fake = "7 4 0 com.example.Foo.bar [0xdead, 0xbeef - 0xcafe] tail [0x1, 0x2 - 0x9]"
    assert mirror_code_list("9 3 9 \u00e9name [0x1, 0x2 - 0x3]")[0]["name"] == "\u00e9name"
    assert mirror_code_list(fake)[0]["name"] == "com.example.Foo.bar [0xdead, 0xbeef - 0xcafe] tail"
    assert mirror_code_list("7 4 0 n [0x0, 0xFFFFFFFFFFFFFFFF - 0x0]")[0]["codeSize"] == 1
    assert mirror_vm_flags("string Z = a{b} {product}") == [{
        "type": "string", "name": "Z", "value": "a", "kinds": "b", "origin": "product",
    }]
    assert mirror_vm_flags("bool Empty = { }")[0]["kinds"] == ""
    cache = mirror_code_cache("CodeHeap 'a b': size=10Kb used=2Kb max_used=3Kb free=8Kb")
    assert cache["segments"][0]["name"] == "a b" and cache["blobs"] == -1
    assert cache["compilation"] == "unknown"
    assert java_trim("\u00a0x\u00a0") == "\u00a0x\u00a0"
    assert java_trim("\x00\x1fx ") == "x"
    try:
        parse_unsigned_hex("10000000000000000")
        raise AssertionError("overflow must throw")
    except ValueError:
        pass


def code_list_cases(fixture: str) -> list[list]:
    lines = [
        "24 1 0 java.lang.module.ModuleDescriptor.name()Ljava/lang/String; [0x25fb48e0010, 0x25fb48e01c0 - 0x25fb48e0278]",
        "7 4 0 com.example.Foo.bar(int) [0x00007f00, 0x00007f10 - 0x00007f40]",
        "7 -1 0 n [0xA, 0xB - 0xC]",
        "7 -0 12 n [0x0, 0x0 - 0x0]",
        "007 0 4 native.wrapper()V [0x0, 0x10 - 0x20]",
        "9 3 9 noParensHere [0x1, 0x2 - 0x3]",
        "9 3 9 a.b(c)d(e) [0x1, 0x2 - 0x3]",
        "9 3 9 name with spaces [0x1, 0x2 - 0x3]",
        "9 3 9 n  [0x1, 0x2 - 0x3]",
        "9 3 9 (x) [0x1, 0x2 - 0x3]",
        "9 3 9 com.example.Foo.bar [0xdead, 0xbeef - 0xcafe] tail [0x1, 0x2 - 0x9]",
        "9 3 9 wrap [0x9, 0x8 - 0x1]",
        "9 3 9 wrap.max [0xFFFFFFFFFFFFFFFF, 0x0 - 0x0]",
        "9 3 9 neg.size [0x0, 0x0 - 0xFFFFFFFFFFFFFFFF]",
        "2147483647 4 0 max.id [0x1, 0x2 - 0x3]",
        "9 3 9 mixed.Case [0xAbCdEf, 0x0 - 0xFf]",
        # Lines that must not match.
        " 9 3 9 n [0x1, 0x2 - 0x3]",
        "9  3 9 n [0x1, 0x2 - 0x3]",
        "9\t3 9 n [0x1, 0x2 - 0x3]",
        "9 +3 9 n [0x1, 0x2 - 0x3]",
        "9 3 -1 n [0x1, 0x2 - 0x3]",
        "9 3 9 n[0x1, 0x2 - 0x3]",
        "9 3 9 n [0x1,0x2 - 0x3]",
        "9 3 9 n [0X1, 0x2 - 0x3]",
        "9 3 9 n [0x1, 0x2-0x3]",
        "9 3 9 n [0x1, 0x2 - 0x3",
        "9 3 9 n [0x1, 0x2 - 0x3] junk",
        "9 3 9 n [0xG, 0x2 - 0x3]",
        "9 3 9 n [0x, 0x2 - 0x3]",
        "9 3 9  [0x1, 0x2 - 0x3]",
        "-9 3 9 n [0x1, 0x2 - 0x3]",
        "9 3 9 n [0x1, 0x2 - 0x3]\t",
        "num id tier kind name [address - code]",
        "",
    ]
    cases: list[list] = [["\n".join(lines) + "\n"]]
    # Trailing whitespace after the bracket is fine; each Java terminator joins lines.
    cases.append(["9 3 9 n [0x1, 0x2 - 0x3]  \n".join(lines)])
    for terminator in TERMINATORS:
        cases.append([terminator.join(lines) + terminator])
    # No-break space: not the literal space the pattern wants, but a fine \S in a name.
    cases.append(["9 3 9\u00a0n [0x1, 0x2 - 0x3]\n9 3 9 A\u00a0B [0x1, 0x2 - 0x3]\n"])
    # Multibyte first char of the name (review D1): \S in Java, but slicing one byte
    # past the name start splits the char in Rust. Each line on its own, then joined.
    multibyte_lines = [
        "9 3 9 \u00e9name [0x1, 0x2 - 0x3]",
        "9 3 9 \U0001F600name [0x1, 0x2 - 0x3]",
        "9 3 9 \u00a0name [0x1, 0x2 - 0x3]",
        "9 3 9 \u2003em [0x1, 0x2 - 0x3]",
        "9 3 9 \u00e9 [0x1, 0x2 - 0x3]",
        "9 3 9 n\u00e9 [0x1, 0x2 - 0x3]",
    ]
    for mb_line in multibyte_lines:
        cases.append([mb_line + "\n"])
    cases.append(["\n".join(multibyte_lines) + "\n"])
    # Overflow throws, in the original's evaluation order (codeSize first).
    cases.append(["3000000000 4 0 n [0x1, 0x2 - 0x3]\n"])
    cases.append(["9 -3000000000 0 n [0x1, 0x2 - 0x3]\n"])
    cases.append(["9 4 3000000000 n [0x1, 0x2 - 0x3]\n"])
    cases.append(["9 4 0 n [0x1, 0x2 - 0x10000000000000000]\n"])
    cases.append(["9 4 0 n [0x10000000000000000, 0x0 - 0x10000000000000001]\n"])
    cases.append(["3000000000 4 0 n [0x1, 0x2 - 0x10000000000000000]\n"])
    cases.append([""])
    cases.append(["\n"])
    cases.append([fixture])
    fixture_lines = fixture.split("\n")
    cases.append(["\n".join(fixture_lines[:40])])
    cases.append(["\r\n".join(fixture_lines[:40])])
    return cases


def code_cache_cases(fixture: str) -> list[list]:
    cases: list[list] = [
        ["CodeHeap 'non-profiled nmethods': size=120000Kb used=231Kb max_used=231Kb free=119769Kb\n"
         " bounds [0x0000025fb48e0000, 0x0000025fb4b50000, 0x0000025fbbe10000]\n"
         "CodeHeap 'profiled nmethods': size=120000Kb used=1250Kb max_used=1250Kb free=118749Kb\n"
         " total_blobs=1055 nmethods=686 adapters=282\n"
         "compilation: enabled\n"
         "             stopped_count=0, restarted_count=0\n"],
        ["CodeCache: size=5760Kb used=1131Kb max_used=1154Kb free=4628Kb"],
        ["CodeHeap 'a:b c': size=0007Kb used=0Kb max_used=9223372036854775807Kb free=1Kb"],
        ["CodeHeap 'x':\nsize=1Kb used=1Kb max_used=1Kb free=1Kb\tCodeCache:\tsize=2Kb used=2Kb max_used=2Kb free=2Kb"],
        ["CodeHeap '': size=1Kb used=1Kb max_used=1Kb free=1Kb\nCodeCache: size=3Kb used=3Kb max_used=3Kb free=3Kb"],
        ["CodeHeap 'unterminated: size=1Kb used=1Kb max_used=1Kb free=1Kb"],
        ["CodeHeap 'a'b': size=1Kb used=1Kb max_used=1Kb free=1Kb"],
        ["CodeCache: size=1KB used=1Kb max_used=1Kb free=1Kb"],
        ["CodeCache: size =1Kb used=1Kb max_used=1Kb free=1Kb"],
        ["CodeCache: size=1Kb used=2Kb\nthen CodeCache: size=3Kb used=3Kb max_used=3Kb free=3Kb"],
        ["prefix text CodeCache: size=1Kb used=1Kb max_used=1Kb free=1Kb suffix"],
        ["total_blobs=1 nmethods=2 adapters=3 total_blobs=9 nmethods=9 adapters=9"],
        ["xx total_blobs=007 nmethods=0 adapters=2147483647 yy compilation: disabled"],
        ["compilation:enabled"],
        ["compilation: on."],
        ["compilation: first compilation: second"],
        ["CodeCache: size=1Kb used=1Kb max_used=1Kb free=1Kb\ncompilation:\tenabled"],
        [""],
        ["no segments here\ntotal_blobs=5 nmethods=6 adapters=7\n"],
        # Overflow throws, in segment order, then totals.
        ["CodeCache: size=9223372036854775808Kb used=1Kb max_used=1Kb free=1Kb"],
        ["CodeCache: size=1Kb used=1Kb max_used=1Kb free=9999999999999999999Kb"],
        ["CodeHeap 'ok': size=1Kb used=1Kb max_used=1Kb free=1Kb CodeCache: size=9999999999999999999Kb used=1Kb max_used=1Kb free=1Kb"],
        ["total_blobs=3000000000 nmethods=1 adapters=1"],
        ["total_blobs=1 nmethods=-2 adapters=1"],
        ["CodeCache: size=9999999999999999999Kb used=1Kb max_used=1Kb free=1Kb total_blobs=3000000000 nmethods=1 adapters=1"],
        [fixture],
    ]
    return cases


def vm_flags_cases(fixture: str) -> list[list]:
    lines = [
        "bool UseG1GC = true {product} {default}",
        "intx ThreadStackSize := 1024 {product} {command line}",
        "uint64_t MaxHeapSize = 18446744073709551615 {product}",
        "double MinHeapDeltaPercentage = 1.0 {manageable}",
        "string JVMMessage = a b c {product} {default}",
        "bool EmptyValue = {product}",
        "bool EmptyKinds = { }",
        "bool EqInValue = a=b {product}",
        "bool ColonInValue = a:=b {product}",
        "string BraceInValue = a{b} {product}",
        "string BraceKinds = pre {a{b} {default}",
        "bool NoBrace = true",
        "bool Unclosed = {product",
        "bool UnclosedOrigin = 1 {p} {default",
        "bool JunkAfter = 1 {p} {d} junk",
        "bool OnlyColon : 1 {p}",
        "bool = 1 {p}",
        "bool Spaces =    spaced value   {  product  }   {  default  }  ",
        "\tintx\tTabbed\t=\t7\t{product}\t",
        "  bool Leading = true {product}",
        "bo\u00a0ol NbType = true {product}",
        "bool NbKinds = true {\u00a0product\u00a0}",
        "bool CtrlKinds = true {\x01product\x02}",
        "bool CtrlOrigin = true {product} {\x1fdefault }",
        "ccstrpd VMFlag = value with } brace {product}",
        "intx Negative = -42 {product}",
        "bool TwoGroups = {product} {default}",
        "bool {product}",
        "",
        "   ",
        "not a flag line at all",
    ]
    cases: list[list] = [["\n".join(lines) + "\n"]]
    for terminator in TERMINATORS:
        cases.append([terminator.join(lines) + terminator])
    cases.append([""])
    cases.append(["\n"])
    cases.append([fixture])
    fixture_lines = fixture.split("\n")
    cases.append(["\n".join(fixture_lines[:40])])
    cases.append(["\u2028".join(fixture_lines[:10])])
    cases.append(["\n".join(lines[:10])])
    cases.append(["\n".join(lines[10:20])])
    cases.append(["\n".join(reversed(lines))])
    cases.append(["bool A = 1 {p}\nbool B : 2 {p}\nintx C := {x} {y}\n"])
    cases.append(["string S = {product} {default} {extra}\n"])
    cases.append(["string S = v {product} {default}   \nstring T = {manageable}\n"])
    cases.append(["intx A = 1 {p} {d}\rintx B = 2 {p}\n"])
    cases.append(["bool A = {\x00} {\x00}\n"])
    return cases


def dedupe(cases: list[list]) -> list[list]:
    seen: set[str] = set()
    out: list[list] = []
    for case in cases:
        key = json.dumps(case, ensure_ascii=True, sort_keys=True)
        if key not in seen:
            seen.add(key)
            out.append(case)
    return out


def main() -> None:
    self_check()
    repo_root = Path(__file__).resolve().parents[3]
    here = Path(__file__).resolve().parent
    fixtures = {name: (here / f"dcmd-{name}.txt").read_text(encoding="utf-8")
                for name in ("codelist", "codecache", "vmflags")}
    mirror_code_list(fixtures["codelist"])
    mirror_code_cache(fixtures["codecache"])
    mirror_vm_flags(fixtures["vmflags"])

    out_path = repo_root / "rust" / "inputs" / "dcmd-parsers.jsonl"
    out_path.parent.mkdir(parents=True, exist_ok=True)
    groups = [
        ("codeList", dedupe(code_list_cases(fixtures["codelist"]))),
        ("codeCache", dedupe(code_cache_cases(fixtures["codecache"]))),
        ("vmFlags", dedupe(vm_flags_cases(fixtures["vmflags"]))),
    ]
    total = 0
    with out_path.open("w", encoding="utf-8", newline="\n") as fh:
        for name, cases in groups:
            assert len(cases) >= 20, (name, len(cases))
            for args in cases:
                fh.write(json.dumps({"fn": name, "args": args}, ensure_ascii=True) + "\n")
            total += len(cases)
            print(f"{name}: {len(cases)} cases")
    print(f"Wrote {total} cases to {out_path} ({out_path.stat().st_size} bytes)")


if __name__ == "__main__":
    main()

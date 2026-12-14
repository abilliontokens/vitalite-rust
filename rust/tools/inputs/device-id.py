#!/usr/bin/env python3
"""Deterministic input generator for the `device-id` unit (DeviceIdSeam).

Covers the three parsers on synthetic command output (including their exception paths), the whole
probe for every OS type over a scripted command, and the command line's word split.
"""
from __future__ import annotations

import json
import random
from pathlib import Path


def case(fn: str, *args) -> dict:
    return {"fn": fn, "args": list(args)}


def lines(*texts: str) -> str:
    """What the Java reader builds: each line followed by a newline."""
    return "".join(t + "\n" for t in texts)


def parse_cases() -> list[dict]:
    out: list[dict] = []

    windows = [
        lines("UUID", "4C4C4544-0032-3410-804A-CAC04F4E4733"),
        lines("UUID", "  4C4C4544-0032-3410-804A-CAC04F4E4733  "),
        lines("UUID", ""),
        lines("UUID", "abc"),
        lines("UUID", "one", "two"),
        lines(""),
        lines("no header"),
        "",
        "UUID\n",
        "UUID\r\n4C4C4544-0032-3410-804A-CAC04F4E4733\r\n",
        lines("UUID", "12345678-0000-0000-0000-123456789012"),
    ]
    for text in windows:
        out.append(case("parseWindows", text))

    mac = [
        lines("Hardware:", "    Hardware Overview:", "", "      Model Name: MacBookPro18,3",
              "      UUID: 00000000-1111-2222-3333-444444444444", "      Serial Number (system): X"),
        lines("UUID: 00000000-1111-2222-3333-444444444444"),
        lines("UUID: short"),
        lines("no uuid here"),
        "",
        lines("UUID: 00000000-1111-2222-3333-444444444444", "UUID: 55555555-6666-7777-8888-999999999999"),
        lines("UUID: ", ""),
    ]
    for text in mac:
        out.append(case("parseMac", text))

    linux = [
        "0123456789abcdef0123456789abcdef\n",   # 33 chars: drop the newline
        "0123456789abcdef0123456789abcdef",     # 32 chars
        "0123456789abcdef0123456789abcd",       # 31
        "0123456789abcdef0123456789abcde\n\n",  # 34
        "",
        "\n",
        "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz\n",
        "éééééééééééééééééééééééééééééééé",     # non-ASCII, a char per code unit here
    ]
    for text in linux:
        out.append(case("parseLinux", text))

    return out


UNKNOWN = "12345678-0000-0000-0000-123456789012"


def windows_falls_back(text: str) -> bool:
    """Whether the Windows probe would run powershell: the parsed id is empty or unknown (or parsing throws into it
    only when the id was already unknown, which it is then)."""
    try:
        parsed = text[text.index("\n"):].strip()
    except ValueError:
        parsed = UNKNOWN
    return parsed == "" or parsed == UNKNOWN


def probe_cases() -> list[dict]:
    out: list[dict] = []
    outputs = {
        "uuid": lines("UUID", "4C4C4544-0032-3410-804A-CAC04F4E4733"),
        "blank": lines("UUID", ""),
        "unknown": lines("UUID", "12345678-0000-0000-0000-123456789012"),
        "mac": lines("      UUID: 00000000-1111-2222-3333-444444444444"),
        "macbad": lines("no uuid"),
        "linux33": "0123456789abcdef0123456789abcdef\n",
        "linux32": "0123456789abcdef0123456789abcdef",
        "linuxbad": "short",
    }
    for os_type in (1, 2, 3, 4, 0, -1, 99):
        for name, text in outputs.items():
            if os_type == 1 and windows_falls_back(text):
                # the Windows fallback starts powershell and records this machine's real UUID, which must
                # not be committed; the port answers the unknown id there (a documented difference).
                continue
            out.append(case("probe", os_type, text))
        if os_type != 1:
            out.append(case("probe", os_type, None))
    return out


def words_cases() -> list[dict]:
    out: list[dict] = []
    for command in (
        "wmic csproduct get UUID",
        "system_profiler SPHardwareDataType | awk '/UUID/ { print $3; }'",
        "cat /etc/machine-id",
        "single",
        "  padded   words  ",
        "a  b",
        "",
    ):
        out.append(case("words", command))
    return out


def main() -> None:
    root = Path(__file__).resolve().parents[2]
    out_path = root / "inputs" / "device-id.jsonl"
    out_path.parent.mkdir(parents=True, exist_ok=True)
    cases = parse_cases() + probe_cases() + words_cases()
    random.Random(20261213)  # no randomness today; a fixed seed keeps the file stable
    with out_path.open("w", encoding="utf-8", newline="\n") as f:
        for c in cases:
            f.write(json.dumps(c, ensure_ascii=False) + "\n")
    print(f"wrote {len(cases)} cases to {out_path}")


if __name__ == "__main__":
    main()

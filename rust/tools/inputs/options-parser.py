#!/usr/bin/env python3
"""Deterministic input generator for the `options-parser` unit (OptionsParserSeam.parse).

Every row is `{"fn": "parse", "args": ["<JSON array of strings>"]}`. The seam's argument is the
JSON text of the VitaLite argv, so the argv cases go through `json.dumps` (ASCII, no lone
surrogates) and the invalid-input cases are written as raw text.

Cases deliberately avoided because the original's Gson reader is lenient where the port's
strict reader is not (single quotes, unquoted strings, comments, a `)]}'` prefix, raw control
characters inside strings, lone surrogate escapes), and argv entries that end in a bare `\\r`
(the captured line separator is platform dependent).
"""

from __future__ import annotations

import json
import random
from pathlib import Path

# Tokens for the seeded random section. `-help` and `--help` are left out on purpose; the
# hand-written section covers them.
POOL = [
    "-min", "--min", "-noPlugins", "--noPlugins", "-noMusic", "-incognito", "-safeLaunch",
    "--safeLaunch", "-runInjector", "-disableMouseHook", "-autoEnterGame", "--autoEnterGame",
    "--world", "-world", "--world=302", "--world=-1", "--min=false", "--min=TRUE",
    "--proxy", "--proxy=1.2.3.4:1080", "--rsdump", "--legacyLogin", "--jagexLogin",
    "--targetBootstrap", "--targetBootstrap=", "--launcherCom", "--launcherCom=4242",
    "true", "false", "TRUE", "False", "yes", "302", "-1", "7", "abc", "1.5", "hello", "foo=bar", "",
    "--foo", "--foo=bar", "-Dx=y", "-", "--", "---x", "-=x", "-J-Xmx1g", "/tmp/dump.jar",
    "user:pass", "a:b:c", "1.2.3.4:1080", "-help=foo", "--Min", "-WORLD",
]


def main() -> None:
    repo_root = Path(__file__).resolve().parents[3]
    out_path = repo_root / "rust" / "inputs" / "options-parser.jsonl"
    out_path.parent.mkdir(parents=True, exist_ok=True)

    argv_cases: list[list[str]] = []
    raw_cases: list[str] = []

    def argv(*tokens: str) -> None:
        argv_cases.append(list(tokens))

    # --- empty ---------------------------------------------------------------------------
    argv()

    # --- every option on its own ---------------------------------------------------------
    argv("-rsdump", "/tmp/gamepack.jar")
    argv("--rsdump", "/tmp/gamepack.jar")
    argv("--rsdump=/tmp/dump dir/x.jar")
    argv("--rsdump", "")
    argv("--rsdump=")
    argv("-noPlugins")
    argv("--noPlugins")
    argv("-incognito")
    argv("--incognito")
    argv("-safeLaunch")
    argv("--safeLaunch")
    argv("-min")
    argv("--min")
    argv("-noMusic")
    argv("--noMusic")
    argv("--proxy", "1.2.3.4:1080")
    argv("-proxy", "1.2.3.4:1080:user:pass")
    argv("--launcherCom", "51234")
    argv("-launcherCom", "51234")
    argv("--launcherCom=abc")
    argv("-disableMouseHook")
    argv("--disableMouseHook")
    argv("--legacyLogin", "user:pass")
    argv("-legacyLogin=user:pa=ss")
    argv("--jagexLogin", "sess:123:Some Name")
    argv("--jagexLogin=C:\\Users\\x\\.runelite\\credentials.properties")
    argv("-runInjector")
    argv("--runInjector")
    argv("--targetBootstrap", "1.11.20")
    argv("-targetBootstrap", "1.11.20.1")
    argv("--world", "302")
    argv("-world", "301")
    argv("-autoEnterGame")
    argv("--autoEnterGame")

    # --- '=' syntax ----------------------------------------------------------------------
    argv("--world=302")
    argv("--world=-1")
    argv("--world=+5")
    argv("--world=007")
    argv("--world=-0")
    argv("--world=2147483647")
    argv("--world=2147483648")
    argv("--world=-2147483648")
    argv("--world=-2147483649")
    argv("--targetBootstrap=")
    argv("--proxy=1.2.3.4:1080")
    argv("--proxy=")
    argv("--min=true")
    argv("--min=false")
    argv("--min=TRUE")
    argv("--min=False")
    argv("--min=banana")
    argv("--min=")
    argv("--min=true=1")
    argv("--autoEnterGame=false")
    argv("-autoEnterGame=false")
    argv("--autoEnterGame=FALSE")
    argv("--autoEnterGame=")
    argv("--noPlugins=1")
    argv("--proxy=a=b=c")

    # --- space separated values ----------------------------------------------------------
    argv("--world", "302")
    argv("--world", "-1")
    argv("--world", "+7")
    argv("-min", "true")
    argv("-min", "false")
    argv("-min", "TRUE")
    argv("-min", "FaLsE")
    argv("-min", "yes")
    argv("-min", "yes", "-noMusic")
    argv("-min", "banana", "-world", "5")
    argv("-autoEnterGame", "false")
    argv("-autoEnterGame", "false", "false")
    argv("-autoEnterGame", "true", "false")
    argv("-noPlugins", "false", "-noMusic", "true")
    argv("-min", "falsey")
    argv("-min", "tru")
    argv("-min", "")
    argv("-min", "-noMusic")
    argv("-min", "\u017f")
    # U+017F (long s): Character.toUpperCase maps it to 'S', so equalsIgnoreCase("false") holds
    argv("-min", "fal\u017fe")
    argv("-min", "fal\u017fe", "-noMusic")
    argv("-min", "tr\u017fue")
    argv("-min", "FAL\u017fE")

    # --- missing values ------------------------------------------------------------------
    argv("--rsdump")
    argv("-rsdump")
    argv("--proxy")
    argv("--launcherCom")
    argv("--legacyLogin")
    argv("--jagexLogin")
    argv("--targetBootstrap")
    argv("--world")
    argv("-world")
    argv("--world", "-foo")
    argv("--world", "-1", "-noMusic")
    argv("--proxy", "-noMusic")
    argv("--rsdump", "--world", "5")
    argv("--rsdump", "-")
    argv("--world", "--")
    argv("--world", "-1", "5")
    argv("--world", "-1", "--world", "-2")
    argv("-min", "--proxy")
    argv("--proxy", "--legacyLogin", "--jagexLogin")

    # --- unknown options -----------------------------------------------------------------
    argv("--foo")
    argv("--foo", "bar")
    argv("--foo=bar")
    argv("-Dx=y")
    argv("-Dx=y", "-Dz=w")
    argv("---x")
    argv("-")
    argv("--")
    argv("--foo", "-bar")
    argv("--foo", "bar", "baz")
    argv("-foo", "-min", "bar")
    argv("-=x")
    argv("--=")
    argv("-=")
    argv("--=x", "y")
    argv("-J-Xmx2g")
    argv("-J-Xmx2g", "-world", "5")
    argv("-help=foo")
    argv("--help=")
    argv("-Help")
    argv("--HELP")
    argv("-Min")
    argv("--WORLD", "5")
    argv("-noplugins")
    argv("--launchercom", "1")
    argv("-1")
    argv("--world", "5", "-1")
    argv("-x", "")
    argv("-x", "", "")
    argv("--unknown", "sp ace")
    argv("--foo", "--bar", "--baz")
    argv("-d", "-e=f", "g", "-h")

    # --- bare tokens (silently skipped) --------------------------------------------------
    argv("hello")
    argv("foo=bar")
    argv("")
    argv("hello", "world")
    argv("hello", "-min", "world")
    argv("", "-world", "9", "")
    argv("true", "false")
    argv("302", "--world", "9", "10")
    argv("C:\\Program Files\\x", "-noMusic")

    # --- help ----------------------------------------------------------------------------
    argv("-help")
    argv("--help")
    argv("-min", "-help")
    argv("-min", "--foo", "bar", "-noPlugins", "--help", "--world", "5")
    argv("--world", "7", "--proxy=1.2.3.4:1080", "-help", "-noMusic")
    argv("--help", "--world", "abc")
    argv("--world", "abc", "--help")
    argv("-help", "-help")
    argv("--foo", "-help")
    argv("--foo", "bar", "--help")
    argv("--rsdump", "--help")
    argv("-rsdump", "-help")
    argv("hello", "--help")
    argv("--world", "-help")
    argv("-min", "yes", "--help")
    argv("-safeLaunch", "--launcherCom", "999", "-help")

    # --- bad int -------------------------------------------------------------------------
    argv("--world", "abc")
    argv("-world", "999999999999")
    argv("--world", "")
    argv("--world=")
    argv("--world=1.5")
    argv("--world= 5")
    argv("--world", "5 ")
    argv("--world", "0x10")
    argv("--world", "1e3")
    argv("--world", "+")
    argv("--world=-")
    argv("--world=+-1")
    argv("--world=--1")
    argv("--world", "1_000")
    argv("--world=1,5")
    argv("--world=\u00bd")
    argv("--world=\u0663\u0660\u0662")  # Arabic-Indic digits: Character.digit accepts them
    argv("--world=\u0969")  # Devanagari three
    argv("--world=\uff13\uff10\uff12")  # fullwidth digits
    argv("--world=\u00b2")  # superscript two is not a decimal digit
    argv("--world=\U0001d7d1")  # supplementary math digit: parseInt walks UTF-16 units
    argv("--world=3\u0662")
    argv("--world=+\u0663")
    argv("--world=\u2212\u0663")
    argv("--world=\u0e51\u0e52")
    argv("--world=99999999999999999999")
    argv("--world=00000000000000000000042")
    argv("-min", "-world", "nope", "-noMusic", "--foo")
    argv("--foo", "bar", "--world", "x", "--help")
    argv("--proxy", "1.2.3.4:1080", "--world", "oops'quote", "--min")
    argv("--world", "back\\slash")
    argv("--world=tab\there")
    argv("--world=nl\nx")
    argv("--world=\"quoted\"")
    argv("--world=caf\u00e9")
    argv("--world=\U0001f600")

    # --- duplicates (last wins) ----------------------------------------------------------
    argv("--world", "301", "--world", "302")
    argv("--world=301", "-world", "303", "--world=304")
    argv("--world", "301", "--world", "abc", "--world", "302")
    argv("-min", "-min=false")
    argv("--min=false", "--min")
    argv("-autoEnterGame=false", "-autoEnterGame")
    argv("--proxy", "a:1", "--proxy", "b:2")
    argv("--rsdump", "a", "--rsdump=b", "-rsdump", "c")
    argv("--targetBootstrap", "1.0", "--targetBootstrap=")
    argv("--foo", "--foo", "--foo=x", "--foo", "y")
    argv("--legacyLogin=a:b", "--legacyLogin", "c:d")

    # --- escapes: quotes, backslashes, control and non-ASCII characters ------------------
    argv("--proxy=say \"hi\"")
    argv("--rsdump", "C:\\dump\\x.jar")
    argv("--foo=tab\there")
    argv("--foo\nbar")
    argv("-x\n")
    argv("-x\n\ny")
    argv("-x\r\ny")
    argv("-x\ry")
    argv("--foo", "line1\r\nline2\n")
    argv("-\u0000")
    argv("--foo=\u0001\u001f\u007f\u0080\u00ff")
    argv("--proxy=h\u00e9llo")
    argv("--legacyLogin=\u65e5\u672c\u8a9e:pass")
    argv("--jagexLogin", "\U0001f600:1:name")
    argv("--foo=\u2028\u2029\u0085")
    argv("--foo", "\ud7ff\ue000\uffff")
    argv("--rsdump=\U00010000\U0010ffff")
    argv("--targetBootstrap=\u00e9")
    argv("\u00e9", "-\u00e9")
    argv("-J\u00e9")

    # --- real-world launcher invocations -------------------------------------------------
    argv("-safeLaunch", "--launcherCom", "52341")
    argv("-safeLaunch", "--launcherCom", "52341", "--world", "301", "-autoEnterGame")
    argv("-safeLaunch", "--proxy", "10.0.0.5:1080:bob:secret", "--launcherCom", "52341")
    argv("-safeLaunch", "-min", "--launcherCom", "60000")
    argv("-safeLaunch", "-noPlugins", "-noMusic", "-disableMouseHook", "--launcherCom", "60001")
    argv("-safeLaunch", "--legacyLogin", "me@example.com:hunter2", "--world", "416", "--launcherCom", "60002")
    argv("-safeLaunch", "--jagexLogin", "abcdef:12345:My Char", "--autoEnterGame=false", "--launcherCom", "60003")
    argv("-safeLaunch", "--targetBootstrap", "1.11.21", "--launcherCom", "60004")
    argv("-safeLaunch", "-runInjector", "--rsdump", "C:\\tmp\\gamepack.jar", "--launcherCom", "60005")
    argv("-safeLaunch", "-incognito", "--launcherCom", "60006", "--insecure-write-credentials")
    argv("-safeLaunch", "--launcherCom", "60007", "--debug", "--developer-mode", "-Drunelite.x=1")
    argv("--safeLaunch", "--world=303", "--min", "--proxy=1.2.3.4:1080")
    argv("--world", "301", "--proxy", "h:1", "--rsdump", "x", "--legacyLogin", "u:p", "--jagexLogin", "j:1:n",
         "--targetBootstrap", "1.2", "--launcherCom", "5", "-noPlugins", "-noMusic", "-min", "-incognito",
         "-safeLaunch", "-disableMouseHook", "-runInjector", "-autoEnterGame=false")
    argv("-rsdump", "a", "-noPlugins", "-incognito", "-safeLaunch", "-min", "-noMusic", "-proxy", "b", "-launcherCom", "c",
         "-disableMouseHook", "-legacyLogin", "d", "-jagexLogin", "e", "-runInjector", "-targetBootstrap", "f",
         "-world", "1", "-autoEnterGame", "false")
    argv("--rsdump=a", "--noPlugins=true", "--incognito=true", "--safeLaunch=true", "--min=true", "--noMusic=true",
         "--proxy=b", "--launcherCom=c", "--disableMouseHook=true", "--legacyLogin=d", "--jagexLogin=e",
         "--runInjector=true", "--targetBootstrap=f", "--world=2", "--autoEnterGame=false")
    argv("--world", "301", "--foo", "-safeLaunch", "bar", "--launcherCom")

    # --- invalid input (not a JSON array of strings) -------------------------------------
    raw_cases += [
        "",
        " ",
        "null",
        "{}",
        '{"args":["-min"]}',
        '"-min"',
        "123",
        "true",
        "[1]",
        "[null]",
        "[true]",
        '["-min", 1]',
        '["-min", null]',
        '[["-min"]]',
        '[{"a":"b"}]',
        "[1.5]",
        "[123456789012345678901234567890]",
        "[",
        "]",
        '["-min"',
        '["-min"] x',
        '["-min"] ["-noMusic"]',
        '["-min",]',
        "[,]",
        '["-min" "-noMusic"]',
        '["a\\xb"]',
        '["\\u12"]',
        "not json",
        "-min",
    ]

    # --- valid JSON spellings of an argv --------------------------------------------------
    raw_cases += [
        "[]",
        "  [ ]  ",
        ' [ "-min" , "-noMusic" ] ',
        '["-min"]\n',
        '\t["--world",\n"5"]\r\n',
        '["\\u002dmin"]',
        '["--proxy=\\u00e9\\ud83d\\ude00"]',
        '["\\/slash","--foo=\\/"]',
        '["--foo=\\"\\\\\\b\\f\\n\\r\\t"]',
        '["--world","\\u0035"]',
    ]

    # --- seeded random combinations -------------------------------------------------------
    rng = random.Random(20261212)
    for _ in range(160):
        length = rng.choice([1, 2, 3, 3, 4, 5, 6, 8, 12])
        argv(*[rng.choice(POOL) for _ in range(length)])

    rows = [json.dumps(tokens) for tokens in argv_cases] + raw_cases
    with out_path.open("w", encoding="utf-8", newline="\n") as fh:
        for text in rows:
            fh.write(json.dumps({"fn": "parse", "args": [text]}) + "\n")

    print(f"Wrote {len(rows)} cases to {out_path}")


if __name__ == "__main__":
    main()

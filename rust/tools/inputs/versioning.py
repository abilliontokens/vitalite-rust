#!/usr/bin/env python3
"""Deterministic input generator for the `versioning` unit (VersioningSeam).

Every case is `{"fn": <export>, "args": [...]}`. Server scripts follow `SeamHttpServer`:
`{"refuse": bool, "routes": [{"path", "status", "headers", "body" | "bodyBase64"}]}`; the
literal `{BASE}` inside header values and `body` strings becomes the server's base URL.

Nothing here depends on the clock, the network, the home directory or the machine's
RuneLite install: jars are synthetic zips, OS-derived paths point at made-up folders, and
no case relies on a JDK-specific stderr side effect (duplicate manifest names, 204/304
responses carrying a body) whose capture depends on logger state.
"""

from __future__ import annotations

import base64
import io
import json
import zipfile
from pathlib import Path

BASE = "{BASE}"
BOOT = "/bootstrap.json"
HOME = "/homepage"
LATEST = "/releases/latest"
TAGS = "/releases/tags/"
PROPS = "net/runelite/launcher/launcher.properties"

CASES: list[dict] = []


def add(fn: str, *args) -> None:
    CASES.append({"fn": fn, "args": list(args)})


def rt(path: str, status: int = 200, headers: dict | None = None, body: str | None = None,
       b64: str | None = None) -> dict:
    route: dict = {"path": path, "status": status}
    if headers is not None:
        route["headers"] = headers
    if body is not None:
        route["body"] = body
    if b64 is not None:
        route["bodyBase64"] = b64
    return route


def sc(*routes: dict, refuse: bool | None = None) -> str:
    script: dict = {}
    if refuse is not None:
        script["refuse"] = refuse
    if routes:
        script["routes"] = list(routes)
    return json.dumps(script)


def loc(url: str) -> dict:
    return {"Location": url}


def hexs(data: bytes | str) -> str:
    return (data.encode("utf-8") if isinstance(data, str) else data).hex()


EMPTY = "{}"
BOOT_OK = sc(rt(BOOT, body='{"version":"1.2.3"}'))
BOOT_SETS = [
    ("200", sc(rt(BOOT, body='{"version":"4.5.6"}'))),
    ("404", EMPTY),
    ("500", sc(rt(BOOT, 500, body="boom"))),
    ("malformed", sc(rt(BOOT, body="{not json"))),
    ("missing", sc(rt(BOOT, body='{"other":"x"}'))),
    ("refused", sc(refuse=True)),
    ("redirect", sc(rt(BOOT, 302, loc(BASE + "/b2")), rt("/b2", body='{"version":"7.8.9"}'))),
]


# ---------------------------------------------------------------- manifestVersion
def mv(manifest: bytes | str, script: str = EMPTY) -> None:
    add("manifestVersion", hexs(manifest), script)


IV = "Implementation-Version: 1.13.10_4"
mv(f"Manifest-Version: 1.0\r\n{IV}\r\n\r\n")
mv(f"Manifest-Version: 1.0\n{IV}\n\n")
mv(f"Manifest-Version: 1.0\r{IV}\r\r")
mv(f"Manifest-Version: 1.0\r\nimplementation-version: 2.0.0\r\n\r\n")
mv(f"Manifest-Version: 1.0\r\nIMPLEMENTATION-VERSION: 3\r\n\r\n")
mv(f"Manifest-Version: 1.0\r\niMpLeMeNtAtIoN-vErSiOn: 3.1\r\n\r\n")
mv("Manifest-Version: 1.0\r\nImplementation-Version: 1.13.\r\n 10_4\r\n\r\n")
mv("Manifest-Version: 1.0\nImplementation-Version: 1.13.\n 10_4\n\n")
mv("Manifest-Version: 1.0\rImplementation-Version: 1.13.\r 10_4\r\r")
mv("Manifest-Version: 1.0\r\nImplementation-Version: 1\r\n .\r\n 2\r\n .\r\n 3\r\n\r\n")
mv("Manifest-Version: 1.0\r\nImplementation-\r\n Version: 4.4\r\n\r\n")
mv("Manifest-Version: 1.0\r\n\r\n", BOOT_OK)
mv("Manifest-Version: 1.0\r\n\r\n", EMPTY)
mv("Manifest-Version: 1.0\r\n\r\n", sc(rt(BOOT, 500)))
mv("Manifest-Version: 1.0\r\n\r\n", sc(rt(BOOT, body="{not json")))
mv("Manifest-Version: 1.0\r\n\r\n", sc(rt(BOOT, body='{"other":1}')))
mv("Manifest-Version: 1.0\r\n\r\n", sc(refuse=True))
mv("Manifest-Version: 1.0\r\n\r\n", sc(rt(BOOT, 302, loc(BASE + "/b2")), rt("/b2", body='{"version":"9.9.9"}')))
mv("", BOOT_OK)
mv("", EMPTY)
mv(b"", sc(rt(BOOT, body='{"version":"10.0.1"}')))
add("manifestVersion", "NULL", EMPTY)
add("manifestVersion", "NULL", BOOT_OK)
mv("garbage without colon\r\n")
mv("Manifest-Version: 1.0\r\nno colon here\r\n\r\n")
mv("Implementation-Version:1.0\r\n\r\n")
mv("Implementation Version: 1.0\r\n\r\n")
mv(": 1.0\r\n\r\n")
mv("Foo:Bar: baz\r\n\r\n")
mv("Implementation-Version: \r\n\r\n")
mv("Implementation-Version: 1.0   \r\n\r\n")
mv("Implementation-Version: a:b: c\r\n\r\n")
mv("Implementation-Version: caf\u00e9-\u20ac-\U0001F600\r\n\r\n")
mv(b"Implementation-Version: a\x00b\r\n\r\n")
mv(b"\xef\xbb\xbfManifest-Version: 1.0\r\nImplementation-Version: 5\r\n\r\n")
mv(f"Manifest-Version: 1.0\r\nImplementation-Version: 5.5\r\n\r\nName: a/B.class\r\nSHA-256-Digest: abc\r\n\r\n")
mv("Manifest-Version: 1.0\r\n\r\nName: a/B.class\r\nImplementation-Version: 6.6\r\n\r\n", BOOT_OK)
mv("Manifest-Version: 1.0\r\nImplementation-Version: 5.5\r\n\r\nFoo: bar\r\n")
mv("Manifest-Version: 1.0\r\nImplementation-Version: 5.5\r\n\r\nName x\r\nFoo: bar\r\n")
mv("Manifest-Version: 1.0\r\nImplementation-Version: 5.5\r\n\r\n\r\n\r\nNAME: a\r\nFoo: bar\r\n\r\n\r\nname: b\r\nX: y\r\n")
mv("Manifest-Version: 1.0\r\nImplementation-Version: 5.5\r\n\r\nName: some/very/\r\n long/name\r\nFoo: bar\r\n\r\n")
mv("Manifest-Version: 1.0\r\nImplementation-Version: 5.5\r\n\r\nName:a\r\n")
mv("Manifest-Version: 1.0\r\nImplementation-Version: 5.5\r\n\r\nName: a\r\nbroken line\r\n")
mv("Manifest-Version: 1.0\r\nImplementation-Version: 5.5")
mv("Manifest-Version: 1.0\r\nImplementation-Version: 5.5\r\n")
mv("\r\nImplementation-Version: 5.5\r\n\r\n", BOOT_OK)
mv(" x\r\nImplementation-Version: 5.5\r\n\r\n")
mv(f"{'A' * 70}: v\r\nImplementation-Version: 8\r\n\r\n")
mv(f"{'A' * 71}: v\r\nImplementation-Version: 8\r\n\r\n")
mv("Bad_Name-1: ok\r\nImplementation-Version: 8.1\r\n\r\n")
mv("Bad.Name: nope\r\nImplementation-Version: 8.2\r\n\r\n")
for total in (509, 510, 511, 512, 513):  # line bytes including the CRLF terminator
    value = "v" * (total - 2 - len("Implementation-Version: "))
    mv(f"Manifest-Version: 1.0\r\nImplementation-Version: {value}\r\n\r\n", BOOT_OK)
for total in (511, 512, 513):  # same with a bare LF terminator
    value = "w" * (total - 1 - len("Implementation-Version: "))
    mv(f"Manifest-Version: 1.0\nImplementation-Version: {value}\n\n", BOOT_OK)


def padded(final_cr_at: int, terminator: str, tail: str) -> bytes:
    """A manifest whose last pad line's CR sits at byte index `final_cr_at`."""
    out = b"Manifest-Version: 1.0\r\n"
    n = 0
    while True:
        line = f"X-Pad-{n:03d}: ".encode() + b"a" * 300 + b"\r\n"
        if len(out) + len(line) > final_cr_at - 40:
            break
        out += line
        n += 1
    fill = final_cr_at - len(out) - len("X-Pad-end: ")
    out += b"X-Pad-end: " + b"b" * fill + terminator.encode()
    return out + tail.encode()


mv(padded(8191, "\r\n", "Implementation-Version: 7.7.7\r\n\r\n"))
mv(padded(8191, "\r", "Implementation-Version: 7.7.8\r\n\r\n"))
mv(padded(8190, "\r\n", "Implementation-Version: 7.7.9\r\n\r\n"))
mv(padded(8192, "\r\n", "Implementation-Version: 7.7.10\r\n\r\n"))
mv(padded(8191, "\r\n", "Implementation-Version: 7.7.11\r\n 12\r\n\r\n"))
mv(padded(16383, "\r\n", "Implementation-Version: 7.7.12\r\n\r\n"))
mv(padded(8191, "\r\n", "Foo: bar\r\n\r\nName: x\r\nImplementation-Version: 3\r\n\r\n"), BOOT_OK)
add("manifestVersion", "zz", EMPTY)
add("manifestVersion", "abc", EMPTY)
add("manifestVersion", "4d616e69666573742d56657273696f6e3a20", "not json")
add("manifestVersion", hexs(f"{IV}\r\n\r\n"), "{'refuse':true} extra")
add("manifestVersion", hexs(f"{IV}\r\n\r\n"), sc(refuse=True))


# ---------------------------------------------------------------- liveVersion
def lv(forced: str, script: str = EMPTY) -> None:
    add("liveVersion", forced, script)


def boot(body: str | None = None, status: int = 200, headers: dict | None = None, **kw) -> str:
    return sc(rt(BOOT, status, headers, body, **kw))


lv("1.2.3", EMPTY)
lv("1.2.3", BOOT_OK)
lv("caf\u00e9", EMPTY)
lv("v\U0001F600", EMPTY)
lv("  ", EMPTY)
lv("EMPTY_PROP", boot('{"version":"2.0.0"}'))
lv("EMPTY_PROP", EMPTY)
lv("EMPTY_PROP", sc(refuse=True))
lv("", boot('{"version":"2.0.1"}'))
lv("", boot('{"version":""}'))
lv("", boot('{\n  "version": "2.0.2",\n  "other": 1\n}\n'))
lv("", boot('{\r\n"version"\r\n:\r\n"2.0.3"\r\n}'))
lv("", boot('{"version":"a\\nb"}'))
lv("", boot('{"version":"split\nvalue"}'))
lv("", boot('{"version":"caf\\u00e9 \\ud83d\\ude00 \\u0001"}'))
lv("", boot('{"version":"\\"quoted\\" \\\\ \\/"}'))
lv("", boot('{"a":{"b":[1,2,{"c":null}]},"version":"deep"}'))
lv("", boot('{"version":"first","version":"second"}'))
for status in (301, 302, 303, 307):
    lv("", sc(rt(BOOT, status, loc(BASE + "/b2")), rt("/b2", body='{"version":"redir-%d"}' % status)))
for status in (300, 304, 305, 308):
    lv("", sc(rt(BOOT, status, loc(BASE + "/b2"), '{"version":"body-%d"}' % status if status in (300, 308) else ""),
              rt("/b2", body='{"version":"redir-%d"}' % status)))
lv("", sc(rt(BOOT, 302, loc("/b2")), rt("/b2", body='{"version":"relative"}')))
lv("", sc(rt(BOOT, 302, loc("b3")), rt("/b3", body='{"version":"dotless"}')))
lv("", sc(rt(BOOT, 302, None, '{"version":"no-location"}')))
lv("", sc(rt(BOOT, 302, loc(BASE + BOOT))))
lv("", sc(rt(BOOT, 302, loc(BASE + "/b2")), rt("/b2", 302, loc(BASE + "/b3")), rt("/b3", body='{"version":"two-hops"}')))
lv("", sc(rt(BOOT, 302, loc(BASE + "/b2")), rt("/b2", 404)))
lv("", boot("", 204))
lv("", boot('{"version":"x"}', 404))
lv("", boot('{"version":"x"}', 410))
lv("", boot('{"version":"x"}', 403))
lv("", boot('{"version":"x"}', 500))
lv("", boot('{"version":"x"}', 503))
lv("", boot("{not json"))
lv("", boot("{"))
lv("", boot('{"version":'))
lv("", boot("not json at all"))
lv("", boot(""))
lv("", boot("   \n  "))
lv("", boot("[]"))
lv("", boot('["version"]'))
lv("", boot('"version"'))
lv("", boot("123"))
lv("", boot("null"))
lv("", boot("true"))
lv("", boot('{"other":"x"}'))
lv("", boot("{}"))
lv("", boot('{"version":null}'))
lv("", boot('{"version":123}'))
lv("", boot('{"version":1.50}'))
lv("", boot('{"version":-0}'))
lv("", boot('{"version":1e3}'))
lv("", boot('{"version":123456789012345678901234567890}'))
lv("", boot('{"version":007}'))
lv("", boot('{"version":true}'))
lv("", boot('{"version":TRUE}'))
lv("", boot('{"version":["x"]}'))
lv("", boot('{"version":[]}'))
lv("", boot('{"version":["x","y"]}'))
lv("", boot('{"version":{}}'))
lv("", boot('{"version":[null]}'))
lv("", boot("{'version':'single'}"))
lv("", boot("{version: unquoted.1.0}"))
lv("", boot("{version = 1.0.1}"))
lv("", boot("{version => 'arrow'}"))
lv("", boot('{"version":"semi"; "x":1}'))
lv("", boot('/* c */ {"version":"commented"} '))
lv("", boot('# hash\n{"version":"hash"}'))
lv("", boot('// line\n{"version":"line"}'))
lv("", boot(')]}\'\n{"version":"prefixed"}'))
lv("", boot('{"version":"x"} trailing'))
lv("", boot('{"version":"x"} // comment'))
lv("", boot('{"version":"x"}{"version":"y"}'))
lv("", boot('{"version":"x",}'))
lv("", boot('{"version":"x"'))
lv("", boot('{"version":"bad \\q escape"}'))
lv("", boot('{"version":"bad \\u12G4"}'))
lv("", boot('{"version":"unterminated}'))
lv("", boot('null {"version":"after-null"}'))
lv("", sc(rt("/other", body='{"version":"wrong-path"}')))
lv("", sc(refuse=True))
lv("", "not a script")
lv("1.0", "{'routes': 5}")
lv("", sc(rt(BOOT, 200, None, None, b64=base64.b64encode(b'{"version":"b64"}').decode())))
lv("", '{"routes":[{"path":"/bootstrap.json","status":200,"body":"{\\"version\\":\\"lenient-script\\"}"}],}')
lv("", "{'routes':[{'path':'/bootstrap.json','body':'{\"version\":\"single-quoted-script\"}'}]}")
lv("", '{"routes":[{"path":"/bootstrap.json"}],"refuse":false}')
lv("", '{"refuse":true,"refuse":false,"routes":[{"path":"/bootstrap.json","body":"{\\"version\\":\\"dup-refuse\\"}"}]}')


# ---------------------------------------------------------------- latestTag
def lt(*routes: dict, **kw) -> None:
    add("latestTag", sc(*routes, **kw))


def tag(body: str | None, status: int = 200, headers: dict | None = None) -> None:
    lt(rt(LATEST, status, headers, body))


tag('{"tag_name":"1.13.10_4"}')
tag('{"tag_name":"v2.0","name":"x","assets":[{"id":1}]}')
tag('{\n  "tag_name": "pretty"\n}\n')
tag('{"tag_name":"caf\\u00e9 \\ud83d\\ude00"}')
tag('{"tag_name":""}')
tag('{"tag_name":"first","tag_name":"second"}')
tag('{"tag_name":123}')
tag('{"tag_name":true}')
tag('{"tag_name":1.0}')
tag('{"tag_name":["x"]}')
tag('{"tag_name":[["nested"]]}')
tag('{"tag_name":[]}')
tag('{"tag_name":["x","y"]}')
tag('{"tag_name":{}}')
tag('{"tag_name":[null]}')
tag('{"tag_name":[{}]}')
tag('{"tag_name":null}')
tag('{"other":1}')
tag("{}")
tag("{'tag_name':'lenient'}")
tag("{tag_name: bare}")
for status in (301, 302, 303, 307, 308):
    lt(rt(LATEST, status, loc(BASE + "/r2"), '{"tag_name":"body"}'), rt("/r2", body='{"tag_name":"redir-%d"}' % status))
for status in (300, 304, 305):
    lt(rt(LATEST, status, loc(BASE + "/r2"), '{"tag_name":"body"}' if status == 300 else ""),
       rt("/r2", body='{"tag_name":"redir-%d"}' % status))
lt(rt(LATEST, 302, loc("/r2")), rt("/r2", body='{"tag_name":"relative"}'))
lt(rt(LATEST, 302, None, '{"tag_name":"no-location"}'))
lt(rt(LATEST, 301))
lt(rt(LATEST, 302, loc(BASE + LATEST)))
lt(rt(LATEST, 302, loc(BASE + "/r2")), rt("/r2", 404))
lt(rt(LATEST, 302, loc(BASE + "/r2")), rt("/r2", 500, None, "x"))
for hops in (1, 3, 4, 5, 6):
    chain = [rt(LATEST if i == 0 else f"/c{i}", 302, loc(BASE + f"/c{i + 1}")) for i in range(hops)]
    lt(*chain, rt(f"/c{hops}", body='{"tag_name":"hops-%d"}' % hops))
for status in (400, 401, 403, 404, 410, 429, 500, 502, 503):
    tag('{"tag_name":"ignored"}', status)
tag("not json")
tag("{")
tag('{"tag_name":')
tag("{'tag_name'")
tag("[1,")
tag('{"tag_name":"x"} trailing')
tag('{"tag_name":"x"} null')
tag('{"tag_name":"x",}')
tag('{"tag_name":"bad \\u12G4"}')
tag("abc")
tag("[1,2]")
tag("[]")
tag('"quoted \\"string\\" \\u00e9 \\u2028 \\u0001 <&>"')
tag("123")
tag("-0")
tag("1.5e3")
tag("true")
tag("null")
tag("")
tag("   ")
tag('[{"a":[1,{"b":"c\\n"}],"d":null,"e":1.50,"f":true,"g":{}}]')
tag("{'a':1}")
tag("[1,,2]")
tag("null {\"tag_name\":\"x\"}")
tag('/* c */ {"tag_name":"commented"}')
tag(')]}\'\n{"tag_name":"prefixed"}')
lt(rt(LATEST, 200, {"Content-Type": "application/json; charset=utf-8"}, '{"tag_name":"typed"}'))
lt(rt("/other", body='{"tag_name":"wrong-path"}'))
lt(refuse=True)
add("latestTag", "not a script")
add("latestTag", "")
add("latestTag", '{"routes":[{"status":"200"}]}')
add("latestTag", '{"routes":[{"path":1}]}')
add("latestTag", '{"routes":[{"headers":{"A":1}}]}')
add("latestTag", '{"routes":[{"bodyBase64":"***"}]}')
add("latestTag", '{"routes":[{"body":5}]}')
add("latestTag", '{"routes":{}}')
add("latestTag", '{"refuse":"yes"}')
lt(rt(LATEST, 200, None, None, b64=base64.b64encode(b'{"tag_name":"b64-body"}').decode()))
lt(rt(LATEST, 200, None, "ignored", b64=base64.b64encode(b'{"tag_name":"b64-wins"}').decode()))
lt(rt(LATEST, 200, None, None, b64=None), rt(LATEST, 200, None, '{"tag_name":"second-route"}'))
lt(rt(LATEST, 200, None, '{"tag_name":"first-route"}'), rt(LATEST, 200, None, '{"tag_name":"second-route"}'))


# ---------------------------------------------------------------- releaseExists
def rx(tag_value: str, *routes: dict, **kw) -> None:
    add("releaseExists", tag_value, sc(*routes, **kw))


rx("1.13.10_4", rt(TAGS + "1.13.10_4", 200, None, "{}"))
rx("1.13.10_4", rt(TAGS + "1.13.10_4", 200))
rx("1.13.10_4", rt(TAGS + "1.13.10_4", 404))
rx("1.13.10_4", rt(TAGS + "1.13.10_4", 500))
rx("1.13.10_4", rt(TAGS + "1.13.10_4", 403))
rx("1.13.10_4", rt(TAGS + "1.13.10_4", 204))
rx("1.13.10_4", rt(TAGS + "1.13.10_4", 201, None, "x"))
rx("1.13.10_4", rt(TAGS + "1.13.10_4", 200, None, "x" * 5000))
rx("1.13.10_4")
rx("1.13.10_4", rt("/releases/tags/other", 200))
rx("1.13.10_4", refuse=True)
for status in (301, 302, 303, 307, 308):
    rx("2.0", rt(TAGS + "2.0", status, loc(BASE + "/x")), rt("/x", 200))
for status in (301, 302):
    rx("2.0", rt(TAGS + "2.0", status, loc(BASE + "/x")), rt("/x", 404))
rx("2.0", rt(TAGS + "2.0", 300, loc(BASE + "/x")), rt("/x", 200))
rx("2.0", rt(TAGS + "2.0", 304, loc(BASE + "/x")), rt("/x", 200))
rx("2.0", rt(TAGS + "2.0", 302, loc("/x")), rt("/x", 200))
rx("2.0", rt(TAGS + "2.0", 302))
rx("2.0", rt(TAGS + "2.0", 302, loc(BASE + TAGS + "2.0")))
for hops in (3, 4, 5):
    chain = [rt(TAGS + "3.0" if i == 0 else f"/c{i}", 302, loc(BASE + f"/c{i + 1}")) for i in range(hops)]
    rx("3.0", *chain, rt(f"/c{hops}", 200))
for t in ("v1.0.0", "1.2.3+build.5", "a-b.c_d", "0", "X", "1.13.10_4-rc1", "A" * 200, "9" * 40,
          "release-2026.12.12", "+", "-", "_", "1..2", "-1"):
    rx(t, rt(TAGS + t, 200))
rx("same.tag", rt(TAGS + "same.tag", 404), rt(TAGS + "same.tag", 200))
rx("1.0", rt(TAGS + "1.0", 200, {"Content-Type": "text/plain; charset=utf-16"}, "zz"))
for bad in ("", " ", "a b", "a/b", "a?b", "a#b", "a%20b", "caf\u00e9", "tag\n", "a\u0000b", "../x", "1.0;x", "a&b", "a=b",
            "\U0001F600"):
    rx(bad, rt("/", 200))
add("releaseExists", "1.0", "not a script")
add("releaseExists", "bad tag", "not a script")
add("releaseExists", "1.0", '{"routes":[{"status":"x"}]}')


# ---------------------------------------------------------------- launcherVersion
def make_zip(entries: dict[str, bytes], method: int = zipfile.ZIP_DEFLATED) -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as zf:
        for name, data in entries.items():
            info = zipfile.ZipInfo(name, date_time=(2020, 1, 1, 0, 0, 0))
            info.compress_type = method
            info.external_attr = 0o644 << 16
            zf.writestr(info, data)
    return buf.getvalue()


def b64(data: bytes) -> str:
    return base64.b64encode(data).decode()


def lv_zip(props: bytes | None, script: str = BOOT_OK, method: int = zipfile.ZIP_DEFLATED,
           extra: dict[str, bytes] | None = None) -> None:
    entries: dict[str, bytes] = dict(extra or {})
    if props is not None:
        entries[PROPS] = props
    add("launcherVersion", "Linux", "NULL", "NULL", b64(make_zip(entries, method)), script)


HOMEPAGE_OK = sc(rt(BOOT, body='{"version":"4.5.6"}'), rt(HOME, body=f'<a href="{BASE}/download/2.7.5/RuneLite.jar">dl</a>'))
KEY = "runelite.launcher.version="

lv_zip(f"{KEY}2.7.2\n".encode())
lv_zip(f"{KEY}2.7.2\n".encode(), method=zipfile.ZIP_STORED)
lv_zip(f"{KEY}2.7.2\r\n".encode())
lv_zip(f"{KEY}2.7.2\r\n".encode(), EMPTY)
lv_zip(f"{KEY}2.7.2".encode())
lv_zip(f"# comment\n\n#{KEY}9.9.9\nother=1\n{KEY}2.7.3\n{KEY}0.0.1\n".encode())
lv_zip(f"  {KEY}  2.7.4  \n".encode())
lv_zip(f"\t{KEY}\t2.7.5\t\n".encode())
lv_zip(f"\x01{KEY}2.7.6\x02\n".encode())
lv_zip(f"{KEY}\n".encode())
lv_zip(f"{KEY}   \n".encode())
lv_zip(f"{KEY}2.7.7=beta\n".encode())
lv_zip(f"x=1\r{KEY}2.7.8\ry=2\r".encode())
lv_zip(f"x=1\r\n\r\n{KEY}2.7.9\r\n".encode())
lv_zip(f"{KEY}A\n{KEY}B\n".encode())
lv_zip(f"{KEY}\\u0032.7\n".encode())
lv_zip(("x=1\n" * 20000 + f"{KEY}2.8.0\n").encode())
lv_zip(f"runelite.launcher.version =2.8.1\n".encode(), BOOT_OK)
lv_zip(f"RUNELITE.LAUNCHER.VERSION=2.8.2\n".encode(), BOOT_OK)
lv_zip(f"runelite.launcher.version.extra=2.8.3\n".encode(), BOOT_OK)
lv_zip(f"x={KEY}2.8.4\n".encode(), BOOT_OK)
lv_zip(f"other=1\n".encode(), BOOT_OK)
lv_zip(b"", BOOT_OK)
lv_zip(f"other=1\n".encode(), EMPTY)
lv_zip(f"other=1\n".encode(), boot_ := sc(rt(BOOT, body="{broken")))
lv_zip(f"other=1\n".encode(), sc(refuse=True))
lv_zip(f"other=1\n".encode(), sc(rt(BOOT, 302, loc(BASE + "/b2")), rt("/b2", body='{"version":"3.1.4"}')))
lv_zip(None, BOOT_OK)
lv_zip(None, EMPTY)
lv_zip(None, BOOT_OK, extra={"other/file.txt": b"hello", "net/runelite/launcher/": b""})
lv_zip(None, BOOT_OK, extra={"net/runelite/launcher/Launcher.class": b"\xca\xfe\xba\xbe"})
lv_zip(f"{KEY}2.9.1\n".encode(), BOOT_OK, extra={"META-INF/other": b"x"})
lv_zip(f"{KEY}2.9.2\n".encode(), BOOT_OK, extra={PROPS.upper(): b"x"})
valid_zip = make_zip({PROPS: f"{KEY}2.9.3\n".encode()})
add("launcherVersion", "Windows 10", "NULL", "NULL", b64(b"PK\x05\x06" + b"\x00" * 18), BOOT_OK)
add("launcherVersion", "Linux", "NULL", "NULL", b64(b"not a zip at all"), BOOT_OK)
add("launcherVersion", "Linux", "NULL", "NULL", b64(bytes(range(256)) * 4), BOOT_OK)
add("launcherVersion", "Linux", "NULL", "NULL", b64(valid_zip[: len(valid_zip) // 2]), BOOT_OK)
add("launcherVersion", "Linux", "NULL", "NULL", b64(valid_zip[:-10]), BOOT_OK)
add("launcherVersion", "Linux", "NULL", "NULL", b64(valid_zip + b"trailing"), BOOT_OK)
add("launcherVersion", "Linux", "NULL", "NULL", b64(b"PK\x03\x04"), EMPTY)
add("launcherVersion", "Linux", "NULL", "NULL", b64(b"x"), sc(refuse=True))
add("launcherVersion", "Mac OS X", "C:\\NoSuchVitaLiteDir", "C:\\NoSuchVitaLiteDir", b64(valid_zip), BOOT_OK)
add("launcherVersion", "Windows 11", "C:\\NoSuchVitaLiteDir", "NULL", b64(valid_zip), BOOT_OK)

# jar mode "MISSING": the homepage is scraped
for label, home in [
    ("one", f'<html><a href="{BASE}/download/2.7.5/RuneLite.jar">dl</a></html>'),
    ("two", f'<a href="{BASE}/download/2.7.6/A.jar">a</a><a href="{BASE}/download/9.9.9/B.jar">b</a>'),
    ("query", f'<a href="{BASE}/download/2.7.7/RuneLite.jar?raw=1">dl</a>'),
    ("single", f"<a href='{BASE}/download/2.7.8/RuneLite.jar'>dl</a>"),
    ("json", f'{{"url":"{BASE}/download/2.7.9/RuneLite.jar","x":1}}'),
    ("crlf", f'<html>\r\n<body>\r\n<a href="{BASE}/download/2.8.0/RuneLite.jar">dl</a>\r\n</body>\r\n</html>\r\n'),
    ("joined", f'<a href="{BASE}/down\nload/2.8.1/RuneLite.jar">dl</a>'),
    ("tab", f'x\t{BASE}/download/2.8.2/RuneLite.jar\ty'),
    ("greedy", f'{BASE}/download/2.8.3/RuneLite.jar.jar'),
    ("dotjar", f'{BASE}/download/2.8.4.jar'),
    ("slashes", f'{BASE}/download//2.8.5/x.jar'),
    ("slashes2", f'{BASE}/download//x.jar'),
    ("dl-dl", f'{BASE}/download/download/x.jar'),
    ("dl-slash-dl", f'{BASE}/download//download/x.jar'),
    ("twice", f'{BASE}/download/2.8.6/download/2.8.7/x.jar'),
    ("github", 'https://github.com/runelite/launcher/releases/download/2.7.2/RuneLite.jar'),
    ("nodownload", f'<a href="{BASE}/files/RuneLite.jar">dl</a>'),
    ("first-nodownload", f'{BASE}/foo.jar then {BASE}/download/2.8.8/x.jar'),
    ("nojar", "<html>nothing to see</html>"),
    ("empty", ""),
    ("jar-only", ".jar"),
    ("scheme-only", "http://.jar"),
    ("quote-stop", f'"{BASE}/download/2.8.9/a.jar"\'{BASE}/download/3.0.0/b.jar\''),
    ("big", "<p>filler</p>" * 5000 + f'{BASE}/download/3.0.1/RuneLite.jar'),
]:
    add("launcherVersion", "Linux", "NULL", "NULL", "MISSING", sc(rt(BOOT, body='{"version":"4.5.6"}'), rt(HOME, body=home)))
    if label in ("one", "nojar", "nodownload", "empty"):
        add("launcherVersion", "Linux", "NULL", "NULL", "MISSING", sc(rt(HOME, body=home)))
M = ("Linux", "NULL", "NULL", "MISSING")
add("launcherVersion", *M, sc(rt(BOOT, 200, None, '{"version":"4.5.6"}'), rt(HOME, 302, loc(BASE + "/home2")), rt("/home2", body=f"{BASE}/download/3.1.0/x.jar")))
add("launcherVersion", *M, sc(rt(HOME, 301, loc("/home3")), rt("/home3", body=f"{BASE}/download/3.1.1/x.jar")))
add("launcherVersion", *M, sc(rt(HOME, 302, None, f"{BASE}/download/3.1.2/x.jar")))
add("launcherVersion", *M, sc(rt(HOME, 302, loc(BASE + HOME))))
add("launcherVersion", *M, sc(rt(HOME, 308, loc(BASE + "/h"), f"{BASE}/download/3.1.3/x.jar"), rt("/h", body=f"{BASE}/download/3.1.4/x.jar")))
for status in (400, 403, 404, 500, 503):
    add("launcherVersion", *M, sc(rt(BOOT, 200, None, '{"version":"4.5.6"}'), rt(HOME, status, None, f"{BASE}/download/3.2.0/x.jar")))
add("launcherVersion", *M, sc(rt(BOOT, 200, None, '{"version":"4.5.6"}')))
add("launcherVersion", *M, sc(refuse=True))
add("launcherVersion", *M, sc(rt(HOME, 204)))
add("launcherVersion", *M, "not a script")

# jar mode "": the path comes from the OS name and the environment
WIN_HOME = sc(rt(BOOT, 200, None, '{"version":"4.5.6"}'), rt(HOME, 200, None, f"{BASE}/download/3.3.0/x.jar"))
for os_name, local, app, script in [
    ("Windows 10", "NULL", "NULL", WIN_HOME),
    ("Windows 10", "NULL", "NULL", EMPTY),
    ("Windows 11", "C:\\NoSuchVitaLiteDir\\Local", "NULL", WIN_HOME),
    ("Windows 11", "C:\\NoSuchVitaLiteDir\\Local", "C:\\Other\\Roaming", WIN_HOME),
    ("Windows 11", "NULL", "C:\\NoSuchVitaLiteDir\\AppData\\Roaming", WIN_HOME),
    ("Windows 11", "NULL", "NoSuchRoaming", WIN_HOME),
    ("Windows 11", "NULL", "C:\\NoSuchVitaLiteDir", WIN_HOME),
    ("Windows 11", "", "NULL", WIN_HOME),
    ("Windows 11", "NULL", "", WIN_HOME),
    ("WINDOWS SERVER", "C:\\NoSuch", "NULL", WIN_HOME),
    ("Darwin", "C:\\NoSuch", "NULL", WIN_HOME),
    ("Linux", "NULL", "NULL", WIN_HOME),
    ("Linux", "C:\\NoSuch", "C:\\NoSuch", WIN_HOME),
    ("Linux", "NULL", "NULL", EMPTY),
    ("", "NULL", "NULL", WIN_HOME),
    ("Mac OS X", "NULL", "NULL", WIN_HOME),
    ("Mac OS X", "NULL", "NULL", EMPTY),
    ("macOS", "C:\\NoSuch", "C:\\NoSuch", WIN_HOME),
    ("Mac Windows", "NULL", "NULL", WIN_HOME),
    ("FreeBSD", "NULL", "NULL", WIN_HOME),
    ("SunOS", "x", "y", WIN_HOME),
]:
    add("launcherVersion", os_name, local, app, "", script)
for bad in ("!!!", "A", "====", "QQ=", "QQ=x", "ab cd", "ab\ncd", "QUJD=", "\u00e9\u00e9\u00e9\u00e9", "QUJDRA===", "====QUJD"):
    add("launcherVersion", "Linux", "NULL", "NULL", bad, BOOT_OK)
add("launcherVersion", "Linux", "NULL", "NULL", "MISSING", "not a script")
add("launcherVersion", "Linux", "NULL", "NULL", "QQ", EMPTY)
add("launcherVersion", "Linux", "NULL", "NULL", "QQ==", EMPTY)


# ---------------------------------------------------------------- isShadedJar
SHADED = "/home/u/VitaLite/build/libs/VitaLite-1.13.10-shaded.jar"
for jar, cp in [
    (SHADED, SHADED),
    ("C:\\Users\\u\\VitaLite.jar", "C:\\Users\\u\\VitaLite.jar"),
    ("/x/y/VitaLite.jar", ""),
    ("/x/y/shaded", "/x/y/shaded"),
    ("/x/y/shaded/", "classes"),
    ("/x/y/build/classes/java/main/", "/x/y/build/classes/java/main/"),
    ("/x/y/build/classes/java/main/", ""),
    ("", ""),
    (".jar", ""),
    ("shaded", ""),
    ("/x/y/VitaLite.JAR", ""),
    ("/x/y/VitaLite.jar ", ""),
    ("/x/y/VitaLite.jar", "C:\\Program Files\\JetBrains\\IntelliJ IDEA 2024.1\\lib\\idea_rt.jar;/x/y/classes"),
    ("/x/y/VitaLite.jar", "C:\\Program Files\\JetBrains\\IntelliJ IDEA Community\\lib\\app.jar"),
    ("/x/y/VitaLite.jar", "/opt/idea/lib/idea_rt.jar:/x/y/classes"),
    ("/x/y/VitaLite.jar", "idea_rt.jar"),
    ("/x/y/VitaLite-shaded.jar", "/home/u/eclipse/plugins/x.jar"),
    ("/x/y/VitaLite.jar", "/home/u/eclipse-workspace/p/bin"),
    ("/x/y/VitaLite.jar", "eclipse"),
    ("/x/y/VitaLite.jar", "Eclipse"),
    ("/x/y/VitaLite.jar", "intellij idea"),
    ("/x/y/VitaLite.jar", "IntelliJ  IDEA"),
    ("/x/y/VitaLite.jar", "IDEA_RT.JAR"),
    ("/x/y/IntelliJ IDEA/VitaLite.jar", "/x/y/VitaLite.jar"),
    ("/eclipse/VitaLite.jar", "/x/y/VitaLite.jar"),
    ("/x/y/some-shaded-dir", "/x/y"),
    ("file:/x/y/VitaLite.jar", "/x/y/VitaLite.jar"),
    ("/x/y/VitaLite%20.jar", "/x/y/VitaLite.jar"),
    ("\u00e9.jar", "\u00e9"),
    ("/x/y/VitaLite.jar", "a" * 5000 + "eclipse"),
]:
    add("isShadedJar", jar, cp)


def main() -> None:
    repo_root = Path(__file__).resolve().parents[3]
    out_path = repo_root / "rust" / "inputs" / "versioning.jsonl"
    out_path.parent.mkdir(parents=True, exist_ok=True)
    with out_path.open("w", encoding="utf-8", newline="\n") as fh:
        for case in CASES:
            fh.write(json.dumps(case) + "\n")
    counts: dict[str, int] = {}
    for case in CASES:
        counts[case["fn"]] = counts.get(case["fn"], 0) + 1
    print(f"Wrote {len(CASES)} cases to {out_path}: {counts}")


if __name__ == "__main__":
    main()

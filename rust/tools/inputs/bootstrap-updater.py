#!/usr/bin/env python3
"""Deterministic input generator for the `bootstrap-updater` unit (RLUpdaterSeam).

Writes rust/inputs/bootstrap-updater.jsonl, one `{"fn": <export>, "args": [...]}` per line, for the three
seam exports: `platformMatches(os, arch, platformsJson)`, `retarget(text, version, target)` and
`runScenario(seedJson, launcherVersion, targetOrMode, os, arch, serverScriptJson)`.

`runScenario` plays `RLUpdater.runFor` against a temporary repository folder and a scripted loopback
server (`SeamHttpServer`): `{"refuse": bool, "routes": [{"path", "status", "headers", "body" | "bodyBase64"}]}`.
The literal `{BASE}` inside a header value or a `body` string becomes the server's base URL, so artifact
URLs in a served bootstrap document are written `{BASE}/dl/<name>`. The seed is
`{"dirExists": bool, "files": [{"name", "bodyBase64"}]}`; `targetOrMode` is `NULL` or the forced version.

Everything is derived from fixed names and payloads: no clock, no network, no home directory. Statuses
other than 200 appear only where the scenario needs them (a 404 is just a route nobody scripted), and no
case serves a malformed bootstrap document, a 1xx, 204 or 304 response, or a payload large enough to
matter, so every outcome is a deterministic function of the case.
"""

from __future__ import annotations

import base64
import hashlib
import json
from pathlib import Path

CASES: list[dict] = []
BASE = "{BASE}"
BOOT = "/bootstrap.json"


def add(fn: str, *args) -> None:
    CASES.append({"fn": fn, "args": list(args)})


def j(obj) -> str:
    return json.dumps(obj, separators=(",", ":"))


def b64(data: bytes) -> str:
    return base64.b64encode(data).decode()


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def payload(tag: str, n: int = 24) -> bytes:
    return hashlib.sha256(tag.encode()).digest()[:n]


# ------------------------------------------------------------------------------ platformMatches
def pm(os_: str, arch: str, platforms) -> None:
    add("platformMatches", os_, arch, platforms if isinstance(platforms, str) else j(platforms))


WIN, MAC, LIN, ANY = "Windows 10", "Mac OS X", "Linux", None
pm(WIN, "amd64", "NULL")
pm(LIN, "aarch64", "NULL")
pm(WIN, "amd64", [])
pm(MAC, "aarch64", [])
pm(WIN, "amd64", [{"name": "win", "arch": "x64"}])
pm(WIN, "x86", [{"name": "win", "arch": "x64"}])
pm(LIN, "amd64", [{"name": "win", "arch": "x64"}])
pm(MAC, "aarch64", [{"name": "macos", "arch": "aarch64"}])
pm(MAC, "x86_64", [{"name": "macos", "arch": "aarch64"}])
pm(LIN, "amd64", [{"name": "linux", "arch": "x64"}])
pm(LIN, "x86", [{"name": "linux", "arch": "x86"}])
pm(WIN, "amd64", [{"arch": "x64"}])
pm(LIN, "aarch64", [{"arch": "x64"}])
pm(WIN, "amd64", [{"name": None, "arch": "x64"}])
pm(WIN, "amd64", [{"name": "win"}])
pm(LIN, "amd64", [{"name": "win"}])
pm(WIN, "amd64", [{"name": "win", "arch": None}])
pm(LIN, "riscv64", [{}])
pm(WIN, "amd64", [{"name": "WIN", "arch": "X64"}])
pm(MAC, "arm64", [{"name": "MacOS", "arch": "AARCH64"}])
pm(LIN, "AMD64", [{"name": "LINUX", "arch": "x64"}])
pm("Darwin", "x86_64", [{"name": "win", "arch": "x64"}])  # "darwin" contains "win"
pm("Darwin", "x86_64", [{"name": "macos"}])
pm("Windows Server 2022", "AMD64", [{"name": "win", "arch": "x64"}])
pm("macOS 14", "arm64", [{"name": "macos", "arch": "aarch64"}])
pm("FreeBSD", "amd64", [{"name": "unknown", "arch": "x64"}])
pm("SunOS", "sparcv9", [{"name": "unknown", "arch": "unknown"}])
pm("", "", [{"name": "unknown", "arch": "unknown"}])
pm(LIN, "x86_64", [{"arch": "x86"}])  # "x86_64" is x64, never x86
pm(LIN, "i386", [{"arch": "x86"}])
pm(LIN, "i386", [{"arch": "unknown"}])
pm(LIN, "arm", [{"arch": "aarch64"}])
pm(LIN, "ppc64le", [{"arch": "unknown"}])
pm(LIN, "aarch64", [{"arch": "aarch64"}])
pm(WIN, "arm64", [{"name": "win", "arch": "aarch64"}])
pm(WIN, "amd64", [{"name": "linux", "arch": "x64"}, {"name": "win", "arch": "x64"}])
pm(WIN, "amd64", [{"name": "linux", "arch": "x64"}, {"name": "macos", "arch": "aarch64"}])
pm(MAC, "aarch64", [{"name": "win", "arch": "x64"}, {"name": "linux", "arch": "x64"}, {"name": "macos", "arch": "aarch64"}])
pm(LIN, "amd64", [{"name": "win", "arch": "x64"}, {"name": "macos"}, {"arch": "x64"}])
pm(LIN, "amd64", [{"name": "win", "arch": "x64"}, {"name": "macos"}, {"arch": "x86"}])
pm("WİNDOWS", "amd64", [{"name": "win"}])  # İ lower-cases to i + combining dot: no "win"
pm("WİNDOWS", "amd64", [{"name": "unknown"}])
pm(WIN, "amd64", [{"name": "w\u0131n"}])  # dotless i equalsIgnoreCase i
pm(WIN, "amd64", [{"name": "W\u0130N"}])  # capital dotted I
pm("SunOS", "amd64", [{"name": "un\u212anown"}])  # Kelvin sign equalsIgnoreCase k
pm("macOS", "arm64", [{"name": "maco\u017f"}])  # long s equalsIgnoreCase s
pm(WIN, "amd64", [{"name": "win", "arch": "x64", "unused": 1}])
pm(WIN, "amd64", [{"name": "win", "arch": "x64"}, {"name": "win", "arch": "x86"}])
pm("Windows 11", "amd64", [{"name": "win", "arch": "x64"}])
pm("Windows 11", "x86", [{"name": "win", "arch": "x86"}])
pm("windows", "AMD64", [{"name": "WIN"}])
pm("Win32", "x86", [{"name": "win", "arch": "x86"}])
pm(WIN, "i686", [{"name": "win", "arch": "unknown"}])  # no "x86" in "i686"
pm(LIN, "x86_64", [{"name": "linux", "arch": "x64"}, {"name": "linux", "arch": "aarch64"}])
pm(LIN, "aarch64", [{"name": "linux", "arch": "x64"}, {"name": "linux", "arch": "aarch64"}])
pm(MAC, "aarch64", [{"name": "macos", "arch": "x64"}, {"name": "macos", "arch": "aarch64"}])
pm(MAC, "x86_64", [{"name": "macos", "arch": "x64"}])
pm(MAC, "x86_64", [{"name": "macos", "arch": "aarch64"}])
pm(LIN, "armv7l", [{"arch": "unknown"}])
pm(LIN, "s390x", [{"arch": "unknown"}])
pm(LIN, "arm64-v8a", [{"arch": "aarch64"}])
pm("", "amd64", [{"name": "unknown"}])
pm(" Linux ", "amd64", [{"name": "linux"}])
pm("Windows\u00a0", "amd64", [{"name": "win"}])
pm("LINUX", "AMD64", [{"name": "Linux", "arch": "X64"}])
pm("Darwin", "arm64", [{"name": "macos", "arch": "aarch64"}])
pm(LIN, "amd64", [{"name": "linux", "arch": "x64", "extra": [1, 2]}])
pm(LIN, "amd64", [{"name": 5}])  # a number is read as text
pm(LIN, "amd64", [{"arch": True}])  # and so is a boolean

# input the seam rejects before the original sees it
pm(WIN, "amd64", "not json")
pm(WIN, "amd64", "{}")
pm(WIN, "amd64", "[1]")
pm(WIN, "amd64", '[{"name":"win"},"x"]')
pm(WIN, "amd64", "null")


# ------------------------------------------------------------------------------ retarget
def rt_(text: str, version: str, target: str) -> None:
    add("retarget", text, version, target)


R = "https://repo.runelite.net/net/runelite/client/1.13.10/client-1.13.10.jar"
rt_("client-1.13.10.jar", "1.13.10", "1.13.11")
rt_("runelite-api-1.13.10.jar", "1.13.10", "1.14.0")
rt_(R, "1.13.10", "1.13.11")
rt_("https://github.com/runelite/runelite/releases/download/runelite-parent-1.13.10/RuneLite.jar", "1.13.10", "1.13.9")
rt_("client-1.13.10-sources.jar", "1.13.10", "2")
rt_("guice-4.1.0-no_aop.jar", "1.13.10", "x")
rt_("client-1.13+4.jar", "1.13+4", "2.0")
rt_("client-a$1.jar", "a$1", "b")
rt_("x-(1).jar", "(1)", "[2]")
rt_("a-1x0.jar", "1.0", "2")
rt_("a-1.0.jar", "1.0", "2")
rt_("a-[b]-c.jar", "[b]", "c")
rt_("a-x|y.jar", "x|y", "z")
rt_("a-^x.jar", "^x", "y")
rt_("a-\\.jar", "\\", "/")
rt_("a-\\E-b", "\\E", "X")
rt_("a-\\Q-b", "\\Q", "X")
rt_("a-x\\Ey\\E-b", "x\\Ey\\E", "X")
rt_("1.0-client", "1.0", "2")
rt_("client-1.0", "1.0", "2")
rt_("client_1.0.jar", "1.0", "2")
rt_("client-1.0x.jar", "1.0", "2")
rt_("client-1.0.", "1.0", "2")
rt_("client/1.0/", "1.0", "2")
rt_("client-1.0-1.0.jar", "1.0", "2")
rt_("-1.0-1.0-1.0-", "1.0", "9")
rt_("--1.0--", "1.0", "X")
rt_("a/1.0.1.0/b", "1.0", "X")
rt_("client-10.jar", "1", "X")
rt_("a-1.jar", "1", "X")
rt_("a-11.jar", "1", "X")
rt_("a-.b", "", "X")
rt_("a--b", "", "X")
rt_("-.-", "", "X")
rt_("/", "", "X")
rt_("", "", "X")
rt_("//", "", "X")
rt_("a/b", "", "X")
rt_("a-/b", "", "X")
rt_("a---b", "-", "X")
rt_("-a-a-", "a", "X")
rt_("-aa-", "a", "X")
rt_("a-/-b", "/", "X")
rt_("a-.-b", ".", "X")
rt_("client-1-0.jar", "1-0", "2")
rt_("client-1.0.jar", "1.0", "$1")
rt_("client-1.0.jar", "1.0", "a\\b")
rt_("client-1.0.jar", "1.0", "\\$")
rt_("client-1.0.jar", "1.0", "${x}")
rt_("client-1.0.jar", "1.0", "&")
rt_("client-1.0.jar", "1.0", "")
rt_("client-1.0.jar", "1.0", "1.0")
rt_("client-h\u00e9llo.jar", "h\u00e9llo", "w\u00f6rld")
rt_("a-\U0001F600-b", "\U0001F600", "\U0001F642")
rt_("a-\u03a3\u038a\u03a3\u03a5-b", "\u03a3\u038a\u03a3\u03a5", "x")
rt_("a-\u03a3\u038a\u03a3\u03a5-b", "\u03c3\u03af\u03c3\u03c5", "x")
rt_("\u0130-1.0-\u0130", "1.0", "2")
rt_("\U0001d400-1.0.jar", "1.0", "2")
rt_("", "1.0", "2")
rt_("-1", "-1.0.jar", "x")
rt_("client-1.0.jar", "1.0", "\U0001d400\u00df")
rt_("client-RC.jar", "rc", "x")
rt_("a-1.1.jar", "1.1", "2")
rt_("a-1.10.jar", "1.1", "2")
rt_("a/1.1/a-1.1.jar", "1.1", "x")
rt_("a-11.jar", "1.1", "2")
rt_("x-1.0.0-1.0.jar", "1.0", "9")
rt_("runelite-api-1.13.10-runtime.jar", "1.13.10", "1.13.11")
rt_("https://repo.runelite.net/net/runelite/runelite-api/1.13.10/runelite-api-1.13.10-runtime.jar", "1.13.10", "1.14.0")
rt_("client-1.13.10.jar", "1.13.1", "x")
rt_("client-1.13.10.jar", "1.13.10", "1.13.10")
rt_("client-1.13.10.jar", "client", "x")
rt_("/client-1.13.10.jar", "client", "x")
rt_("-client-", "client", "x")
rt_("a-b-c", "b", "x")
rt_("a/b/c", "b", "x")
rt_("a.b.c", "b", "x")
rt_("a-b.c", "b", "x")
rt_("a-b/c", "b", "x")
rt_("a-b_c", "b", "x")
rt_("a-b c", "b", "x")
rt_("A-B-C", "b", "x")
rt_("a-\u00df-c", "\u00df", "ss")
rt_("a-\u00e9-c", "\u00e9", "e")
rt_("a-e\u0301-c", "e", "x")
rt_("a-\u4e2d\u6587-b", "\u4e2d\u6587", "zh")
for before in ("-", "/", ".", "_", ""):  # which neighbours let the version match
    for after in ("-", ".", "/", "_", ""):
        rt_(f"a{before}1.0{after}b", "1.0", "X")
for repl in ("$", "$$", "\\\\", "$a", "\\0", "${v}", "$0", "x$"):  # the target is taken literally
    rt_("a-1.0-b", "1.0", repl)
for ver in (".*", "\\d+", "a?", "a*", "{1}", "(?i)x", "[", "]", "(", ")", "+", "?"):  # the version is quoted
    rt_(f"a-{ver}-b", ver, "X")


# ------------------------------------------------------------------------------ runScenario
def rt(path: str, status: int | None = None, headers: dict | None = None, body: str | None = None,
       data: bytes | None = None) -> dict:
    route: dict = {"path": path}
    if status is not None:
        route["status"] = status
    if headers is not None:
        route["headers"] = headers
    if body is not None:
        route["body"] = body
    if data is not None:
        route["bodyBase64"] = b64(data)
    return route


def sc(*routes: dict, refuse: bool | None = None) -> str:
    script: dict = {}
    if refuse is not None:
        script["refuse"] = refuse
    if routes:
        script["routes"] = list(routes)
    return j(script)


def seed(*files: tuple[str, bytes], dir_exists: bool | None = None) -> str:
    doc: dict = {}
    if dir_exists is not None:
        doc["dirExists"] = dir_exists
    if files:
        doc["files"] = [{"name": n, **({"bodyBase64": b64(d)} if d else {})} for n, d in files]
    return j(doc)


class Art:
    """One bootstrap artifact and the route that serves it."""

    def __init__(self, name: str, data: bytes | None = None, path: str | None = None, hash_=True,
                 platform=None):
        self.name = name
        self.data = payload(name) if data is None else data
        self.path = path or "/dl/" + name
        self.hash = sha(self.data) if hash_ is True else hash_
        self.platform = platform

    def entry(self) -> dict:
        e: dict = {"name": self.name, "path": BASE + self.path}
        if self.hash:
            e["hash"] = self.hash
        if self.platform is not None:
            e["platform"] = self.platform
        return e

    def route(self) -> dict:
        return rt(self.path, data=self.data)


def boot(version: str | None, arts: list[Art] | None, **extra) -> str:
    doc: dict = {} if version is None else {"version": version}
    if arts is not None:
        doc["artifacts"] = [a.entry() for a in arts]
    doc.update(extra)
    return j(doc)


def run(seed_json: str, script: str, target: str = "NULL", os_: str = WIN, arch: str = "amd64",
        launcher: str = "2.7.1") -> None:
    add("runScenario", seed_json, launcher, target, os_, arch, script)


def world(arts: list[Art], seed_json: str = "{}", version: str | None = "1.0", target: str = "NULL",
          os_: str = WIN, arch: str = "amd64", routes=(), boot_route: dict | None = None, serve: bool = True,
          **extra) -> None:
    """A bootstrap document listing `arts`, `routes` after it. The artifacts' own routes come first (when
    `serve`): the recorder mutates the first two leaves of a script, which must not be a status code, a
    redirect target or the document itself."""
    br = boot_route or rt(BOOT, body=boot(version, arts, **extra))
    run(seed_json, sc(*([a.route() for a in arts] if serve else []), br, *routes), target, os_, arch)


PAD = rt("/pad", body="pad")  # a script's first route when nothing else may be
CLIENT, API = Art("client-1.0.jar"), Art("runelite-api-1.0.jar")
LIB = Art("guice-4.1.0.jar")  # a name without the version: never retargeted
NAMES = ["client", "runelite-api", "runelite-client", "http-api", "injected-client", "jshell", "rlawt",
         "discord", "flatlaf", "gson", "guava", "guice", "javax-inject", "jna", "jna-platform",
         "logback-classic", "logback-core", "lombok", "netty", "okhttp", "okio", "slf4j-api",
         "commons-text", "commons-lang3", "commons-csv", "rxjava"]


def many(n: int, shared: bool = True) -> list[Art]:
    """`n` artifacts named like the real ones; they all serve one blob so the script stays small."""
    blob = payload("blob")
    return [Art(f"{NAMES[i]}-1.0.jar", blob, "/blob" if shared else None, hash_=False) for i in range(n)]


def blob_world(arts: list[Art]) -> None:
    run("{}", sc(rt(BOOT, body=boot("1.0", arts)), rt("/blob", data=payload("blob"))))


# fresh repositories: one, three, thirteen (the resize), twenty and twenty-six (the second resize) artifacts
world([CLIENT])
world([CLIENT], seed(dir_exists=False))
world([CLIENT, API, LIB])
world([CLIENT, API, LIB], seed(dir_exists=False))
blob_world(many(13))
blob_world(many(20))
blob_world(many(26))
world([Art("\u00fcn\u00ef-1.0.jar", b"unicode name", "/dl/unicode.jar")])

# already up to date, hash compared without case, files without a hash kept as they are
world([CLIENT], seed((CLIENT.name, CLIENT.data)))
world([CLIENT, API], seed((CLIENT.name, CLIENT.data), (API.name, API.data)))
world([Art("client-1.0.jar", hash_=sha(payload("client-1.0.jar")).upper())], seed((CLIENT.name, CLIENT.data)))
world([Art("client-1.0.jar", hash_=False)], seed((CLIENT.name, b"different content")))
world([CLIENT, API, LIB], seed((API.name, API.data)))  # one of three present: two downloads

# deletions: stale, wrong hash, leftover .part, several, a plain text file
world([CLIENT], seed(("stale.jar", b"old")))
world([], seed(("stale.jar", b"old")))
world([CLIENT], seed((CLIENT.name, b"corrupt")))
world([CLIENT], seed((CLIENT.name + ".part", b"half a download")))
world([CLIENT, API], seed(("c-stale.jar", b"c"), ("a-stale.jar", b"a"), ("b.txt", b"b"), (API.name, API.data)))
world([CLIENT], seed((CLIENT.name, CLIENT.data), ("notes.txt", b"notes")))
world([CLIENT], seed(("h\u00e9llo.jar", b"x"), ("Zebra.jar", b"z"), ("alpha.jar", b"a")))
world([], seed(("a.jar", b"a"), ("B.jar", b"b"), ("c.jar", b"c")))

# a forced target version: names and paths are retargeted, a changed name drops its hash
run("{}", sc(rt(BOOT, body=j({"version": "1.0", "artifacts": [
    {"name": "client-1.0.jar", "path": BASE + "/1.0/client-1.0.jar", "hash": sha(b"original")}]})),
    rt("/1.1/client-1.1.jar", data=b"retargeted")), target="1.1")
run(seed(("client-1.0.jar", b"old")), sc(rt(BOOT, body=j({"version": "1.0", "artifacts": [
    {"name": "client-1.0.jar", "path": BASE + "/1.0/client-1.0.jar"}]})),
    rt("/1.1/client-1.1.jar", data=b"retargeted")), target="1.1")
run("{}", sc(rt(BOOT, body=j({"version": "1.0", "artifacts": [
    {"name": "guice-4.1.0.jar", "path": BASE + "/1.0/guice.jar", "hash": sha(b"guice")}]})),
    rt("/1.1/guice.jar", data=b"guice")), target="1.1")
world([CLIENT], target="1.0")
world([CLIENT], target="")
run("{}", sc(rt(BOOT, body=j({"version": "1.0", "artifacts": [
    {"name": "client-1.0.jar", "path": BASE + "/x/client-1.0.jar"}]})),
    rt("/x/client-$1.jar", data=b"dollar")), target="$1")
run(seed(("client-1.1.jar", b"already")), sc(rt(BOOT, body=j({"version": "1.0", "artifacts": [
    {"name": "client-1.0.jar", "path": BASE + "/1.0/client-1.0.jar"}]}))), target="1.1")

# platform filtering: win/x64, macos/aarch64, linux/x64 and a universal artifact
PLAT = [
    Art("win-1.0.jar", platform=[{"name": "win", "arch": "x64"}]),
    Art("mac-1.0.jar", platform=[{"name": "macos", "arch": "aarch64"}]),
    Art("linux-1.0.jar", platform=[{"name": "linux", "arch": "x64"}]),
    Art("all-1.0.jar"),
]
for os_, arch in [(WIN, "amd64"), (LIN, "aarch64"), (MAC, "aarch64"), ("Darwin", "x86_64"), ("FreeBSD", "riscv64")]:
    world(PLAT, os_=os_, arch=arch)
world([Art("a-1.0.jar", platform=[{"arch": "x64"}]), Art("b-1.0.jar", platform=[{"name": "linux"}]),
       Art("c-1.0.jar", platform=[]), Art("d-1.0.jar", platform=[{}]),
       Art("e-1.0.jar", platform=[{"name": "linux", "arch": "x64"}, {"name": "win", "arch": "x64"}])])
world(PLAT, seed(("win-1.0.jar", payload("win-1.0.jar")), ("mac-1.0.jar", payload("mac-1.0.jar"))))

# redirects: the bootstrap document, an artifact, every followed code in one chain, too many hops
world([CLIENT], boot_route=rt(BOOT, 302, {"Location": BASE + "/b2"}),
      routes=[rt("/b2", body=boot("1.0", [CLIENT]))])
world([CLIENT], serve=False, routes=[rt(CLIENT.path, 302, {"Location": BASE + "/real/client.jar"}),
                                     rt("/real/client.jar", data=CLIENT.data)])
world([CLIENT], boot_route=rt(BOOT, 301, {"Location": BASE + "/r1"}),
      routes=[rt("/r1", 307, {"Location": BASE + "/r2"}), rt("/r2", 308, {"Location": BASE + "/r3"}),
              rt("/r3", 303, {"Location": BASE + "/b2"}), rt("/b2", body=boot("1.0", [CLIENT]))])
world([CLIENT], boot_route=rt(BOOT, 302, {"Location": BASE + "/r1"}),
      routes=[rt(f"/r{i}", 302, {"Location": BASE + f"/r{i + 1}"}) for i in range(1, 5)]
      + [rt("/r5", body=boot("1.0", [CLIENT]))])
world([CLIENT], boot_route=rt(BOOT, 302))
world([CLIENT], boot_route=rt(BOOT, 300, {"Location": BASE + "/b2"}), routes=[rt("/b2", body=boot("1.0", [CLIENT]))])
# a relative Location resolves against the request URL (`..` above the root, dot segments in an absolute path,
# an empty value and a lone query are left out: `java.net.URI.resolve` and the `url` crate differ there)
for loc in ("/b2", "b2", "./b2", "/b2?x=1", "/b2#top"):
    world([CLIENT], boot_route=rt(BOOT, 302, {"Location": loc}), routes=[rt("/b2", body=boot("1.0", [CLIENT]))])
world([CLIENT], serve=False, routes=[rt(CLIENT.path, 301, {"Location": "/real/client.jar"}),
                                     rt("/real/client.jar", data=CLIENT.data)])
for code in (301, 303, 307, 308):  # every followed code on an artifact download
    world([CLIENT], serve=False, routes=[rt(CLIENT.path, code, {"Location": BASE + "/real/client.jar"}),
                                         rt("/real/client.jar", data=CLIENT.data)])
for code in (403, 503):  # refusals are reported with their status
    run("{}", sc(rt(BOOT, body=boot("1.0", [CLIENT])), rt(CLIENT.path, code, body="no")))
    world([CLIENT], seed(("x.jar", b"x")), boot_route=rt(BOOT, code, body="no"))

# the bootstrap document cannot be fetched: tolerated when a .jar is already there, else an error
world([CLIENT], seed(("x.jar", b"x")), boot_route=rt(BOOT, 500, body="boom"))
run(seed(("x.jar", b"x")), sc())
run(seed(("x.jar", b"x")), sc(refuse=True))
run("{}", sc(PAD, rt(BOOT, 500, body="boom")))
run("{}", sc())
run(seed(("notes.txt", b"n")), sc())
run(seed(dir_exists=False), sc())
run("{}", sc(refuse=True))
run(seed(dir_exists=False), sc(refuse=True))
run(seed(("x.jar.part", b"p"), ("x.jar", b"x"), ("y.txt", b"y")), sc())

# artifact downloads that fail
for bad in ("relative/x-1.0.jar", "ftp://example.invalid/x-1.0.jar"):  # the JDK's URI checks
    run("{}", sc(rt(BOOT, body=j({"version": "1.0", "artifacts": [{"name": "x-1.0.jar", "path": bad}]}))))
run("{}", sc(rt(BOOT, body=boot("1.0", [CLIENT]))))
run("{}", sc(rt(BOOT, body=boot("1.0", [CLIENT])), rt(CLIENT.path, 500, body="boom")))
world([Art("client-1.0.jar", data=b"served bytes", hash_=sha(b"expected bytes"))])
world([CLIENT, Art("zz-1.0.jar", data=b"served", hash_=sha(b"expected"))])
run("{}", sc(rt(BOOT, body=boot("1.0", [CLIENT])), rt(CLIENT.path)))

# unusual bootstrap documents
run("{}", sc(rt(BOOT, body=boot("1.0", None))))
run("{}", sc(rt(BOOT, body="{}")))
run("{}", sc(rt(BOOT)))
run(seed(("old.jar", b"o")), sc(rt(BOOT, body=boot("1.0", None))))
run("{}", sc(rt(BOOT, body=j({"version": "1.0", "artifacts": [{"path": BASE + "/x"}]}))))
run("{}", sc(rt(BOOT, body=j({"version": "1.0", "artifacts": [{"name": "x-1.0.jar"}]}))))
run("{}", sc(rt(BOOT, body=j({"artifacts": [{"name": "x-1.0.jar", "path": BASE + "/x"}]}))))
run("{}", sc(rt(BOOT, body=j({"artifacts": []}))))
run(seed(("old.jar", b"o")), sc(rt(BOOT, body=j({"artifacts": []}))), target="2.0")
for doc in ("[1]", " [1]", "\n\n  [1]", '"text"', "5", "-1.5e3", "true", "false", "null", "  null  ", "", "  ",
            "abc", "[", "'x'", "\ufeff{}", "\ufeff[1]", "-0", "0", "01", "1.5", "12345678901234567890",
            "-9223372036854775808", "9223372036854775808", "TRUE", "False", "truex", "NULL", "nullx", "1 2",
            "5abc", "1.", "-", "1e5"):  # not an object: Gson names the token it met and where
    run("{}", sc(PAD, rt(BOOT, body=doc)))
world([Art("dup-1.0.jar", b"first", "/dl/first"), Art("dup-1.0.jar", b"second", "/dl/second"), CLIENT])
world([Art("dup-1.0.jar", b"first", "/dl/first", hash_=False), Art("dup-1.0.jar", b"second", "/dl/second"),
       Art("dup-1.0.jar", b"third", "/dl/third", hash_=False)])
world([CLIENT], clientJvm9Arguments=["-Xmx512m"], launcherWindowsEnv={"A": "b"}, requiredLauncherVersion="2.0")
run("{}", sc(rt(BOOT, body=j({"version": "1.0", "artifacts": [
    {"name": "client-1.0.jar", "path": BASE + "/dl/client-1.0.jar", "diffs": [], "unknown": {"x": 1}}]})),
    CLIENT.route()))

# input the seam rejects: bad JSON, bad seed shapes, bad names, bad base64, bad scripts
run("not json", "{}")
run("{}", "not json")
run("[]", "{}")
run("{}", "[]")
run('{"files":{}}', "{}")
run('{"files":[1]}', "{}")
run('{"files":[{}]}', "{}")
run('{"files":[{"name":5}]}', "{}")
run('{"files":[{"name":"a/b"}]}', "{}")
run('{"files":[{"name":"a\\\\b"}]}', "{}")
run('{"files":[{"name":"x..y"}]}', "{}")
run('{"files":[{"name":""}]}', "{}")
run('{"files":[{"name":"a.jar","bodyBase64":"%%%"}]}', "{}")
run('{"files":[{"name":"a.jar","bodyBase64":5}]}', "{}")
run('{"files":[{"name":"a.jar","bodyBase64":null}]}', sc())
run('{"dirExists":"yes"}', sc())
run('{"dirExists":null}', sc())
run("{}", '{"routes":{}}')
run("{}", '{"routes":[1]}')
run("{}", '{"routes":[{"status":"200"}]}')
run("{}", '{"routes":[{"path":5}]}')
run("{}", '{"routes":[{"headers":[]}]}')
run("{}", '{"routes":[{"headers":{"A":5}}]}')
run("{}", '{"routes":[{"bodyBase64":"%%%"}]}')
run("{}", '{"routes":[{"body":5}]}')
run("{}", '{"refuse":"true"}')
run("{}", sc(), launcher="")
run("{}", sc(), target="1.2.3", launcher="9.9.9")


def main() -> None:
    repo_root = Path(__file__).resolve().parents[3]
    out_path = repo_root / "rust" / "inputs" / "bootstrap-updater.jsonl"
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

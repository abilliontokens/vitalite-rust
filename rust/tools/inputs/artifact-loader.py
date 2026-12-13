#!/usr/bin/env python3
"""Deterministic input generator for the `artifact-loader` unit (ArtifactLoaderSeam).

Writes rust/inputs/artifact-loader.jsonl, one `{"fn": "loadScenario", "args": [seed, forced, script]}` per
line. `seed` is `{"dirExists": bool, "jars": [{"name", "bodyBase64"}]}` (the repository folder the loader
lists), `forced` is `forced.runelite.version` or "" and `script` is the `SeamHttpServer` script
(`{"refuse": bool, "routes": [{"path", "status", "headers", "body" | "bodyBase64"}]}`, `{BASE}` inside a
header value or a `body` string becoming the server's base URL) that serves the bootstrap document and the
gamepack.

Every jar is built here. Unsigned ones come from `zipfile` with fixed timestamps and payloads derived from
tags. Signed ones come from JDK 11's own `keytool` and `jarsigner` (JAVA_HOME or the Gradle JDK 11 below)
with fixed names, algorithms, validity start and passwords. Key pairs and EC signatures are random, so the
keystores and the signed jars are cached in `<temp>/vitalite-artifact-loader-inputs` and reused: a second run
writes the same file, and deleting that folder makes the next run draw new keys (the recording then has to be
redone, which is what `record` does anyway). Tampered jars are the signed ones rewritten with `zipfile`, so
their zip structure stays valid and only the signed bytes differ.
"""

from __future__ import annotations

import base64
import hashlib
import io
import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
OUT = ROOT / "rust" / "inputs" / "artifact-loader.jsonl"
CACHE = Path(tempfile.gettempdir()) / "vitalite-artifact-loader-inputs"
GRADLE_JDK = Path(r"C:\Users\james\.gradle\jdks\jdk-11.0.32.1+1")
PASS = "changeit"
VER = "1.13.10"
CASES: list[dict] = []


def j(obj) -> str:
    return json.dumps(obj, separators=(",", ":"))


def b64(data: bytes) -> str:
    return base64.b64encode(data).decode()


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


# ------------------------------------------------------------------------------------------ payloads
def blob(tag: str, n: int) -> bytes:
    out, i = b"", 0
    while len(out) < n:
        out += hashlib.sha256(f"{tag}/{i}".encode()).digest()
        i += 1
    return out[:n]


def cls(tag: str, n: int | None = None) -> bytes:
    """Class-file-looking bytes: magic, a compressible run, then incompressible filler."""
    n = n if n is not None else 40 + int(sha(tag.encode())[:2], 16) % 200
    return b"\xca\xfe\xba\xbe\x00\x00\x00\x37" + (tag.encode() + b";") * 3 + blob(tag, n)


# ------------------------------------------------------------------------------------------ zip files
class NoSeek(io.RawIOBase):
    """A write-only stream `zipfile` cannot seek in, so its entries get data descriptors."""

    def __init__(self) -> None:
        self.buf, self.pos = bytearray(), 0

    def writable(self) -> bool:
        return True

    def write(self, b) -> int:
        self.buf += b
        self.pos += len(b)
        return len(b)

    def tell(self) -> int:
        return self.pos


def zinfo(name: str, method: int, date=(2020, 1, 1, 0, 0, 0)) -> zipfile.ZipInfo:
    zi = zipfile.ZipInfo(name, date)
    zi.compress_type = method
    zi.external_attr = (0o755 << 16 | 0x10) if name.endswith("/") else (0o644 << 16)
    return zi


def build_zip(entries, comment: bytes = b"", prefix: bytes = b"", stream: bool = False, zip64: bool = False) -> bytes:
    """`entries` are `(name, data)` or `(name, data, "s")` for stored; a name ending in `/` is a folder."""
    sink = NoSeek() if stream else io.BytesIO()
    with zipfile.ZipFile(sink, "w") as zf:
        for e in entries:
            name, data = e[0], e[1]
            method = zipfile.ZIP_STORED if len(e) > 2 and e[2] == "s" else zipfile.ZIP_DEFLATED
            if name.endswith("/") or not (stream or zip64):
                zf.writestr(zinfo(name, method), data)
            else:
                with zf.open(zinfo(name, method), "w", force_zip64=zip64) as f:
                    f.write(data)
        zf.comment = comment
    raw = bytes(sink.buf) if stream else sink.getvalue()
    return prefix + raw


def rewrite(jar: bytes, fn=None, drop=(), add=()) -> bytes:
    """The same entries in the same order with `fn(name, data)` applied, minus `drop`, plus `add`."""
    zin, out = zipfile.ZipFile(io.BytesIO(jar)), io.BytesIO()
    with zipfile.ZipFile(out, "w") as zout:
        for info in zin.infolist():
            if info.filename in drop:
                continue
            data = zin.read(info.filename)
            zi = zinfo(info.filename, info.compress_type, info.date_time)
            zout.writestr(zi, fn(info.filename, data) if fn else data)
        for name, data in add:
            zout.writestr(zinfo(name, zipfile.ZIP_DEFLATED), data)
    return out.getvalue()


def append(jar: bytes, entries) -> bytes:
    """Entries appended after the existing ones (the original bytes stay), like adding to a signed jar."""
    buf = io.BytesIO(jar)
    with zipfile.ZipFile(buf, "a") as zf:
        for name, data in entries:
            zf.writestr(zinfo(name, zipfile.ZIP_DEFLATED), data)
    return buf.getvalue()


def flip(data: bytes, at: int = -1) -> bytes:
    b = bytearray(data)
    b[at] ^= 0x01
    return bytes(b)


def plain_jar(tag: str, rl: int = 3, other: int = 3, extras: bool = True) -> bytes:
    es = [(f"net/runelite/{tag}/R{i}.class", cls(f"{tag}-rl{i}")) for i in range(rl)]
    es += [(f"com/other/{tag}/O{i}.class", cls(f"{tag}-ot{i}"), "s" if i % 2 else "d") for i in range(other)]
    if extras:
        es += [(f"res/{tag}/data.txt", f"text of {tag}\n".encode()), (f"res/{tag}/nested/deeper/x.bin", blob(tag, 90))]
    return build_zip(es)


# ------------------------------------------------------------------------------------------ JDK tools
def jdk_tool(name: str) -> str:
    home = Path(os.environ.get("JAVA_HOME", GRADLE_JDK))
    exe = home / "bin" / (name + (".exe" if os.name == "nt" else ""))
    if not exe.exists():
        exe = GRADLE_JDK / "bin" / (name + (".exe" if os.name == "nt" else ""))
    return str(exe)


def run(*cmd: str) -> None:
    r = subprocess.run(list(cmd), capture_output=True, text=True)
    if r.returncode != 0:
        sys.exit(f"{' '.join(cmd)}\n{r.stdout}\n{r.stderr}")


def keytool(*args: str) -> None:
    run(jdk_tool("keytool"), "-storetype", "PKCS12", "-storepass", PASS, "-keypass", PASS, *args)


def keystore(label: str, keyalg: str = "RSA", size: int = 2048, sigalg: str = "SHA256withRSA", dn: str | None = None, ext: str | None = None) -> Path:
    CACHE.mkdir(parents=True, exist_ok=True)
    ks = CACHE / f"{label}.p12"
    if not ks.exists():
        group = {256: "secp256r1", 384: "secp384r1", 521: "secp521r1"}[size] if keyalg == "EC" else None
        key = ["-groupname", group] if group else ["-keysize", str(size)]
        keytool("-genkeypair", "-alias", "k", "-keyalg", keyalg, *key, "-sigalg", sigalg,
                "-dname", dn or f"CN=VitaLite Artifact Loader {label}, O=VitaLite", "-validity", "36500",
                "-startdate", "2020/01/01 00:00:00", "-keystore", str(ks), *(["-ext", ext] if ext else []))
    return ks


def chain_keystore() -> Path:
    """leaf -> intermediate -> root, as `jarsigner` would embed it."""
    ks = CACHE / "chain.p12"
    if ks.exists():
        return ks
    CACHE.mkdir(parents=True, exist_ok=True)
    common = ["-keyalg", "RSA", "-keysize", "2048", "-sigalg", "SHA256withRSA", "-validity", "36500",
              "-startdate", "2020/01/01 00:00:00", "-keystore", str(ks)]
    keytool("-genkeypair", "-alias", "root", "-dname", "CN=VitaLite Test Root, O=VitaLite", "-ext", "bc:c", *common)
    prev = "root"
    for alias, dn, ext in (("inter", "CN=VitaLite Test Intermediate, O=VitaLite", "bc:c"), ("k", "CN=VitaLite Test Leaf, O=VitaLite", None)):
        csr, pem = CACHE / f"{alias}.csr", CACHE / f"{alias}.pem"
        keytool("-genkeypair", "-alias", alias, "-dname", dn, *common)
        keytool("-certreq", "-alias", alias, "-file", str(csr), "-keystore", str(ks))
        gen = ["-gencert", "-alias", prev, "-infile", str(csr), "-outfile", str(pem), "-rfc", "-validity", "36500",
               "-startdate", "2020/01/01 00:00:00", "-keystore", str(ks)]
        keytool(*gen, *(["-ext", ext] if ext else []))
        keytool("-importcert", "-alias", alias, "-file", str(pem), "-noprompt", "-keystore", str(ks))
        prev = alias
    return ks


def sign(jar: bytes, ks: Path, sigfile: str, digestalg: str = "SHA-256", sigalg: str | None = None, alias: str = "k") -> bytes:
    key = sha(jar + ks.read_bytes() + f"{sigfile}/{digestalg}/{sigalg}/{alias}".encode())[:24]
    cached = CACHE / f"signed-{key}.jar"
    if not cached.exists():
        src, dst = CACHE / f"in-{key}.jar", CACHE / f"out-{key}.jar"
        src.write_bytes(jar)
        cmd = [jdk_tool("jarsigner"), "-keystore", str(ks), "-storepass", PASS, "-keypass", PASS, "-sigfile", sigfile,
               "-digestalg", digestalg, "-signedjar", str(dst)]
        run(*cmd, *(["-sigalg", sigalg] if sigalg else []), str(src), alias)
        dst.replace(cached)
        src.unlink()
    return cached.read_bytes()


# ------------------------------------------------------------------------------------------ cases
def gp_jar(tag: str = "gp") -> bytes:
    return build_zip([
        (f"{tag}A.class", cls(f"{tag}A")), (f"{tag}B.class", cls(f"{tag}B"), "s"), (f"{tag}C.class", cls(f"{tag}C")),
        ("pkg/", b""), (f"pkg/{tag}Sub.class", cls(f"{tag}Sub")), (f"pkg/deep/{tag}Deep.class", cls(f"{tag}Deep")),
        ("readme.txt", b"not a class"), (f"{tag}D.CLASS", b"upper-case suffix"), ("e.class.bak", b"no"),
    ])


def gp_path(ver: str = VER) -> str:
    return f"/net/runelite/injected-client/{ver}/injected-client-{ver}.jar"


def route(path: str, status: int = 200, body: bytes | str | None = None, headers: dict | None = None) -> dict:
    r: dict = {"path": path, "status": status}
    if headers:
        r["headers"] = headers
    if isinstance(body, bytes):
        r["bodyBase64"] = b64(body)
    elif body is not None:
        r["body"] = body
    return r


def serve(gp: bytes | None = None, ver: str = VER, extra: list | None = None, bootstrap: str | None = None, refuse: bool = False) -> dict:
    routes = [] if gp is None else [route(gp_path(ver), 200, gp)]
    if bootstrap is not None:
        routes.append(route("/bootstrap.json", 200, bootstrap))
    s: dict = {"routes": routes + (extra or [])}
    if refuse:
        s["refuse"] = True
    return s


def case(jars, forced: str = VER, script=None, dir_exists: bool = True, seed: str | None = None) -> None:
    seed = seed if seed is not None else j({"dirExists": dir_exists, "jars": [{"name": n, "bodyBase64": b64(b)} for n, b in jars]})
    script = script if script is not None else serve(gp_jar())
    CASES.append({"fn": "loadScenario", "args": [seed, forced, script if isinstance(script, str) else j(script)]})


def main() -> None:
    gp = gp_jar()
    # ---- unsigned jars: buckets, resources, folders, overwrites, filters
    case([])
    case([], dir_exists=False)
    case([("lib.jar", build_zip([]))])
    rich = build_zip([
        ("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\r\nCreated-By: test\r\n\r\n"),
        ("META-INF/services/x.Service", b"impl\n"), ("net/", b""), ("net/runelite/", b""),
        ("net/runelite/api/Client.class", cls("Client")), ("net/runelite/api/Empty.class", b""),
        ("net/runelitefoo/Prefix.class", cls("Prefix")), ("net/runelite.class", cls("RlTop")),
        ("net/Runelite/Case.class", cls("Case")), ("netx/runelite/NotRl.class", cls("NotRl")),
        ("com/google/Gson.class", cls("Gson"), "s"), ("com/google/inner/Deep$Inner.class", cls("Inner")),
        ("module-info.class", cls("module")), ("Top.class", cls("Top")),
        ("META-INF/versions/9/p/V.class", cls("V")), ("p/Caf\u00e9.class", cls("Cafe")), ("p/with space.class", cls("Space")),
        ("p/dir.class/", b""), ("p/x.class.bak", b"bak"), ("images/icon.png", blob("png", 3000)), ("images/", b""),
        ("big/Big.class", cls("big", 70000)), ("big/BigStored.class", cls("bigs", 70000), "s"), ("big/Zero.txt", b""),
    ])
    case([("rich.jar", rich)])
    case([("B.jar", plain_jar("b")), ("a.jar", plain_jar("a")), ("_c.jar", plain_jar("c")), ("Z.jar", plain_jar("z"))])
    dup = lambda t, k: build_zip([("net/runelite/Dup.class", cls(f"dup-{t}")), (f"p/Dup2.class", cls(f"dup2-{t}")), (f"p/Only{t}.class", cls(f"only-{t}", k))])
    case([("lib-b.jar", dup("b", 50)), ("lib-a.jar", dup("a", 60)), ("lib-c.jar", dup("c", 70))])
    many = build_zip([(f"net/runelite/many/M{i}.class", cls(f"m{i}", 30 + i % 90)) for i in range(150)]
                     + [(f"org/many/N{i}.class", cls(f"n{i}", 30 + i % 70)) for i in range(150)])
    case([("many.jar", many)])
    case([(n, plain_jar(n.split(".")[0].replace("-", "").replace("_", ""), 1, 1)) for n in (
        "guice-4.0.jar", "javax.inject.jar", "guava-30.jar", "logback-core.jar", "logback-classic.jar", "slf4j-api.jar",
        "xjavax.jar", "mylogback-core2.jar", "notes.txt", "lib.jar.bak", "UPPER.JAR", "GUICE.jar", "logback.jar",
        "keep.jar", ".jar", "guice.jar.jar")])
    # ---- file names in jar URLs (a signed one-class jar shows its URL in the certificates)
    ks_rsa = keystore("rsa2048")
    names = ["my lib.jar", "caf\u00e9.jar", "100%.jar", "a#b.jar", "a[b].jar", "a{b}.jar", "a^b.jar", "a`b.jar", "a;b,c=d&e@f$g+h!i~j'k(l).jar",
             "\u00a0nbsp.jar", "em\u2003space.jar", "\u00e9\u00e8\u00ea.jar", "plain.jar", "sp ace\u00e9 #1.jar", "\u00bd\u00fe.jar", "x\u0085y.jar"]
    url_jars = [(n, sign(plain_jar(f"u{i}", 1, 1, False), ks_rsa, "URL")) for i, n in enumerate(names)]
    case(url_jars[:6])
    case(url_jars[6:])
    # ---- signed jars: key types and digests
    base = plain_jar("sg", 3, 3)
    ks = {"rsa2048": ks_rsa, "rsa2048b": keystore("rsa2048b"), "rsa4096": keystore("rsa4096", size=4096),
          "ec256": keystore("ec256", "EC", 256, "SHA256withECDSA"), "ec384": keystore("ec384", "EC", 384, "SHA384withECDSA"),
          "ec521": keystore("ec521", "EC", 521, "SHA512withECDSA"),
          "rsa512": keystore("rsa512", size=512), "rsa1024": keystore("rsa1024", size=1024),
          "ku-enc": keystore("ku-enc", ext="KU=keyEncipherment"),
          "ku-ds": keystore("ku-ds", ext="KU=digitalSignature"),
          "crit-unk": keystore("crit-unk", ext="1.3.6.1.4.1.99999.1:critical=0102AB")}
    signed, sfname = {}, {}
    for label, store, dig, alg in [
        ("rsa-sha256", "rsa2048", "SHA-256", "SHA256withRSA"), ("rsa-sha384", "rsa2048", "SHA-384", "SHA384withRSA"),
        ("rsa-sha512", "rsa2048", "SHA-512", "SHA512withRSA"), ("rsa4096-sha256", "rsa4096", "SHA-256", "SHA256withRSA"),
        ("rsa-sha1", "rsa2048", "SHA1", "SHA1withRSA"), ("rsa-d256-s1", "rsa2048", "SHA-256", "SHA1withRSA"),
        ("rsa-d1-s256", "rsa2048", "SHA1", "SHA256withRSA"), ("rsa-d384-s256", "rsa2048", "SHA-384", "SHA256withRSA"),
        ("ec256-sha256", "ec256", "SHA-256", "SHA256withECDSA"), ("ec256-sha384", "ec256", "SHA-384", "SHA384withECDSA"),
        ("ec256-sha512", "ec256", "SHA-512", "SHA512withECDSA"), ("ec384-sha384", "ec384", "SHA-384", "SHA384withECDSA"),
        ("ec384-sha256", "ec384", "SHA-256", "SHA256withECDSA"), ("ec521-sha512", "ec521", "SHA-512", "SHA512withECDSA"),
        ("ec256-sha1", "ec256", "SHA1", "SHA1withECDSA"),
        ("rsa512-key", "rsa512", "SHA-256", "SHA256withRSA"), ("rsa1024-key", "rsa1024", "SHA-256", "SHA256withRSA"),
        ("rsa-sha256-alias", "rsa2048", "SHA256", "SHA256withRSA"), ("rsa-sha384-alias", "rsa2048", "SHA384", "SHA384withRSA"),
        ("rsa-sha224", "rsa2048", "SHA-224", "SHA224withRSA"), ("rsa-sha224-alias", "rsa2048", "SHA224", "SHA224withRSA"),
        ("rsa-ku-enc", "ku-enc", "SHA-256", "SHA256withRSA"), ("rsa-ku-ds", "ku-ds", "SHA-256", "SHA256withRSA"),
        ("rsa-crit-unk", "crit-unk", "SHA-256", "SHA256withRSA"),
    ]:
        sfname[label] = "S" + label.replace("-", "").upper()[:7]
        signed[label] = sign(base, ks[store], sfname[label], dig, alg)
        case([(f"{label}.jar", signed[label])])
    # many signed jars in one repository: the later jar of a name overwrites, certificates follow the class
    case([("one.jar", sign(plain_jar("m1", 2, 2), ks_rsa, "ONE")), ("two.jar", sign(plain_jar("m2", 2, 2), ks["ec256"], "TWO")),
          ("three.jar", plain_jar("m3", 2, 2)), ("four.jar", sign(plain_jar("m4", 2, 2), ks["rsa2048b"], "FOUR"))])
    same = lambda t: sign(build_zip([("net/runelite/Shared.class", cls("shared")), (f"p/S{t}.class", cls(f"s{t}"))]), ks_rsa if t == "a" else ks["rsa2048b"], "SH" + t.upper())
    case([("a.jar", same("a")), ("b.jar", plain_jar("b", 1, 1) + b""), ("c.jar", same("c")),
          ("d.jar", build_zip([("net/runelite/Shared.class", cls("unsigned-over"))]))])
    # ---- two signers, a chain, entries after signing, entries missing, other structures
    two = sign(sign(base, ks_rsa, "SIGA"), ks["ec256"], "SIGB", "SHA-256", "SHA256withECDSA")
    case([("two.jar", two)])
    case([("two.jar", sign(sign(base, ks_rsa, "SIGA"), ks["rsa2048b"], "SIGB"))])
    case([("same.jar", sign(sign(base, ks_rsa, "SIGA"), ks_rsa, "SIGB"))])
    case([("three.jar", sign(two, ks["rsa2048b"], "SIGC"))])
    chain = sign(base, chain_keystore(), "CHAIN")
    case([("chain.jar", chain)])
    case([("chain.jar", chain), ("plain.jar", sign(plain_jar("pl", 1, 1), ks_rsa, "PL"))])
    rsa = signed["rsa-sha256"]
    case([("late.jar", append(rsa, [("net/runelite/Added.class", cls("added")), ("p/AddedOther.class", cls("added2")), ("added.txt", b"x")]))])
    case([("gone.jar", rewrite(rsa, drop={"net/runelite/sg/R1.class"}))])
    case([("big.jar", sign(build_zip([("net/runelite/Big.class", cls("big", 70000)), ("net/runelite/BigS.class", cls("bigs", 70000), "s"),
                                      ("Zero.class", b""), ("res/empty.txt", b""), ("dir/", b""), ("dir/f.class", cls("df"))]), ks_rsa, "BIG"))])
    case([("stream.jar", sign(build_zip([("net/runelite/Str.class", cls("str")), ("p/Str2.class", cls("str2"))], stream=True), ks_rsa, "STR"))])
    case([("zip64.jar", build_zip([("net/runelite/Z.class", cls("z64")), ("p/Z2.class", cls("z64b"))], zip64=True))])
    case([("comment.jar", sign(build_zip([("net/runelite/C.class", cls("com"))], comment=b"a zip comment with PK\x05\x06 inside"), ks_rsa, "COM"))])
    case([("prefix.jar", b"MZ-stub-" * 9 + build_zip([("net/runelite/P.class", cls("pre")), ("p/P2.class", cls("pre2"))]))])
    # ---- tampered jars (SecurityException) and jars the verifier ignores
    tw = lambda name, f: rewrite(rsa, lambda n, d: f(d) if n == name else d)
    sec = "net/runelite/sg/R0.class"
    case([("tamper.jar", tw(sec, flip))])
    case([("tamper.jar", tw("res/sg/data.txt", flip))])
    case([("tamper.jar", tw("net/runelite/sg/R2.class", lambda d: d + b"\x00"))])
    case([("tamper.jar", tw("com/other/sg/O1.class", lambda d: d[:-1]))])
    case([("tamper.jar", tw("META-INF/MANIFEST.MF", lambda d: d.replace(b"Manifest-Version: 1.0", b"Manifest-Version: 1.1")))])
    case([("tamper.jar", tw("META-INF/MANIFEST.MF", lambda d: d.replace(b"Created-By", b"Created-by")))])
    case([("tamper.jar", tw("META-INF/MANIFEST.MF", lambda d: d.replace(b"-Digest: ", b"-Digest: A", 1)))])
    case([("tamper.jar", tw("META-INF/MANIFEST.MF", lambda d: d.replace(b"\r\n", b"\n")))])
    SFN = "META-INF/" + sfname["rsa-sha256"]
    case([("tamper.jar", tw(SFN + ".SF", lambda d: d.replace(b"Digest-Manifest: ", b"Digest-Manifest: B", 1)))])
    case([("tamper.jar", tw(SFN + ".SF", flip))])
    case([("tamper.jar", tw(SFN + ".SF", lambda d: d.replace(b"Signature-Version: 1.0", b"Signature-Version: 2.0")))])
    case([("tamper.jar", tw(SFN + ".SF", lambda d: d.replace(b"\r\n\r\nName: ", b"\r\n\r\nName:  ", 1)))])
    case([("tamper.jar", tw(SFN + ".RSA", flip))])
    case([("tamper.jar", tw(SFN + ".RSA", lambda d: flip(d, 40)))])
    case([("tamper.jar", tw(SFN + ".RSA", lambda d: d[:-3]))])
    # SignerInfo digestAlgorithm OID changed SHA-256 -> SHA-384 (DigestInfo mismatch -> SecurityException)
    sha256_oid, sha384_oid = bytes.fromhex("608648016503040201"), bytes.fromhex("608648016503040202")
    swap_last = lambda d: d[: d.rfind(sha256_oid)] + sha384_oid + d[d.rfind(sha256_oid) + len(sha256_oid):]
    case([("tamper.jar", tw(SFN + ".RSA", swap_last))])
    case([("tamper.jar", tw(SFN + ".RSA", lambda d: b"not a pkcs7 block"))])
    case([("tamper.jar", rewrite(rsa, drop={SFN + ".RSA"}))])
    case([("tamper.jar", rewrite(rsa, drop={SFN + ".SF"}))])
    case([("tamper.jar", rewrite(rsa, drop={"META-INF/MANIFEST.MF"}))])
    case([("tamper.jar", tw("META-INF/MANIFEST.MF", lambda d: b"garbage without colon\r\n\r\n"))])
    case([("tamper.jar", tw("META-INF/MANIFEST.MF", lambda d: d.replace(b"Name: res/sg/data.txt\r\n", b"Name: res/sg/other.txt\r\n")))])
    case([("tamper.jar", tw("META-INF/MANIFEST.MF", lambda d: d[: d.index(b"Name: res/sg/data.txt")] + d[d.index(b"Name: res/sg/nested"):]))])
    case([("tamper.jar", append(rsa, [("META-INF/manifest.mf", b"Manifest-Version: 1.0\r\n\r\n")]))])
    case([("tamper.jar", tw(sec, lambda d: flip(d, 12)))])
    case([("tamper.jar", rewrite(rsa, add=[("META-INF/OTHER.SF", b"Signature-Version: 1.0\r\n\r\n")]))])
    case([("tamper.jar", rewrite(rsa, add=[("META-INF/sub/NESTED.RSA", b"junk")]))])
    case([("tamper.jar", rewrite(rsa, add=[("META-INF/EMPTY.SF", b"")]))])
    sha1 = signed["rsa-sha1"]
    case([("sha1.jar", rewrite(sha1, lambda n, d: flip(d) if n == sec else d))])
    case([("sha1.jar", rewrite(sha1, lambda n, d: flip(d, 30) if n.endswith(".SF") else d))])
    case([("sha1.jar", rewrite(sha1, lambda n, d: flip(d) if n.endswith(".RSA") else d))])
    for label, name_in in (("ec256-sha256", ".SF"), ("ec256-sha256", ".EC"), ("ec384-sha384", ".EC"),
                           ("rsa-sha512", ".SF"), ("rsa4096-sha256", ".RSA"), ("ec521-sha512", ".EC")):
        case([("t.jar", rewrite(signed[label], lambda n, d, s=name_in: flip(d) if n.endswith(s) else d))])
    case([("t.jar", rewrite(signed["ec256-sha256"], lambda n, d: flip(d) if n == sec else d))])
    case([("t.jar", rewrite(signed["rsa-d1-s256"], lambda n, d: flip(d) if n == sec else d))])
    case([("t.jar", rewrite(two, lambda n, d: flip(d) if n.endswith("SIGB.SF") else d))])
    case([("t.jar", rewrite(two, lambda n, d: flip(d) if n.endswith("SIGA.SF") else d))])
    case([("t.jar", rewrite(two, lambda n, d: flip(d) if n == sec else d))])
    case([("a-ok.jar", sign(plain_jar("ok", 1, 1), ks_rsa, "OK")), ("b-bad.jar", tw(sec, flip)), ("c-never.jar", plain_jar("never", 1, 1))])
    # ---- several bad sections: the signature file's sections are walked in `HashMap` order of Java
    def bad_digests(d: bytes) -> bytes:
        head, *parts = d.split(b"-Digest: ")
        return b"-Digest: ".join([head] + [(b"B" if p[:1] == b"A" else b"A") + p[1:] for p in parts])
    for k in (12, 13, 25, 70):
        many_signed = sign(build_zip([(f"net/runelite/h{k}/C{i}.class", cls(f"h{k}-{i}")) for i in range(k)]), ks_rsa, f"H{k}")
        case([("h.jar", rewrite(many_signed, lambda n, d: bad_digests(d) if n == "META-INF/MANIFEST.MF" else d))])
    # ---- names and layouts the verifier must treat as Java does
    def renamed(jar: bytes, rename) -> bytes:
        zi = zipfile.ZipFile(io.BytesIO(jar))
        return build_zip([(rename(i.filename), zi.read(i.filename)) for i in zi.infolist() if not i.is_dir()])
    lower = lambda n: n.lower() if n.upper().startswith("META-INF/") else n
    case([("lower.jar", renamed(rsa, lower))])
    case([("stem.jar", renamed(rsa, lambda n: n[:-4] + "XX.RSA" if n.endswith(".RSA") else n))])
    for ext in (".DSA", ".EC"):
        case([("ext.jar", renamed(rsa, lambda n, e=ext: n[:-4] + e if n.endswith(".RSA") else n))])
    zi = zipfile.ZipFile(io.BytesIO(rsa))
    meta = [(n, zi.read(n)) for n in zi.namelist() if n.startswith("META-INF/")]
    case([("last.jar", rewrite(rsa, drop={n for n, _ in meta}, add=meta))])
    long_names = [f"net/runelite/{'x' * k}/Cls{k}.class" for k in (20, 55, 56, 57, 58, 70, 71, 72, 73, 100)]
    long_names += ["p/\u00e9\u00e8\u00ea\u4e2d\u6587/" + "\u00fc" * k + ".class" for k in (10, 30, 31, 32, 60)]
    case([("long.jar", sign(build_zip([(n, cls(n)) for n in long_names]), ks_rsa, "LONG"))])
    odd = ["/lead/A.class", "back\\slash/B.class", "dots..double/C.class", "a//b/D.class", "net/runelite/../X.class", "Net.class"]
    case([("odd.jar", build_zip([(n, cls(n)) for n in odd]))])
    case([("odd.jar", sign(build_zip([(n, cls(n)) for n in odd[2:]]), ks_rsa, "ODD"))])
    lead_dot = [("/lead/A.class", cls("leadA")), ("./dot/B.class", cls("dotB")), ("C.class", cls("cC"))]
    case([("lead-dot.jar", sign(build_zip(lead_dot), ks_rsa, "LEADDOT"))])
    # ---- broken jars: the loader reports them and goes on
    ok = plain_jar("good", 2, 2)
    cut = lambda b, f: b[: int(len(b) * f)]
    broken = [("trunc.jar", cut(ok, 0.6)), ("garbage.jar", blob("garbage", 4000)), ("zero.jar", b""), ("pk.jar", b"PK\x03\x04" + b"\x00" * 20),
              ("eocd.jar", b"PK\x05\x06" + b"\x00" * 18), ("text.jar", b"not a zip file at all\n")]
    for name, body in broken:
        case([("a-good.jar", ok), (name, body), ("z-good.jar", plain_jar("good2", 1, 1))])
    case([("many-bad.jar", cut(ok, 0.3)), ("a.jar", plain_jar("a", 1, 1)), ("z-bad.jar", cut(ok, 0.9)), ("zz.jar", plain_jar("zz", 1, 1))])
    third = rewrite(plain_jar("loc", 3, 3), lambda n, d: d)
    loc = third.find(b"PK\x03\x04", third.find(b"PK\x03\x04") + 4)
    case([("loc.jar", third[:loc] + b"XX" + third[loc + 2:])])
    flat = build_zip([("net/runelite/First.class", cls("first")), ("p/Second.class", cls("second", 3000)), ("p/Third.class", cls("third", 3000))])
    second = flat.find(b"PK\x03\x04", flat.find(b"PK\x03\x04") + 4)
    case([("flat.jar", flat[: second + 60] + bytes(x ^ 0xFF for x in flat[second + 60: second + 120]) + flat[second + 120:])])
    case([("crc.jar", build_zip([("net/runelite/C.class", cls("crc"), "s")]).replace(cls("crc")[20:24], b"\x00\x00\x00\x00", 1))])
    case([("badmethod.jar", build_zip([("net/runelite/M.class", cls("meth"))]).replace(b"\x08\x00", b"\x63\x00"))])
    bm_last = bytearray(build_zip([("net/runelite/A.class", cls("a")), ("p/B.class", cls("b")), ("p/C.class", cls("c"))]))
    cen_last = bm_last.rfind(b"PK\x01\x02")
    bm_last[cen_last + 10: cen_last + 12] = b"\x63\x00"
    case([("badmethod-last.jar", bytes(bm_last))])
    enc_jar = bytearray(build_zip([("net/runelite/E.class", cls("e"))]))
    enc_cen = enc_jar.rfind(b"PK\x01\x02")
    enc_jar[enc_cen + 8] |= 1
    case([("enc.jar", bytes(enc_jar))])
    sign_bad = flip(rsa, 100)
    case([("flipbytes.jar", sign_bad)])
    case([("bad.jar", cut(rsa, 0.5)), ("good.jar", ok)], dir_exists=True)
    # ---- the gamepack and the bootstrap document
    for forced, script in [
        (VER, serve(gp)), ("", serve(gp, "1.2.3", bootstrap='{"version":"1.2.3"}')), ("", serve(gp, "1.2.3", bootstrap='{"version":"1.2.3","other":[1,2]}')),
        ("9.9.9", serve(gp, "9.9.9", bootstrap='{"version":"1.2.3"}')), ("", serve(gp, "unknown")), ("", serve(gp, "unknown", bootstrap="{\"version\":")),
        ("", serve(gp, "unknown", bootstrap="[]")), ("", serve(gp, "unknown", bootstrap="{}")), ("", serve(gp, "unknown", bootstrap='{"version":null}')),
        ("", serve(gp, "7", bootstrap='{"version":7}')), ("", serve(gp, "true", bootstrap='{"version":true}')), ("", serve(gp, "1.5", bootstrap='{"version":1.5}')),
        ("", serve(gp, "1.2", bootstrap='{"version":["1.2"]}')), ("", serve(gp, "unknown", bootstrap='{"version":[]}')),
        ("", serve(gp, "unknown", bootstrap='{"version":{"a":1}}')), ("", serve(gp, "unknown", bootstrap='{"version":"1.2.3"} x')),
        ("", serve(gp, "4.5.6", bootstrap='{\n  "version": "4.5.6"\n}\n')), ("", serve(gp, "unknown", bootstrap="not json")),
        ("", serve(gp, "unknown", extra=[route("/bootstrap.json", 500, "boom")])), ("", serve(gp, "3.3.3", extra=[route("/bootstrap.json", 302, "", {"Location": "{BASE}/b2"}), route("/b2", 200, '{"version":"3.3.3"}')])),
        ("", serve(gp, "5.5.5-SNAPSHOT", bootstrap='{"version":"5.5.5-SNAPSHOT"}')), ("", serve(gp, "1.2.3+b5", bootstrap='{"version":"1.2.3+b5"}')),
        ("", serve(gp, "unknown", bootstrap='{"version":"x"}', refuse=True)),
        (VER, serve()), (VER, serve(extra=[route(gp_path(), 404, "gone")])), (VER, serve(extra=[route(gp_path(), 500, "boom")])),
        (VER, serve(extra=[route(gp_path(), 403, "no")])), (VER, serve(refuse=True)), (VER, serve(b"not a jar at all")), (VER, serve(b"")),
        (VER, serve(b"PK\x05\x06" + b"\x00" * 18)), (VER, serve(gp[: len(gp) // 2])), (VER, serve(build_zip([("a/b/C.class", cls("nested"))]))),
        (VER, serve(build_zip([("readme.txt", b"x"), ("pkg/", b"")]))), (VER, serve(build_zip([("D.class", cls("d1")), ("D.class", cls("d2"))]))),
        (VER, serve(extra=[route(gp_path(), 302, "", {"Location": "{BASE}/moved.jar"}), route("/moved.jar", 200, gp)])),
        (VER, serve(extra=[route(gp_path(), 301, "", {"Location": "/moved2.jar"}), route("/moved2.jar", 200, gp)])),
        (VER, serve(extra=[route(gp_path(), 307, "", {"Location": "{BASE}/a"}), route("/a", 302, "", {"Location": "{BASE}/b"}), route("/b", 200, gp)])),
        (VER, serve(extra=[route(gp_path(), 302, "", {"Location": "{BASE}/loop"}), route("/loop", 302, "", {"Location": "{BASE}" + gp_path()})])),
        (VER, serve(extra=[route(gp_path(), 302, "", {"Location": "{BASE}/nothing"})])),
        (VER, serve(extra=[route(gp_path(), 302, gp)])),
        (VER, serve(extra=[route(gp_path(), 200, gp, {"Content-Type": "application/java-archive"})])),
        (VER, serve(extra=[route(gp_path(), 302, "", {"Location": "{BASE}/r1"})] + [route(f"/r{i}", 302, "", {"Location": f"{{BASE}}/r{i + 1}"}) for i in range(1, 19)] + [route("/r19", 200, gp)])),
        (VER, serve(extra=[route(gp_path(), 302, "", {"Location": "{BASE}/r1"})] + [route(f"/r{i}", 302, "", {"Location": f"{{BASE}}/r{i + 1}"}) for i in range(1, 20)] + [route("/r20", 200, gp)])),
        (VER, serve(gp_jar("zz"), extra=[route("/bootstrap.json", 200, '{"version":"0.0.1"}')])),
        (VER, serve(sign(build_zip([("TopA.class", cls("ta")), ("TopB.class", cls("tb")), ("p/N.class", cls("n"))]), ks_rsa, "GP"))),
        (VER, serve(rewrite(sign(build_zip([("TopA.class", cls("ta")), ("TopB.class", cls("tb")), ("p/N.class", cls("n"))]), ks_rsa, "GP"), lambda n, d: flip(d) if n == "TopB.class" else d))),
        (VER, serve(rewrite(sign(build_zip([("TopA.class", cls("ta")), ("p/N.class", cls("n"))]), ks_rsa, "GP"), lambda n, d: flip(d) if n == "p/N.class" else d))),
        (VER, serve(rewrite(sign(build_zip([("TopA.class", cls("ta")), ("p/N.class", cls("n"))]), ks_rsa, "GP"), lambda n, d: flip(d) if n.endswith(".SF") else d))),
    ]:
        case([("a.jar", plain_jar("gpcase", 1, 1))], forced, script)
    redirect_loop = serve(extra=[route(gp_path(), 302, "", {"Location": "{BASE}/loop1"}), route("/loop1", 302, "", {"Location": "{BASE}/loop2"}),
                                 route("/loop2", 302, "", {"Location": "{BASE}/loop1"})])
    case([], VER, redirect_loop)
    case([("lib.jar", plain_jar("l", 1, 1))], VER, serve(gp), dir_exists=False)
    case([("lib.jar", plain_jar("l", 1, 1))], VER, serve(refuse=True), dir_exists=False)
    case([("t.jar", tw(sec, flip))], VER, serve())
    # ---- inputs the seam rejects
    ok_seed, ok_script = j({"dirExists": True, "jars": []}), j(serve(gp))
    for seed, script in [
        ("{", ok_script), (ok_seed, "{"), (ok_seed, "[]"), ("[]", ok_script), ("null", ok_script), ("\"x\"", ok_script), ("", ok_script), (ok_seed, ""),
        (j({"jars": {}}), ok_script), (j({"jars": [1]}), ok_script), (j({"jars": [{}]}), ok_script), (j({"jars": [{"name": 5}]}), ok_script),
        (j({"jars": [{"name": ""}]}), ok_script), (j({"jars": [{"name": "a/b.jar"}]}), ok_script), (j({"jars": [{"name": "a\\b.jar"}]}), ok_script),
        (j({"jars": [{"name": "a..jar"}]}), ok_script), (j({"jars": [{"name": "a.jar", "bodyBase64": "***"}]}), ok_script),
        (j({"jars": [{"name": "a.jar", "bodyBase64": 5}]}), ok_script), (j({"jars": [{"name": "a.jar", "bodyBase64": None}]}), ok_script),
        (j({"jars": [{"name": "a.jar", "bodyBase64": "QQ"}]}), ok_script), (j({"jars": [{"name": "a.jar", "bodyBase64": "Q"}]}), ok_script),
        (j({"dirExists": "yes", "jars": []}), ok_script), (j({"dirExists": False, "jars": [{"name": "a.jar"}]}), ok_script),
        (ok_seed, j({"refuse": 1})), (ok_seed, j({"routes": {}})), (ok_seed, j({"routes": [1]})), (ok_seed, j({"routes": [{"path": 5}]})),
        (ok_seed, j({"routes": [{"status": "200"}]})), (ok_seed, j({"routes": [{"headers": {"a": 1}}]})), (ok_seed, j({"routes": [{"bodyBase64": "***"}]})),
        (ok_seed, j({"routes": [{"body": 5}]})), (ok_seed, j({"routes": [{"bodyBase64": 5}]})), (ok_seed, j({"routes": [{"path": "/x", "bodyBase64": None, "body": None}]})),
        (ok_seed + " ", ok_script + "\n"), (j({"dirExists": True, "jars": [{"name": "a.jar", "bodyBase64": b64(ok)}], "extra": 1}), ok_script),
    ]:
        case([], VER, script, seed=seed)

    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text("".join(json.dumps(c, separators=(",", ":")) + "\n" for c in CASES), encoding="utf-8")
    print(f"{len(CASES)} cases, {OUT.stat().st_size} bytes -> {OUT}")


if __name__ == "__main__":
    main()

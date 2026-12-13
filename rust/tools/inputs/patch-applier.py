#!/usr/bin/env python3
"""Deterministic input generator for the `patch-applier` unit (PatchApplierSeam.applyScenario).

Every row is `{"fn": "applyScenario", "args": [patchesZipBase64 | "NULL", repoClientJarsCsv, names, originalsBase64]}`:
`names` are `gamepack:<class>` / `runelite:<class>` and `originalsBase64` their bytes. Everything is built
here, byte for byte: `bsdiff40` patches (jbsdiff layout, bzip2 and gzip streams, checked against the
reference applier below), and the zip containers (hand-assembled local headers, so stored and deflated
entries, data descriptors with and without `PK\\x07\\x08`, ZIP64 LOC extras, bad sizes / CRCs, truncation,
garbage and flag oddities are all exact).

What the rows probe, in the order of the original (`PatchApplierSeam.applyScenario` ->
`PatchApplier.applyPatchesScenario`):
* argument validation: array lengths, zip / original Base64, name prefixes, and which error wins;
* the zip stream (`ZipInputStream`): empty, non-zip, EOCD only, central directory first, truncation at
  every structural point, flags, methods, sizes and CRCs, descriptors, extras, trailing garbage, entries
  after garbage (never read), non-ASCII names;
* `metadata.properties` (`Properties.load`): comments, separators, escapes, continuation lines, duplicate
  keys, stale-buffer `\\u` escapes, and `checkVersion` against 0, 1 and 2 `client-*.jar` files or no repository
  directory, including entries applied before a metadata entry that fails (the streaming order);
* the entries: `extractClassName` (first slash, every `.diff`), prefixes, directories, missing originals,
  repeated patches of one class, corrupt diffs, both diff codecs, large entries.
"""

from __future__ import annotations

import base64
import bz2
import gzip
import json
import random
import struct
import zlib
from pathlib import Path

META = "metadata.properties"
JARS = "client-1.13.10.jar"
VER = b"# VitaLite Binary Patches\n# Generated: 1797022083970\ngamepack.patches=2\nruntime.patches=3\nrunelite.version=1.13.10\n"

rng = random.Random(20261213)


def b64(b: bytes) -> str:
    return base64.b64encode(b).decode("ascii")


# --------------------------------------------------------------------------------------------
# bsdiff40 (as jbsdiff reads it: "BSDIFF40", control/diff/extra block sizes, three compressed streams)
# --------------------------------------------------------------------------------------------


def offtout(v: int) -> bytes:
    out = bytearray(abs(v).to_bytes(8, "little"))
    if v < 0:
        out[7] |= 0x80
    return bytes(out)


def offtin(b: bytes) -> int:
    v = int.from_bytes(b, "little")
    return -(v & ~(1 << 63)) if v >> 63 else v


def bz(d: bytes) -> bytes:
    return bz2.compress(d, 9)


def gz(d: bytes) -> bytes:
    return gzip.compress(d, 9, mtime=0)


BZ3, GZ3, MIX = (bz, bz, bz), (gz, gz, gz), (bz, gz, bz)


def assemble(plan, comp=BZ3, out_len=None, pad=(b"", b"")) -> bytes:
    """plan: [(old_offset, add, extra)]: new += old[off:off+len(add)] + add (bytewise), then extra."""
    plan = list(plan)
    if plan[0][0] != 0:
        plan.insert(0, (0, b"", b""))
    ctrl = diff = extra = b""
    n = 0
    for i, (src, add, ex) in enumerate(plan):
        seek = plan[i + 1][0] - (src + len(add)) if i + 1 < len(plan) else 0
        ctrl += offtout(len(add)) + offtout(len(ex)) + offtout(seek)
        diff += add
        extra += ex
        n += len(add) + len(ex)
    c, d, e = comp[0](ctrl), comp[1](diff + pad[0]), comp[2](extra + pad[1])
    return b"BSDIFF40" + offtout(len(c)) + offtout(len(d)) + offtout(n if out_len is None else out_len) + c + d + e


def _unpack(b: bytes) -> bytes:
    return bz2.decompress(b) if b[:3] == b"BZh" else gzip.decompress(b)


def apply_patch(old: bytes, patch: bytes) -> bytes:
    """Reference applier (used only to prove that every generated patch is valid)."""
    cl, dl, n = offtin(patch[8:16]), offtin(patch[16:24]), offtin(patch[24:32])
    ctrl = _unpack(patch[32 : 32 + cl])
    diff = _unpack(patch[32 + cl : 32 + cl + dl])
    extra = _unpack(patch[32 + cl + dl :])
    out, op, di, ei = bytearray(), 0, 0, 0
    for k in range(0, len(ctrl), 24):
        x, y, z = (offtin(ctrl[k + j : k + j + 8]) for j in (0, 8, 16))
        for j in range(x):
            out.append((diff[di + j] + (old[op + j] if 0 <= op + j < len(old) else 0)) & 255)
        di += x
        op += x
        out += extra[ei : ei + y]
        ei += y
        op += z
    assert len(out) == n
    return bytes(out)


def plan_delta(old: bytes, new: bytes):
    m = min(len(old), len(new))
    return [(0, bytes((new[i] - old[i]) & 255 for i in range(m)), new[m:])]


def plan_splice(old: bytes, new: bytes):
    m = min(len(old), len(new))
    p = 0
    while p < m and old[p] == new[p]:
        p += 1
    s = 0
    while s < m - p and old[-1 - s] == new[-1 - s]:
        s += 1
    return [(0, bytes(p), new[p : len(new) - s]), (len(old) - s, bytes(s), b"")]


def blob(n: int) -> bytes:
    return b"\xca\xfe\xba\xbe\x00\x00\x00\x37" + rng.randbytes(n)


def mutate(old: bytes) -> bytes:
    b = bytearray(old)
    for _ in range(rng.randint(1, 5)):
        if len(b) > 9:
            b[rng.randrange(8, len(b))] ^= rng.randrange(1, 256)
    if rng.random() < 0.7:
        p = rng.randrange(8, len(b) + 1)
        b[p:p] = rng.randbytes(rng.randint(1, 48))
    if rng.random() < 0.3 and len(b) > 64:
        p = rng.randrange(8, len(b) - 20)
        del b[p : p + rng.randint(1, 20)]
    return bytes(b)


def diff(old: bytes, style: str = "splice", comp=BZ3, new: bytes | None = None) -> tuple[bytes, bytes]:
    """(patch, expected new bytes). Styles: splice (prefix/suffix), delta (bytewise), reverse (negative seek)."""
    if style == "reverse":
        h, tail = len(old) // 2, rng.randbytes(rng.randint(0, 9))
        plan, new = [(h, bytes(len(old) - h), b""), (0, bytes(h), tail)], old[h:] + old[:h] + tail
    else:
        new = mutate(old) if new is None else new
        plan = (plan_splice if style == "splice" else plan_delta)(old, new)
    patch = assemble(plan, comp)
    assert apply_patch(old, patch) == new
    return patch, new


# --------------------------------------------------------------------------------------------
# zip container
# --------------------------------------------------------------------------------------------


def deflate(data: bytes, level: int = 6) -> bytes:
    c = zlib.compressobj(level, zlib.DEFLATED, -15)
    return c.compress(data) + c.flush()


class Zip:
    """Local headers as written by hand; `desc` is None (sizes in the header), 'sig' or 'nosig' (flag 8)."""

    def __init__(self):
        self.b = bytearray()
        self.cd = []

    def loc(self, name, data=b"", *, method=8, desc="sig", flag=None, extra=b"", comp=None, crc=None,
            csize=None, size=None, utf8=True, z64=False, cen=True):
        nb = name.encode("utf-8") if isinstance(name, str) else name
        comp = (deflate(data) if method == 8 else data) if comp is None else comp
        c = zlib.crc32(data) if crc is None else crc
        cs, sz = len(comp) if csize is None else csize, len(data) if size is None else size
        fl = flag if flag is not None else (0x800 if utf8 else 0) | (8 if desc else 0)
        if z64:
            extra = struct.pack("<HHQQ", 1, 16, sz, cs) + extra
        hc, hcs, hsz = (0, 0, 0) if fl & 8 else (c, 0xFFFFFFFF if z64 else cs, 0xFFFFFFFF if z64 else sz)
        off = len(self.b)
        self.b += struct.pack("<IHHHHHIIIHH", 0x04034B50, 20, fl, method, 0, 0x21, hc & 0xFFFFFFFF,
                              hcs & 0xFFFFFFFF, hsz & 0xFFFFFFFF, len(nb), len(extra)) + nb + extra + comp
        if fl & 8 and desc:
            self.b += struct.pack("<I", 0x08074B50) if desc == "sig" else b""
            self.b += struct.pack("<III", c & 0xFFFFFFFF, cs & 0xFFFFFFFF, sz & 0xFFFFFFFF)
        if cen:
            self.cd.append((nb, fl, method, c, cs, sz, off))
        return self

    def raw(self, data: bytes):
        self.b += data
        return self

    def finish(self, comment: bytes = b"") -> bytes:
        cdoff = len(self.b)
        for nb, fl, method, c, cs, sz, off in self.cd:
            self.b += struct.pack("<IHHHHHHIIIHHHHHII", 0x02014B50, 20, 20, fl, method, 0, 0x21,
                                  c & 0xFFFFFFFF, cs & 0xFFFFFFFF, sz & 0xFFFFFFFF, len(nb), 0, 0, 0, 0, 0, off) + nb
        self.b += struct.pack("<IHHHHIIH", 0x06054B50, 0, 0, len(self.cd), len(self.cd),
                              len(self.b) - cdoff, cdoff, len(comment)) + comment
        return bytes(self.b)


def pz(entries, meta: bytes | None = VER, **kw) -> bytes:
    """Java-style patches.zip (ZipOutputStream: deflated, descriptor with signature): metadata, then entries."""
    z = Zip()
    if meta is not None:
        z.loc(META, meta)
    for name, data in entries:
        z.loc(name, data, **kw)
    return z.finish()


def dname(bucket: str, cls: str) -> str:
    return f"{bucket}/{cls.replace('.', '/')}.diff"


# --------------------------------------------------------------------------------------------
# rows
# --------------------------------------------------------------------------------------------


class Cases:
    def __init__(self):
        self.rows: list[str] = []

    def raw(self, zip_arg, jars, names, origs):
        self.rows.append(json.dumps({"fn": "applyScenario", "args": [zip_arg, jars, list(names), list(origs)]}))

    def run(self, zip_bytes, classes=(), jars=JARS):
        """classes: [(bucket, class, original bytes)]"""
        self.raw("NULL" if zip_bytes is None else b64(zip_bytes), jars,
                 [f"{bk}:{cn}" for bk, cn, _ in classes], [b64(o) for _, _, o in classes])


def build_cases() -> list[str]:
    cs = Cases()
    GA, GB, GC = blob(180), blob(700), blob(9)
    RA, RB = blob(420), blob(1500)
    gp = [("gamepack", "aa", GA), ("gamepack", "ab", GB), ("gamepack", "com.foo.Bar", GC)]
    rl = [("runelite", "net.runelite.client.Foo", RA), ("runelite", "net.runelite.api.Bar$Baz", RB)]
    allc = gp + rl

    def patches_for(classes, comp=BZ3, style="splice"):
        out, news = [], {}
        for bk, cn, o in classes:
            p, n = diff(o, style, comp)
            out.append((dname(bk, cn), p))
            news[(bk, cn)] = n
        return out

    base = patches_for(allc)

    # ---- 1. argument validation ---------------------------------------------------------------
    z_ok = pz(base)
    cs.raw(b64(z_ok), JARS, ["gamepack:aa"], [])
    cs.raw(b64(z_ok), JARS, [], [b64(GA)])
    cs.raw("not base64!!", JARS, ["gamepack:aa"], [b64(GA)])
    cs.raw("QQ=", JARS, [], [])
    cs.raw("Q", JARS, [], [])
    cs.raw("QUJD=", JARS, [], [])
    cs.raw("QQ==QQ==", JARS, [], [])
    cs.raw("not base64!!", JARS, ["bad"], ["@@@"])
    cs.raw(b64(z_ok), JARS, ["other:aa"], [b64(GA)])
    cs.raw(b64(z_ok), JARS, ["gamepack"], [b64(GA)])
    cs.raw(b64(z_ok), JARS, [""], [""])
    cs.raw(b64(z_ok), JARS, ["GAMEPACK:aa"], [b64(GA)])
    cs.raw(b64(z_ok), JARS, ["gamepack:aa"], ["@@@"])
    cs.raw(b64(z_ok), JARS, ["gamepack:aa"], ["QQ="])
    cs.raw(b64(z_ok), JARS, ["gamepack:aa"], ["A"])
    cs.raw(b64(z_ok), JARS, ["gamepack:aa", "runelite:x"], ["@@@", b64(GA)])
    cs.raw(b64(z_ok), JARS, ["gamepack:aa", "bad:x"], ["@@@", b64(GA)])
    cs.raw(b64(z_ok), JARS, ["bad:aa", "gamepack:x"], ["@@@", "@@@"])
    cs.raw(b64(z_ok), JARS, ["gamepack:aa"], ["QQ"])  # unpadded Base64 is valid
    cs.raw(b64(z_ok), JARS, ["gamepack:aa"], [""])  # empty original
    cs.raw("NULL", JARS, [], [])
    cs.run(None, allc)
    cs.run(None, allc, "MISSING_DIR")
    cs.raw("NULL", JARS, ["x:y"], [""])  # input errors beat the missing zip
    cs.raw("", JARS, [], [])
    cs.run(b"", allc)
    cs.run(b"", allc, "")

    # ---- 2. the zip stream --------------------------------------------------------------------
    cs.run(b"this is not a zip file at all", allc)
    cs.run(rng.randbytes(200), allc)
    cs.run(b"PK\x05\x06" + bytes(18), allc)  # EOCD only
    cs.run(b"PK\x01\x02" + bytes(60), allc)  # central directory first
    cs.run(b"PK\x03\x04" + bytes(10), allc)  # LOC signature, header cut short: a clean end
    z = Zip().loc("gamepack/aa.diff", base[0][1])
    whole = bytes(z.b)
    cs.run(whole[:30] + b"gamepack/a", allc)  # name cut short
    cs.run(whole[:30], allc)  # name length > 0, nothing after the header
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], extra=b"\x55\x54\x05\x00\x03abcd")
           .b[:30 + 16 + 4], allc)  # extra cut short
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], flag=0x0801, desc=None).finish(), allc)  # encrypted
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], method=0, flag=0x0808).finish(), allc)  # stored + descriptor
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], method=99, desc=None).finish(), allc)  # unknown method
    cs.run(Zip().loc(META, VER, method=99, desc=None).finish(), allc)
    cs.run(Zip().loc("gamepack/", b"", method=99, desc=None).finish(), allc)
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], method=0, desc=None, utf8=False).finish(), allc)  # stored
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], method=0, desc=None, crc=0x12345678).finish(), allc)  # bad CRC
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], method=0, desc=None)
           .b[:30 + 16 + 40], allc)  # stored data cut short: unexpected EOF
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], method=0, desc=None, size=len(base[0][1]) + 500)
           .finish(), allc)  # header claims more than there is
    cs.run(Zip().loc("gamepack/aa.diff", b"", method=0, desc=None, crc=0xDEADBEEF).finish(), allc)  # empty: CRC unchecked
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], desc=None).finish(), allc)  # deflated, sizes in the header
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], desc="nosig").loc("runelite/net/runelite/client/Foo.diff", base[3][1],
           desc="nosig").finish(), allc)
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], desc="nosig", cen=False).b, allc)  # descriptor cut short: EOF
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], desc="sig", cen=False).b, allc)  # nothing after the descriptor
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], desc=None, size=7).finish(), allc)  # wrong size
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], desc=None, csize=7).finish(), allc)  # wrong compressed size
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], desc=None, crc=1).finish(), allc)  # wrong CRC
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], desc="sig", size=7).finish(), allc)
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], desc="sig", csize=7).finish(), allc)
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], desc="nosig", crc=1).finish(), allc)
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], size=0x100000000 - 1, desc="sig").finish(), allc)
    cut = deflate(base[1][1])
    cs.run(Zip().loc("gamepack/ab.diff", base[1][1], comp=cut[: len(cut) // 2], desc=None, cen=False).b, allc)  # truncated
    cs.run(Zip().loc("gamepack/ab.diff", base[1][1], comp=cut[:-1], desc=None, cen=False).b, allc)
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], extra=b"\x55\x54\x05\x00\x03abcd").finish(), allc)  # extra field
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], desc=None, z64=True).finish(), allc)  # ZIP64 LOC extra
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], desc=None, extra=struct.pack("<HHQQ", 1, 16, 1, 1)).finish(), allc)
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], desc=None, z64=True, size=7).finish(), allc)
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1], desc=None, z64=True, extra=b"\x01\x00\xff\xff").finish(), allc)
    # a ZIP64 data descriptor (eight-byte sizes, as Python writes them to a pipe): `ZipInputStream` reads 16 bytes
    z = Zip().loc("gamepack/aa.diff", base[0][1], desc=None, flag=0x0808, cen=False)
    z.raw(struct.pack("<IIQQ", 0x08074B50, zlib.crc32(base[0][1]), len(deflate(base[0][1])), len(base[0][1])))
    cs.run(z.b, allc)
    cs.run(Zip().loc("gamepack/", b"", method=0, desc=None, crc=0).loc("runelite/", b"", method=0, desc=None, crc=0)
           .loc("runelite/net/", b"", method=0, desc=None, crc=0).loc("gamepack/aa.diff", base[0][1])
           .loc("runelite/net/runelite/client/Foo.diff", base[3][1]).finish(), allc)  # directories
    cs.run(Zip().loc("gamepack/", b"zz", method=0, desc=None).finish(), allc)  # a directory with data
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1]).raw(b"junk" * 40).loc("gamepack/ab.diff", base[1][1]).finish(), allc)
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1]).finish() + Zip().loc("gamepack/ab.diff", base[1][1]).b, allc)  # after the CD
    cs.run(pz(base) + b"trailing garbage" * 5, allc)
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1]).b + bytes(29), allc)  # fewer than a header's worth: a clean end
    cs.run(Zip().loc("gamepack/aa.diff", base[0][1]).b + b"PK\x03\x04" * 7, allc)  # a LOC signature cut short at the end
    # non-ASCII names, with and without the UTF-8 flag, and a space
    e_ac = blob(77)
    p_e, _ = diff(e_ac)
    cs.run(pz([("gamepack/\u00e9\u4e2d\U0001f600.diff", p_e)]), [("gamepack", "\u00e9\u4e2d\U0001f600", e_ac)])
    cs.run(Zip().loc("gamepack/\u00e9\u4e2d.diff", p_e, utf8=False).finish(), [("gamepack", "\u00e9\u4e2d", e_ac)])
    cs.run(Zip().loc("gamepack/sp ace.diff", p_e).finish(), [("gamepack", "sp ace", e_ac)])
    cs.run(Zip().loc("gamepack/miss\u00e9\n.diff", p_e).loc("gamepack/aa.diff", base[0][1]).finish(), allc)  # name with a newline
    # names that are not UTF-8: where `String.newStringUTF8NoRepl` gives up (offset, length), with the bad bytes inside
    # the name and at its very end, with and without the UTF-8 flag
    for nb in (b"\x80", b"\xc3(", b"\xc3", b"\xe2\x82", b"\xe2\x28\xa1", b"\xe0\x80\x80", b"\xe0\x80", b"\xed\xa0\x80",
               b"\xf0\x90\x80", b"\xf0\x80\x80\x80", b"\xf4\x90\x80\x80", b"\xf5\x80\x80\x80", b"\xf8\x88\x80\x80\x80",
               b"\xc0\x80", b"\xff", b"\xe2\x82\xac\xc3", b"ok\xe2\x82\xac\xed\xbf\xbf"):
        for tail in (b".diff", b""):
            cs.run(Zip().loc(b"gamepack/" + nb + tail, p_e, utf8=len(nb) % 2 == 1).finish(), [("gamepack", "x", e_ac)])
    cs.run(Zip().loc(*base[0]).loc(b"runelite/\xc3(.diff", p_e).loc(*base[1]).finish(), allc)  # after an entry already applied
    cs.run(Zip().loc(b"gamepack/\xc3(", p_e, flag=0x0801, desc=None).finish(), allc)  # decoded before the encrypted check

    # ---- 3. metadata.properties and the repository check ---------------------------------------
    def meta_case(meta: bytes, jars=JARS, classes=allc, tail=base, **kw):
        cs.run(pz(tail, meta=meta, **kw), classes, jars)

    meta_case(VER)
    meta_case(b"runelite.version=1.13.9\n")
    meta_case(b"runelite.version=1.13.9\n", jars="")
    meta_case(b"runelite.version=1.13.9\n", jars="client-1.13.9.jar,client-1.13.10.jar")
    meta_case(b"runelite.version=1.13.9\n", jars="client-1.13.9.jar,client-1.13.10.jar,client-2.jar")
    meta_case(b"runelite.version=1.13.9\n", jars="MISSING_DIR")
    meta_case(b"", jars="MISSING_DIR")
    cs.run(pz(base, meta=None), allc, "MISSING_DIR")  # no metadata entry: the directory is never listed
    meta_case(b"other=1\n", jars="client-9.jar")
    meta_case(b"", jars="client-9.jar")
    meta_case(b"# only a comment", jars="client-9.jar")
    meta_case(b"! bang comment\n#hash\n\n   \n  # indented comment\nrunelite.version=1.13.10\n")
    meta_case(b"# c\r\nrunelite.version=1.13.10\r\n# d\r\n")
    meta_case(b"runelite.version:1.13.9\n")
    meta_case(b"runelite.version : 1.13.9\n")
    meta_case(b"runelite.version 1.13.9\n")
    meta_case(b"runelite.version\t=\t1.13.9\n")
    meta_case(b"runelite.version=\t 1.13.10\n")
    meta_case(b"   runelite.version=1.13.9\n")
    meta_case(b"runelite\\u002eversion=1.13.9\n")
    meta_case(b"runelite\\.version=1.13.9\n")
    meta_case(b"runelite\\ version=1.13.9\nrunelite.version=1.13.10\n")
    meta_case(b"runelite.version=1.13.\\\n    9\n")  # continuation
    meta_case(b"runelite.version=1.13.\\\r\n    9\r\n")
    meta_case(b"runelite.version=1.13.\\\r    9\r")
    meta_case(b"runelite.version=1.13.10\\\n")  # continuation into nothing
    meta_case(b"runelite.version=1.13.10\\")  # backslash at the very end
    meta_case(b"runelite.version=1.13.\\\n\n    9\n")  # blank line ends it
    meta_case(b"runelite.version=1.13.\\\n# not a comment, part of it\n")
    meta_case(b"a=\\\n#note\nruntelite.version=1.13.9\nrunelite.version=1.13.9\n")
    meta_case(b"runelite.version=1.13.10\nrunelite.version=1.13.9\n")  # last wins
    meta_case(b"runelite.version=1.13.9\nrunelite.version=1.13.10\n")
    meta_case(b"runelite.version=1.13.9   \n")  # trailing blanks belong to the value
    meta_case(b"runelite.version=1.13.9\\t\\n\\r\\f\\\\\\\"\n")
    meta_case(b"runelite.version=caf\xe9 \xc3\xa9\n")  # Latin-1 bytes
    meta_case(b"runelite.version=\\u0031.13.\\u0039\n")
    meta_case(b"runelite.version=\\u0031.13.\\u0031\\u0030\n")
    meta_case(b"runelite.version=1.13.\\ud83d\\ude00\n")
    meta_case(b"runelite.version=\\uZZZZ\n")  # malformed escape
    meta_case(b"runelite.version=\\u12\n")  # too short: reads the stale buffer
    meta_case(b"runelite.version=1.13.10\nk=ffffffffffffffffffff\nb=\\u1\n")  # stale hex digits are taken
    meta_case(b"k=ffffffffffffffffffff\nb=\\u1\nrunelite.version=1.13.9\n")
    meta_case(b"a=\\uzz\nrunelite.version=1.13.9\n")
    meta_case(b"\\uzz=1\nrunelite.version=1.13.9\n")
    meta_case(b"runelite.version=\n", jars="client-.jar")  # version "" equals ""
    meta_case(b"runelite.version=\n", jars="client-1.jar")
    meta_case(b"runelite.version\n", jars="client-1.jar")
    meta_case(b"runelite.version=1.1\nx=" + b"y" * 3000 + b"\n" + b"# " + b"c" * 9000 + b"\nz=\\u12\n")  # grown buffer
    meta_case(b"x=" + b"y" * 3000 + b"\nrunelite.version=1.13.9\n")
    meta_case(b"# " + b"c" * 20000 + b"\nrunelite.version=1.13.9\n")
    for jars in ("client-1.13.10.jar", " client-1.13.10.jar ,, client-1.13.10.jar", "Client-1.13.10.jar", "client-1.13.10.jar.bak",
                 "xclient-1.13.10.jar", "client-1.13.10.zip", "client-1.13.10", "client-1.13.10.jar,client-1.13.10.JAR",
                 "a/client-9.jar,b\\client-9.jar,client-..9.jar,..", "client-1.13.9.jar,other.jar", "other.jar",
                 "client-.jar,client-1.jar", "client-a.jar,client-b.jar,client-c.jar", "client-1.13.9.jar,client-1.13.9.jar"):
        meta_case(b"runelite.version=1.13.9\n", jars=jars)
    # `String.trim()` removes what is up to U+0020 and nothing else
    for jars in ("\u00a0client-1.13.10.jar", "\ufeffclient-1.13.10.jar", "\u2028client-1.13.10.jar", "\u3000client-1.13.10.jar",
                 "\r\n\tclient-1.13.10.jar\x0b", "\x01client-1.13.10.jar\x1f", "\x00client-1.13.10.jar", " \t ,\u00a0",
                 "client-1.13.10.jar\u00a0", "client-1.13.10.jar,\u00a0client-1.13.9.jar"):
        meta_case(b"runelite.version=1.13.9\n", jars=jars)
    # metadata in other containers, names and places
    for kw in ({"method": 0, "desc": None}, {"desc": None}, {"desc": "nosig"}):
        z = Zip().loc(META, b"runelite.version=1.13.9\n", **kw)
        for n, d in base[:2]:
            z.loc(n, d)
        cs.run(z.finish(), allc)
    cs.run(pz(base, meta=b"runelite.version=1.13.10\n", method=0, desc=None), allc)
    cs.run(Zip().loc("Metadata.properties", b"runelite.version=1.13.9\n").loc("gamepack/aa.diff", base[0][1]).finish(), allc)
    cs.run(Zip().loc("./metadata.properties", b"runelite.version=1.13.9\n").loc("gamepack/aa.diff", base[0][1]).finish(), allc)
    cs.run(Zip().loc("gamepack/metadata.properties", b"runelite.version=1.13.9\n").finish(), allc)
    cs.run(Zip().loc("metadata.properties/", b"", method=0, desc=None, crc=0).loc("gamepack/aa.diff", base[0][1]).finish(), allc)
    cs.run(Zip().loc(META, b"runelite.version=1.13.10\n").loc(META, b"runelite.version=1.13.9\n").finish(), allc)
    cs.run(Zip().loc(META, b"runelite.version=1.13.9\n").loc(META, b"runelite.version=1.13.10\n").finish(), allc)
    # the streaming order: what precedes a failing metadata entry has been applied (its warnings show)
    miss = [("gamepack/zz.diff", base[0][1]), (dname("runelite", "no.Such"), base[3][1])]
    cs.run(Zip().loc(*base[0]).loc(*miss[0]).loc(META, b"runelite.version=1.13.9\n").loc(*miss[1]).loc(*base[1]).finish(), allc)
    cs.run(Zip().loc(*base[0]).loc(*miss[0]).loc(META, VER).loc(*miss[1]).loc(*base[1]).finish(), allc)
    cs.run(Zip().loc(*miss[0]).loc(META, b"runelite.version=1.13.9\n", ).loc(*base[0]).finish(), allc, "MISSING_DIR")
    cs.run(Zip().loc(*miss[0]).loc(META, b"runelite.version=\\uQQ\n").loc(*miss[1]).finish(), allc)
    cs.run(Zip().loc(*base[0]).loc(*base[1]).loc(META, b"runelite.version=1.13.9\n").finish(), allc)

    # ---- 4. the entries ----------------------------------------------------------------------
    cs.run(pz(base[:1]), gp[:1])
    cs.run(pz(base[3:4], ), rl[:1])
    cs.run(pz(base), allc)
    cs.run(pz(patches_for(allc, GZ3)), allc)
    cs.run(pz(patches_for(allc, MIX)), allc)
    cs.run(pz(patches_for(allc, BZ3, "delta")), allc)
    cs.run(pz(patches_for(allc, GZ3, "reverse")), allc)
    cs.run(pz(patches_for(allc, MIX, "reverse")), allc)
    cs.run(pz(base, method=0, desc=None), allc)  # stored entries
    cs.run(pz(base, desc=None), allc)
    cs.run(pz(base, desc="nosig"), allc)
    cs.run(pz(base, utf8=False), allc)
    # patches that build on each other, in both buckets
    chain, cur, steps = [], GA, []
    for i in range(4):
        p, cur = diff(cur, ("splice", "delta", "reverse")[i % 3], (BZ3, GZ3, MIX)[i % 3])
        steps.append(("gamepack/aa.diff", p))
    cs.run(pz(steps), gp[:1])
    cs.run(pz(steps[:2] + [("runelite/net/runelite/client/Foo.diff", base[3][1])] + steps[2:]), [gp[0], rl[0]])
    cs.run(pz(steps[::-1]), gp[:1])
    # missing originals and unknown prefixes
    cs.run(pz(base), [])
    cs.run(pz(base), gp[:1])
    cs.run(pz(base), [("gamepack", "aa", GB), ("runelite", "aa", GA)])  # right names, wrong buckets
    cs.run(pz(base), [("runelite", "aa", GA), ("gamepack", "net.runelite.client.Foo", RA)])
    junk = [("extra/Foo.diff", b"x"), ("top.txt", b"hello"), ("Foo.diff", b"\x00"), ("gamepacks/aa.diff", base[0][1]),
            ("gamepack", b"x"), ("runelite", b"y"), ("GAMEPACK/aa.diff", base[0][1]), ("/gamepack/aa.diff", base[0][1]),
            ("other/gamepack/aa.diff", base[0][1])]
    cs.run(pz(junk + base[:1]), gp[:1])
    cs.run(pz(junk), allc)
    cs.run(pz([("gamepack/aa.class", base[0][1]), ("gamepack/aa", base[0][1])]), gp[:1])  # class "aa.class" / "aa"
    cs.run(pz([("gamepack/aa.diffx", base[0][1]), ("gamepack/aa.diff.diff", base[0][1]), ("gamepack/a.diffa.diff", base[0][1])]),
           [("gamepack", "aa", GA), ("gamepack", "aa.diffx", GA), ("gamepack", "aa.diff", GA), ("gamepack", "a", GA),
            ("gamepack", "aa", GB)])
    # extractClassName: first slash, every ".diff", slashes to dots
    px = lambda n, c: cs.run(pz([(n, diff(GA)[0])]), [(n.split("/")[0], c, GA)])  # noqa: E731
    px("runelite/com/x.diff/Y.diff", "com.x.Y")
    px("runelite/com/x.diff/Y.diff", "com.x.diff.Y")
    px("runelite/net/Foo$Bar$1.diff", "net.Foo$Bar$1")
    px("gamepack//aa.diff", ".aa")
    px("gamepack/x.d.diffiff.diff", "x.diff")
    px("gamepack/.diff.diff.diff", "")
    px("gamepack/dir/.diff", "dir.")
    px("gamepack/a/b/c/D.diff", "a.b.c.D")
    px("gamepack/\u00fcber.diff", "\u00fcber")
    px("runelite/net/runelite/client/events/ScreenshotTaken.diff", "net.runelite.client.events.ScreenshotTaken")
    cs.run(pz([("x.diff", b"")]), [("gamepack", "x", GA)])
    # corrupt diffs
    bad = [b"", b"BSDIFF40", b"BSDIFF40" + bytes(24), b"junk" * 20, base[0][1][:20], base[0][1][:40], base[0][1][:-4],
           base[0][1][:-30],
           b"BSDIFX40" + base[0][1][8:], b"BSDIFF40" + offtout(-1) + base[0][1][16:],
           b"BSDIFF40" + base[0][1][8:24] + offtout(-5) + base[0][1][32:],
           base[0][1][:24] + offtout(0x7FFFFFFF) + base[0][1][32:],  # new size too large for a Java array
           base[0][1][:24] + offtout(1000) + base[0][1][32:],
           base[0][1][:24] + offtout(3) + base[0][1][32:], assemble([(0, b"abc", b"")], BZ3, out_len=9),
           assemble([(0, b"abc", b"def")], BZ3, out_len=2), assemble([(5, b"abc", b"")], (bz, bz, bz))[:-3]]
    for d in bad:
        cs.run(pz([("gamepack/aa.diff", d)]), gp[:1])
    # a stream the patch consumes to its end has its trailer read (bzip2 end-of-stream marker and CRC, gzip CRC32 and
    # size): cuts and bit flips there, in each of the three streams; a stream with unused data left is not read that far.
    # (Not here: a gzip stream cut inside its deflate data after the last byte the patch needs. zlib hands the bytes
    # over, flate2 reports the stream incomplete.)
    for comp in (BZ3, GZ3, MIX):
        p, _ = diff(GB, "splice", comp)
        cl, dl = offtin(p[8:16]), offtin(p[16:24])
        for cut in (1, 3, 8) if comp[2] is gz else (1, 3, 9, 11):
            cs.run(pz([("gamepack/ab.diff", p[:-cut])]), gp[1:2])
        for start, end in ((32, 32 + cl), (32 + cl, 32 + cl + dl), (32 + cl + dl, len(p))):
            for back in (1, 3, 5) if p[start : start + 2] == b"\x1f\x8b" else (1, 3, 5, 9):
                q = bytearray(p)
                q[end - back] ^= 0x01
                cs.run(pz([("gamepack/ab.diff", bytes(q))]), gp[1:2])
    for comp in (BZ3, GZ3, MIX):
        p = assemble([(0, bytes(len(GA)), b"")], comp, pad=(b"XYZ", b"QRS"))
        cs.run(pz([("gamepack/aa.diff", p)]), gp[:1])
        cs.run(pz([("gamepack/aa.diff", p[:-3])]), gp[:1])
        q = bytearray(p)
        q[-5] ^= 0x01
        cs.run(pz([("gamepack/aa.diff", bytes(q))]), gp[:1])
    cs.run(pz([("gamepack/aa.diff", bad[3])]), [])  # corrupt but no original: only a warning
    cs.run(pz([("other/aa.diff", bad[3]), ("gamepack/aa.diff", base[0][1])]), gp[:1])  # corrupt but ignored
    cs.run(pz([("gamepack/aa.diff", base[0][1]), ("gamepack/zz.diff", base[0][1]), ("runelite/no.diff", base[0][1]),
               ("gamepack/ab.diff", bad[3]), ("gamepack/ac.diff", base[0][1])]), allc)  # fails after earlier work
    cs.run(pz([("gamepack/aa.diff", assemble([(0, bytes(len(GA)), b"")], (gz, bz, gz)))]), gp[:1])  # an identity patch
    # the original is read at a position that is an `int`: it wraps, starts below zero and only partly overlaps
    cs.run(pz([("gamepack/aa.diff", assemble([(0, bytes(2), b""), (0x7FFFFFFF, bytes(3), b"zz")], BZ3))]), gp[:1])
    cs.run(pz([("gamepack/aa.diff", assemble([(0, bytes(2), b"xy"), (-5, bytes(8), b"")], GZ3))]), gp[:1])
    cs.run(pz([("gamepack/aa.diff", assemble([(0, b"abc", b""), (2, b"abcdef", b"q")], MIX))]), gp[:1])
    cs.run(pz([("gamepack/e.diff", assemble([(0, b"", b"")], BZ3))]), [("gamepack", "e", b"")])  # empty to empty
    cs.run(pz([("gamepack/e.diff", assemble([(0, b"", b"hello")], GZ3))]), [("gamepack", "e", b"")])  # empty to something
    cs.run(pz([("gamepack/aa.diff", assemble([(0, b"", b"")], BZ3))]), gp[:1])  # a patch to nothing
    # the same class names in the arguments more than once, and the same name in both buckets
    cs.raw(b64(pz(base)), JARS, ["gamepack:aa", "gamepack:aa"], [b64(GA), b64(GB)])
    cs.raw(b64(pz(base)), JARS, ["gamepack:aa", "runelite:aa", "gamepack:ab"], [b64(GA), b64(GA), b64(GB)])
    cs.raw(b64(pz(base)), JARS, ["gamepack:\u00e9", "runelite:\u4e2d\u6587", "gamepack:a b", "gamepack:", "runelite:"],
           [b64(GA), b64(GB), b64(GC), b64(GA), b64(GB)])
    # sizes around buffer and chunk boundaries (entries of 0, 1, 511, 512, 513, 8191, 8192, 8193, 70000 bytes)
    for n in (0, 1, 511, 512, 513, 8191, 8192, 8193, 70000):
        o = blob(n)
        p, _ = diff(o, "delta", (GZ3, BZ3, MIX)[n % 3])
        for kw in ({}, {"method": 0, "desc": None}, {"desc": "nosig"}):
            if n in (1, 513, 8193, 70000) or not kw:
                cs.run(pz([("gamepack/big.diff", p), ("runelite/big.diff", p)], **kw), [("gamepack", "big", o), ("runelite", "big", o)])
    big = rng.randbytes(40000)
    cs.run(pz([("gamepack/big.diff", rng.randbytes(40000))]), [("gamepack", "big", big)])  # incompressible junk "diff"

    # ---- 5. seeded multi-class scenarios -------------------------------------------------------
    for k in range(14):
        n = rng.randint(3, 26)
        classes, entries = [], []
        for i in range(n):
            bk = rng.choice(("gamepack", "runelite"))
            cn = f"c{k}_{i}" if bk == "gamepack" else f"net.runelite.gen{k}.C{i}"
            o = blob(rng.choice((0, 5, 30, 200, 1200, 6000)))
            if rng.random() < 0.85:
                classes.append((bk, cn, o))
            p, _ = diff(o, rng.choice(("splice", "delta", "reverse")) if len(o) > 1 else "delta",
                        rng.choice((BZ3, GZ3, MIX)))
            for _ in range(rng.choice((1, 1, 1, 2, 3))):
                entries.append((dname(bk, cn), p))
            if rng.random() < 0.2:
                entries.append((rng.choice(("extra/", "")) + f"f{i}.txt", rng.randbytes(rng.randint(0, 50))))
            if rng.random() < 0.15:
                entries.append((rng.choice(("gamepack/", "runelite/net/", "d/")), b""))
        rng.shuffle(entries)
        z = Zip()
        mpos = rng.randint(0, len(entries))
        method = rng.choice((8, 8, 8, 0))
        for i, (name, data) in enumerate(entries):
            if i == mpos:
                z.loc(META, VER)
            if name.endswith("/"):
                z.loc(name, b"", method=0, desc=None, crc=0)
            else:
                z.loc(name, data, method=method, desc=None if method == 0 else rng.choice(("sig", "sig", "nosig", None)))
        if mpos == len(entries):
            z.loc(META, VER)
        cs.run(z.finish(), classes, rng.choice((JARS, JARS, "client-1.13.10.jar,x.jar", "")))

    # ---- 6. seeded differential sweeps ---------------------------------------------------------
    # (a) a small patches.zip cut at every third offset and with a byte flipped at every offset (a flip inside a
    # deflated body puts zlib's own error texts into the recording); (b) metadata.properties made of random tokens;
    # (c) patches made of random control blocks, values that wrap, seek back and run out of data
    sweep_rng = random.Random(20261214)
    o1, o2 = blob(18), blob(25)
    q1, _ = diff(o1, "splice", GZ3)
    q2, _ = diff(o2, "delta", GZ3)
    fz = Zip().loc(META, b"runelite.version=1.13.10\n# c\n").loc("gamepack/", b"", method=0, desc=None, crc=0)
    fz.loc("gamepack/aa.diff", q1).loc("runelite/net/Foo.diff", q2, method=0, desc=None).loc("other.txt", b"hello", desc="nosig")
    fb, small = fz.finish(), [("gamepack", "aa", o1), ("runelite", "net.Foo", o2)]
    for cut in range(0, len(fb), 3):
        cs.run(fb[:cut], small)
    for i in range(len(fb)):
        for mask in (0x01, 0xFF) if i % 4 == 0 else (0x01,):
            q = bytearray(fb)
            q[i] ^= mask
            cs.run(bytes(q), small)
    toks = [b"runelite.version", b"runelite.version=1.13.10", b"runelite.version=1.13.9", b"=", b":", b" ", b"\t", b"\x0c",
            b"\\", b"\n", b"\r", b"\r\n", b"#", b"!", b"u", b"0", b"1", b"a", b"F", b"z", b".", b"1.13.10", b"\\u0031", b"\xe9",
            b"\x00", b"\\\n", b"\\\r\n", b"\\u", b"\\t", b"x" * 40, b"k", b"=\\u12", b"\\uffff"]
    o3 = blob(10)
    q3, _ = diff(o3, "delta", GZ3)
    for _ in range(250):
        meta = b"".join(sweep_rng.choice(toks) for _ in range(sweep_rng.randint(1, 22)))
        if sweep_rng.random() < 0.3:
            meta += b"\nrunelite.version=1.13.10\n"
        cs.run(pz([("gamepack/aa.diff", q3)], meta=meta), [("gamepack", "aa", o3)])
    o4 = blob(20)
    for _ in range(250):
        blocks = [(sweep_rng.choice([0, 1, 2, 5, 12, sweep_rng.randint(0, 40)]), sweep_rng.choice([0, 0, 1, 3, 9]),
                   sweep_rng.choice([0, 1, -1, 5, -7, 30, -40, 2**31 - 1, -(2**31 - 1), sweep_rng.randint(-30, 30)]))
                  for _ in range(sweep_rng.randint(1, 5))]
        need_d, need_e = sum(b[0] for b in blocks), sum(b[1] for b in blocks)
        data = sweep_rng.randbytes(max(0, need_d + sweep_rng.choice([0, 0, 0, -1, 1, 5])))
        extra = sweep_rng.randbytes(max(0, need_e + sweep_rng.choice([0, 0, 0, -1, 1, 5])))
        comp = sweep_rng.choice([BZ3, GZ3, MIX])
        c, d, e = comp[0](b"".join(offtout(v) for blk in blocks for v in blk)), comp[1](data), comp[2](extra)
        out = max(0, need_d + need_e + sweep_rng.choice([0, 0, 0, 0, 1, -1, 3]))
        patch = b"BSDIFF40" + offtout(len(c)) + offtout(len(d)) + offtout(out) + c + d + e
        cs.run(pz([("gamepack/aa.diff", patch)]), [("gamepack", "aa", o4)])
    return cs.rows


def main() -> None:
    repo_root = Path(__file__).resolve().parents[3]
    out_path = repo_root / "rust" / "inputs" / "patch-applier.jsonl"
    out_path.parent.mkdir(parents=True, exist_ok=True)
    rows = build_cases()
    with out_path.open("w", encoding="utf-8", newline="\n") as fh:
        for row in rows:
            fh.write(row + "\n")
    print(f"Wrote {len(rows)} cases ({sum(map(len, rows)) / 1e6:.2f} MB) to {out_path}")


if __name__ == "__main__":
    main()

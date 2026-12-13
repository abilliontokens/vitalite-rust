#!/usr/bin/env python3
"""Deterministic input generator for the `signer-mapper` unit (SignerMapperSeam.scan).

Every row is `{"fn": "scan", "args": ["<Base64 of a jar>"]}`. The jars are made here, byte for byte:
`.class` files are assembled by the small class-file builder below (a constant pool with Utf8,
Class, NameAndType, Fieldref, Methodref ... entries, `Code` attributes with exception tables,
`LineNumberTable`, `LocalVariableTable`, `StackMapTable`), and the zip containers are written with
`zipfile` (deflated or stored) or by hand (data descriptors, truncated streams, bad CRCs, odd
flags), so every row is reproducible from this file alone.

What the rows probe, in the order of the original (`SignerMapperSeam.scan`):
* Base64 decoding (valid, unpadded, bad characters, dangling single character);
* `ZipInputStream` over the bytes: empty, non-zip, directories and resources only, stored and
  deflated entries, data descriptors, truncation anywhere, bad CRC / sizes, encrypted or
  unknown-method entries, UTF-8 and malformed entry names;
* `SignerMapper.scanClassBytes`: the `getSigners` pattern (`min.getPrevious().getPrevious()` is a
  `FieldInsnNode`) with every field opcode and descriptor shape, the ASM node list around it
  (labels, line numbers, frames, `ASM_*` jumps), every opcode length (wide, tableswitch,
  lookupswitch, invokedynamic ...), and malformed class files (bad magic, version, truncation at
  every length, bad constant pool tags, bad opcodes, bad attributes).
"""

from __future__ import annotations

import base64
import io
import json
import random
import struct
import zipfile
import zlib
from pathlib import Path


def u1(v: int) -> bytes:
    return struct.pack(">B", v & 0xFF)


def u2(v: int) -> bytes:
    return struct.pack(">H", v & 0xFFFF)


def u4(v: int) -> bytes:
    return struct.pack(">I", v & 0xFFFFFFFF)


def mutf8(s) -> bytes:
    """Java modified UTF-8 of a str (UTF-16 code units; U+0000 as C0 80); bytes pass through."""
    if isinstance(s, bytes):
        return s
    out = bytearray()
    raw = s.encode("utf-16-le", "surrogatepass")
    for i in range(0, len(raw), 2):
        u = raw[i] | (raw[i + 1] << 8)
        if u == 0:
            out += b"\xc0\x80"
        elif u < 0x80:
            out.append(u)
        elif u < 0x800:
            out += bytes([0xC0 | (u >> 6), 0x80 | (u & 0x3F)])
        else:
            out += bytes([0xE0 | (u >> 12), 0x80 | ((u >> 6) & 0x3F), 0x80 | (u & 0x3F)])
    return bytes(out)


# --------------------------------------------------------------------------------------------
# Class file builder
# --------------------------------------------------------------------------------------------


class CP:
    """Constant pool with deduplication; `raw` adds a hand-made entry."""

    def __init__(self):
        self.items: list[bytes] = []
        self.keys: dict = {}
        self.n = 1

    def _put(self, key, data: bytes, slots: int = 1) -> int:
        if key not in self.keys:
            self.keys[key] = self.n
            self.items.append(data)
            self.n += slots
        return self.keys[key]

    def raw(self, data: bytes, slots: int = 1) -> int:
        idx = self.n
        self.items.append(data)
        self.n += slots
        return idx

    def utf8(self, s) -> int:
        raw = mutf8(s)
        return self._put(("u", raw), b"\x01" + u2(len(raw)) + raw)

    def cls(self, name) -> int:
        return self._put(("c", name), b"\x07" + u2(self.utf8(name)))

    def string(self, s) -> int:
        return self._put(("s", s), b"\x08" + u2(self.utf8(s)))

    def integer(self, v: int) -> int:
        return self._put(("i", v), b"\x03" + u4(v))

    def long(self, v: int) -> int:
        return self._put(("j", v), b"\x05" + struct.pack(">q", v), slots=2)

    def double(self, bits: int) -> int:
        return self._put(("d", bits), b"\x06" + struct.pack(">Q", bits), slots=2)

    def nat(self, name, desc) -> int:
        return self._put(("n", name, desc), b"\x0c" + u2(self.utf8(name)) + u2(self.utf8(desc)))

    def _ref(self, tag: int, owner, name, desc) -> int:
        return self._put((tag, owner, name, desc), bytes([tag]) + u2(self.cls(owner)) + u2(self.nat(name, desc)))

    def field(self, owner, name, desc) -> int:
        return self._ref(9, owner, name, desc)

    def method(self, owner, name, desc) -> int:
        return self._ref(10, owner, name, desc)

    def imethod(self, owner, name, desc) -> int:
        return self._ref(11, owner, name, desc)

    def mhandle(self, kind: int, ref: int) -> int:
        return self._put(("h", kind, ref), bytes([15, kind]) + u2(ref))

    def mtype(self, desc) -> int:
        return self._put(("t", desc), b"\x10" + u2(self.utf8(desc)))

    def indy(self, bsm: int, name, desc) -> int:
        return self._put(("y", bsm, name, desc), b"\x12" + u2(bsm) + u2(self.nat(name, desc)))

    def dyn(self, bsm: int, name, desc) -> int:
        return self._put(("z", bsm, name, desc), b"\x11" + u2(bsm) + u2(self.nat(name, desc)))

    def bytes(self) -> bytes:
        return u2(self.n) + b"".join(self.items)


FIELD_OPS = {"getstatic": 0xB2, "putstatic": 0xB3, "getfield": 0xB4, "putfield": 0xB5}
GET_CLASS = ("java/lang/Object", "getClass", "()Ljava/lang/Class;")
GET_SIGNERS = ("java/lang/Class", "getSigners", "()[Ljava/security/CodeSigner;")


class Asm:
    """Bytecode assembler: raw bytes plus labelled jumps and switches."""

    def __init__(self, cp: CP):
        self.cp = cp
        self.b = bytearray()
        self.lbl: dict = {}
        self.fix: list = []

    @property
    def pc(self) -> int:
        return len(self.b)

    def emit(self, *bs: int) -> "Asm":
        self.b += bytes(bs)
        return self

    def raw(self, data: bytes) -> "Asm":
        self.b += data
        return self

    def label(self, name) -> "Asm":
        self.lbl[name] = self.pc
        return self

    def fieldop(self, op, owner, name, desc) -> "Asm":
        op = FIELD_OPS.get(op, op)
        self.b += bytes([op]) + u2(self.cp.field(owner, name, desc))
        return self

    def getstatic(self, owner, name, desc) -> "Asm":
        return self.fieldop(0xB2, owner, name, desc)

    def invoke(self, op: int, owner, name, desc) -> "Asm":
        if op == 0xB9:
            self.b += bytes([op]) + u2(self.cp.imethod(owner, name, desc)) + bytes([1, 0])
        else:
            self.b += bytes([op]) + u2(self.cp.method(owner, name, desc))
        return self

    def virtual(self, owner, name, desc) -> "Asm":
        return self.invoke(0xB6, owner, name, desc)

    def get_class(self) -> "Asm":
        return self.virtual(*GET_CLASS)

    def get_signers(self) -> "Asm":
        return self.virtual(*GET_SIGNERS)

    def ldc(self, idx: int) -> "Asm":
        if idx < 256:
            self.b += bytes([0x12, idx])
        else:
            self.b += bytes([0x13]) + u2(idx)
        return self

    def jump(self, op: int, label) -> "Asm":
        self.fix.append((self.pc + 1, self.pc, label, 2))
        self.b += bytes([op, 0, 0])
        return self

    def jump_w(self, op: int, label) -> "Asm":
        self.fix.append((self.pc + 1, self.pc, label, 4))
        self.b += bytes([op, 0, 0, 0, 0])
        return self

    def _pad(self) -> None:
        while len(self.b) % 4:
            self.b.append(0)

    def tableswitch(self, default, low: int, labels) -> "Asm":
        start = self.pc
        self.b.append(0xAA)
        self._pad()
        for target in [default] + list(labels):
            pass
        self.fix.append((self.pc, start, default, 4))
        self.b += u4(0) + u4(low) + u4(low + len(labels) - 1)
        for lab in labels:
            self.fix.append((self.pc, start, lab, 4))
            self.b += u4(0)
        return self

    def lookupswitch(self, default, pairs) -> "Asm":
        start = self.pc
        self.b.append(0xAB)
        self._pad()
        self.fix.append((self.pc, start, default, 4))
        self.b += u4(0) + u4(len(pairs))
        for key, lab in pairs:
            self.b += u4(key)
            self.fix.append((self.pc, start, lab, 4))
            self.b += u4(0)
        return self

    def build(self) -> bytes:
        for pos, start, lab, size in self.fix:
            rel = self.lbl[lab] - start
            self.b[pos:pos + size] = struct.pack(">h" if size == 2 else ">i", rel)
        return bytes(self.b)


def attr(cp: CP, name, data: bytes) -> bytes:
    return u2(cp.utf8(name)) + u4(len(data)) + data


def code_attr(cp: CP, max_stack: int, max_locals: int, code: bytes, exc=(), attrs=()) -> bytes:
    body = u2(max_stack) + u2(max_locals) + u4(len(code)) + code + u2(len(exc))
    for start, end, handler, ctype in exc:
        body += u2(start) + u2(end) + u2(handler) + u2(ctype)
    body += u2(len(attrs)) + b"".join(attrs)
    return attr(cp, "Code", body)


def lnt(cp: CP, pairs) -> bytes:
    return attr(cp, "LineNumberTable", u2(len(pairs)) + b"".join(u2(pc) + u2(line) for pc, line in pairs))


def lvt(cp: CP, entries, name="LocalVariableTable") -> bytes:
    body = u2(len(entries))
    for start, length, vname, vdesc, index in entries:
        body += u2(start) + u2(length) + u2(cp.utf8(vname)) + u2(cp.utf8(vdesc)) + u2(index)
    return attr(cp, name, body)


def smt(cp: CP, frames, name="StackMapTable") -> bytes:
    return attr(cp, name, u2(len(frames)) + b"".join(frames))


# StackMapTable frames and verification types
def vt_top(): return b"\x00"
def vt_int(): return b"\x01"
def vt_null(): return b"\x05"
def vt_obj(cp, name): return b"\x07" + u2(cp.cls(name))
def vt_uninit(pc): return b"\x08" + u2(pc)
def f_same(delta): return bytes([delta]) if delta < 64 else b"\xfb" + u2(delta)
def f_same1(delta, vt): return (bytes([64 + delta]) if delta < 64 else b"\xf7" + u2(delta)) + vt
def f_chop(delta, k): return bytes([251 - k]) + u2(delta)
def f_append(delta, vts): return bytes([251 + len(vts)]) + u2(delta) + b"".join(vts)
def f_full(delta, locs, stack): return b"\xff" + u2(delta) + u2(len(locs)) + b"".join(locs) + u2(len(stack)) + b"".join(stack)


class Cls:
    """A class file under construction; methods carry fully built attribute bytes."""

    def __init__(self, name="com/test/C", sup="java/lang/Object", major=52, minor=0, access=0x21):
        self.cp = CP()
        self.name, self.sup, self.major, self.minor, self.access = name, sup, major, minor, access
        self.methods: list[bytes] = []
        self.fields: list[bytes] = []
        self.attrs: list[bytes] = []
        self.ifaces: list[str] = []

    def add_field(self, name, desc, access=0x9, attrs=()):
        self.fields.append(u2(access) + u2(self.cp.utf8(name)) + u2(self.cp.utf8(desc)) + u2(len(attrs)) + b"".join(attrs))

    def add_method(self, name="m", desc="()V", access=0x9, attrs=()):
        self.methods.append(u2(access) + u2(self.cp.utf8(name)) + u2(self.cp.utf8(desc)) + u2(len(attrs)) + b"".join(attrs))

    def add_code(self, build, name="m", desc="()V", access=0x9, max_stack=4, max_locals=4, exc=(), extra=(), mattrs=()):
        """`build(asm)` fills the code; `extra(asm_bytes)` hooks are given as ready attribute bytes."""
        asm = Asm(self.cp)
        build(asm)
        code = asm.build()
        extras = [e(asm) if callable(e) else e for e in extra]
        self.add_method(name, desc, access, [code_attr(self.cp, max_stack, max_locals, code, exc, extras)] + list(mattrs))
        return asm

    def to_bytes(self, magic=0xCAFEBABE) -> bytes:
        this_idx = self.cp.cls(self.name)
        super_idx = self.cp.cls(self.sup) if self.sup else 0
        iface_idx = [self.cp.cls(i) for i in self.ifaces]
        out = u4(magic) + u2(self.minor) + u2(self.major) + self.cp.bytes()
        out += u2(self.access) + u2(this_idx) + u2(super_idx) + u2(len(iface_idx)) + b"".join(u2(i) for i in iface_idx)
        out += u2(len(self.fields)) + b"".join(self.fields)
        out += u2(len(self.methods)) + b"".join(self.methods)
        out += u2(len(self.attrs)) + b"".join(self.attrs)
        return out


# --------------------------------------------------------------------------------------------
# Common method bodies
# --------------------------------------------------------------------------------------------


def pattern(fop="getstatic", fdesc="Lcom/foo/Target;", between=None, signers=GET_SIGNERS, sig_op=0xB6):
    """field insn, one instruction in between (getClass by default), getSigners, pop, return."""

    def build(a: Asm):
        a.fieldop(fop, "com/test/Holder", "f", fdesc)
        if between is None:
            a.get_class()
        else:
            between(a)
        a.invoke(sig_op, *signers)
        a.emit(0x57, 0xB1)

    return build


def one_class(build, name="com/test/C", **kw) -> bytes:
    c = Cls(name, major=kw.pop("major", 52))
    c.add_code(build, **kw)
    return c.to_bytes()


def hit(fdesc, fop="getstatic", name="com/test/C", **kw) -> bytes:
    return one_class(pattern(fop, fdesc), name, **kw)


# --------------------------------------------------------------------------------------------
# Zip containers
# --------------------------------------------------------------------------------------------

EPOCH = (1980, 1, 1, 0, 0, 0)


def make_zip(entries, method=zipfile.ZIP_DEFLATED, comment=b"") -> bytes:
    """`entries`: (name, data) or (name, data, method); names ending in / are directories."""
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        for e in entries:
            name, data = e[0], e[1]
            info = zipfile.ZipInfo(name, EPOCH)
            info.create_system = 3
            info.external_attr = (0o40755 << 16 if name.endswith("/") else 0o100644 << 16)
            info.compress_type = e[2] if len(e) > 2 else (zipfile.ZIP_STORED if name.endswith("/") else method)
            z.writestr(info, data, compress_type=info.compress_type, compresslevel=6)
        z.comment = comment
    return buf.getvalue()


def deflate_raw(data: bytes, level=6) -> bytes:
    c = zlib.compressobj(level, zlib.DEFLATED, -15)
    return c.compress(data) + c.flush()


def le2(v: int) -> bytes:
    return struct.pack("<H", v & 0xFFFF)


def le4(v: int) -> bytes:
    return struct.pack("<I", v & 0xFFFFFFFF)


def lfh(name: bytes, method: int, crc: int, csize: int, size: int, flag=0, extra=b"", time=0, date=0x21) -> bytes:
    return (b"PK\x03\x04" + le2(20) + le2(flag) + le2(method) + le2(time) + le2(date) + le4(crc) + le4(csize) + le4(size)
            + le2(len(name)) + le2(len(extra)) + name + extra)


def entry(name: str, data: bytes, method=8, flag=0, crc=None, csize=None, size=None, payload=None, desc=None,
          extra=b"", raw_name=None) -> bytes:
    """A hand-made local entry: header, payload, optional data descriptor (`desc`: 'sig' or 'nosig')."""
    nb = raw_name if raw_name is not None else name.encode("utf-8")
    pay = payload if payload is not None else (deflate_raw(data) if method == 8 else data)
    c = zlib.crc32(data) & 0xFFFFFFFF if crc is None else crc
    cs = len(pay) if csize is None else csize
    sz = len(data) if size is None else size
    if desc:
        out = lfh(nb, method, 0, 0, 0, flag | 8, extra) + pay
        out += (b"PK\x07\x08" if desc == "sig" else b"") + le4(c) + le4(cs) + le4(sz)
        return out
    return lfh(nb, method, c, cs, sz, flag, extra) + pay


EOCD = b"PK\x05\x06" + b"\x00" * 18


def b64(data: bytes) -> str:
    return base64.b64encode(data).decode("ascii")


def jar(*classes_and_files, **kw) -> bytes:
    """Entries given as bytes become `K<i>.class`; tuples are (name, data)."""
    entries = []
    for i, item in enumerate(classes_and_files):
        entries.append((f"c/K{i}.class", item) if isinstance(item, bytes) else item)
    return make_zip(entries, **kw)


# --------------------------------------------------------------------------------------------
# Cases
# --------------------------------------------------------------------------------------------


class Cases:
    def __init__(self):
        self.rows: list[str] = []

    def raw_arg(self, s: str):
        self.rows.append(json.dumps({"fn": "scan", "args": [s]}))

    def data(self, data: bytes):
        self.raw_arg(b64(data))

    def cls(self, *classes: bytes, **kw):
        self.data(jar(*classes, **kw))


def build_cases() -> list[str]:
    cs = Cases()
    # 1. Empty / non-class jars and raw non-zip inputs
    cs.data(b"")
    cs.data(b"not a zip file at all")
    cs.data(make_zip([]))
    cs.data(make_zip([("META-INF/", b""), ("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\r\n")]))
    cs.data(make_zip([("a/b/foo.txt", b"hello"), ("a/b/Fake.class/", b"")]))
    cs.raw_arg("not!valid!base64")
    cs.raw_arg("QQ=")

    # 2. All 4 field opcodes and descriptor forms
    for fop in ("getstatic", "putstatic", "getfield", "putfield"):
        cs.cls(hit("Lcom/foo/Target;", fop=fop))
    for desc in (
        "Lcom/foo/Inner$Sub;",
        "[Lcom/foo/ArrTarget;",
        "[[Lcom/foo/MatTarget;",
        "I", "J", "Z", "B", "C", "S", "F", "D",
        "[I", "[[B", "[[[Z",
        "LTopLevel;",
    ):
        cs.cls(hit(desc))
    # Stored + deflated + data-descriptor (with/without sig) zip entries
    cs.cls(hit("Lcom/foo/Stored;"), method=zipfile.ZIP_STORED)
    cs.data(entry("c/Sig.class", hit("Lcom/foo/DescSig;"), desc="sig") + EOCD)
    cs.data(entry("c/NoSig.class", hit("Lcom/foo/DescNoSig;"), desc="nosig") + EOCD)

    # 3. Non-matches: wrong opcode, wrong owner, wrong method name, wrong distance
    cs.cls(one_class(pattern(sig_op=0xB8)))  # INVOKESTATIC
    cs.cls(one_class(pattern(sig_op=0xB7)))  # INVOKESPECIAL
    cs.cls(one_class(pattern(sig_op=0xB9)))  # INVOKEINTERFACE
    cs.cls(one_class(pattern(signers=("com/other/Class", "getSigners", "()[Ljava/lang/Object;"))))
    cs.cls(one_class(pattern(signers=("java/lang/Class", "getName", "()Ljava/lang/String;"))))
    # Custom desc on java/lang/Class.getSigners still matches (SignerMapper ignores desc!)
    cs.cls(one_class(pattern(fdesc="Lcom/foo/AnyDesc;", signers=("java/lang/Class", "getSigners", "()V"))))
    # Non-field instruction two before getSigners
    cs.cls(one_class(lambda a: a.emit(0x2A).get_class().get_signers().emit(0x57, 0xB1)))
    # Field directly before getSigners (1 before, not 2)
    cs.cls(one_class(lambda a: a.emit(0x00).getstatic("H", "f", "Lcom/foo/TooClose;").get_signers().emit(0x57, 0xB1)))
    # Field 3 before getSigners (2 instructions in between)
    cs.cls(one_class(pattern(fdesc="Lcom/foo/TooFar;", between=lambda a: a.emit(0x00).get_class())))
    # Only 1 instruction before getSigners (prev.prev is null -> no NPE, no match)
    cs.cls(one_class(lambda a: a.get_class().get_signers().emit(0x57, 0xB1)))
    # 0 instructions before getSigners (prev is null -> NullPointerException!)
    cs.cls(one_class(lambda a: a.get_signers().emit(0x57, 0xB1)))

    # 4. ASM pseudo-nodes (LabelNode, LineNumberNode, FrameNode) between field and getSigners
    # LineNumberTable at getClass pc -> inserts LabelNode + LineNumberNode between field and getClass!
    def with_lnt_between():
        c = Cls()
        c.add_code(
            lambda a: a.getstatic("H", "f", "Lcom/foo/BlockedByLine;").label("mid").get_class().get_signers().emit(0x57, 0xB1),
            extra=[lambda a: lnt(c.cp, [(a.lbl["mid"], 42)])],
        )
        return c.to_bytes()
    cs.cls(with_lnt_between())

    # LineNumberTable at pc 0 BEFORE getSigners (inserts LabelNode + LineNumberNode -> prevents NPE!)
    def lnt_saves_npe():
        c = Cls()
        c.add_code(
            lambda a: a.label("s").get_signers().emit(0x57, 0xB1),
            extra=[lambda a: lnt(c.cp, [(0, 10)])],
        )
        return c.to_bytes()
    cs.cls(lnt_saves_npe())

    # Jump target label between field and getSigners
    def with_label_between():
        c = Cls()
        c.add_code(
            lambda a: a.jump(0xA7, "mid").getstatic("H", "f", "Lcom/foo/BlockedByLbl;").label("mid").get_class().get_signers().emit(0x57, 0xB1),
        )
        return c.to_bytes()
    cs.cls(with_label_between())

    # Jump target BEFORE field does not interfere
    def with_label_before():
        c = Cls()
        c.add_code(
            lambda a: a.jump(0xA7, "ok").label("ok").getstatic("H", "f", "Lcom/foo/AfterLbl;").get_class().get_signers().emit(0x57, 0xB1),
        )
        return c.to_bytes()
    cs.cls(with_label_before())

    # StackMapTable FrameNode between field and getSigners
    def with_frame_between():
        c = Cls()
        c.add_code(
            lambda a: a.getstatic("H", "f", "Lcom/foo/BlockedByFrame;").label("mid").get_class().get_signers().emit(0x57, 0xB1),
            extra=[lambda a: smt(c.cp, [f_same(a.lbl["mid"])])],
        )
        return c.to_bytes()
    cs.cls(with_frame_between())

    # StackMapTable FrameNode BEFORE field (multiple frame kinds: same, same1, chop, append, full)
    def with_frames_before():
        c = Cls()
        def b(a: Asm):
            a.emit(0x00).label("f1").emit(0x00).label("f2").emit(0x00).label("f3").emit(0x00).label("f4")
            a.getstatic("H", "f", "Lcom/foo/AfterFrames;").get_class().get_signers().emit(0x57, 0xB1)
        c.add_code(
            b,
            extra=[lambda a: smt(c.cp, [
                f_same(a.lbl["f1"]),
                f_same1(a.lbl["f2"] - a.lbl["f1"] - 1, vt_int()),
                f_append(a.lbl["f3"] - a.lbl["f2"] - 1, [vt_obj(c.cp, "java/lang/Object")]),
                f_full(a.lbl["f4"] - a.lbl["f3"] - 1, [vt_top()], []),
            ])],
        )
        return c.to_bytes()
    cs.cls(with_frames_before())

    # 5. Complex instructions before pattern: tableswitch, lookupswitch, wide, ldc, multianewarray, goto_w
    def with_switches_and_wide():
        c = Cls()
        def b(a: Asm):
            a.emit(0x03).tableswitch("d", 0, ["t0", "t1"])
            a.label("t0").emit(0x03).lookupswitch("d", [(1, "t1"), (10, "d")])
            a.label("t1").emit(0xC4, 0x15, 0x00, 0x02, 0xC4, 0x84, 0x00, 0x02, 0x00, 0x01, 0x57)
            a.ldc(a.cp.string("hello")).emit(0x57)
            a.label("d").getstatic("H", "f", "Lcom/foo/AfterSwitch;").get_class().get_signers().emit(0x57, 0xB1)
        c.add_code(b)
        return c.to_bytes()
    cs.cls(with_switches_and_wide())

    # 6. Exception table + LocalVariableTable + multiple methods + abstract/native methods + multi-class jar
    def multi_method_cls():
        c = Cls("com/test/Multi")
        c.add_field("x", "I")
        c.add_method("absMethod", "()V", access=0x0401)
        c.add_method("natMethod", "()V", access=0x0101)
        c.add_code(pattern("getstatic", "Lcom/foo/One;"), name="m1")
        c.add_code(pattern("getfield", "Lcom/foo/Two;"), name="m2")
        c.add_code(pattern("getstatic", "Lcom/foo/One;"), name="m3")  # duplicate deduped
        return c.to_bytes()
    cs.cls(multi_method_cls(), hit("Lcom/foo/Three;", name="com/test/Second"))

    def with_lvt_and_exc():
        c = Cls()
        c.add_code(
            lambda a: a.label("s").getstatic("H", "f", "Lcom/foo/WithExc;").get_class().get_signers().emit(0x57).label("e").emit(0xB1).label("h").emit(0x57, 0xB1),
            exc=[(0, 10, 11, c.cp.cls("java/lang/Exception"))],
            extra=[lambda a: lvt(c.cp, [(0, 10, "v", "I", 0)])],
        )
        return c.to_bytes()
    cs.cls(with_lvt_and_exc())

    # 7. Malformed class files (bad magic, truncated, unsupported major version, bad cp tag)
    cs.cls(b"\x00\x00\x00\x00\x00\x00\x00\x34")
    cs.cls(b"\xCA\xFE\xBA\xBE\x00")
    cs.cls(Cls(major=99).to_bytes())
    cs.cls(hit("Lcom/foo/Trunc;")[:20])
    # Corrupt zip bytes with valid PK\x03\x04 header
    cs.data(b"PK\x03\x04\x14\x00\x00\x00\x08\x00" + b"\xff" * 20)

    # 8. Deterministic seeded multi-class jars (25 cases)
    rng = random.Random(20261212)
    descs = [
        "Lnet/runelite/client/A;", "Lcom/jagex/B$C;", "[Ljava/lang/String;",
        "[[I", "Lcom/foo/Alpha;", "Lcom/foo/Beta;", "Lcom/foo/Gamma;",
    ]
    fops = ["getstatic", "putstatic", "getfield", "putfield"]
    for i in range(25):
        k = rng.randint(1, 4)
        classes = []
        for j in range(k):
            if rng.random() < 0.7:
                classes.append(hit(rng.choice(descs), fop=rng.choice(fops), name=f"com/gen/C{i}_{j}"))
            else:
                classes.append(one_class(lambda a: a.emit(0xB1), name=f"com/gen/NoHit{i}_{j}"))
        cs.cls(*classes)

    # 9. Code-level RuntimeVisibleTypeAnnotations / RuntimeInvisibleTypeAnnotations (0x40/0x41)
    def type_ann(cp: CP, attr_name: str, target_type: int, ranges) -> bytes:
        body = u2(1) + bytes([target_type]) + u2(len(ranges))
        for start_pc, length, idx in ranges:
            body += u2(start_pc) + u2(length) + u2(idx)
        body += bytes([0]) + u2(cp.utf8("Lcom/test/TA;")) + u2(0)
        return attr(cp, attr_name, body)

    def with_type_ann_between(attr_name: str, target_type: int):
        c = Cls()
        c.add_code(
            lambda a: a.getstatic("H", "f", "Lcom/foo/BlockedByTypeAnn;").label("mid").get_class().get_signers().emit(0x57, 0xB1),
            extra=[lambda a: type_ann(c.cp, attr_name, target_type, [(a.lbl["mid"], 3, 0)])],
        )
        return c.to_bytes()
    cs.cls(with_type_ann_between("RuntimeVisibleTypeAnnotations", 0x40))
    cs.cls(with_type_ann_between("RuntimeInvisibleTypeAnnotations", 0x41))

    def type_ann_saves_npe():
        c = Cls()
        c.add_code(
            lambda a: a.get_signers().emit(0x57, 0xB1),
            extra=[lambda a: type_ann(c.cp, "RuntimeVisibleTypeAnnotations", 0x40, [(0, 3, 0)])],
        )
        return c.to_bytes()
    cs.cls(type_ann_saves_npe())

    return cs.rows

def main() -> None:
    repo_root = Path(__file__).resolve().parents[3]
    out_path = repo_root / "rust" / "inputs" / "signer-mapper.jsonl"
    out_path.parent.mkdir(parents=True, exist_ok=True)
    rows = build_cases()
    with out_path.open("w", encoding="utf-8", newline="\n") as fh:
        for row in rows:
            fh.write(row + "\n")
    print(f"Wrote {len(rows)} cases to {out_path}")


if __name__ == "__main__":
    main()

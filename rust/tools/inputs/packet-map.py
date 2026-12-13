#!/usr/bin/env python3
"""Deterministic input generator for the `packet-map` unit (PacketMapSeam).

Writes rust/inputs/packet-map.jsonl, one `{"fn": ..., "args": [...]}` per line, for the three seam exports
`createBuffer(packetName, clientVersion, argNames, argKinds, intValues, longValues, stringValues)`,
`analyze(packetId, payload)` and `prettify(packetId, payload)`, and refreshes the copy of
base-api/src/main/resources/com/tonic/packets/packets.json that the port embeds, gzipped so that its bytes are
the resource's once unpacked (rust/packet-map-rs/fixtures/packets.json.gz). Run it before `record`; the cases are drawn from the entries of
packets.json, so a changed packets.json gives changed cases.

createBuffer  per entry: the arguments as the mixin builds them (every name that is not a literal number, as the kind
              its write method takes: long for writeLong, string for the string writers, else int, values cycling
              through 0, 1, -1, 127, 128, 255, 32767, 65535, 2147483647); one value for every int argument over the
              byte, short, medium and int edges; seeded random values; each literal name given as int, long, string,
              boolean and absent; each position absent, boolean, a long, a string, an int where a string is wanted;
              junk in the slots a kind does not use; the client versions around every min and max; unknown names;
              repeated names; arrays that do not line up and kinds that are none of the five. OP_RESUME_STRINGDIALOG
              takes strings of every length around its 200 byte capacity and of every Cp1252 class; the long writers
              take longs over the int and long edges; the hand cases of the mixin (OP_MOUSE_CLICK, OP_WALK with its
              literal "5", ...) come first
analyze       per entry: the id with the base pattern 0x10, 0x20, ... at the length its reads add up to (strings and
prettify      unknown reads take none), cut at every length from 0 to two over, uniform bytes, seeded random bytes,
              payloads that make each short and int read give 65535 (prettify prints -1); ids no entry has; OP_MOUSE_MOVEMENT
"""

from __future__ import annotations

import gzip
import json
import random
import re
from pathlib import Path

SEED = 20261214
REPO = Path(__file__).resolve().parents[3]
PACKETS = REPO / "base-api/src/main/resources/com/tonic/packets/packets.json"
FIXTURE = REPO / "rust/packet-map-rs/fixtures/packets.json.gz"
OUT = REPO / "rust/inputs/packet-map.jsonl"

INT_MIN = -(2**31)
INT_MAX = 2**31 - 1
LONG_MIN = -(2**63)
LONG_MAX = 2**63 - 1

CYCLE = [0, 1, -1, 127, 128, 255, 32767, 65535, 2147483647]
UNIFORM = CYCLE + [-128, -129, 256, 65536, -32768, INT_MIN, 0x01020304, -0x01020304, 8388607, 16777216]
LONGS = [0, 1, -1, 127, 128, 255, 256, 32767, 65535, 65536, 2**31 - 1, 2**31, 2**32 - 1, 2**32, 2**32 + 5, -(2**31),
         -(2**31) - 1, 2**53, LONG_MAX, LONG_MIN, 0x0123456789ABCDEF, -0x0123456789ABCDEF, 0x7FFFFFFF00000000]

CP1252_SPECIALS = ("\u20ac\u201a\u0192\u201e\u2026\u2020\u2021\u02c6\u2030\u0160\u2039\u0152\u017d\u2018\u2019\u201c"
                   "\u201d\u2022\u2013\u2014\u02dc\u2122\u0161\u203a\u0153\u017e\u0178")
STRINGS = [
    "", "hello", "\u20acuro", "\u00dcber", "a\u0000b", "\u0000", "x", "x" * 196, "x" * 197, "x" * 198, "x" * 199, "x" * 200,
    CP1252_SPECIALS, "".join(chr(c) for c in range(128, 160)), "".join(chr(c) for c in range(160, 256)),
    "".join(chr(c) for c in range(1, 128)), "\u65e5\u672c\u8a9e", "\U0001F600", "\U0001F600" * 99, "\U0001F600" * 100,
    "\u0131\u0130\u00df", "\ufeff", "  spaces  ", 'quote"back\\slash', "tab\there\nnewline", "\u0081\u008d\u008f\u0090\u009d",
    "\u00a0\u00ff\u0100", "caf\u00e9", "\u0152uvre \u2013 \u201cquoted\u201d \u2026",
]

READ_WIDTH = {
    "readByte": 1, "readByteAdd": 1, "readByteNeg": 1, "readByteSub": 1,
    "readShort": 2, "readShortAdd": 2, "readShortLE": 2, "readShortAddLE": 2,
    "readMedium": 3, "readMediumHlm": 3, "readMediumMhl": 3,
    "readInt": 4, "readIntME": 4, "readIntLE": 4, "readIntIME": 4, "readLong": 8,
}
STRING_WRITES = {"writeStringCp1252NullTerminated", "writeStringCp1252NullCircumfixed", "writeCESU8"}
# The bytes that make one read give 65535 (the value prettify prints as -1), by the read's method.
SIXTY_FIVE_K = {
    "readShort": [255, 255], "readShortLE": [255, 255], "readShortAdd": [127, 255], "readShortAddLE": [255, 127],
    "readInt": [0, 0, 255, 255], "readIntLE": [255, 255, 0, 0], "readIntME": [255, 255, 0, 0],
    "readIntIME": [0, 0, 255, 255], "readMedium": [0, 255, 255], "readMediumHlm": [0, 255, 255],
    "readMediumMhl": [255, 0, 255], "readLong": [0, 0, 0, 0, 0, 0, 255, 255],
}

Case = tuple[str, list]


class Entry:
    def __init__(self, raw: dict) -> None:
        self.name: str = raw["name"]
        self.id: int = raw["packet"]["id"]
        self.length: int = raw["packet"]["length"]
        self.min = raw.get("minClientVersion")
        self.max = raw.get("maxClientVersion")
        self.args: list[str] = raw["args"]
        self.reads: list[str] = raw["reads"]
        self.writes: list[str] = raw["writes"]

    def version(self) -> int:
        """A client version this entry applies to (and, of two entries of one name, the other does not)."""
        if self.max is not None:
            return self.max
        if self.min is not None:
            return self.min
        return 242

    def width(self) -> int:
        return sum(READ_WIDTH.get(r, 0) for r in self.reads)


def is_literal(name: str) -> bool:
    """PacketMapReader.isParsableAsNumber: an optional '-' and ASCII digits."""
    return re.fullmatch(r"-?[0-9]+", name) is not None


def write_kind(method: str) -> str:
    if method == "writeLong":
        return "long"
    return "string" if method in STRING_WRITES else "int"


def signed(data) -> list[int]:
    return [b - 256 if b > 127 else b for b in data]


def create(name: str, version: int, items, junk: bool = False) -> Case:
    """items: (argument name, kind, value) per slot. The slots of a kind that does not use them hold 0 and "", or,
    with junk, values the original must not look at."""
    names, kinds, ints, longs, strings = [], [], [], [], []
    for i, (n, kind, value) in enumerate(items):
        names.append(n)
        kinds.append(kind)
        ints.append(value if kind == "int" else (1000 + i if junk else 0))
        longs.append(value if kind == "long" else (-(1000 + i) if junk else 0))
        strings.append(value if kind == "string" else (f"junk{i}" if junk else ""))
    return "createBuffer", [name, version, names, kinds, ints, longs, strings]


def raw_create(name, version, names, kinds, ints, longs, strings) -> Case:
    return "createBuffer", [name, version, names, kinds, ints, longs, strings]


def mixin_items(e: Entry, shift: int = 0, rng: random.Random | None = None):
    """What the mixin has for e: every name that is not a literal number, as the kind its write takes."""
    items = []
    for pos, (arg, method) in enumerate(zip(e.args, e.writes)):
        if is_literal(arg):
            continue
        kind = write_kind(method)
        if kind == "long":
            value = LONGS[(pos + shift) % len(LONGS)] if rng is None else rng.choice(LONGS)
        elif kind == "string":
            value = STRINGS[(pos + shift) % len(STRINGS)] if rng is None else rng.choice(STRINGS)
        else:
            value = CYCLE[(pos + shift) % len(CYCLE)] if rng is None else rng.choice(CYCLE + [rng.randint(INT_MIN, INT_MAX)])
        items.append((arg, kind, value))
    return items


def hand_cases(entries: dict[str, list[Entry]]) -> list[Case]:
    out: list[Case] = []
    # OP_MOUSE_CLICK as clickPacket builds it: mouseInfo = button + (time << 1), x, y
    for revision in (232, 242):
        for button, held, x, y in [(0, 0, 100, 200), (1, 120, 765, 503), (0, 32767, 0, 0), (1, 5, -1, 65535), (0, 7, 4096, 4096)]:
            info = button + (held << 1)
            out.append(create("OP_MOUSE_CLICK", revision, [("mouseInfo", "int", info), ("x", "int", x), ("y", "int", y)]))
    # OP_WALK with its literal "5" (the mixin never gives it), as walkPacket builds it
    for wx, wy, ctrl in [(3200, 3201, 0), (3200, 3201, 1), (0, 0, 0), (65535, 65535, 1), (-1, -1, 0), (32767, 32768, 1)]:
        out.append(create("OP_WALK", 242, [("worldX", "int", wx), ("worldY", "int", wy), ("ctrl", "int", ctrl)]))
    out.append(create("OP_WALK", 242, [("5", "int", 9), ("worldX", "int", 1), ("worldY", "int", 2), ("ctrl", "int", 0)]))
    out.append(create("OP_WALK", 242, [("5", "absent", 0), ("worldX", "int", 1), ("worldY", "int", 2), ("ctrl", "int", 0)]))
    out.append(create("OP_WALK", 242, [("5", "boolean", 0), ("worldX", "int", 1), ("worldY", "int", 2), ("ctrl", "int", 0)]))
    out.append(create("OP_WALK", 242, [("5", "string", "9"), ("worldX", "int", 1), ("worldY", "int", 2), ("ctrl", "int", 0)]))
    out.append(create("OP_WALK", 242, [("5", "long", 2**32 + 9), ("worldX", "int", 1), ("worldY", "int", 2), ("ctrl", "int", 0)]))
    out.append(create("OP_WALK", 242, [("worldX", "int", 1), ("worldY", "int", 2)]))
    out.append(create("OP_WALK", 242, []))
    # OP_RESUME_STRINGDIALOG as resumeStringDialoguePacket builds it: length = text.length() + 1, var7 = text
    for text in ["", "hello", "\u20acuro", "\u00dcber", "x" * 198, "x" * 199, "a\u0000b"]:
        out.append(create("OP_RESUME_STRINGDIALOG", 242, [("length", "int", len(text) + 1), ("var7", "string", text)]))
    # writeLong, as resumeCountDialogueLongPacket builds it, and the int one
    for count in [0, 1, -1, 2**31 - 1, 2**31, 2**32, LONG_MAX, LONG_MIN, 0x0123456789ABCDEF]:
        out.append(create("OP_RESUME_COUNTDIALOG_LONG", 242, [("count", "long", count)]))
    for count in [0, 1, -1, INT_MAX, INT_MIN, 100000]:
        out.append(create("OP_RESUME_COUNTDIALOG", 242, [("count", "int", count)]))
    # the others of the mixin
    out.append(create("OP_WIDGET_ACTION", 242, [("widgetId", "int", 9764864), ("childId", "int", 3), ("itemId", "int", 995), ("type", "int", 57)]))
    out.append(create("OP_WIDGET_ACTION_SUBOP", 242, [("widgetId", "int", 983043), ("childId", "int", 2), ("itemId", "int", 4151), ("type", "int", 1), ("subOp", "int", 2)]))
    out.append(create("OP_WIDGET_DRAG", 242, [("widgetId", "int", 9764864), ("itemId", "int", 995), ("slot", "int", 3), ("widgetId2", "int", 9764864), ("itemId2", "int", 4151), ("slot2", "int", 9)]))
    out.append(create("OP_RESUME_PAUSEBUTTON", 242, [("widgetID", "int", 14352385), ("optionIndex", "int", 1)]))
    out.append(create("OP_RESUME_OBJDIALOG", 242, [("id", "int", 11802)]))
    out.append(create("OP_SET_HEADING", 242, [("heading", "int", 1536)]))
    for kind, heading in [("int", 2047), ("int", -1), ("long", 2**33 + 7), ("string", "7"), ("boolean", 0), ("absent", 0)]:
        out.append(create("OP_SET_HEADING", 242, [("heading", kind, heading)]))
    for ctrl in (0, 1):
        out.append(create("OP_WIDGET_TARGET_ON_GAME_OBJECT", 241, [("selectedWidgetId", "int", 9764864), ("itemId", "int", 995), ("slot", "int", 4), ("identifier", "int", 1276), ("worldX", "int", 3200), ("worldY", "int", 3201), ("ctrl", "int", ctrl)]))
        out.append(create("OP_WIDGET_TARGET_ON_GAME_OBJECT", 242, [("selectedWidgetId", "int", 9764864), ("itemId", "int", 995), ("slot", "int", 4), ("identifier", "int", 1276), ("worldX", "int", 3200), ("worldY", "int", 3201), ("ctrl", "int", ctrl)]))
        out.append(create("OP_WIDGET_TARGET_ON_NPC", 242, [("selectedWidgetId", "int", 9764864), ("itemId", "int", 995), ("slot", "int", 4), ("identifier", "int", 3010), ("ctrl", "int", ctrl)]))
        out.append(create("OP_WIDGET_TARGET_ON_PLAYER", 242, [("selectedWidgetId", "int", 9764864), ("itemId", "int", 995), ("slot", "int", 4), ("identifier", "int", 77), ("ctrl", "int", ctrl)]))
    for kind in range(5):
        for version in (241, 242):
            out.append(create(f"OP_GAME_OBJECT_ACTION_{kind}", version, [("identifier", "int", 1276 + kind), ("ctrl", "int", kind & 1), ("worldX", "int", 3200 + kind), ("worldY", "int", 3201 - kind)]))
            out.append(create(f"OP_GROUND_ITEM_ACTION_{kind}", version, [("identifier", "int", 995 + kind), ("ctrl", "int", kind & 1), ("worldX", "int", 3200), ("worldY", "int", 3201)]))
    for kind in range(8):
        out.append(create(f"OP_PLAYER_ACTION_{kind}", 242, [("identifier", "int", 100 + kind), ("ctrl", "int", kind & 1)]))
    for kind in range(5):
        out.append(create(f"OP_NPC_ACTION_{kind}", 242, [("identifier", "int", 3010 + kind), ("ctrl", "int", kind & 1)]))
    # a name no entry has, and a version no entry of the name applies to
    out.append(create("OP_NOT_THERE", 242, [("x", "int", 1)]))
    out.append(create("OP_GAME_OBJECT_ACTION_5", 242, [("identifier", "int", 1)]))
    return out


def create_cases(entries: dict[str, list[Entry]], flat: list[Entry]) -> list[Case]:
    out: list[Case] = []
    rng = random.Random(f"{SEED}:create")

    for index, e in enumerate(flat):
        version = e.version()
        base = mixin_items(e, index)
        out.append(create(e.name, version, base))
        out.append(create(e.name, version, base, junk=True))
        out.append(create(e.name, version, mixin_items(e, index + 4), junk=True))

        # one value for every int argument
        for v in UNIFORM:
            out.append(create(e.name, version, [(n, "int" if k == "int" else k, v if k == "int" else val) for n, k, val in base]))
        # seeded random values
        for _ in range(6):
            out.append(create(e.name, version, mixin_items(e, 0, rng), junk=rng.random() < 0.5))
        for _ in range(2):
            items = [(n, k, rng.randint(INT_MIN, INT_MAX) if k == "int" else val) for n, k, val in base]
            out.append(create(e.name, version, items))
        # each literal name given as every kind, and left out
        for pos, (arg, method) in enumerate(zip(e.args, e.writes)):
            if not is_literal(arg):
                continue
            for kind, value in [("int", 77), ("int", INT_MIN), ("int", 256), ("long", 2**32 + 3), ("long", -1), ("string", "9"),
                                ("string", "x"), ("boolean", 0), ("absent", 0)]:
                out.append(create(e.name, version, base + [(arg, kind, value)], junk=kind in ("boolean", "absent")))
        # each position absent, boolean, a long, a string, and the other kind where a string is wanted
        for pos in range(len(base)):
            n, k, val = base[pos]
            for kind, value in [("absent", 0), ("boolean", 1), ("long", rng.choice(LONGS)), ("string", rng.choice(STRINGS)),
                                ("int", rng.choice(CYCLE))]:
                if kind == k:
                    continue
                items = list(base)
                items[pos] = (n, kind, value)
                out.append(create(e.name, version, items, junk=True))
        # extra names the entry does not have, and the names twice
        out.append(create(e.name, version, base + [("nothing", "int", 5), ("", "int", 6)]))
        if base:
            n, k, val = base[0]
            out.append(create(e.name, version, base + [(n, "int", 1234)]))
            out.append(create(e.name, version, base + [(n, "absent", 0)]))
            out.append(create(e.name, version, [(n, "absent", 0)] + base))
            out.append(create(e.name, version, [(n, "int", 1234)] + base))
            out.append(create(e.name, version, [(n, "boolean", 0)] + base))

    # the strings of OP_RESUME_STRINGDIALOG, with the length the mixin gives and others
    for s in STRINGS:
        units = len(s.encode("utf-16-le")) // 2
        for length in (units + 1, 0, 255, -1):
            out.append(create("OP_RESUME_STRINGDIALOG", 242, [("length", "int", length), ("var7", "string", s)]))
        out.append(create("OP_RESUME_STRINGDIALOG", 242, [("var7", "string", s)], junk=True))
        out.append(create("OP_RESUME_STRINGDIALOG", 242, [("length", "long", 2**32 + units), ("var7", "string", s)]))
    for k, v in [("int", 5), ("long", 5), ("boolean", 0), ("absent", 0)]:
        out.append(create("OP_RESUME_STRINGDIALOG", 242, [("length", "int", 3), ("var7", k, v)]))
    # the long and int writers over the edges
    for v in LONGS:
        out.append(create("OP_RESUME_COUNTDIALOG_LONG", 242, [("count", "long", v)], junk=True))
        out.append(create("OP_RESUME_COUNTDIALOG", 242, [("count", "long", v)]))
        out.append(create("OP_WIDGET_ACTION", 242, [("widgetId", "long", v), ("childId", "long", -v if v > LONG_MIN else 0), ("itemId", "int", 1), ("type", "long", v >> 3)]))
    for v in UNIFORM:
        out.append(create("OP_RESUME_COUNTDIALOG_LONG", 242, [("count", "int", v)], junk=True))
        out.append(create("OP_RESUME_COUNTDIALOG_LONG", 242, [("count", "string", "5")]))

    # client versions around every min and max, for every name that two entries share and for one that does not
    names = sorted(entries)
    for name in names:
        group = entries[name]
        bounds = {INT_MIN, -1, 0, 1, 241, 242, INT_MAX, 240, 243, 100, 5000}
        for e in group:
            for b in (e.min, e.max):
                if b is not None:
                    bounds.update({b - 1, b, b + 1})
        for v in sorted(bounds):
            out.append(create(name, v, mixin_items(group[0])))
            if len(group) > 1:
                out.append(create(name, v, mixin_items(group[1], 3), junk=True))

    # names no entry has
    for name in ["", "NOPE", "op_walk", "OP_WALK ", " OP_WALK", "OP_WALK\u0000", "OP_GAME_OBJECT_ACTION_5", "OP_GAME_OBJECT_ACTION_", "5",
                 "OP_MOUSE_MOVEMENT_", "\u00d6P_WALK", "OP_WALK\u20ac"]:
        out.append(create(name, 242, [("worldX", "int", 1)]))
        out.append(create(name, -1, []))
    # OP_MOUSE_MOVEMENT has no arguments, reads or writes
    for v in (INT_MIN, 0, 242, INT_MAX):
        out.append(create("OP_MOUSE_MOVEMENT", v, []))
        out.append(create("OP_MOUSE_MOVEMENT", v, [("x", "int", 1), ("y", "long", 2), ("z", "string", "3")], junk=True))

    # arrays that do not line up, and kinds that are none of the five
    ok = ["OP_WALK", 242, ["worldX", "worldY"], ["int", "int"], [1, 2], [0, 0], ["", ""]]
    filler = {2: ["a", "b", "c"], 3: ["int", "int", "int"], 4: [0, 1, 2], 5: [0, 1, 2], 6: ["x", "y", "z"]}
    for slot in range(2, 7):
        for length in (0, 1, 3):
            args = [list(a) if isinstance(a, list) else a for a in ok]
            args[slot] = filler[slot][:length]
            out.append(("createBuffer", args))
    for kind in ["Int", "INT", "integer", "", " int", "int ", "double", "null", "boolean\n", "absent;", "long\u0000", "\u00ef\u00f1t", "string|int"]:
        out.append(create("OP_WALK", 242, [("worldX", kind, 1), ("worldY", "int", 2)]))
        out.append(create("OP_WALK", 242, [("worldX", "int", 1), ("worldY", kind, 2)]))
    out.append(raw_create("OP_WALK", 242, [], [], [], [], []))
    out.append(raw_create("", 0, [], [], [], [], []))
    out.append(raw_create("OP_WALK", 242, ["a"], [], [], [], []))
    out.append(raw_create("OP_WALK", 242, [], ["int"], [], [], []))
    out.append(raw_create("OP_WALK", 242, ["a", "b"], ["int"], [1], [1], ["s"]))
    return out


def base_payload(n: int) -> list[int]:
    return [(0x10 * (i + 1)) & 0xFF for i in range(n)]


def read_cases(entries: dict[str, list[Entry]], flat: list[Entry]) -> list[tuple[int, list[int]]]:
    """(packet id, payload) pairs, signed bytes, for analyze and prettify alike."""
    out: list[tuple[int, list[int]]] = []
    rng = random.Random(f"{SEED}:read")

    for e in flat:
        total = e.width()
        full = base_payload(total)
        out.append((e.id, signed(full)))
        out.append((e.id, signed(full + [255, 254, 253])))
        # cut at every length, and two past the end
        for n in range(0, total + 3):
            out.append((e.id, signed((full + [0x77, 0x88])[:n])))
        for b in (0x00, 0x01, 0x7F, 0x80, 0x81, 0xFF, 0xFE, 0xA5, 0x3C):
            out.append((e.id, signed([b] * total)))
            out.append((e.id, signed([b] * (total + 2))))
            out.append((e.id, signed([b] * max(total - 1, 0))))
        for _ in range(8):
            out.append((e.id, signed([rng.randrange(256) for _ in range(total)])))
        for _ in range(4):
            out.append((e.id, signed([rng.randrange(256) for _ in range(rng.randrange(total + 4))])))
        # every short and int read made to give 65535, with the others as zeros and as the base pattern
        offset = 0
        for method in e.reads:
            width = READ_WIDTH.get(method, 0)
            if method in SIXTY_FIVE_K:
                for filler in (0, None):
                    payload = [0] * total if filler == 0 else list(full)
                    payload[offset:offset + width] = SIXTY_FIVE_K[method]
                    out.append((e.id, signed(payload)))
            offset += width

    # ids no entry has, and OP_MOUSE_MOVEMENT's
    known = {e.id for e in flat}
    for packet_id in [INT_MIN, -1, 1, 3, 5, 7, 8, 9, 15, 16, 20, 21, 22, 100, 110, 111, 255, 256, 9999, INT_MAX]:
        if packet_id in known:
            continue
        for payload in ([], [0], [16, 32, 48], list(range(-8, 8))):
            out.append((packet_id, payload))
    for payload in ([], [0], [1, 2, 3], [-1] * 6, list(range(60))):
        out.append((19, payload))
    # OP_RESUME_STRINGDIALOG as sent: length, then the text and its terminator
    for text in ["", "hi", "hello world"]:
        data = [len(text) + 1] + list(text.encode("ascii")) + [0]
        for cut in range(len(data) + 1):
            out.append((11, signed(data[:cut])))
    return out


def main() -> None:
    raw = json.loads(PACKETS.read_text(encoding="utf-8"))
    flat = [Entry(r) for r in raw]
    entries: dict[str, list[Entry]] = {}
    for e in flat:
        entries.setdefault(e.name, []).append(e)

    FIXTURE.parent.mkdir(parents=True, exist_ok=True)
    resource = PACKETS.read_bytes()
    if not FIXTURE.exists() or gzip.decompress(FIXTURE.read_bytes()) != resource:
        FIXTURE.write_bytes(gzip.compress(resource, compresslevel=9, mtime=0))

    cases = hand_cases(entries) + create_cases(entries, flat)
    reads = read_cases(entries, flat)
    cases += [("analyze", [i, p]) for i, p in reads]
    cases += [("prettify", [i, p]) for i, p in reads]

    OUT.parent.mkdir(parents=True, exist_ok=True)
    with OUT.open("w", encoding="utf-8", newline="\n") as fh:
        for fn, args in cases:
            fh.write(json.dumps({"fn": fn, "args": args}, ensure_ascii=True) + "\n")
    per_fn = {fn: sum(1 for c in cases if c[0] == fn) for fn in ("createBuffer", "analyze", "prettify")}
    print(f"Wrote {len(cases)} cases to {OUT}: {per_fn}")


if __name__ == "__main__":
    main()

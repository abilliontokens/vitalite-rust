#!/usr/bin/env python3
"""Deterministic input generator for the `cache-client` unit (CacheClientSeam).

Writes rust/inputs/cache-client.jsonl, one `{"fn": "fetch", "args": [script, revision, keys, timeoutSeconds]}`
per line. The script is the JSON the seam plays on a loopback server (`steps` of `read`, `write`,
`sleepMs`, `close`; root `refuse` and `portOverride`).

Every success-shaped script reads the whole handshake and the whole request before it closes, so
the server never closes a socket that still holds unread bytes (a reset could eat the frame).
Scripts that make the client wait for its deadline use `timeoutSeconds` 1 to keep recording fast.
"""

from __future__ import annotations

import json
from pathlib import Path

CASES: list[dict] = []
KEYS4 = (0, 0, 0, 0)
REQUEST = bytes([1, 255, 0, 255])


def j(obj) -> str:
    return json.dumps(obj, separators=(",", ":"))


def add(script: str, revision: int = 233, keys=KEYS4, timeout: int = 2) -> None:
    CASES.append({"fn": "fetch", "args": [script, revision, list(keys), timeout]})


def hs(keys) -> int:
    """Length of the handshake: 0x0F, the revision, each key."""
    return 5 + 4 * len(keys)


def R(n) -> dict:
    return {"read": n}


def W(data: bytes) -> dict:
    return {"write": data.hex()}


def Z(ms: int) -> dict:
    return {"sleepMs": ms}


CLOSE = {"close": True}


def script(*steps, drain: bool = False, **top) -> str:
    """`drain` ends the script with a read until the client closes, so the server never closes a socket that
    still holds unread bytes (a reset would take unread data with it, and the outcome would be a race)."""
    return j({**top, "steps": list(steps) + ([R(65536)] if drain else [])})


def dialogue(*tail, keys=KEYS4, status: bytes = b"\x00", **top) -> str:
    """Server side of a normal exchange: read the handshake, answer the status, read the request, then `tail`."""
    return script(R(hs(keys)), W(status), R(4), *tail, drain=True, **top)


def payload(n: int, salt: int = 0) -> bytes:
    return bytes(((i * 7 + 3 + salt) & 0xFF) for i in range(n))


def header(comp: int, size: int, archive: int = 255, group: int = 0) -> bytes:
    return bytes([archive]) + group.to_bytes(2, "big") + bytes([comp]) + (size & 0xFFFFFFFF).to_bytes(4, "big")


def frame(comp: int, n: int, salt: int = 0) -> bytes:
    """A frame whose size field is n; a compressed frame carries 4 more body bytes."""
    return header(comp, n) + payload(n + (4 if comp else 0), salt)


def chunks(data: bytes, size: int):
    return [data[i:i + size] for i in range(0, len(data), size)]


# ---------------------------------------------------------------- frames: sizes x compression x write pattern
for comp in (0, 1, 2):
    for n in (0, 1, 255, 70000):
        f = frame(comp, n, salt=comp)
        add(dialogue(W(f)))
        if n <= 255:
            add(dialogue(*[W(bytes([b])) for b in f]))
        if n == 70000:
            add(dialogue(*[W(c) for c in chunks(f, 4096)]))
add(dialogue(*[W(c) for c in chunks(frame(0, 255), 100)]))
add(dialogue(W(frame(255, 10))))
add(dialogue(W(header(0, 20, archive=5, group=0xBEEF) + payload(20, 9))))
add(dialogue(W(frame(0, 255)[:100]), Z(20), W(frame(0, 255)[100:])))

# ---------------------------------------------------------------- non-zero statuses
for st in (1, 6, 7, 48, 255):
    add(script(R(hs(KEYS4)), W(bytes([st])), R(4)), timeout=1)
add(script(R(hs(KEYS4)), W(b"\x06" + frame(0, 5)), R(4)), timeout=1)
add(script(R(hs(KEYS4)), W(b"\xff" + frame(1, 5)), R(4)), timeout=1)

# ---------------------------------------------------------------- the server closes right after the status
add(script(W(b"\x00"), CLOSE), timeout=1)
add(script(R(hs(KEYS4)), W(b"\x00"), R(4), CLOSE), timeout=1)
add(script(R(hs(KEYS4)), W(b"\x00")), timeout=1)

# ---------------------------------------------------------------- header and body split across writes
for comp, n in ((0, 255), (1, 1), (2, 300)):
    f = frame(comp, n)
    h, b = f[:8], f[8:]
    add(dialogue(W(h[:2]), W(h[2:5]), W(h[5:8]), W(b[:len(b) // 2]), W(b[len(b) // 2:])))
f = frame(1, 40)
h, b = f[:8], f[8:]
add(dialogue(W(h[:2]), Z(30), W(h[2:5]), Z(30), W(h[5:]), Z(30), W(b)))
add(script(R(hs(KEYS4)), W(b"\x00" + f), R(4)))
add(script(R(hs(KEYS4)), W(b"\x00" + f[:3]), R(4), W(f[3:]), drain=True))
add(dialogue(W(f[:1]), W(f[1:])))
add(dialogue(W(f[:7]), W(f[7:])))
add(dialogue(W(f[:8]), Z(50), W(f[8:])))

# ---------------------------------------------------------------- short frame, then the server closes
f = frame(0, 100)
add(dialogue(W(f[:58]), CLOSE), timeout=1)
add(dialogue(W(f[:5]), CLOSE), timeout=1)

# ---------------------------------------------------------------- bytes after the frame are ignored
for comp, n, extra in [(0, 10, b"\xaa"), (0, 10, bytes(range(1, 8))), (1, 5, b"\x01\x02\x03"),
                       (2, 0, b"\xff" * 8), (0, 0, b"\x00" * 7), (0, 255, b"\xde\xad")]:
    add(dialogue(W(frame(comp, n) + extra)))

# ---------------------------------------------------------------- sizes that are negative, small after +4, or wrap
for comp, size in [(0, -1), (0, -2), (0, -7), (0, -8), (0, -9), (0, -100), (0, -2 ** 31), (0, 0x7FFFFFF8),
                   (1, -5), (1, -12), (1, -13), (1, -2 ** 31), (1, 0x7FFFFFFC), (1, 0x7FFFFFFB),
                   (1, 0x7FFFFFFD), (1, 0x7FFFFFFF), (2, -1000), (0, 0x7FFFFFF7), (0, 0xFFFFFFFF)]:
    add(dialogue(W(header(comp, size))), timeout=1)
add(dialogue(W(header(1, -1) + b"abc")))
add(dialogue(W(header(2, -4))))
add(dialogue(W(header(0, 0))))
add(dialogue(W(header(0, 1) + b"z")))

# ---------------------------------------------------------------- server slower than the deadline
# Nothing is written after a sleep that outlasts the client's deadline: a write to a closed client
# only draws a reset, which on Windows takes the bytes not yet read with it and on Linux does not,
# so `received` would depend on the operating system. The drain read sees them instead.
add(dialogue(Z(1500)), timeout=1)
add(dialogue(Z(2500)), timeout=2)
add(script(R(hs(KEYS4)), Z(600), W(b"\x00"), R(4), Z(600), drain=True), timeout=1)
add(script(Z(300), W(b"\x00"), W(frame(0, 10))), timeout=0)
add(script(Z(300), W(b"\x00"), W(frame(0, 10))), timeout=0, keys=())
add(script(R(100), W(b"\x00")), timeout=1)

# ---------------------------------------------------------------- refused connection and bad ports
add(j({"refuse": True}), timeout=1)
add(j({"steps": [{"refuse": True}]}), timeout=1)
add('{"refuse":false,"refuse":true}', timeout=1)
add(j({"refuse": True}), timeout=0)
add(dialogue(W(frame(0, 4)), refuse="yes"))
for port in (70000, -1, 65536, 2147483647, -2147483648, 0, "70000.0", "1e5", "4294967296", "70000.5", "-0.5e5"):
    add('{"portOverride":%s,"steps":[]}' % port, timeout=1)
add('{"refuse":true,"portOverride":70000}', timeout=1)
add(dialogue(W(frame(0, 4)), portOverride="70000"))
add(dialogue(W(frame(0, 4)), portOverride=None))
add(dialogue(W(frame(0, 4)), portOverride=True))

# ---------------------------------------------------------------- handshake: key counts, revisions, key values
for rev, keys in [(233, ()), (233, KEYS4), (234, (1, 2, 3, 4, 5)), (-1, (-1, -2, -3, -4)),
                  (2147483647, (2147483647, -2147483648, 0, 1)), (-2147483648, (1,)), (0, tuple(range(32))),
                  (1, (0x01020304, 0x0A0B0C0D, -0x01020304, 255)), (0x7FFF0000, (-2147483648,) * 5)]:
    add(dialogue(W(frame(0, 3)), keys=keys), rev, keys, 3)
add(dialogue(W(frame(2, 3)), keys=(9, 8, 7, 6, 5)), 99, (9, 8, 7, 6, 5), 5)
add(dialogue(W(frame(0, 3)), keys=(1, 2)), 233, (1, 2), 1)

# ---------------------------------------------------------------- bounds and the order of the checks
ok = dialogue(W(frame(0, 1)))
add(ok, 233, tuple(range(33)), 2)
for t in (-1, 6, 100, -2147483648, 2147483647):
    add(ok, 233, KEYS4, t)
add(ok, 233, tuple(range(32)), 2)
add("not json", 233, tuple(range(40)), 99)
add("[]", 233, tuple(range(33)), 2)
add("[]", 233, KEYS4, 2)

# ---------------------------------------------------------------- invalid scripts
for bad in ["", " ", "not json", "{", "{}}", "[]", "null", "true", "123", '"str"', "{'steps':[]}", '{"steps":[],}',
            '{"steps":[]} x', "\ufeff{}", '{"a":01}', '{"a":1.}', '{"a":.5}', '{"a":+1}', '{"a":"\\x"}',
            '{"a":"\x01"}', '{"a":NaN}', '{"a":tru}', '{"a":"\\u12G4"}', '{"steps":5}', '{"steps":null}',
            '{"steps":{}}', '{"steps":[1]}', '{"steps":[null]}', '{"steps":[[]]}', '{"steps":["x"]}',
            '{"steps":[{"write":5}]}', '{"steps":[{"write":null}]}', '{"steps":[{"write":["00"]}]}',
            '{"steps":[{"write":true}]}', '{"steps":[{"sleepMs":"5"}]}', '{"steps":[{"sleepMs":true}]}',
            '{"steps":[{"sleepMs":null}]}', '{"steps":[{"sleepMs":[1]}]}', '{"steps":[5,{"write":"zz"}]}',
            '{"steps":[{"write":5,"sleepMs":-1}]}', '{"steps":[{"sleepMs":"x"},{"write":"zz"}]}']:
    add(bad, 233, KEYS4, 1)
for bad in ['{"steps":[{"write":"0"}]}', '{"steps":[{"write":"zz"}]}', '{"steps":[{"write":"0g"}]}',
            '{"steps":[{"write":" 0"}]}', '{"steps":[{"write":"0x"}]}', '{"steps":[{"write":"abc"}]}',
            '{"steps":[{"write":"-1"}]}', '{"steps":[{"write":"\u00e9\u00e9"}]}',
            '{"steps":[{"write":"zz"},5]}', '{"steps":[{"sleepMs":-1,"write":"zz"}]}',
            '{"steps":[{"refuse":true},{"write":"zz"}]}', '{"steps":[{"write":"00"},{"write":"0"}]}']:
    add(bad, 233, KEYS4, 1)
for bad in ['{"steps":[{"sleepMs":-1}]}', '{"steps":[{"sleepMs":4001}]}', '{"steps":[{"sleepMs":1e10}]}',
            '{"steps":[{"sleepMs":99999999999}]}', '{"steps":[{"sleepMs":-0.9e1}]}', '{"steps":[{"sleepMs":4001.5}]}']:
    add(bad, 233, KEYS4, 1)

# ---------------------------------------------------------------- lenient numbers and odd steps that are accepted
for ms in (0, "-0", "10.0", "1e1", "-0.5", "1.9", "4294967296", "4294967297", "-0e0"):
    add(script(R(hs(KEYS4)), W(b"\x00"), {"sleepMs": 0}, R(4), W(frame(0, 2)), drain=True).replace('{"sleepMs":0}', '{"sleepMs":%s}' % ms))
add(dialogue({"write": frame(0, 6).hex().upper()}))
add(dialogue({"write": ""}, {}, {"foo": 1, "bar": [1]}, W(frame(0, 6))))
add(dialogue({"read": 0}, W(frame(0, 6))))
add(dialogue({"read": -5}, W(frame(0, 6))))
add(script({"read": "21"}, W(b"\x00"), {"read": [4]}, W(frame(0, 6)), drain=True))
add(script({"read": 21.0}, W(b"\x00"), {"read": 4.9}, W(frame(0, 6)), drain=True))
add(script({"read": hs(KEYS4), "write": "00", "sleepMs": 10}, R(4), {"write": frame(0, 6).hex(), "close": True}))
add(dialogue({"write": frame(0, 6).hex(), "close": "false"}))
add(dialogue({"close": 1}, W(frame(0, 6))))
add(dialogue({"close": "yes"}, W(frame(0, 6))))
add(dialogue({"close": [False]}, W(frame(0, 6))))
add(dialogue({"close": 0}, {"close": False}, W(frame(0, 6))))
add(dialogue({"close": "true"}, W(frame(0, 6))), timeout=1)
add(script({"read": True}, W(b"\x00")), timeout=1)
add(script({"read": None}, W(b"\x00")), timeout=1)
add(j({"steps": []}), timeout=1)


def main() -> None:
    repo_root = Path(__file__).resolve().parents[3]
    out_path = repo_root / "rust" / "inputs" / "cache-client.jsonl"
    out_path.parent.mkdir(parents=True, exist_ok=True)
    with out_path.open("w", encoding="utf-8", newline="\n") as fh:
        for case in CASES:
            fh.write(json.dumps(case) + "\n")
    print(f"Wrote {len(CASES)} cases to {out_path}")


if __name__ == "__main__":
    main()

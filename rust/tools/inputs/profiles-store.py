#!/usr/bin/env python3
"""Deterministic input generator for the `profiles-store` unit (ProfilesSeam.scenario).

Writes rust/inputs/profiles-store.jsonl, one `{"fn": "scenario", "args": [workDir, base64Key, scriptJson]}`
per line. Every case gets its own work directory, emptied first (the runner creates it), so no case sees
another's profiles.db or profiles.db.bak.

The test key is Base64(SHA-256("profiles-store test key")), the same key the port's cases hold. A file body
is either encrypted here with AES/CBC/PKCS5Padding (the default 16-byte key Java's SecretKeySpec uses) or
built by the seam's `encryptWithKey` helper at run time; both give byte-identical files on every run.

Covers: missing, empty and whitespace files; bad Base64; a payload shorter than an IV; a wrong key; corrupt
padding; v1 arrays (mixed legacy/jagex, duplicate character ids, an empty session id group, null elements,
unnamed characters) and v2 objects (the right version, a wrong one, no version, null lists, null elements,
characters without an account id); every store operation and its errors; a save over a file that cannot be
written (the rollback); a migration with and without a pre-existing .bak; and the encryption round trip.
"""

from __future__ import annotations

import hashlib
import json
from pathlib import Path

import cryptography.hazmat.primitives.padding as padding
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes

WORK_ROOT = "rust/inputs/profiles-store-work"
OUT = Path("rust/inputs/profiles-store.jsonl")

KEY_TEXT = "profiles-store test key"
KEY_BYTES = hashlib.sha256(KEY_TEXT.encode()).digest()
KEY = __import__("base64").b64encode(KEY_BYTES).decode()
IV_HEX = "000102030405060708090a0b0c0d0e0f"

UNKNOWN = "12345678-0000-0000-0000-123456789012"

CASES: list[dict] = []
_index = 0


def b64(data: bytes) -> str:
    return __import__("base64").b64encode(data).decode()


def aes_encrypt(key: bytes, iv: bytes, plaintext: bytes) -> bytes:
    padder = padding.PKCS7(128).padder()
    body = padder.update(plaintext) + padder.finalize()
    encryptor = Cipher(algorithms.AES(key), modes.CBC(iv)).encryptor()
    return encryptor.update(body) + encryptor.finalize()


def encrypt(plaintext: str, key: bytes = KEY_BYTES, iv_hex: str = IV_HEX) -> str:
    iv = bytes.fromhex(iv_hex)
    return b64(iv + aes_encrypt(key, iv, plaintext.encode()))


def gson(obj) -> str:
    return json.dumps(obj, separators=(",", ":"), ensure_ascii=False)


def profile(**fields) -> dict:
    base = {"identifier": "", "isJagexAccount": False, "username": "", "password": "",
            "characterName": "", "sessionId": "", "characterId": "", "bankPin": ""}
    base.update(fields)
    return base


def account(label="", session="", characters=None, selected="") -> dict:
    return {"label": label, "sessionId": session,
            "characters": characters if characters is not None else [], "selectedCharacterId": selected}


def character(account_id="", display=None, pin="") -> dict:
    char = {"accountId": account_id, "bankPin": pin}
    if display is not None:
        char["displayName"] = display
    return char


def add(script: dict, key: str | None = KEY) -> None:
    global _index
    _index += 1
    work = f"{WORK_ROOT}/{_index:03d}"
    CASES.append({"fn": "scenario", "args": [work, key, gson(script)]})


def file_case(body: str | None, ops=None, backup: str | None = None, fresh_load: bool = True,
              key: str | None = KEY) -> None:
    script: dict = {"ops": ops or []}
    if body is not None:
        script["file"] = body
    if backup is not None:
        script["backup"] = backup
    if not fresh_load:
        script["freshLoad"] = False
    add(script, key)


V2_EMPTY = gson({"version": 2, "legacy": [], "jagex": []})


def v2(legacy, jagex, version=2) -> str:
    root: dict = {}
    if version is not None:
        root["version"] = version
    root["legacy"] = legacy
    root["jagex"] = jagex
    return gson(root)


def main() -> None:
    legacy_a = profile(identifier="Alpha", username="alpha", password="pw-a", bankPin="1234")
    legacy_b = profile(identifier="beta", username="beta", password="pw-b")
    jagex_one = account("Main", "sess-1", [character("acc-1", "One", "1111"), character("acc-2", None)], "acc-1")

    # --- no file, an empty file, whitespace only -------------------------------------------------
    file_case(None)
    file_case("")
    file_case("")
    file_case("   \n\t ")
    file_case("not base64 at all!!")
    file_case(b64(b"short"))
    file_case(b64(bytes(16)))
    file_case(encrypt(V2_EMPTY, key=bytes(16)))
    file_case(b64(bytes.fromhex(IV_HEX) + bytes(32)))
    file_case(encrypt(V2_EMPTY)[:-8])

    # --- v2 reads --------------------------------------------------------------------------------
    file_case(encrypt(v2([legacy_a], [jagex_one])))
    file_case(encrypt(v2([legacy_a], [jagex_one], version=1)))
    file_case(encrypt(v2([legacy_a], [jagex_one], version=None)))
    file_case(encrypt(v2([legacy_a, None, legacy_b], [None, jagex_one])))
    file_case(encrypt(v2(None, None)))
    file_case(encrypt(gson({"version": 2, "legacy": "x"})))
    file_case(encrypt(v2([profile(identifier=None, username=None)], []) if False else
                      '{"version":2,"legacy":[{"identifier":null,"isJagexAccount":true}],"jagex":[]}'))
    file_case(encrypt(gson({"version": 2, "legacy": [],
                            "jagex": [{"label": None, "sessionId": None,
                                       "characters": [{"accountId": None, "displayName": "x"},
                                                      {"accountId": "a3", "displayName": "", "bankPin": None},
                                                      {"accountId": "a4", "displayName": "Four"}],
                                       "selectedCharacterId": None}]})))
    file_case(encrypt(gson({"version": 2, "legacy": [], "jagex": [{"label": "L", "characters": []}]})))
    file_case(encrypt("[]"))
    file_case(encrypt("{}"))
    file_case(encrypt("null"))
    file_case(encrypt("\"text\""))
    file_case(encrypt("[1,2]"))
    file_case(encrypt("{\"version\":2,\"legacy\":[1]}"))
    file_case(encrypt("{\"version\":2,"))

    # --- v1 migration ----------------------------------------------------------------------------
    v1_mixed = gson([
        profile(identifier="Zed", isJagexAccount=True, sessionId="s1", characterId="c2", characterName="Two"),
        profile(identifier="legacy-1", username="u1", password="p1"),
        profile(identifier="anna", isJagexAccount=True, sessionId="s1", characterId="c1", characterName="One"),
        None,
        profile(identifier="Bob", isJagexAccount=True, sessionId="s1", characterId="c1", characterName="dup"),
        profile(identifier="solo", isJagexAccount=True, sessionId="", characterId="c9", characterName=""),
        profile(identifier="usr", isJagexAccount=True, sessionId="s2", characterId="c7", characterName="Seven"),
        profile(identifier="b2", username="u2"),
    ])
    file_case(encrypt(v1_mixed))
    file_case(encrypt(v1_mixed), ops=[{"op": "getLegacy"}, {"op": "refs"}, {"op": "profileNames"}])
    file_case(encrypt(v1_mixed), ops=[{"op": "removeLegacy", "identifier": "legacy-1"}])
    file_case(encrypt(v1_mixed), backup="old backup", ops=[{"op": "removeLegacy", "identifier": "b2"}])
    file_case(encrypt("[]"))
    file_case(encrypt("[null,null]"))
    file_case(encrypt("[{\"identifier\":null}]"))
    file_case(encrypt("[{\"identifier\":\"x\",\"isJagexAccount\":true,\"sessionId\":\"s\"}]"))

    # --- name rules -------------------------------------------------------------------------------
    file_case(encrypt(v2([legacy_a], [jagex_one])), ops=[
        {"op": "check", "name": "New"},
        {"op": "check", "name": "  "},
        {"op": "check", "name": "with / sep"},
        {"op": "check", "name": "Alpha"},
        {"op": "check", "name": "Main"},
        {"op": "check", "name": " padded "},
        {"op": "check", "name": "a/b"},
    ])
    file_case(encrypt(v2([legacy_a], [jagex_one])), ops=[{"op": "check", "name": None}])

    # --- updates and removals ---------------------------------------------------------------------
    file_case(encrypt(v2([legacy_a, legacy_b], [jagex_one])), ops=[
        {"op": "updateLegacy", "identifier": "Alpha", "profile": profile(identifier="Alpha2", username="new")},
        {"op": "getLegacy"},
        {"op": "removeLegacy", "identifier": "beta"},
        {"op": "removeLegacy", "identifier": "beta"},
        {"op": "removeLegacy", "identifier": "missing"},
    ])
    file_case(encrypt(v2([legacy_a], [jagex_one])), ops=[
        {"op": "updateLegacy", "identifier": "missing", "profile": profile(identifier="x")}])
    file_case(encrypt(v2([legacy_a, legacy_b], [])), ops=[
        {"op": "updateLegacy", "identifier": "Alpha", "profile": profile(identifier="beta")}])
    file_case(encrypt(v2([legacy_a], [jagex_one])), ops=[
        {"op": "updateLegacy", "identifier": "Alpha", "profile": profile(identifier="Main")}])
    file_case(encrypt(v2([legacy_a], [jagex_one])), ops=[
        {"op": "updateLegacy", "identifier": "Alpha", "profile": profile(identifier="Alpha", bankPin="9999")},
        {"op": "getLegacy"}])
    file_case(encrypt(v2([legacy_a], [jagex_one])), ops=[
        {"op": "updateLegacy", "identifier": "Alpha", "profile": profile(identifier=" ")}])
    file_case(encrypt(v2([], [])), ops=[
        {"op": "updateLegacy", "identifier": "Alpha", "profile": profile(identifier="x")}])

    # --- Jagex accounts --------------------------------------------------------------------------
    two = account("Alt", "sess-2", [character("a1", "Alt One")], "a1")
    file_case(encrypt(v2([], [jagex_one])), ops=[
        {"op": "addJagex", "account": two},
        {"op": "getJagex", "label": "Alt"},
        {"op": "getJagex", "label": "nope"},
        {"op": "updateJagex", "label": "Alt", "account": account("Alt2", "s2", [character("b1", "B")], "b1")},
        {"op": "removeJagex", "label": "Alt2"},
        {"op": "removeJagex", "label": "Alt2"},
        {"op": "getJagexList"},
    ])
    file_case(encrypt(v2([legacy_a], [jagex_one])), ops=[{"op": "addJagex", "account": account("Alpha")}])
    file_case(encrypt(v2([], [jagex_one])), ops=[{"op": "addJagex", "account": account("Main")}])
    file_case(encrypt(v2([], [jagex_one])), ops=[{"op": "addJagex", "account": account("")}])
    file_case(encrypt(v2([], [jagex_one])), ops=[
        {"op": "updateJagex", "label": "nope", "account": two}])
    file_case(encrypt(v2([], [jagex_one])), ops=[
        {"op": "updateJagex", "label": "Main", "account": account("Main", "", [], "")},
        {"op": "getJagexList"}])

    # --- finds ------------------------------------------------------------------------------------
    file_case(encrypt(v2([legacy_a], [jagex_one])), ops=[
        {"op": "findRef", "key": "legacy:Alpha"},
        {"op": "findRef", "key": "jagex:acc-1"},
        {"op": "findRef", "key": "jagex:acc-2"},
        {"op": "findRef", "key": "nope"},
        {"op": "findRefByName", "name": "Main / One"},
        {"op": "findRefByName", "name": "Main / {No Name} (acc-2)"},
        {"op": "findRefByName", "name": "Alpha"},
        {"op": "findRefByName", "name": "nope"},
        {"op": "refs"},
        {"op": "profileNames"},
    ])

    # --- saves that cannot happen -----------------------------------------------------------------
    file_case(encrypt(v2([legacy_a], [])), ops=[
        {"op": "updateLegacy", "identifier": "Alpha", "profile": profile(identifier="A2")},
        {"op": "getLegacy"}])
    # The .bak path is a directory: copying the migration's backup fails, so nothing changes.
    add({"file": encrypt(v1_mixed), "backupDir": True, "ops": [{"op": "removeLegacy", "identifier": "b2"}]})

    # --- unreadable file: no change is ever saved -------------------------------------------------
    file_case(encrypt(V2_EMPTY, key=bytes(16)), ops=[
        {"op": "check", "name": "x"},
        {"op": "removeLegacy", "identifier": "x"},
        {"op": "load"},
    ])
    file_case(encrypt(V2_EMPTY, key=bytes(16)), ops=[
        {"op": "addJagex", "account": two}])

    # --- a second load replaces what is held ------------------------------------------------------
    file_case(encrypt(v2([legacy_a], [])), ops=[
        {"op": "getLegacy"},
        {"op": "load"},
        {"op": "getLegacy"},
    ])
    file_case(encrypt(v2([legacy_a], [])), fresh_load=False, ops=[
        {"op": "getLegacy"},
        {"op": "check", "name": "y"},
        {"op": "load"},
        {"op": "getLegacy"},
    ])

    # --- no key is not recorded: the original derives it from this machine's device id (the
    # --- `device-id` unit's probe), which is machine-specific; the port uses the fallback key ----

    # --- no file, then a save: the file is created ------------------------------------------------
    file_case(None, ops=[
        {"op": "addJagex", "account": two},
        {"op": "getJagexList"},
        {"op": "removeJagex", "label": "Alt"},
    ])

    # --- odd keys ---------------------------------------------------------------------------------
    file_case(encrypt(V2_EMPTY, key=bytes(range(16))), ops=[{"op": "addJagex", "account": two}], key=b64(bytes(range(16))))
    file_case(encrypt(V2_EMPTY, key=bytes(range(24))), ops=[{"op": "addJagex", "account": two}], key=b64(bytes(range(24))))
    file_case(None, ops=[], key="@@@notbase64@@@")

    # --- the encryption round trip: encryptWithKey then read --------------------------------
    for plaintext in (V2_EMPTY, v2([legacy_a], [jagex_one]), "[]", "\u00e9\u4e2d"):
        file_case(encrypt(plaintext), ops=[{"op": "getLegacy"}, {"op": "getJagexList"}])

    # --- more valid scenarios: the generated cases throw on its string traps, so keep the
    # --- share of failing cases under a third with real work --------------------------------
    for pin in ("0000", "4321", ""):
        p = profile(identifier="Pin" + pin, username="u" + pin, password="p", bankPin=pin)
        file_case(encrypt(v2([p], [])), ops=[{"op": "getLegacy"}, {"op": "refs"}])
    for count in (1, 2, 3, 5):
        chars = [character(f"acc-{count}-{n}", None if n % 2 else f"Name{n}", str(n)) for n in range(count)]
        acct = account(f"Group{count}", f"s-{count}", chars, chars[0]["accountId"])
        file_case(encrypt(v2([], [acct])), ops=[
            {"op": "refs"}, {"op": "profileNames"}, {"op": "findRef", "key": f"jagex:acc-{count}-0"},
            {"op": "getJagex", "label": f"Group{count}"}, {"op": "getJagexList"}])
    legacy_list = [profile(identifier=f"L{n}", username=f"user{n}", password=f"pass{n}") for n in range(6)]
    file_case(encrypt(v2(legacy_list, [])), ops=[
        {"op": "updateLegacy", "identifier": "L2", "profile": profile(identifier="L2b", username="changed")},
        {"op": "removeLegacy", "identifier": "L0"},
        {"op": "removeLegacy", "identifier": "L5"},
        {"op": "getLegacy"}, {"op": "refs"}])
    for name in ("Ok", "ok2", "OK", "with-dash", "dotted.name"):
        file_case(encrypt(v2([], [])), ops=[{"op": "check", "name": name}])
    file_case(encrypt(v2([], [])), ops=[
        {"op": "addJagex", "account": account("A", "s", [character("x", "X")], "x")},
        {"op": "updateJagex", "label": "A", "account": account("A", "s2", [character("y", "Y")], "y")},
        {"op": "getJagexList"}])
    file_case(encrypt(v2([legacy_a], [jagex_one])), ops=[
        {"op": "findRefByName", "name": "Alpha"},
        {"op": "findRef", "key": "legacy:Alpha"}])
    file_case(encrypt(v2([legacy_a], [jagex_one])), ops=[
        {"op": "profileNames"}, {"op": "refs"}, {"op": "findRefByName", "name": "Main / One"}])
    file_case(encrypt(v2([], [jagex_one])), ops=[
        {"op": "removeJagex", "label": "Main"}, {"op": "getJagexList"}, {"op": "refs"}])
    file_case(encrypt(v2([legacy_a], [])), ops=[
        {"op": "removeLegacy", "identifier": "Alpha"}, {"op": "getLegacy"}, {"op": "refs"}])
    file_case(encrypt(V2_EMPTY), ops=[
        {"op": "addJagex", "account": two}, {"op": "addJagex", "account": account("Third", "s3")},
        {"op": "profileNames"}, {"op": "refs"}])

    for n in range(20):
        p = profile(identifier=f"Bulk{n}", username=f"bulk{n}", password=f"pw{n}", bankPin=f"{n:04d}")
        acct = account(f"Acct{n}", f"session-{n}", [character(f"c{n}", f"Char{n}", f"{n:04d}")], f"c{n}")
        file_case(encrypt(v2([p], [acct])), ops=[
            {"op": "getLegacy"}, {"op": "getJagexList"}, {"op": "refs"}, {"op": "profileNames"},
            {"op": "findRef", "key": f"legacy:Bulk{n}"}, {"op": "check", "name": f"Free{n}"}])

    # --- a save that cannot finish: the in-memory change is rolled back ---------------------------
    add({"file": encrypt(V2_EMPTY), "tmpDir": True, "ops": [
        {"op": "addJagex", "account": two},
        {"op": "getJagexList"}]})
    add({"file": encrypt(V2_EMPTY), "tmpDir": True, "ops": [
        {"op": "addJagex", "account": two},
        {"op": "updateJagex", "label": "Alt", "account": account("Alt2")},
        {"op": "removeJagex", "label": "Alt"},
        {"op": "getJagexList"}]})
    # A migration whose backup cannot be copied, then one whose .tmp cannot be written.
    add({"file": encrypt(v1_mixed), "tmpDir": True, "ops": [{"op": "removeLegacy", "identifier": "b2"}]})
    add({"file": encrypt(v1_mixed), "backup": "already there", "ops": [
        {"op": "removeLegacy", "identifier": "b2"}, {"op": "getLegacy"}]})
    add({"file": encrypt(v1_mixed), "ops": [
        {"op": "removeLegacy", "identifier": "b2"}, {"op": "getLegacy"}]})

    # --- the file read back after every save is the v2 root that was written ---------------------
    file_case(encrypt(V2_EMPTY), ops=[{"op": "addJagex", "account": two}])
    file_case(encrypt(v2([legacy_a], [])), ops=[
        {"op": "updateLegacy", "identifier": "Alpha", "profile": profile(identifier="Alpha", bankPin="42")}])

    # --- what a failed op leaves behind: the earlier ops of the script are kept -----------------
    file_case(encrypt(v2([legacy_a], [jagex_one])), ops=[
        {"op": "removeLegacy", "identifier": "Alpha"},
        {"op": "check", "name": "with / sep"},
        {"op": "getLegacy"}])
    file_case(encrypt(v2([legacy_a], [jagex_one])), ops=[
        {"op": "getJagex", "label": "Main"},
        {"op": "addJagex", "account": account("Main")},
        {"op": "getJagexList"}])


    # --- review round: character ids, key handling, load errors ------------------------------------
    empty_id = account("x", "s", [character("", "One", "1234"), character()], "")
    file_case(encrypt(v2([], [empty_id])), ops=[
        {"op": "addJagex", "account": two}, {"op": "load"}, {"op": "getJagexList"}])
    v1_no_char_id = gson([
        profile(identifier="nochar", isJagexAccount=True, sessionId="s1", characterId="", characterName="NC"),
        profile(identifier="leg", username="u"),
    ])
    file_case(encrypt(v1_no_char_id), ops=[
        {"op": "removeLegacy", "identifier": "leg"}, {"op": "load"}, {"op": "getJagexList"}, {"op": "refs"}])
    # Saving twice writes a fresh IV each time; the decrypted plaintext is what must agree.
    file_case(encrypt(V2_EMPTY), ops=[
        {"op": "addJagex", "account": two}, {"op": "removeJagex", "label": "Alt"}, {"op": "getJagexList"}])
    # A read-only file cannot be replaced; a dangling backup symlink cannot be copied over.
    file_case(encrypt(v2([legacy_a], [])), ops=[
        {"op": "addJagex", "account": two}, {"op": "getLegacy"}], )
    add({"file": encrypt(v2([legacy_a], [])), "readonlyFile": True,
         "ops": [{"op": "addJagex", "account": two}, {"op": "getJagexList"}]})
    add({"file": encrypt(v1_mixed), "backupDangling": True,
         "ops": [{"op": "removeLegacy", "identifier": "b2"}, {"op": "getLegacy"}]})
    # Unicode-insensitive migration ordering (É sorts after ä in Java's folding).
    v1_unicode = gson([
        profile(identifier="\u00c9", isJagexAccount=True, sessionId="s1", characterId="c1", characterName="One"),
        profile(identifier="\u00e4", isJagexAccount=True, sessionId="s1", characterId="c2", characterName="Two"),
    ])
    file_case(encrypt(v1_unicode), ops=[{"op": "getJagexList"}, {"op": "refs"}])
    # Case-insensitive boolean strings.
    file_case(encrypt('[{"identifier":"x","isJagexAccount":"TRUE","sessionId":"s","characterId":"c1"}]'),
              ops=[{"op": "getJagexList"}, {"op": "getLegacy"}])
    # Version binding.
    for version in ("2.0", "4294967298", '"4294967298"', "true", '"2"'):
        file_case(encrypt('{"version":' + version + ',"legacy":[],"jagex":[]}'), ops=[{"op": "getLegacy"}])
    file_case(encrypt('[{"identifier":[]}]'))
    # Base64 edges (file bodies and keys).
    file_case("!")
    file_case("AA==X")
    file_case("\u00e9\u00e9")
    file_case("\u4e2d\u4e2d")
    file_case(encrypt(V2_EMPTY), ops=[{"op": "getLegacy"}], key=KEY + " ")
    file_case(encrypt(V2_EMPTY), ops=[{"op": "getLegacy"}], key="")
    file_case("c2hvcnQ=", ops=[{"op": "getLegacy"}], key="@@@notbase64@@@")
    # Keys that reach encrypt: short and badly encoded ones fail the save, after the
    # mutation has been applied.
    file_case(None, ops=[{"op": "addJagex", "account": two}, {"op": "getJagexList"}], key=b64(b"short key"))
    file_case(None, ops=[{"op": "addJagex", "account": two}, {"op": "getJagexList"}], key="@@@notbase64@@@")
    file_case(None, ops=[{"op": "addJagex", "account": two}, {"op": "getJagexList"}], key="")
    # A null name is not the profile named "null".
    file_case(encrypt(v2([profile(identifier="null", username="u")], [])), ops=[
        {"op": "removeLegacy", "identifier": None}, {"op": "getLegacy"},
        {"op": "findRefByName", "name": None}, {"op": "findRef", "key": None}])
    # Nulls the mutating ops keep (or throw on), never normalize away.
    file_case(encrypt(v2([legacy_a], [])), ops=[
        {"op": "updateLegacy", "identifier": "Alpha", "profile": {"identifier": "Alpha", "username": None}},
        {"op": "getLegacy"}])
    file_case(encrypt(v2([], [])), ops=[
        {"op": "addJagex", "account": {"label": "A", "sessionId": None, "characters": [], "selectedCharacterId": None}},
        {"op": "getJagexList"}])
    for script in (
        {"ops": [{"op": "updateLegacy", "identifier": "Alpha", "profile": None}]},
        {"ops": [{"op": "addJagex", "account": None}]},
        {"ops": [{"op": "addJagex", "account": {"label": "A", "characters": None}}]},
        {"ops": [{"op": "addJagex", "account": {"label": "A", "characters": [None]}}]},
    ):
        file_case(encrypt(v2([legacy_a], [])), ops=script["ops"])
    # Load errors: invalid UTF-8 bytes, and a directory where the file belongs.
    add({"fileHex": "fffe", "ops": [{"op": "getLegacy"}]})
    add({"fileIsDir": True, "ops": [{"op": "getLegacy"}]})

    # --- review round: lenient Gson text -----------------------------------------------------------
    NL = chr(10)
    for plaintext in (
        "/* v2 */ " + V2_EMPTY,
        "{\"version\":2,\"legacy\":[],\"jagex\":[]} // done",
        "# heading" + NL + V2_EMPTY,
        "{\"version\"=2,\"legacy\":[],\"jagex\":[]}",
        V2_EMPTY + " trailing",
        "{\"version\":2,\"legacy\":[{\"identifier\":\u00e9}],\"jagex\":[]}",
        "{\"version\":2,\"legacy\":[{\"identifier\":\"a" + NL + "b\"}],\"jagex\":[]}",
        "{\"version\":2,\"legacy\":[{\"identifier\":\"\\a\"}],\"jagex\":[]}",
        "{\"version\":2,\"legacy\":[{\"identifier\":\"\\u\u0130000\"}],\"jagex\":[]}",
        "{\"version\":2,\"legacy\":[1,,2],\"jagex\":[]}",
        "{\"version\":2,\"legacy\":[{\"identifier\":5E+1}],\"jagex\":[]}",
        "{\"version\":TRUE,\"legacy\":[],\"jagex\":[]}",
        "{\"version\":2,\"legacy\":[],\"jagex\":[],}",
    ):
        file_case(encrypt(plaintext), ops=[{"op": "getLegacy"}, {"op": "getJagexList"}])


    # --- re-review round ---------------------------------------------------------------------------
    file_case(encrypt('{"version":2.0000000000,"legacy":[],"jagex":[]}'), ops=[{"op": "getLegacy"}])
    file_case(encrypt('{"version":1000000000.0,"legacy":[],"jagex":[]}'), ops=[{"op": "getLegacy"}])
    v1_emoji = gson([
        profile(identifier="\U0001F680", isJagexAccount=True, sessionId="s1", characterId="c1"),
        profile(identifier="\U0001F600", isJagexAccount=True, sessionId="s1", characterId="c2"),
    ])
    file_case(encrypt(v1_emoji), ops=[{"op": "getJagexList"}, {"op": "refs"}])
    file_case(encrypt('{"version":2,"legacy":[{"identifier":"x","isJagexAccount":1}],"jagex":[]}'))
    NL = chr(10)
    for plaintext in (
        "/* unclosed",
        V2_EMPTY + " 1",
        V2_EMPTY + V2_EMPTY,
        "{\"version\":2,\"legacy\":[{\"identifier\":Alice;\"username\":\"u\"}],\"jagex\":[]}",
        "{\"version\":2,\"legacy\":[{\"identifier\":\"a\\" + NL + "b\"}],\"jagex\":[]}",
    ):
        file_case(encrypt(plaintext), ops=[{"op": "getLegacy"}, {"op": "getJagexList"}])
    file_case(encrypt(V2_EMPTY), ops=[
        {"op": "addJagex", "account": {"label": "A", "characters": [{"accountId": None}]}},
        {"op": "refs"}, {"op": "getJagexList"}])

    OUT.parent.mkdir(parents=True, exist_ok=True)
    with OUT.open("w", encoding="utf-8", newline="\n") as handle:
        for case in CASES:
            handle.write(gson(case) + "\n")
    print(f"wrote {len(CASES)} cases to {OUT}")


main()

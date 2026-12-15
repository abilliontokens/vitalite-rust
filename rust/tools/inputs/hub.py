"""Inputs for the hub unit: manifest fetch/cache/state, jar download verify, signatures, versions, repos.

Deterministic: ports ride on the scripted loopback server (port 0), EC keys are fixed scalars.
"""
import base64
import hashlib
import json
import sys

from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.asymmetric.utils import decode_dss_signature

OUT = sys.argv[1] if len(sys.argv) > 1 else "rust/inputs/hub.jsonl"
OFFICIAL = "https://raw.githubusercontent.com/Tonic-Box/VitaLitePlugins/HEAD/plugins.json"

cases = []


def case(fn, arg):
    cases.append({"fn": fn, "args": [arg]})


def b64(data):
    if isinstance(data, str):
        data = data.encode("utf-8")
    return base64.b64encode(data).decode()


def route(path, status=200, body=None, headers=None, body_b64=None):
    r = {"path": path, "status": status}
    if headers is not None:
        r["headers"] = headers
    if body_b64 is not None:
        r["bodyBase64"] = body_b64
    elif body is not None:
        r["body"] = body
    return r


def plugin(pid="plug", version="1.0", **kw):
    p = {"id": pid, "url": "https://example.com/plug.jar", "sha256": "ab" * 32, "version": version}
    p.update(kw)
    return p


def manifest(plugins=None, name="repo", sequence=3):
    doc = {"name": name, "sequence": sequence, "plugins": plugins if plugins is not None else [plugin()]}
    return json.dumps(doc, separators=(",", ":"))


def msc(**kw):
    return json.dumps(kw)


def file_manifest(body, official=False, **kw):
    d = {"official": official, "url": "{TMP}/remote/plugins.json", "bodyBase64": b64(body)}
    d.update(kw)
    return msc(**d)


def http_manifest(routes, official=False, path="/plugins.json", **kw):
    d = {"official": official, "url": "{BASE}" + path, "server": {"routes": routes}}
    d.update(kw)
    return msc(**d)


VALID = manifest()
FULL_PLUGIN = {
    "id": "full", "name": "Full Plug", "author": "Ann", "description": "d\u00e9sc",
    "tags": ["a", "b"], "version": "2.0", "minVita": "1.0", "requires": ["dep"],
    "url": "https://example.com/full.jar", "sha256": "cd" * 32, "size": 123,
    "source": "src-link", "readme": "rm", "icon": "https://example.com/i.png",
    "iconSha256": "ef" * 32,
}

# ---------------------------------------------------------------- manifestScenario: file + basics
case("manifestScenario", file_manifest(VALID))
case("manifestScenario", file_manifest(manifest([FULL_PLUGIN])))
case("manifestScenario", msc(official=False, url="{TMP}/remote/plugins.json"))  # missing file
case("manifestScenario", file_manifest(VALID, url="file:remote/plugins.json"))
case("manifestScenario", msc(official=False, url="file://localhost/C:/no-such-dir-xyz/nope.json"))
case("manifestScenario", file_manifest(""))
case("manifestScenario", file_manifest("   \n "))
case("manifestScenario", file_manifest("null"))
case("manifestScenario", file_manifest('{"name":"x"}'))
case("manifestScenario", file_manifest('{"plugins":null}'))
case("manifestScenario", file_manifest('{"name":"x","sequence":7,"plugins":[]} trailing'))
case("manifestScenario", file_manifest("[]"))
case("manifestScenario", file_manifest('"just a string"'))
case("manifestScenario", file_manifest("not json at all"))
case("manifestScenario", file_manifest("// c\n{'name':'sq','plugins':[]}"))
case("manifestScenario", file_manifest('{"name":"a","name":"b","plugins":[]}'))
case("manifestScenario", file_manifest('{"name":5,"sequence":"7","plugins":[]}'))
case("manifestScenario", file_manifest('{"name":true,"plugins":[]}'))
case("manifestScenario", file_manifest('{"sequence":7.9,"plugins":[]}'))
case("manifestScenario", file_manifest('{"sequence":7.0,"plugins":[]}'))
case("manifestScenario", file_manifest('{"sequence":9223372036854775808,"plugins":[]}'))
case("manifestScenario", file_manifest('{"sequence":"99999999999999999999","plugins":[]}'))
case("manifestScenario", file_manifest('{"sequence":1e2,"plugins":[]}'))
case("manifestScenario", file_manifest('{"plugins":["x"]}'))
case("manifestScenario", file_manifest('{"plugins":[5]}'))
case("manifestScenario", file_manifest('{"name":"x",}'))
case("manifestScenario", file_manifest('{"name":"a\\q","plugins":[]}'))
case("manifestScenario", file_manifest('{"name":"a\\u12zz","plugins":[]}'))
case("manifestScenario", file_manifest('{"name":"abc}'))
case("manifestScenario", file_manifest('{"name":'))
case("manifestScenario", file_manifest('{"name":"x" "sequence":1}'))
case("manifestScenario", file_manifest(b'{"name":"a\xff b","plugins":[]}'))
case("manifestScenario", file_manifest('{"name":"\\ud83d\\ude00\\u2028x","plugins":[]}'))
case("manifestScenario", file_manifest('{"name":"n","plugins":[],"unknown":{"deep":[1,{"x":true}]}}'))
filtered = manifest([
    plugin("good"),
    plugin("bad id"),
    plugin("bad/id"),
    {"id": "nourl", "sha256": "s", "version": "1"},
    {"id": "nosha", "url": "u", "version": "1"},
    {"id": "nover", "url": "u", "sha256": "s"},
    plugin("okver", "1.0 beta"),
    plugin("ok-ver_2.rs", "2.0-alpha"),
    None,
    plugin(5, "1", url="u2"),
    plugin("tagsy", "1", tags=[1, True, None, "s"], requires=None, size="12"),
])
case("manifestScenario", file_manifest(filtered))
case("manifestScenario", file_manifest(manifest([plugin("sizes", "1", size=1.9)])))
case("manifestScenario", file_manifest(manifest([plugin("a", "1", size=2e3)])))

# ---------------------------------------------------------------- manifestScenario: http
case("manifestScenario", http_manifest([route("/plugins.json", 200, body=VALID)]))
case("manifestScenario", http_manifest([route("/plugins.json", 404, body="no")]))
case("manifestScenario", http_manifest([route("/plugins.json", 500, body="err")]))
case("manifestScenario", http_manifest([route("/plugins.json", 201, body=VALID)]))
case("manifestScenario", http_manifest([route("/plugins.json", 204)]))
case("manifestScenario", http_manifest([
    route("/plugins.json", 302, headers={"Location": "/real.json"}),
    route("/real.json", 200, body=VALID),
]))
case("manifestScenario", http_manifest([
    route("/c1", 302, headers={"Location": "/c2"}),
    route("/c2", 302, headers={"Location": "/ok"}),
    route("/ok", 200, body=VALID),
], path="/c1"))
case("manifestScenario", http_manifest([
    route("/c1", 302, headers={"Location": "/c2"}),
    route("/c2", 302, headers={"Location": "/c3"}),
    route("/c3", 302, headers={"Location": "/ok"}),
    route("/ok", 200, body=VALID),
], path="/c1"))
case("manifestScenario", http_manifest([route("/loop", 302, headers={"Location": "/loop"})], path="/loop"))
case("manifestScenario", http_manifest([route("/plugins.json", 302, body="where")]))
case("manifestScenario", http_manifest([
    route("/dir/page", 302, headers={"Location": "other"}),
    route("/dir/other", 200, body=VALID),
], path="/dir/page"))
case("manifestScenario", http_manifest([
    route("/dir/page", 302, headers={"Location": "?q=2"}),
    route("/dir/", 200, body=VALID),
], path="/dir/page?orig=1"))
case("manifestScenario", http_manifest([
    route("/dir/page", 302, headers={"Location": ""}),
    route("/dir/", 200, body=VALID),
], path="/dir/page"))
case("manifestScenario", http_manifest([
    route("/dir/page", 303, headers={"Location": "../ok"}),
    route("/ok", 200, body=VALID),
], path="/dir/page"))
case("manifestScenario", http_manifest([
    route("/plugins.json", 302, headers={"Location": "{BASE}/real.json"}),
    route("/real.json", 200, body=VALID),
]))
case("manifestScenario", http_manifest([
    route("/plugins.json", 302, headers={"Location": "http://127.0.0.1:1/x.json"}),
]))
case("manifestScenario", msc(official=False, url="{BASE}/plugins.json", server={"refuse": True}))
case("manifestScenario", msc(official=False, url="http://127.0.0.1:1/x.json"))
case("manifestScenario", msc(official=False, url="http://nonexistent.invalid/x.json"))
case("manifestScenario", msc(official=False, url="http://127.0.0.1:1/a b.json"))
case("manifestScenario", msc(official=False, url=""))
case("manifestScenario", msc(official=False, url="{BASE}/plugins.json"))  # BASE without server

# ---------------------------------------------------------------- manifestScenario: cache fallback
case("manifestScenario", file_manifest("broken!!", cacheJsonBase64=b64(VALID)))
case("manifestScenario", http_manifest([route("/plugins.json", 500, body="err")], cacheJsonBase64=b64(VALID)))
case("manifestScenario", http_manifest([route("/plugins.json", 404, body="no")], cacheJsonBase64=b64("also broken")))
case("manifestScenario", http_manifest([route("/plugins.json", 404, body="no")], cacheJsonBase64=b64(VALID),
                                        cacheSigBase64=b64("ignored-sig")))

# ---------------------------------------------------------------- manifestScenario: official
KEY256 = ec.derive_private_key(
    0x1234567890ABCDEF1234567890ABCDEF1234567890ABCDEF1234567890ABCDEF, ec.SECP256R1())


def sign_b64(key, data):
    if isinstance(data, str):
        data = data.encode("utf-8")
    return b64(key.sign(data, ec.ECDSA(hashes.SHA256())))


def official_file(manifest_bytes, sig_bytes=None, sig_text=None, **kw):
    d = {"official": True, "url": "{TMP}/remote/plugins.json", "bodyBase64": b64(manifest_bytes)}
    if sig_bytes is not None:
        d["sigBase64"] = b64(sig_bytes)
    if sig_text is not None:
        d["sigBase64"] = b64(sig_text)
    d.update(kw)
    return msc(**d)


def state_with_seq(url, seq):
    return b64(json.dumps({"sequences": {url: seq}}))


MAN9 = manifest(sequence=9)
SIG9 = sign_b64(KEY256, MAN9)
TMPURI_KEY = "{TMPURI}/remote/plugins.json"
case("manifestScenario", official_file(MAN9, SIG9))
case("manifestScenario", official_file(MAN9, sign_b64(KEY256, "different bytes")))
case("manifestScenario", official_file(MAN9, sig_text="  " + SIG9 + "\n"))
case("manifestScenario", official_file(MAN9))  # no .sig file planted: sig download fails
case("manifestScenario", official_file(MAN9, sign_b64(KEY256, "different bytes"),
                                        cacheJsonBase64=b64(MAN9), cacheSigBase64=b64(SIG9)))
case("manifestScenario", official_file(MAN9, SIG9, cacheJsonBase64=b64(MAN9)))  # cache without sig
case("manifestScenario", official_file(MAN9, SIG9, cacheJsonBase64=b64(MAN9), cacheSigBase64=b64(b"\xff\xfe sig")))
case("manifestScenario", official_file(MAN9, SIG9, stateBase64=state_with_seq(TMPURI_KEY, 10)))
MAN5 = manifest(sequence=5)
case("manifestScenario", official_file(MAN5, sign_b64(KEY256, MAN5), stateBase64=state_with_seq(TMPURI_KEY, 5)))
case("manifestScenario", official_file(MAN9, SIG9, stateBase64=state_with_seq(TMPURI_KEY, 5)))
case("manifestScenario", http_manifest([
    route("/plugins.json", 200, body=MAN9),
    route("/plugins.json.sig", 404, body="no"),
], official=True))
case("manifestScenario", http_manifest([
    route("/plugins.json", 200, body=MAN9),
    route("/plugins.json.sig", 404, body="no"),
], official=True, cacheJsonBase64=b64(MAN9), cacheSigBase64=b64(SIG9)))
MAN3 = manifest(sequence=3)
case("manifestScenario", http_manifest(
    [route("/plugins.json", 404, body="no")], official=True,
    cacheJsonBase64=b64(MAN3), cacheSigBase64=b64(sign_b64(KEY256, MAN3)),
    stateBase64=state_with_seq("{BASE}/plugins.json", 10)))
case("manifestScenario", file_manifest(manifest(sequence=1), stateBase64=state_with_seq(TMPURI_KEY, 99)))

# ---------------------------------------------------------------- manifestScenario: invalid scenarios
case("manifestScenario", msc(official="yes", url="{TMP}/remote/plugins.json"))
case("manifestScenario", msc(official=False))
case("manifestScenario", msc(official=False, url="{TMP}/remote/plugins.json", bodyBase64="!!!"))
case("manifestScenario", msc(official=False, url="{BASE}/x", server={"routes": [{"path": "/x", "status": 99, "body": "y"}]}))
case("manifestScenario", "[1,2]")
case("manifestScenario", "{oops")
case("manifestScenario", msc(official=False, url="{TMP}/remote/plugins.json", stateBase64="@@@"))

# ---------------------------------------------------------------- stateScenario
case("stateScenario", msc())
case("stateScenario", msc(stateBase64=b64("{}")))
case("stateScenario", msc(stateBase64=b64("null")))
case("stateScenario", msc(stateBase64=b64("")))
FULL_STATE = json.dumps({
    "repos": [
        {"url": "https://example.com/a.json", "official": False, "enabled": False},
        {"url": OFFICIAL, "official": True, "enabled": True},
    ],
    "installed": {"plug": {"id": "plug", "repo": "https://example.com/a.json", "version": "1.0",
                            "sha256": "ab", "file": "C:/x/plug.jar", "requires": ["dep"]}},
    "sequences": {"u1": 5, "u2": 9},
    "pendingDeletes": ["C:/old.jar"],
    "thirdPartyWarned": True,
})
case("stateScenario", msc(stateBase64=b64(FULL_STATE)))
case("stateScenario", msc(stateBase64=b64('{"repos":[{"url":"https://x/y.json"}]}')))  # Unsafe: enabled=false
case("stateScenario", msc(stateBase64=b64('{"repos":[{"url":"https://x/y.json","enabled":null}]}')))
case("stateScenario", msc(stateBase64=b64(
    '{"repos":[null,{"url":null},{"url":"https://example.com/bad.json","official":true},'
    '{"url":"' + OFFICIAL + '","official":false,"enabled":false}]}')))
case("stateScenario", msc(stateBase64=b64(
    '{"repos":[{"url":"' + OFFICIAL + '","enabled":false},'
    '{"url":"' + OFFICIAL + '","official":true,"enabled":true},'
    '{"url":"https://x/y.json","enabled":true}]}')))
case("stateScenario", msc(stateBase64=b64('{"repos":null,"installed":null,"sequences":null,"pendingDeletes":null}')))
case("stateScenario", msc(stateBase64=b64(
    '{"installed":{"a":null},"sequences":{"a":null},"pendingDeletes":[1,null,"x"]}')))
case("stateScenario", msc(stateBase64=b64('{"sequences":{"a":"5","z":1,"a2":2}}')))
case("stateScenario", msc(stateBase64=b64('{"sequences":{"a":5.5}}')))
case("stateScenario", msc(stateBase64=b64('{"sequences":{"a":1,"a":2}}')))
case("stateScenario", msc(stateBase64=b64('{"sequences":{"a":null,"a":2}}')))
case("stateScenario", msc(stateBase64=b64('{"sequences":{"a":1,"a":null}}')))
case("stateScenario", msc(stateBase64=b64("{oops")))
case("stateScenario", msc(stateBase64=b64(b"\xff{")))
case("stateScenario", msc(stateBase64=b64(b'{"sequences":{"a":1}}\xe2\x82')))
case("stateScenario", msc(stateIsDir=True))
case("stateScenario", msc(stateBase64=b64('{"thirdPartyWarned":"true"}')))
case("stateScenario", msc(stateBase64=b64('{"thirdPartyWarned":"yes"}')))
case("stateScenario", msc(stateBase64=b64(
    '{"installed":{"a":{"id":7}},"sequences":{"k<&\\u0001\\u00e9":3}}')))
case("stateScenario", msc(stateBase64="!!!"))
case("stateScenario", msc(stateIsDir="yes"))

# ---------------------------------------------------------------- downloadScenario
JAR = b"jar-bytes-content"
JAR_SHA = hashlib.sha256(JAR).hexdigest()
def dsc(**kw):
    d = {"url": "{TMP}/remote.bin", "bodyBase64": b64(JAR), "id": "plug", "display": "Plug",
         "expectedSha256": JAR_SHA, "size": len(JAR)}
    d.update(kw)
    return msc(**d)


case("downloadScenario", dsc())
case("downloadScenario", dsc(expectedSha256="00" * 32))
case("downloadScenario", dsc(size=999))
case("downloadScenario", dsc(size=0))
case("downloadScenario", dsc(size=-5))
case("downloadScenario", dsc(expectedSha256=None))
case("downloadScenario", dsc(expectedSha256=JAR_SHA.upper()))
case("downloadScenario", dsc(url="{BASE}/a.jar", bodyBase64=None,
                              server={"routes": [route("/a.jar", 200, body_b64=b64(JAR))]}))
case("downloadScenario", dsc(url="{BASE}/a.jar", bodyBase64=None,
                              server={"routes": [route("/a.jar", 404, body="no")]}))
case("downloadScenario", dsc(url="{BASE}/r", bodyBase64=None, server={"routes": [
    route("/r", 302, headers={"Location": "/a.jar"}),
    route("/a.jar", 200, body_b64=b64(JAR)),
]}))
case("downloadScenario", dsc(url="{BASE}/loop", bodyBase64=None, server={"routes": [
    route("/loop", 302, headers={"Location": "/loop"}),
]}))
case("downloadScenario", dsc(minVita="2.0", running="1.0"))
case("downloadScenario", dsc(minVita=None, running="1.0"))
case("downloadScenario", dsc(minVita="", running="1.0"))
case("downloadScenario", dsc(minVita="1.0", running=None))
case("downloadScenario", dsc(minVita="99999999999999999999", running="1.0"))
case("downloadScenario", dsc(bodyBase64=None))
case("downloadScenario", dsc(url="file:remote.bin"))
case("downloadScenario", dsc(url="http://127.0.0.1:1/a b.jar"))
case("downloadScenario", dsc(url="ftp://127.0.0.1/a.jar"))
case("downloadScenario", dsc(url="https://127.0.0.1:1/a.jar"))
case("downloadScenario", dsc(url="{BASE}/r", bodyBase64=None, server={"routes": [
    route("/r", 302, headers={"Location": "https://127.0.0.1:1/a.jar"}),
]}))
case("downloadScenario", dsc(url="{BASE}/a.jar", bodyBase64=None,
                              server={"routes": [route("/a.jar", 500, body="err")]}))
case("downloadScenario", dsc(id="../x"))
case("downloadScenario", msc(url="{TMP}/remote.bin", bodyBase64=b64(JAR), display="Plug"))
case("downloadScenario", msc(url="{TMP}/remote.bin", bodyBase64=b64(JAR), id="plug", expectedSha256=JAR_SHA))
case("downloadScenario", dsc(size="big"))
case("downloadScenario", msc(nope=True))

# ---------------------------------------------------------------- verifyScenario
def spki_b64(key):
    return b64(key.public_key().public_bytes(serialization.Encoding.DER,
                                             serialization.PublicFormat.SubjectPublicKeyInfo))


def vsc(key, data=b"manifest-bytes", sig_data=None, tamper_data=False, **kw):
    der = key.sign(data if sig_data is None else sig_data, ec.ECDSA(hashes.SHA256()))
    d = {"dataBase64": b64(data), "sig": b64(der), "pub": spki_b64(key)}
    if tamper_data:
        d["dataBase64"] = b64(b"manifest-bytef")
    d.update(kw)
    return msc(**d)


def fixed_key(curve, d):
    return ec.derive_private_key(d, curve)


K256 = fixed_key(ec.SECP256R1(), 0x1234567890ABCDEF1234567890ABCDEF1234567890ABCDEF1234567890ABCDEF)
K384 = fixed_key(ec.SECP384R1(), 0x1234567890ABCDEF1234567890ABCDEF1234567890ABCDEF1234567890ABCDEF1234567890ABCDEF1234567890ABCDEF)
K521 = fixed_key(ec.SECP521R1(), 12345678901234567890)
KK256 = fixed_key(ec.SECP256K1(), 12345678901234567890)
K192 = fixed_key(ec.SECP192R1(), 987654321)
K224 = fixed_key(ec.SECP224R1(), 9876543210123)

case("verifyScenario", vsc(K256))
case("verifyScenario", vsc(K256, tamper_data=True))
case("verifyScenario", vsc(K256, data=b""))
case("verifyScenario", vsc(K384))
case("verifyScenario", vsc(K521))
case("verifyScenario", vsc(KK256))
case("verifyScenario", vsc(K192))
case("verifyScenario", vsc(K224))
case("verifyScenario", vsc(K256, sig="  " + sign_b64(K256, b"manifest-bytes") + "\n"))
case("verifyScenario", msc(dataBase64=b64(b"manifest-bytes"), sig="", pub=spki_b64(K256)))
case("verifyScenario", msc(dataBase64=b64(b"manifest-bytes"), sig="QQ", pub=spki_b64(K256)))
case("verifyScenario", msc(dataBase64=b64(b"manifest-bytes"), sig="!!!nope!!!", pub=spki_b64(K256)))
case("verifyScenario", msc(dataBase64=None, sig=sign_b64(K256, b"x"), pub=spki_b64(K256)))
case("verifyScenario", msc(dataBase64=b64(b"x"), sig=None, pub=spki_b64(K256)))
case("verifyScenario", msc(dataBase64=b64(b"x"), sig=sign_b64(K256, b"x"), pub=None))
case("verifyScenario", msc(dataBase64=b64(b"x"), sig=sign_b64(K256, b"x"), pub="aGVsbG8="))
case("verifyScenario", msc(dataBase64=b64(b"x"), sig=sign_b64(K256, b"x"), pub=b64(b"\x01" * 40)))
_der = K256.sign(b"manifest-bytes", ec.ECDSA(hashes.SHA256()))
case("verifyScenario", msc(dataBase64=b64(b"manifest-bytes"), sig=b64(_der + b"\x00"), pub=spki_b64(K256)))
_r, _s = decode_dss_signature(_der)


def _int_bytes(x, extra_zero=False):
    b = x.to_bytes(max(1, (x.bit_length() + 7) // 8), "big")
    if b[0] & 0x80 or extra_zero:
        b = b"\x00" + b
    return b


_rb = _int_bytes(_r, extra_zero=True)
_sb = _int_bytes(_s)
_body = b"\x02" + bytes([len(_rb)]) + _rb + b"\x02" + bytes([len(_sb)]) + _sb
case("verifyScenario", msc(dataBase64=b64(b"manifest-bytes"), sig=b64(b"\x30" + bytes([len(_body)]) + _body),
                            pub=spki_b64(K256)))
_body0 = b"\x02\x01\x00" + b"\x02" + bytes([len(_sb)]) + _sb
case("verifyScenario", msc(dataBase64=b64(b"manifest-bytes"), sig=b64(b"\x30" + bytes([len(_body0)]) + _body0),
                            pub=spki_b64(K256)))
_pt = K256.public_key().public_bytes(serialization.Encoding.X962, serialization.PublicFormat.CompressedPoint)


def _len(n):
    if n < 128:
        return bytes([n])
    lb = n.to_bytes((n.bit_length() + 7) // 8, "big")
    return bytes([0x80 | len(lb)]) + lb


def _tlv(tag, content):
    return bytes([tag]) + _len(len(content)) + content


_alg = _tlv(0x30, bytes.fromhex("06082a8648ce3d0201") + bytes.fromhex("06082a8648ce3d030107"))
case("verifyScenario", msc(dataBase64=b64(b"manifest-bytes"), sig=sign_b64(K256, b"manifest-bytes"),
                            pub=b64(_tlv(0x30, _alg + _tlv(0x03, b"\x00" + _pt)))))
case("verifyScenario", msc(dataBase64=b64(b"manifest-bytes"), sig=sign_b64(K256, b"manifest-bytes"),
                            pub=None, official=True))
case("verifyScenario", msc(dataBase64=b64(b"manifest-bytes"), sig=b64(b"\x30\x06\x02\x01\x01\x02\x01\x01"),
                            pub=None, official=True))
case("verifyScenario", msc(dataBase64="!!!", sig="AA==", pub=spki_b64(K256)))
case("verifyScenario", msc(dataBase64=b64(b"x"), sig=5, pub=spki_b64(K256)))
case("verifyScenario", msc(dataBase64=b64(b"x"), sig="AA==", pub=spki_b64(K256), official="yes"))

# ---------------------------------------------------------------- versionsScenario
def ver(a, b, mn=None, run=None):
    return msc(a=a, b=b, min=mn, running=run)


case("versionsScenario", ver("1.2.3", "1.2.3"))
case("versionsScenario", ver("1.2.3", "1.2.4"))
case("versionsScenario", ver("1.10", "1.9"))
case("versionsScenario", ver("1.0-alpha", "1.0"))
case("versionsScenario", ver("1..2", "1.0.2"))
case("versionsScenario", ver("", ""))
case("versionsScenario", ver("", "0"))
case("versionsScenario", ver(None, "1"))
case("versionsScenario", ver("1", None))
case("versionsScenario", ver(None, None))
case("versionsScenario", ver("1.", "1"))
case("versionsScenario", ver(".", ""))
case("versionsScenario", ver("1_2-3", "1.2.3"))
case("versionsScenario", ver("01", "1"))
case("versionsScenario", ver("1a2", "1"))
case("versionsScenario", ver("a", "0"))
case("versionsScenario", ver(" 1.2 ", "1.2"))
case("versionsScenario", ver("9223372036854775807", "9223372036854775806"))
case("versionsScenario", ver("9999999999999999999999", "1"))
case("versionsScenario", ver("1", "9999999999999999999999"))
case("versionsScenario", ver("1", "2", "1.5", "2.0"))
case("versionsScenario", ver("1", "2", "2.5", "2.0"))
case("versionsScenario", ver("1", "2", None, "2.0"))
case("versionsScenario", ver("1", "2", "", "0.1"))
case("versionsScenario", ver("1", "2", "1.0", None))
case("versionsScenario", ver("1", "2", "99999999999999999999", "2.0"))
case("versionsScenario", ver("1", "2", "1.0", "99999999999999999999"))
case("versionsScenario", msc(a=5, b="1"))

# ---------------------------------------------------------------- repoScenario
def repo(inp, url=None):
    return msc(input=inp, url=url)


RAW = "https://raw.githubusercontent.com/owner/repo/HEAD/plugins.json"
case("repoScenario", repo("owner/repo", RAW))
case("repoScenario", repo("owner/repo/", RAW))
case("repoScenario", repo("https://github.com/owner/repo", RAW))
case("repoScenario", repo("https://github.com/owner/repo///", RAW))
case("repoScenario", repo("https://github.com/owner", RAW))
case("repoScenario", repo("https://github.com/owner/repo/extra", RAW))
case("repoScenario", repo("https://example.com/plugins.json", "https://example.com/x.json"))
case("repoScenario", repo("https://example.com/", "https://example.com"))
case("repoScenario", repo("https://example.com", "https://example.com"))
case("repoScenario", repo("https://example.com/x.JSON", "https://example.com/x.JSON"))
case("repoScenario", repo("file:///C:/a/plugins.json", "file:///C:/a/other.json"))
case("repoScenario", repo("file:relative", "file:///C:/a/other.json"))
case("repoScenario", repo("http://example.com/plugins.json", "http://example.com/plugins.json"))
case("repoScenario", repo("", ""))
case("repoScenario", repo(None, None))
case("repoScenario", repo("  owner/repo  ", RAW))
case("repoScenario", repo("own er/repo", RAW))
case("repoScenario", repo("owner", RAW))
case("repoScenario", repo("/owner/repo", RAW))
case("repoScenario", repo("owner/repo.json", RAW))
case("repoScenario", repo("owner/repo", "https://raw.githubusercontent.com/o/r/branch/deep/plugins.json"))
case("repoScenario", repo("owner/repo", "https://raw.githubusercontent.com/only"))
case("repoScenario", repo("owner/repo", "https://raw.githubusercontent.com/o/r/"))
case("repoScenario", repo("owner/repo", "https://example.com/plugins.json"))
case("repoScenario", msc(input=5, url=RAW))
case("repoScenario", msc(input="owner/repo", url=True))

# ---------------------------------------------------------------- fix round: BOM, dialect, nesting
case("manifestScenario", file_manifest(b"\xef\xbb\xbf" + VALID.encode()))
case("manifestScenario", file_manifest(b"\xef\xbb\xbfx"))
case("manifestScenario", file_manifest(b"\xef\xbb\xbf[]"))
case("stateScenario", msc(stateBase64=b64(b'\xef\xbb\xbf{"pendingDeletes":["x"],"thirdPartyWarned":true}')))
case("manifestScenario", file_manifest('{"name":"x","plugins":[],"u":' + "[" * 5000 + "]" * 5000 + "}"))
case("stateScenario", msc(stateBase64=b64('{"sequences":{"a":1},"u":' + "[" * 3000 + "]" * 3000 + "}")))
case("manifestScenario", file_manifest('{"name":"x","plugins":[{"id":"a","url":"u","sha256":"s","version":"1"};{"id":"b","url":"u","sha256":"s","version":"1"}]}'))
case("manifestScenario", file_manifest('{name=x,sequence=1,plugins:[]}'))
case("manifestScenario", file_manifest('{"name":"a\\\'b","plugins":[]}'))
case("manifestScenario", file_manifest('{"sequence":1;,}'))
case("manifestScenario", file_manifest('{"a":/* }'))
case("manifestScenario", file_manifest('{"name":"\\u'))
case("manifestScenario", file_manifest('{"name":"x","plugins":[],"unknown":[{"a":]}]}'))
case("manifestScenario", file_manifest('{"name":"x","plugins":[],"unknown":[[{"a":1}],{"b":]}]}'))
case("manifestScenario", file_manifest('{"name":"x","plugins":[],"unknown":{"deep":[[[{"z":1}]]]}}'))
case("manifestScenario", file_manifest('{"sequence":"١٢٣","plugins":[]}'))
case("manifestScenario", file_manifest('{"sequence":"１２","plugins":[]}'))
case("stateScenario", msc(stateBase64=b64('{"sequences":{"a":"١٢٣"}}')))
case("versionsScenario", ver("1a\n2", "0"))
case("versionsScenario", ver("1a\n", "1"))
case("versionsScenario", ver("1a\r2", "0"))
case("versionsScenario", ver("1a\u2028b", "0"))
case("versionsScenario", ver("1.0", "2", "1a\n2", "9"))
case("repoScenario", repo("https://github.com/o/r/\u2028", RAW))
case("repoScenario", repo("https://example.com/\u2028", "https://example.com"))
case("repoScenario", repo("https://example.com/a/\n", "https://example.com"))

# ---------------------------------------------------------------- fix round: URL validation + framing (raw routes)
def raw_route(path, raw_bytes, **kw):
    r = {"path": path, "rawBase64": b64(raw_bytes)}
    r.update(kw)
    return r

case("manifestScenario", http_manifest([route("/%C3%A9", 200, body=VALID)], path="/é"))
case("manifestScenario", msc(official=False, url="http://127.0.0.1:1/x\u2028"))
case("manifestScenario", msc(official=False, url="http://127.0.0.1:1/%zz"))
case("manifestScenario", msc(official=False, url="http://127.0.0.1:65536/x"))
case("manifestScenario", msc(official=False, url="http:///127.0.0.1:1/x"))
case("manifestScenario", msc(official=False, url="http:127.0.0.1/x"))
case("manifestScenario", msc(official=False, url="http://münchen.invalid:1/x"))
case("manifestScenario", msc(official=False, url="7http://127.0.0.1:1/x"))
case("manifestScenario", msc(official=False, url="http://a\\b/x"))
case("manifestScenario", msc(official=False, url="http://127.0.0.1:/x"))
case("manifestScenario", msc(official=False, url="http://127.0.0.1:0/x"))
case("manifestScenario", msc(official=False, url="http://0.0.0.0:1/x"))
case("manifestScenario", http_manifest([raw_route("/plugins.json",
    b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n0123456789")], cacheJsonBase64=b64(VALID)))
case("manifestScenario", http_manifest([raw_route("/plugins.json",
    b"HTTP/1.1 200 OK\r\nContent-Length: 60\r\n\r\n" + VALID.encode())], cacheJsonBase64=b64(VALID)))
case("manifestScenario", http_manifest([raw_route("/plugins.json",
    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nab")], cacheJsonBase64=b64(VALID)))
case("manifestScenario", http_manifest([raw_route("/plugins.json",
    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;a=b\r\nhello\r\n0\r\n\r\n")]))
case("manifestScenario", http_manifest([raw_route("/plugins.json",
    b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\nhello")]))
case("manifestScenario", http_manifest([raw_route("/plugins.json",
    b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: " + str(len(VALID)).encode() + b"\r\n\r\n" + VALID.encode())]))
case("manifestScenario", http_manifest([raw_route("/plugins.json",
    b"HTTP/1.1 103 Early Hints\r\nLink: </a>\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: " + str(len(VALID)).encode() + b"\r\n\r\n" + VALID.encode())]))
case("manifestScenario", http_manifest([raw_route("/plugins.json",
    b"HTTP/1.1 101 Switching Protocols\r\nContent-Length: 2\r\n\r\nhi")]))
case("manifestScenario", http_manifest([raw_route("/plugins.json",
    b"HTTP/1.1 200 OK\nContent-Length: " + str(len(VALID)).encode() + b"\n\n" + VALID.encode())]))
case("manifestScenario", http_manifest([raw_route("/plugins.json",
    b"HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n" + VALID.encode())]))
case("manifestScenario", http_manifest([raw_route("/plugins.json",
    b"HTTP/1.1 200 OK\r\nContent-Length: abc\r\n\r\nhello")]))
case("manifestScenario", http_manifest([raw_route("/plugins.json",
    b"HTTP/1.1  200  OK\r\nContent-Length: 2\r\n\r\nhi")]))
case("manifestScenario", http_manifest([raw_route("/plugins.json",
    b"HTTP/1.1 abc OK\r\nContent-Length: 2\r\n\r\nhi")]))
case("manifestScenario", http_manifest([raw_route("/plugins.json", b"garbage\r\n\r\n")]))
case("manifestScenario", http_manifest([raw_route("/plugins.json",
    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\nhello\n0\n\n")]))
case("manifestScenario", http_manifest([raw_route("/plugins.json",
    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")]))
case("manifestScenario", http_manifest([raw_route("/plugins.json",
    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n")]))
case("manifestScenario", http_manifest([raw_route("/plugins.json",
    b"HTTP/1.1 204 No Content\r\nContent-Length: 5\r\n\r\nhello")]))
case("manifestScenario", http_manifest([raw_route("/plugins.json",
    b"HTTP/1.1 200 OK\r\nContent-Length: " + str(len(VALID)).encode() + b"\r\n\r\n" + VALID.encode())]))

# ---------------------------------------------------------------- fix round: redirects + timeouts
case("manifestScenario", http_manifest([
    route("/p", 302, headers={"Location": "#f"}),
], path="/p"))
case("manifestScenario", http_manifest([
    route("/p", 302, headers={"Location": "../../x"}),
    route("/../../x", 200, body=VALID),
], path="/p"))
case("manifestScenario", http_manifest([
    route("/p", 302, headers={"Location": "/a/./b"}),
    route("/a/./b", 200, body=VALID),
], path="/p"))
case("manifestScenario", http_manifest([
    route("/p", 302, headers={"Location": "ftp://127.0.0.1/x"}),
], path="/p"))
case("manifestScenario", http_manifest([
    route("/p", 302, headers={"Location": "file:///C:/x"}),
], path="/p"))
case("manifestScenario", http_manifest([
    route("/p", 302, headers={"Location": "/é"}),
    route("/%EF%BF%A9", 200, body=VALID),
], path="/p"))
case("manifestScenario", http_manifest([
    route("/a/b/c", 302, headers={"Location": ".."}),
    route("/a/", 200, body=VALID),
], path="/a/b/c"))
case("manifestScenario", http_manifest([
    route("/a/b/c", 302, headers={"Location": "../.."}),
    route("/", 200, body=VALID),
], path="/a/b/c"))
case("manifestScenario", http_manifest([
    route("/a", 302, headers={"Location": ".."}),
    route("/..", 200, body=VALID),
], path="/a"))
case("manifestScenario", msc(official=False, url="{BASE}//plugins.json",
                              server={"routes": [route("//plugins.json", 200, body=VALID)]}))
case("downloadScenario", dsc(url="{BASE}//a.jar", bodyBase64=None,
                              server={"routes": [route("//a.jar", 200, body_b64=b64(JAR))]}))
case("manifestScenario", http_manifest([
    raw_route("/plugins.json", b"HTTP/1.1 200 OK\r\nContent-Length: " + str(len(VALID)).encode() + b"\r\n\r\n" + VALID.encode(), delayMs=3000),
], timeoutSeconds=1))
_split_resp = b"HTTP/1.1 200 OK\r\nContent-Length: " + str(len(VALID)).encode() + b"\r\n\r\n" + VALID.encode()
case("manifestScenario", http_manifest([
    raw_route("/plugins.json", _split_resp, splitAt=len(_split_resp) - 5, splitDelayMs=3000),
], timeoutSeconds=1))
case("manifestScenario", http_manifest([route("/plugins.json", 200, body=VALID)], timeoutSeconds=0))
case("manifestScenario", http_manifest([route("/plugins.json", 200, body=VALID)], timeoutSeconds=-1))
case("downloadScenario", dsc(url="{BASE}/a.jar", bodyBase64=None, timeoutSeconds=1,
                              server={"routes": [raw_route("/a.jar", b"HTTP/1.1 200 OK\r\nContent-Length: " + str(len(JAR)).encode() + b"\r\n\r\n" + JAR, delayMs=3000)]}))

# ---------------------------------------------------------------- fix round: file: shapes + dir source
case("manifestScenario", file_manifest(VALID, url="{TMP}/remote/plugins.json#frag"))
case("manifestScenario", file_manifest(VALID, url="{TMP}/remote/plugins.json?q=1"))
case("manifestScenario", file_manifest(VALID, url="{TMP}/remote/plugins.json/"))
case("manifestScenario", msc(official=False, url="file:///C:/nope/x%zz.json"))
case("manifestScenario", msc(official=False, url="file:///C:/nope/x%"))
case("manifestScenario", msc(official=False, url="file://C:/nope/x.json"))
case("manifestScenario", msc(official=False, url="file:///C:/x*y.json"))
case("manifestScenario", msc(official=False, url="file:///C:/no:such/x.json"))
case("manifestScenario", msc(official=False, url="file://user@127.0.0.1/C:/x.json"))
case("manifestScenario", msc(official=False, url="file://localhost:80/C:/x.json"))
case("manifestScenario", msc(official=False, url="file:////C:/x.json"))
case("manifestScenario", msc(official=False, url="{TMP}/remote/plugins.json", bodyIsDir=True))
case("manifestScenario", msc(official=False, url="{TMP}/remote/plugins.json", bodyIsDir=True, bodyBase64=b64(VALID)))
case("downloadScenario", dsc(bodyIsDir=True, bodyBase64=None))
case("downloadScenario", dsc(bodyIsDir=True))
case("downloadScenario", dsc(id="a:b"))
case("downloadScenario", dsc(id="a*b"))
case("downloadScenario", dsc(url="{BASE}/a.jar", bodyBase64=None,
                              server={"routes": [raw_route("/a.jar", b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n0123456789")]}))
case("downloadScenario", dsc(url="{BASE}/a.jar", bodyBase64=None,
                              server={"routes": [raw_route("/a.jar", b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nab")]}))
case("downloadScenario", dsc(url="{BASE}/a.jar", bodyBase64=None,
                              server={"routes": [raw_route("/a.jar", b"HTTP/1.1 200 OK\r\nContent-Length: 17\r\n\r\n" + JAR)]}))

# ---------------------------------------------------------------- fix round: state save failure + log lines
case("stateScenario", msc(stateBase64=b64('{"pendingDeletes":["a\\ud800b"]}')))
case("stateScenario", msc(stateBase64=b64('{"sequences":{"a":5.5}}')))
case("stateScenario", msc(stateBase64=b64("{oops")))
case("manifestScenario", msc(official=False, url="{TMP}/remote/plugins.json", bodyBase64=b64(VALID),
                              stateBase64=b64("{oops")))

# ---------------------------------------------------------------- fix round: number reads (H4)
case("downloadScenario", dsc(size=1.5))
case("manifestScenario", msc(official=False, url="{BASE}/plugins.json",
                              server={"routes": [{"path": "/plugins.json", "status": 1.5, "body": VALID}]}))
case("downloadScenario", dsc(size="15"))

# ---------------------------------------------------------------- fix round: signatures (DER leniency + brainpool)
def _strip_pad_sig(key, data):
    from cryptography.hazmat.primitives.asymmetric.utils import decode_dss_signature as _dec
    for _ in range(500):
        der = key.sign(data, ec.ECDSA(hashes.SHA256()))
        r, s = _dec(der)
        rb = r.to_bytes((r.bit_length() + 7) // 8, "big")
        if rb[0] & 0x80:
            sb = s.to_bytes((s.bit_length() + 7) // 8, "big")
            if sb[0] & 0x80:
                sb = b"\x00" + sb
            body = b"\x02" + bytes([len(rb)]) + rb + b"\x02" + bytes([len(sb)]) + sb
            return b64(b"\x30" + bytes([len(body)]) + body)
    return b64(der)

case("verifyScenario", msc(dataBase64=b64(b"manifest-bytes"), sig=_strip_pad_sig(K256, b"manifest-bytes"), pub=spki_b64(K256)))
case("verifyScenario", msc(dataBase64=b64(b"manifest-bytes"), sig=_strip_pad_sig(K192, b"manifest-bytes"), pub=spki_b64(K192)))
BP256_PUB = "MFowFAYHKoZIzj0CAQYJKyQDAwIIAQEHA0IABFQNE0m700dlJo7HXYP3vDA6sO2mVnIxC75mmHdTlXnZdtrCmE+FRRGG7BsbBaQebL5BYG6eo1GQzw0WhfzNFnM="
BP256_SIG = "MEUCIBEJAckQmu5Tp5AeU8iEW83bPLGFGrpSa8zDM7F7uZcQAiEAh58OyfdMqyFbLSzzHVeu0WpCXSYwZE2BBTAct4Sgwv8="
BP384_PUB = "MHowFAYHKoZIzj0CAQYJKyQDAwIIAQELA2IABBsS7FAwlmcgwdYx7MzZ9pdc/29p0M2ZUgQFBm9gNgcDV1l9Z77hI/jgqJ22dwHydgSZ7+q00kZgyZRx2SLCl0Fh6RPyhkIeyWjNTKxFGj4uP9UZYVbpYVgqSRBbQWvIDA=="
BP384_SIG = "MGQCMEvQyW7b5RsDnQNYSV1fBkYDdavmFR2C7kvn+yxopvVHT0k1ErPpvLBHqXxgieCDUgIwIji1jdsNxVT653224NaQ4/MCg0/lF3mlDo5N/syfLId7XWkOblmyXxpVNt6lu+mH"
BP512_PUB = "MIGbMBQGByqGSM49AgEGCSskAwMCCAEBDQOBggAEQlAYFoSdLr47w6GkFKT59AT2seFqAZXCFM2HwvglVg4BPryKOocqjU91drrlV3YzB3jtLKoKU4soc0wj6boHx59lpeIBehnKBD/5EjMhg9O05bNxragL8qWYzeDHkP8a0uirpq9SavOPaOKYoflh8sa7wo18FmHTsi+SC5CAvQI="
BP512_SIG = "MIGEAkA/vtDe9J8vkVI54nrFRx9AP+JY43cr9HyC9FiIhue7NzNIr3gn63/LOXGjZo/pRKotFcsWbvv4gm/elBHySKwXAkA21Zx2mSIE+eU/PoQFF/Xh+Im5FTWyrJYpT7Smjnsg9H5K2m/2b9X6469GPo40pt2MhK/aDCBRIEgIjRzOaQXn"
case("verifyScenario", msc(dataBase64=b64(b"manifest-bytes"), sig=BP256_SIG, pub=BP256_PUB))
case("verifyScenario", msc(dataBase64=b64(b"manifest-bytes"), sig=BP384_SIG, pub=BP384_PUB))
case("verifyScenario", msc(dataBase64=b64(b"manifest-bytes"), sig=BP512_SIG, pub=BP512_PUB))
case("verifyScenario", msc(dataBase64=b64(b"manifest-bytef"), sig=BP256_SIG, pub=BP256_PUB))
# ---------------------------------------------------------------- round 2: URI validation (JDK java.net.URI)
case("downloadScenario", dsc(url="http://h/\u00a0x"))
case("downloadScenario", dsc(url="http://h/x?q=\u00a0"))
case("downloadScenario", dsc(url="http://127.0.0.1:1/\u0080x"))
case("downloadScenario", dsc(url="http://127.0.0.1:1/\u009fx"))
case("downloadScenario", dsc(url="http://127.0.0.1:1/\u1680x"))
case("downloadScenario", dsc(url="http://127.0.0.1:1/\u2007x"))
case("downloadScenario", dsc(url="http://127.0.0.1:1/\u202fx"))
case("downloadScenario", dsc(url="http://127.0.0.1:1/\u3000x"))
case("downloadScenario", dsc(url="http://127.0.0.1:1/a[b]"))
case("downloadScenario", dsc(url="http://127.0.0.1:1/a?x=[1]"))
case("downloadScenario", dsc(url="http://[fe80::1%25eth0]:1/x"))
case("downloadScenario", dsc(url="http://[::1]:1:2/x"))
case("downloadScenario", dsc(url="http://[notipv6]/x"))
case("downloadScenario", dsc(url="http://"))
case("downloadScenario", dsc(url="http://127.0.0.1:4294967296/x"))
case("downloadScenario", dsc(url="http://[::1]:4294967296/x"))
case("manifestScenario", msc(official=False, url="http://h/\u00a0x"))

# ---------------------------------------------------------------- round 2: file: query+fragment order
case("manifestScenario", msc(official=False, url="file:///C:/no-such/x.bin?y#z"))
case("downloadScenario", dsc(url="file:///C:/no-such/x.bin?y#z"))

# ---------------------------------------------------------------- round 2: redirect Location validation
def redir_route(loc):
    return raw_route("/r", b"HTTP/1.1 302 Found\r\nLocation: " + loc + b"\r\nContent-Length: 0\r\n\r\n")

case("manifestScenario", http_manifest([redir_route(b"/a b")], path="/r"))
case("manifestScenario", http_manifest([redir_route(b"/a\tb")], path="/r"))
case("manifestScenario", http_manifest([redir_route(b"/a\x01b")], path="/r"))
case("manifestScenario", http_manifest([redir_route(b"/a?x y")], path="/r"))
case("manifestScenario", http_manifest([
    redir_route(b"/q\x01"),
    route("/q", 200, body=VALID),
], path="/r"))

# ---------------------------------------------------------------- round 2: DER strictness (long-form lengths, redundant zero)
def _der_parts(der):
    def read_len(b, i):
        first = b[i]
        if first < 0x80:
            return first, i + 1
        n = first & 0x7F
        val = 0
        for k in range(n):
            val = (val << 8) | b[i + 1 + k]
        return val, i + 1 + n
    assert der[0] == 0x30
    slen, i = read_len(der, 1)
    body = der[i:i + slen]
    out = []
    j = 0
    while j < len(body):
        assert body[j] == 2
        ln, j2 = read_len(body, j + 1)
        out.append(body[j2:j2 + ln])
        j = j2 + ln
    return out

def _der_with_lenforms(r, s, seq_long=False, int_long=False):
    def enc_len(n, force_long):
        if n < 128 and not force_long:
            return bytes([n])
        if n < 256:
            return b"\x81" + bytes([n])
        return b"\x82" + n.to_bytes(2, "big")
    def enc_int(v):
        return b"\x02" + enc_len(len(v), int_long) + v
    body = enc_int(r) + enc_int(s)
    return b"\x30" + enc_len(len(body), seq_long) + body

def _longform_case(key):
    der = base64.b64decode(sign_b64(key, b"manifest-bytes"))
    r, s = _der_parts(der)
    for sl, il in ((True, False), (False, True)):
        case("verifyScenario", msc(dataBase64=b64(b"manifest-bytes"),
                                   sig=b64(_der_with_lenforms(r, s, sl, il)), pub=spki_b64(key)))

for _k in (K256, K384, K521, KK256, K192, K224):
    _longform_case(_k)

def _bp_redundant_zero(sig_b64):
    r, s = _der_parts(base64.b64decode(sig_b64))
    return b64(_der_with_lenforms(b"\x00" + r, s))

case("verifyScenario", msc(dataBase64=b64(b"manifest-bytes"), sig=_bp_redundant_zero(BP256_SIG), pub=BP256_PUB))
case("verifyScenario", msc(dataBase64=b64(b"manifest-bytes"), sig=_bp_redundant_zero(BP384_SIG), pub=BP384_PUB))
_bp_r, _bp_s = _der_parts(base64.b64decode(BP256_SIG))
case("verifyScenario", msc(dataBase64=b64(b"manifest-bytes"),
                            sig=b64(_der_with_lenforms(_bp_r, _bp_s, True, False)), pub=BP256_PUB))

# ---------------------------------------------------------------- round 2: transport texts (101, head cuts, chunk extensions)
case("manifestScenario", http_manifest([raw_route("/plugins.json", b"HTTP/1.1 101 Switching Protocols\r\nContent-Length: 0\r\n\r\n")]))
case("downloadScenario", dsc(url="{BASE}/a.jar", bodyBase64=None,
    server={"routes": [raw_route("/a.jar", b"HTTP/1.1 101 Switching Protocols\r\nContent-Length: 0\r\n\r\n")]}))
case("downloadScenario", dsc(url="{BASE}/a.jar", bodyBase64=None,
    server={"routes": [raw_route("/a.jar", b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;ext=1\r\nhello\r\n0\r\n\r\n")]}))
case("manifestScenario", http_manifest([raw_route("/plugins.json", b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;ext=1\r\nhello\r\n0\r\n\r\n")]))
for _cut in (b"", b"HT", b"HTTP/1.1 200 OK\r", b"HTTP/1.1 200 OK\r\n",
             b"HTTP/1.1 200 OK\r\nContent-Len",
             b"HTTP/1.1 200 OK\r\nContent-Length: 5",
             b"HTTP/1.1 200 OK\r\nContent-Length: 5\r",
             b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n",
             b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r",
             b"HTTP/1.1 200 OK\r\nX-A: b\r\n\r"):
    case("manifestScenario", http_manifest([raw_route("/plugins.json", _cut)]))

# ---------------------------------------------------------------- round 2: Gson EOF paths + malformed UTF-8 lengths
for _body in (b'{"a":1', b'{"name":"x"', b'{"a":{"b":1', b'{"a":[1,2', b'{"plugins":["a"]',
              b'{"a":{}', b'{"a":1e', b'{"a":[1]'):
    case("manifestScenario", file_manifest(_body))
for _bad in (bytes([0xE2, 0x82]), bytes([0xC3, 0x28]), bytes([0xE2, 0x28, 0xA1]),
             bytes([0xF0, 0x28, 0x8C, 0xBC]), bytes([0xED, 0xA0, 0x80]),
             bytes([0xE2, 0x28]), bytes([0x61, 0xF0, 0x9F, 0x91]), bytes([0xF5, 0x88, 0x98, 0xA0])):
    case("stateScenario", msc(stateBase64=b64(_bad)))

# ---------------------------------------------------------------- round 2: 204 handling (plain strip vs raw verbatim)
case("manifestScenario", http_manifest([route("/plugins.json", 204, body="hello")]))
case("manifestScenario", http_manifest([raw_route("/plugins.json", b"HTTP/1.1 204 No Content\r\nContent-Length: 5\r\n\r\nhello")]))
case("manifestScenario", http_manifest([raw_route("/plugins.json", b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\nhello")]))
case("manifestScenario", http_manifest([raw_route("/plugins.json", b"HTTP/1.1 204 No Content\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n")]))
case("manifestScenario", http_manifest([raw_route("/plugins.json", b"HTTP/1.1 204 No Content\r\nContent-Length: abc\r\n\r\n")]))
case("manifestScenario", http_manifest([route("/plugins.json", 304, body="hello")]))
case("downloadScenario", dsc(url="{BASE}/a.jar", bodyBase64=None,
    server={"routes": [route("/a.jar", 204, body="hello")]}))
with open(OUT, "w", encoding="utf-8") as f:
    for c in cases:
        f.write(json.dumps(c, ensure_ascii=False) + "\n")
print(f"wrote {len(cases)} cases to {OUT}")

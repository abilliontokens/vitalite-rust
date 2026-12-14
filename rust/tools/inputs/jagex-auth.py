"""Inputs for the jagex-auth unit: scripted auth-service replies and loopback sign-ins.

Deterministic: no clock, no random source; ports are fixed per case.
"""
import json
import socket
import sys

OUT = sys.argv[1] if len(sys.argv) > 1 else "rust/inputs/jagex-auth.jsonl"

SESSIONS = "/game-session/v1/sessions"
ACCOUNTS = "/game-session/v1/accounts"

cases = []


def case(fn, *args):
    cases.append({"fn": fn, "args": list(args)})


def script(routes=None, refuse=None):
    doc = {}
    if refuse is not None:
        doc["refuse"] = refuse
    if routes is not None:
        doc["routes"] = routes
    return json.dumps(doc)


def route(path, status=200, body=None, headers=None, body_base64=None):
    r = {"path": path, "status": status}
    if headers is not None:
        r["headers"] = headers
    if body_base64 is not None:
        r["bodyBase64"] = body_base64
    elif body is not None:
        r["body"] = body
    return r


# ---------------------------------------------------------------- challengeScenario
CHALLENGE_BODIES = [
    "",
    "ok",
    "challenge-platform",
    "x cf_chl_ y",
    "Just a moment",
    "/cdn-cgi/challenge",
    "__cf_chl",
    "Just A Moment",
    "just a moment",
    "CHALLENGE-PLATFORM",
    "challenge-platform and __cf_chl",
    "<html><title>Just a moment...</title></html>",
]
for status in (200, 302, 400, 401, 403, 404, 429, 500, 503):
    for body in CHALLENGE_BODIES:
        case("challengeScenario", status, None, body)
for status in (403, 429, 503):
    for cf in ("challenge", " CHALLENGE ", "Challenge", "none", "", "challenged"):
        case("challengeScenario", status, cf, "plain")
case("challengeScenario", 200, "challenge", "plain")
case("challengeScenario", 403, None, "")

# ---------------------------------------------------------------- sessionScenario
SESSION_BODIES = [
    '{"sessionId":"abc"}',
    '{"sessionId":12345}',
    '{"sessionId":true}',
    '{"sessionId":""}',
    '{"sessionId":null}',
    '{"sessionId":{"a":1}}',
    '{"sessionId":["a"]}',
    '{"other":"x"}',
    '{}',
    '[{"sessionId":"a"}]',
    '"just a string"',
    "123",
    "null",
    "not json",
    '{"sessionId":"a",}',
    "{'sessionId':'single'}",
    '{"sessionId":"a"} trailing',
    "// comment\n{\"sessionId\":\"a\"}",
    '{"sessionId":"a\\u00e9"}',
    "",
]
for body in SESSION_BODIES:
    case("sessionScenario", script([route(SESSIONS, body=body)]), "tok")
for status in (401, 403, 404, 409, 429, 500, 502, 503):
    case("sessionScenario", script([route(SESSIONS, status=status, body='{"sessionId":"x"}')]), "tok")
    case("sessionScenario", script([route(SESSIONS, status=status, body="Just a moment")]), "tok")
case("sessionScenario", script([route(SESSIONS, status=403, body="x", headers={"cf-mitigated": "challenge"})]), "t")
case("sessionScenario", script([route(SESSIONS, status=200, body='{"sessionId":"a"}', headers={"cf-mitigated": "none"})]), "t")
case("sessionScenario", script([route(SESSIONS, status=200, body='{"sessionId":"a"}', headers={"cf-mitigated": " CHALLENGE "})]), "t")
case("sessionScenario", script([route(SESSIONS, status=302, headers={"Location": "{BASE}" + ACCOUNTS}, body=""), route(ACCOUNTS, body='{"sessionId":"redir"}')]), "t")
case("sessionScenario", script([route(SESSIONS, status=302, headers={"Location": "/elsewhere"}, body="")]), "t")
case("sessionScenario", script([route(SESSIONS, status=301, headers={"Location": "{BASE}/nowhere"}, body="")]), "t")
case("sessionScenario", script([route("/other", body='{"sessionId":"wrong-path"}')]), "t")
case("sessionScenario", script([]), "t")
case("sessionScenario", script(refuse=True), "t")
case("sessionScenario", "", "t")
case("sessionScenario", "[]", "t")
case("sessionScenario", "null", "t")
case("sessionScenario", "{'routes':[]}", "t")
case("sessionScenario", '{"routes":[]} x', "t")
case("sessionScenario", '{"refuse":"yes"}', "t")
case("sessionScenario", script([route(SESSIONS, body='{"sessionId":"a"}', headers={"Set-Cookie": "k=v; Path=/"})]), "tok")
case("sessionScenario", script([route(SESSIONS, body='{"sessionId":"a"}')]), "quote\"\\back\u00e9\u20ac")
case("sessionScenario", script([route(SESSIONS, body='{"sessionId":"a"}')]), None)
case("sessionScenario", script([route(SESSIONS, status=500, body="", headers={"Retry-After": "1"})]), "t")
case("sessionScenario", script([route(SESSIONS, status=204, body="")]), "t")
case("sessionScenario", script([route(SESSIONS, status=304, body="")]), "t")
case("sessionScenario", script([route(SESSIONS, body="x" * 70000)]), "t")
case("sessionScenario", script([route(SESSIONS, body='{"sessionId":"a"}'), route(SESSIONS, body='{"sessionId":"b"}')]), "t")

# ---------------------------------------------------------------- charactersScenario
ACCOUNT_BODIES = [
    "[]",
    '[{"accountId":"1","displayName":"Zezima"}]',
    '[{"accountId":1,"displayName":"num"}]',
    '[{"accountId":"1","displayName":42}]',
    '[{"accountId":"1","displayName":true}]',
    '[{"accountId":"1","displayName":null}]',
    '[{"accountId":"1"}]',
    '[{"accountId":"1","displayName":{"a":1}}]',
    '[{"accountId":"1","displayName":["a"]}]',
    '[{"accountId":null,"displayName":"x"}]',
    '[{"accountId":{"a":1},"displayName":"x"}]',
    '[{"displayName":"x"}]',
    '[1,"x",null,[],{"accountId":"2","displayName":"two"}]',
    '{"accountId":"1"}',
    "null",
    '"x"',
    "not json",
    "",
    '[{"accountId":"1","displayName":"a"},{"accountId":"2","displayName":"b"}]',
    '[{"accountId":"1","displayName":""}]',
    '[{"accountId":"","displayName":"e"}]',
]
for body in ACCOUNT_BODIES:
    case("charactersScenario", script([route(SESSIONS, body='{"sessionId":"s"}'), route(ACCOUNTS, body=body)]), "sess")
for status in (401, 403, 404, 429, 500, 503):
    case("charactersScenario", script([route(SESSIONS, body='{"sessionId":"s"}'), route(ACCOUNTS, status=status, body="[]")]), "sess")
case("charactersScenario", script([route(ACCOUNTS, body="[]")]), "sess")
case("charactersScenario", script([route(SESSIONS, status=500, body="x"), route(ACCOUNTS, body='[{"accountId":"9"}]')]), "sess")
case("charactersScenario", script([route(SESSIONS, body='{"sessionId":"s"}', headers={"Set-Cookie": "clearance=abc123; Path=/"}), route(ACCOUNTS, body="[]")]), "sess")
case("charactersScenario", script([route(SESSIONS, body='{"sessionId":"s"}'), route(ACCOUNTS, status=403, body="cf_chl_")]), "sess")
case("charactersScenario", script([route(SESSIONS, body='{"sessionId":"s"}'), route(ACCOUNTS, status=200, body="x", headers={"cf-mitigated": "challenge"})]), "sess")
case("charactersScenario", script([route(SESSIONS, body='{"sessionId":"s"}'), route(ACCOUNTS, status=302, headers={"Location": "{BASE}" + SESSIONS}, body=""), route(SESSIONS, body='[{"accountId":"7"}]')]), "sess")
case("charactersScenario", script(refuse=True), "sess")
case("charactersScenario", "", "sess")
case("charactersScenario", "not a script", "sess")
case("charactersScenario", script([route(SESSIONS, body='{"sessionId":"s"}'), route(ACCOUNTS, body="[]")]), None)
case("charactersScenario", script([route(SESSIONS, body='{"sessionId":"s"}'), route(ACCOUNTS, body="[]")]), "a b+c&d")

# ---------------------------------------------------------------- loginScenario
# Fixed ports, chosen so a rerun finds them free again.
PORT = 39101
CAPTURE = "GET /capture?state={state}&id_token=tok123 HTTP/1.1"
SHIM = "GET / HTTP/1.1"
BAD_STATE = "GET /capture?state=other&id_token=tok123 HTTP/1.1"


def login(port, timeout_ms, requests):
    case("loginScenario", port, timeout_ms, json.dumps(requests))


login(PORT, 5000, [CAPTURE])
login(PORT, 5000, [SHIM, CAPTURE])
login(PORT, 5000, [SHIM, SHIM, BAD_STATE])
login(PORT, 5000, ["GET /capture?error=access_denied&state={state} HTTP/1.1"])
login(PORT, 5000, ["GET /capture?error=&state={state}&id_token=t HTTP/1.1"])
login(PORT, 5000, ["GET /capture?state={state} HTTP/1.1"])
login(PORT, 5000, ["GET /capture?state={state}&id_token= HTTP/1.1"])
login(PORT, 5000, ["GET /capture?state={state}&id_token=a+b HTTP/1.1"])
login(PORT, 5000, ["GET /capture?state={state}&id_token=a%20b%2Bc HTTP/1.1"])
login(PORT, 5000, ["GET /capture?state={state}&id_token=a%zzb HTTP/1.1"])
login(PORT, 5000, ["GET /capture?state={state}&id_token=%E2%82%AC HTTP/1.1"])
login(PORT, 5000, ["GET /capture?state={state}&id_token=a&id_token=b HTTP/1.1"])
login(PORT, 5000, ["GET /capture?state={state}&id_token=t&junk&x= HTTP/1.1"])
login(PORT, 5000, ["GET /capture?state={state}&id_token=t HTTP/1.1", "GET / HTTP/1.1"])
login(PORT, 5000, ["GET"] )
login(PORT, 5000, [""])
login(PORT, 5000, ["  GET /capture?state={state}&id_token=spaced  HTTP/1.1 "])
login(PORT, 200, [])
login(PORT, 300, [{"request": SHIM, "delayMs": 400}])
login(PORT, 5000, [{"cancel": True}])
login(PORT, 5000, [SHIM, {"cancel": True}])
login(PORT, 5000, [{"request": "GET /capture?state={state}&id_token=x HTTP/1.1", "cancel": True}])
login(PORT, 5000, [{"occupyPort": True}])
login(PORT, 5000, [{"occupyPort": False}])
login(70000, 500, [])
login(-1, 500, [])
login(PORT, 0, [])
login(PORT, -5, [])
login(PORT, 5000, ["GET /capture?state={state}&id_token=x HTTP/1.1"] * 3)
login(PORT, 5000, [SHIM] * 13)
login(PORT, 1500, [SHIM] * 11 + [{"request": SHIM, "delayMs": 2000}])
login(PORT, 5000, ["not a request line"])
login(PORT, 5000, ["GET /capture?state={state}&id_token=t HTTP/1.0"])
login(PORT, 5000, ["GET /capture?state={state}&id_token=t"])
login(PORT, 5000, ["get /capture?state={state}&id_token=t"])
login(PORT, 5000, ["GET /CAPTURE?state={state}&id_token=t HTTP/1.1"])
login(PORT, 5000, ["GET /capture2?state={state}&id_token=t HTTP/1.1"])
login(PORT, 5000, ["GET /capture?state={state}&id_token=t HTTP/1.1", {"request": SHIM, "empty": True}])
login(PORT, 5000, "not json")
login(PORT, 5000, {"request": SHIM})
login(PORT, 5000, [])

lines = [json.dumps(c, ensure_ascii=True) for c in cases]
with open(OUT, "w", encoding="ascii", newline="\n") as f:
    f.write("\n".join(lines) + "\n")
print(f"{len(cases)} cases -> {OUT}")
counts = {}
for c in cases:
    counts[c["fn"]] = counts.get(c["fn"], 0) + 1
for fn, n in sorted(counts.items()):
    print(f"  {fn}: {n}")

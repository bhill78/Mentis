"""AUTHENTICATION PROVIDERS (`mentis.auth`; design AUTH-PROVIDERS.md).

The provider boundary and binding table; the local provider unchanged and with optional TOTP MFA
(RFC 6238 vectors, replay, recovery codes); OIDC authorization code + PKCE against a stub issuer on
loopback; the four principal classes kept apart (a node token or a device token is never a human
login, and a node token is never an owner session); and the settings routes Quiet Chat uses,
exposed and trusted-local alike, with the browser-only first run and node pairing.
"""
from __future__ import annotations

import base64
import hashlib
import http.client
import json
import os
import threading
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest

from mentis import owner_auth
from mentis.auth import bindings, nodes, oidc, principals, totp
from mentis.auth.providers import ExternalSubject
from mentis.web import _Handler, _State, fixture, owner_routes

PASSPHRASE = "a fixture passphrase for providers"
SECRET = "a-boot-secret-for-this-test"


# -- TOTP (RFC 6238 Appendix B) ---------------------------------------------------------------

KEYS = {"SHA1": b"12345678901234567890", "SHA256": b"12345678901234567890" * 1 + b"123456789012",
        "SHA512": b"1234567890" * 6 + b"1234"}
VECTORS = [(59, "94287082", "46119246", "90693936"),
           (1111111109, "07081804", "68084774", "25091201"),
           (1111111111, "14050471", "67062674", "99943326"),
           (1234567890, "89005924", "91819424", "93441116"),
           (2000000000, "69279037", "90698825", "38618901"),
           (20000000000, "65353130", "77737706", "47863826")]


@pytest.mark.parametrize("t,sha1,sha256,sha512", VECTORS)
def test_totp_matches_the_rfc_6238_vectors(t, sha1, sha256, sha512):
    for alg, want in (("SHA1", sha1), ("SHA256", sha256), ("SHA512", sha512)):
        assert totp.hotp(KEYS[alg], totp.step_at(t), 8, alg) == want, alg


def test_a_code_is_good_in_its_window_and_only_once():
    secret = totp.new_secret()
    t = 1_800_000_000.0
    now = totp.code_at(secret, t)
    step = totp.matching_step(secret, now, t)
    assert step == totp.step_at(t)
    assert totp.matching_step(secret, totp.code_at(secret, t - 30), t) == step - 1
    assert totp.matching_step(secret, totp.code_at(secret, t + 30), t) == step + 1
    assert totp.matching_step(secret, totp.code_at(secret, t - 90), t) is None
    assert totp.matching_step(secret, now, t, last_step=step) is None, "a used step again"
    for bad in ("", "12345", "1234567", "abcdef", None, 123456):
        assert totp.matching_step(secret, bad, t) is None
    assert totp.provisioning_uri(secret, "owner (x)", "Mentis").startswith(
        "otpauth://totp/Mentis%3Aowner%20%28x%29?secret=" + secret)


def test_recovery_codes_are_long_single_shape_and_digested():
    codes = totp.new_recovery_codes()
    assert len(codes) == 10 and len(set(codes)) == 10
    c = codes[0]
    assert len(c) == 19 and c.count("-") == 3
    assert totp.recovery_digest(c) == totp.recovery_digest(c.upper().replace("-", " "))
    assert totp.recovery_digest("not-a-code") is None


# -- the credential: local provider, MFA, principal classes ----------------------------------

@pytest.fixture
def cred(tmp_path, monkeypatch):
    monkeypatch.setenv(owner_auth.CREDENTIAL_ENV, str(tmp_path / "c.owner-auth.json"))
    c = owner_auth.Credential(tmp_path / "c.owner-auth.json")
    c.set_passphrase(PASSPHRASE)
    return c


def _node_entry(token, *, domain=True, node="node-aaaaaaaaaaaa"):
    digest = hashlib.sha256((("mentis-node-token\0" if domain else "") + token).encode()).hexdigest()
    return {"sha256": digest, "kind": "node", "node": node, "label": node, "device": node,
            "created": "2026-11-28T00:00:00+00:00", "last_used": "2026-11-28T00:00:00+00:00",
            "expires": time.time() + 86400}


def _add_rows(c, *rows, key="sessions"):
    d = json.loads(c.path.read_text())
    d.setdefault(key, []).extend(rows)
    c.path.write_text(json.dumps(d))


def test_python_and_native_style_writers_cannot_lose_each_others_update(cred):
    read_before_write = threading.Event()
    def native_style_write():
        with owner_auth._CredentialWriteLock(cred.path, threading.RLock()):
            data = json.loads(cred.path.read_text())
            read_before_write.set()
            time.sleep(0.2)
            data["node_pairing"] = [{"node": "node-concurrent", "sha256": "ab" * 32}]
            temporary = cred.path.with_name(cred.path.name + ".native")
            temporary.write_text(json.dumps(data))
            os.replace(temporary, cred.path)
    writer = threading.Thread(target=native_style_write)
    writer.start()
    assert read_before_write.wait(2)
    token, _ = cred.issue(kind="cookie")
    writer.join(2)
    assert not writer.is_alive()
    data = json.loads(cred.path.read_text())
    assert data["node_pairing"][0]["node"] == "node-concurrent"
    assert cred.check(token) is not None


def test_the_local_provider_is_the_passphrase_bound_to_the_owner(cred):
    subject = cred.prove(PASSPHRASE)
    assert subject == ExternalSubject("local", "owner", ("pwd",))
    assert bindings.resolve(cred.data(), subject) == bindings.OWNER
    token, _ = cred.login(PASSPHRASE, kind="cookie")
    row = cred.check(token)
    assert row["provider"] == "local" and row["identity"] == "owner" and row["amr"] == ["pwd"]
    with pytest.raises(PermissionError):
        cred.login("not the passphrase at all", kind="cookie")


def test_a_node_token_is_never_an_owner_session(cred):
    _add_rows(cred, _node_entry("node-token-1"), _node_entry("node-token-2", domain=False,
                                                             node="node-bbbbbbbbbbbb"))
    assert cred.check("node-token-1") is None
    assert cred.check("node-token-2") is None, "even with a digest that would match a bearer's"
    assert cred.check_request("node-token-2") is None
    assert not cred.revoke("node-token-2")
    listed = cred.sessions()
    assert [r["principal"] for r in listed] == ["node", "node"]
    assert listed[1]["node"] == "node-bbbbbbbbbbbb"


def test_an_unknown_kind_is_no_session_at_all(cred):
    row = _node_entry("x", domain=False)
    row["kind"] = "agent"
    _add_rows(cred, row, {**_node_entry("y", domain=False), "kind": None})
    assert cred.check("x") is None and cred.check("y") is None
    assert cred.sessions() == []
    with pytest.raises(ValueError):
        cred.issue(kind="node")


def test_a_device_token_is_never_a_human_login(cred):
    token, _ = cred.login(PASSPHRASE, kind="bearer")
    with pytest.raises(PermissionError):
        cred.prove(token)
    with pytest.raises(PermissionError):
        cred.mfa_begin(token)
    with pytest.raises(PermissionError):
        cred.bind(token, "oidc:corp", "someone")
    with pytest.raises(PermissionError):
        cred.change_passphrase(token, None, "a brand new passphrase")


def test_node_credentials_outlive_owner_logins_and_login_changes(cred, monkeypatch):
    _add_rows(cred, _node_entry("n"))
    _add_rows(cred, {"sha256": "ab" * 32, "node": "node-c", "expires": time.time() + 600},
              key="node_pairing")
    monkeypatch.setattr(owner_auth, "MOST_SESSIONS", 3)
    for _ in range(5):
        cred.login(PASSPHRASE, kind="cookie")
    kinds = [s["kind"] for s in cred.data()["sessions"]]
    assert kinds.count("node") == 1 and kinds.count("cookie") == 3
    assert cred.revoke_all() == 3
    assert [s["kind"] for s in cred.data()["sessions"]] == ["node"]
    cred.set_passphrase("another long passphrase")
    assert [s["kind"] for s in cred.data()["sessions"]] == ["node"]
    assert cred.data()["node_pairing"][0]["node"] == "node-c"


def test_mfa_is_off_by_default_and_then_asked_for(cred, monkeypatch):
    assert cred.mfa_state()["enabled"] is False
    t = [1_800_000_000.0]
    monkeypatch.setattr(owner_auth, "_now", lambda: t[0])
    secret, uri = cred.mfa_begin(PASSPHRASE)
    assert cred.mfa_state()["enabled"] is False, "nothing written before confirmation"
    with pytest.raises(PermissionError):
        cred.mfa_confirm("000000" if totp.code_at(secret, t[0]) != "000000" else "111111")
    codes = cred.mfa_confirm(totp.code_at(secret, t[0]))
    assert cred.mfa_state() == {"available": True, "enabled": True,
                                "enrolled": owner_auth._iso(t[0]), "recovery_left": 10}
    assert secret not in json.dumps(cred.sessions()) and codes[0] not in cred.path.read_text()
    # the passphrase alone is no longer a login, and asking costs no guess
    for _ in range(owner_auth.FAILS_ALLOWED + 2):
        with pytest.raises(owner_auth.SecondFactorRequired):
            cred.login(PASSPHRASE, kind="cookie")
    t[0] += 30
    with pytest.raises(PermissionError):
        cred.login(PASSPHRASE, kind="cookie", code=totp.code_at(secret, t[0] - 30))  # used step
    tok, _ = cred.login(PASSPHRASE, kind="cookie", code=totp.code_at(secret, t[0]))
    assert cred.check(tok)["amr"] == ["pwd", "otp", "mfa"]
    with pytest.raises(PermissionError):
        cred.login("wrong passphrase!!", kind="cookie", code=totp.code_at(secret, t[0] + 30))
    # a recovery code works once
    tok, _ = cred.login(PASSPHRASE, kind="cookie", code=codes[0])
    assert cred.check(tok)["amr"] == ["pwd", "recovery", "mfa"]
    assert cred.mfa_state()["recovery_left"] == 9
    with pytest.raises(PermissionError):
        cred.login(PASSPHRASE, kind="cookie", code=codes[0])
    # a passphrase change keeps MFA; turning it off needs a code
    cred.set_passphrase("yet another passphrase")
    assert cred.mfa_state()["enabled"]
    with pytest.raises(owner_auth.SecondFactorRequired):
        cred.mfa_disable("yet another passphrase", None)
    cred.mfa_disable("yet another passphrase", codes[1])
    assert cred.mfa_state()["enabled"] is False
    cred.login("yet another passphrase", kind="cookie")


def test_wrong_codes_count_against_the_throttle(cred, monkeypatch):
    t = [1_800_000_000.0]
    monkeypatch.setattr(owner_auth, "_now", lambda: t[0])
    secret, _ = cred.mfa_begin(PASSPHRASE)
    cred.mfa_confirm(totp.code_at(secret, t[0]))
    for _ in range(owner_auth.FAILS_ALLOWED):
        with pytest.raises(PermissionError):
            cred.login(PASSPHRASE, kind="cookie", code="000001")
    with pytest.raises(owner_auth.Throttled):
        cred.login(PASSPHRASE, kind="cookie", code=totp.code_at(secret, t[0] + 30))


def test_bindings_resolve_only_to_the_owner(cred):
    subj = ExternalSubject("oidc:corp", "abc-123", ("oidc",))
    with pytest.raises(owner_auth.Unbound):
        cred.session_for(subj, kind="cookie")
    with pytest.raises(ValueError):
        bindings.bind(cred.data(), "oidc:corp", "abc-123", identity="human:someone")
    with pytest.raises(ValueError):
        bindings.bind(cred.data(), "local", "owner")
    cred.bind(PASSPHRASE, "oidc:corp", "abc-123", label="me@corp")
    tok, _ = cred.session_for(subj, kind="cookie")
    assert cred.check(tok)["provider"] == "oidc:corp"
    with pytest.raises(owner_auth.Unbound):
        cred.session_for(ExternalSubject("oidc:other", "abc-123"), kind="cookie")
    cred.set_passphrase("a changed passphrase")
    assert [b["subject"] for b in cred.bindings()] == ["owner", "abc-123"], "kept"
    tok, _ = cred.session_for(subj, kind="cookie")
    assert cred.unbind("oidc:corp", "abc-123")
    assert cred.check(tok) is None, "its sessions end with the binding"


def test_pairing_codes_are_in_the_rust_servers_form(cred):
    node, secret, expires = cred.pair_node("build box")
    row = cred.data()["node_pairing"][-1]
    assert row["node"] == node and node.startswith("node-") and len(node) == 17
    assert row["sha256"] == hashlib.sha256(("mentis-node-pairing\0" + secret).encode()).hexdigest()
    assert len(secret) == 64 and row["label"] == "build box"
    code = nodes.join_code("https://m.example", secret)
    prefix, origin, got = code.split(".")
    assert prefix == "mnp1" and bytes.fromhex(origin) == b"https://m.example" and got == secret


# -- HTTP: the settings routes -----------------------------------------------------------------

@pytest.fixture
def brain(tmp_path, monkeypatch):
    monkeypatch.setenv(owner_auth.CREDENTIAL_ENV, str(tmp_path / "own.owner-auth.json"))
    monkeypatch.setenv(oidc.PROVIDERS_ENV, str(tmp_path / "own.auth-providers.json"))
    monkeypatch.delenv(owner_auth.PUBLIC_ORIGIN_ENV, raising=False)
    monkeypatch.delenv(owner_auth.COOKIE_SECURE_ENV, raising=False)
    monkeypatch.delenv(nodes.LINKS_ENV, raising=False)
    fixture.build(str(tmp_path / "brain"))
    st = _State(str(tmp_path / "brain"))
    owner_auth._CREDENTIALS.clear()
    yield {"st": st, "cred": owner_auth.for_brain(st.path), "tmp": tmp_path}
    owner_auth._CREDENTIALS.clear()
    oidc.forget_discovery()
    st.agents.close()
    st.corpus.close()


def _start(brain, exposed="bound to 192.0.2.10"):
    handler = type("H", (_Handler,), {"state": brain["st"], "exposed": exposed,
                                      "boot_secret": SECRET})
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


@pytest.fixture
def server(brain):
    brain["cred"].set_passphrase(PASSPHRASE)
    httpd = _start(brain)
    yield {**brain, "port": httpd.server_address[1]}
    httpd.shutdown()
    httpd.server_close()


def call(port, method, path, body=None, headers=None):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
    h = {"X-Mentis-Client": "1"}
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        h["Content-Type"] = "application/json"
    h.update(headers or {})
    conn.request(method, path, body=data, headers=h)
    r = conn.getresponse()
    raw = r.read()
    out = {"status": r.status, "headers": r.headers, "raw": raw}
    try:
        out["json"] = json.loads(raw)
    except ValueError:
        out["json"] = None
    conn.close()
    return out


def cookie(answer) -> dict:
    for name, value in answer["headers"].items():
        if name.lower() == "set-cookie" and value.startswith(owner_auth.COOKIE_PREFIX):
            return {"Cookie": value.split(";", 1)[0]}
    raise AssertionError(answer)


def login(port, **extra):
    got = call(port, "POST", owner_auth.LOGIN_ROUTE, {"passphrase": PASSPHRASE, **extra})
    assert got["status"] == 200, got
    return cookie(got)


def test_over_http_a_node_token_and_a_device_token_stay_in_their_class(server):
    cred, port = server["cred"], server["port"]
    _add_rows(cred, _node_entry("node-plain", domain=False))
    node = {"Authorization": "Bearer node-plain"}
    assert call(port, "GET", "/api/conversations", headers=node)["status"] == 401
    assert call(port, "POST", "/api/conversations", {"name": "x"}, node)["status"] == 401
    assert call(port, "GET", owner_routes.SECURITY_ROUTE, headers=node)["status"] == 401
    # a device token is not a passphrase, nor an agent's grant
    me = login(port)
    tok = me["Cookie"].split("=", 1)[1]
    got = call(port, "POST", owner_auth.LOGIN_ROUTE, {"passphrase": tok})
    assert got["status"] == 401
    got = call(port, "POST", "/api/worker", {"op": "orient"}, {"X-Mentis-Worker": tok})
    assert got["status"] in (401, 403), got


def test_the_security_answer_lists_devices_and_nodes_apart(server, monkeypatch):
    port, cred = server["port"], server["cred"]
    a, b = login(port), login(port)
    _add_rows(cred, _node_entry("n1"))
    got = call(port, "GET", owner_routes.SECURITY_ROUTE, headers=a)
    assert got["status"] == 200
    j = got["json"]
    assert j["mode"] == "authenticated" and j["exposed"] is True
    assert len(j["devices"]) == 2 and [d["current"] for d in j["devices"]] == [True, False]
    assert j["current"] == j["devices"][0]["id"]
    assert [n["node"] for n in j["nodes"]] == ["node-aaaaaaaaaaaa"] and j["node_links"] is False
    assert j["mfa"]["enabled"] is False and j["providers"] == []
    assert "sha256" not in got["raw"].decode()
    # sign out everywhere else: b ends, a and the node stay
    got = call(port, "POST", "/api/owner/sessions/others", {}, a)
    assert got["json"] == {"ok": True, "ended": 1}
    assert call(port, "GET", owner_routes.SECURITY_ROUTE, headers=b)["status"] == 401
    j = call(port, "GET", owner_routes.SECURITY_ROUTE, headers=a)["json"]
    assert len(j["devices"]) == 1 and len(j["nodes"]) == 1
    # a node is revoked by its id, like a device
    got = call(port, "POST", owner_auth.SESSION_REVOKE_ROUTE, {"id": j["nodes"][0]["id"]}, a)
    assert got["status"] == 200
    assert call(port, "GET", owner_routes.SECURITY_ROUTE, headers=a)["json"]["nodes"] == []



class _StandInFront:
    """The front's two private node routes (exec-nodes, `connection.rs::node_private`), as it answers
    them: `GET /private/nodes` and `POST /private/node/revoke?node=`, the boot secret required. Its
    revoke ends the node's tokens in the credential file, as `Links::revoke` does."""

    def __init__(self, cred, nodes_body, links_on=True):
        self.asked = []
        front = self

        class H(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def _answer(self, code, body):
                raw = json.dumps(body).encode()
                self.send_response(code)
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def _go(self, method):
                front.asked.append((method, self.path, self.headers.get(nodes.SECRET_HEADER)))
                if self.headers.get(nodes.SECRET_HEADER) != SECRET or not links_on:
                    return self._answer(404, {"error": "no such semantic surface"})
                if method == "GET" and self.path == "/private/nodes":
                    return self._answer(200, nodes_body)
                if method == "POST" and self.path.startswith("/private/node/revoke?node="):
                    node = urllib.parse.unquote(self.path.split("=", 1)[1])
                    d = json.loads(cred.path.read_text())
                    before = len(d["sessions"])
                    d["sessions"] = [r for r in d["sessions"]
                                     if not (r.get("kind") == "node" and r.get("node") == node)]
                    cred.path.write_text(json.dumps(d))
                    return self._answer(200, {"node": node, "tokens_ended": before - len(d["sessions"])})
                return self._answer(404, {"error": "no such semantic surface"})

            def do_GET(self):
                self._go("GET")

            def do_POST(self):
                self._go("POST")

        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()
        self.at = f"http://127.0.0.1:{self.httpd.server_address[1]}"

    def close(self):
        self.httpd.shutdown()
        self.httpd.server_close()


def _front_server(brain, front):
    handler = type("H", (_Handler,), {"state": brain["st"], "exposed": "bound to 192.0.2.10",
                                      "boot_secret": SECRET, "front_at": front.at})
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def test_the_nodes_tab_reads_each_node_s_link_from_the_front(brain):
    """ONE CREDENTIAL MODEL, TWO HOLDERS OF WHAT IT MEANS: the owner file says which nodes are paired
    (`kind: "node"`), and the front that holds the links says which are linked and when each was
    last seen. The Security answer joins them; a revoke from it goes to the front, which cuts the
    link at once, and a node's token still opens nothing of the owner's."""
    cred = brain["cred"]
    cred.set_passphrase(PASSPHRASE)
    _add_rows(cred, _node_entry("t1", node="node-aaaaaaaaaaaa"),
              _node_entry("t2", node="node-bbbbbbbbbbbb"), _node_entry("t3", node="node-cccccccccccc"))
    gone = time.time() - 7200
    front = _StandInFront(cred, {"nodes": [
        {"node": "local", "linked": True, "known": None, "sessions": []},
        {"node": "node-aaaaaaaaaaaa", "linked": True,
         "known": {"linked": True, "links": 1, "linked_at": time.time() - 60, "gone_at": None},
         "sessions": [{"session": "s1"}, {"session": "s2"}]},
        {"node": "node-bbbbbbbbbbbb", "linked": False,
         "known": {"linked": False, "links": 2, "linked_at": gone - 600, "gone_at": gone},
         "sessions": []}], "paired": []})
    httpd = _front_server(brain, front)
    port = httpd.server_address[1]
    try:
        a = login(port)
        j = call(port, "GET", owner_routes.SECURITY_ROUTE, headers=a)["json"]
        by = {n["node"]: n for n in j["nodes"]}
        assert j["node_links"] is True
        assert by["node-aaaaaaaaaaaa"]["status"] == "linked" and by["node-aaaaaaaaaaaa"]["runs"] == 2
        assert by["node-aaaaaaaaaaaa"]["last_seen"] is not None
        assert by["node-bbbbbbbbbbbb"]["status"] == "not linked"
        assert by["node-bbbbbbbbbbbb"]["last_seen"] == owner_auth._iso(gone)
        assert by["node-cccccccccccc"]["status"] == "not linked"
        assert by["node-cccccccccccc"]["last_seen"] is None
        assert all(secret == SECRET for _, _, secret in front.asked)
        # the front ends the token and its link; the node is gone from the list
        got = call(port, "POST", owner_auth.SESSION_REVOKE_ROUTE,
                   {"id": by["node-aaaaaaaaaaaa"]["id"]}, a)
        assert got["status"] == 200, got
        assert ("POST", "/private/node/revoke?node=node-aaaaaaaaaaaa", SECRET) in front.asked
        left = call(port, "GET", owner_routes.SECURITY_ROUTE, headers=a)["json"]["nodes"]
        assert sorted(n["node"] for n in left) == ["node-bbbbbbbbbbbb", "node-cccccccccccc"]
        # a node's token is still no owner session
        assert call(port, "GET", owner_routes.SECURITY_ROUTE,
                    headers={"Authorization": "Bearer t2"})["status"] == 401
    finally:
        httpd.shutdown()
        httpd.server_close()
        front.close()


def test_with_node_links_off_at_the_front_or_no_front_the_status_is_said_not_guessed(brain):
    cred = brain["cred"]
    cred.set_passphrase(PASSPHRASE)
    _add_rows(cred, _node_entry("t1"))
    front = _StandInFront(cred, {}, links_on=False)
    httpd = _front_server(brain, front)
    port = httpd.server_address[1]
    try:
        a = login(port)
        j = call(port, "GET", owner_routes.SECURITY_ROUTE, headers=a)["json"]
        assert j["node_links"] is False
        assert [(n["status"], n["last_seen"]) for n in j["nodes"]] == [("not linked", None)]
        # revoking falls back to the file when the front won't take it
        got = call(port, "POST", owner_auth.SESSION_REVOKE_ROUTE, {"id": j["nodes"][0]["id"]}, a)
        assert got["status"] == 200
        assert call(port, "GET", owner_routes.SECURITY_ROUTE, headers=a)["json"]["nodes"] == []
    finally:
        httpd.shutdown()
        httpd.server_close()
        front.close()
    # no front at all (Python alone): unknown, and nothing is asked
    assert nodes.front_nodes(None, SECRET) is None
    assert nodes.with_status([{"node": "n"}], None, 0.0, owner_auth._iso) == [
        {"node": "n", "status": "unknown", "last_seen": None}]

def test_changing_the_passphrase_keeps_this_device_and_ends_the_others(server):
    port = server["port"]
    a, b = login(port), login(port)
    got = call(port, "POST", "/api/owner/passphrase",
               {"current": "wrong wrong wrong", "new": "the new passphrase here"}, a)
    assert got["status"] == 401
    got = call(port, "POST", "/api/owner/passphrase",
               {"current": PASSPHRASE, "new": "short"}, a)
    assert got["status"] == 400
    got = call(port, "POST", "/api/owner/passphrase",
               {"current": PASSPHRASE, "new": "the new passphrase here"}, a)
    assert got["status"] == 200
    a2 = cookie(got)
    assert call(port, "GET", owner_routes.SECURITY_ROUTE, headers=a2)["status"] == 200
    assert call(port, "GET", owner_routes.SECURITY_ROUTE, headers=a)["status"] == 401
    assert call(port, "GET", owner_routes.SECURITY_ROUTE, headers=b)["status"] == 401
    assert call(port, "POST", owner_auth.LOGIN_ROUTE,
                {"passphrase": "the new passphrase here"})["status"] == 200


def test_mfa_enrolment_over_http_and_the_login_that_follows(server):
    port = server["port"]
    a = login(port)
    assert call(port, "POST", "/api/owner/mfa/begin", {"passphrase": "nope nope nope"},
                a)["status"] == 401
    got = call(port, "POST", "/api/owner/mfa/begin", {"passphrase": PASSPHRASE}, a)
    assert got["status"] == 200 and got["json"]["uri"].startswith("otpauth://totp/")
    secret = got["json"]["secret"]
    # another device cannot confirm this device's enrolment
    b = login(port)
    got = call(port, "POST", "/api/owner/mfa/confirm",
               {"code": totp.code_at(secret, time.time())}, b)
    assert got["status"] == 401
    got = call(port, "POST", "/api/owner/mfa/confirm",
               {"code": totp.code_at(secret, time.time())}, a)
    assert got["status"] == 200 and len(got["json"]["recovery_codes"]) == 10
    codes = got["json"]["recovery_codes"]
    got = call(port, "POST", owner_auth.LOGIN_ROUTE, {"passphrase": PASSPHRASE})
    assert got["status"] == 401 and got["json"]["kind"] == "OwnerSecondFactorRequired"
    page = call(port, "GET", "/owner/login")["raw"].decode()
    assert 'id="c"' in page and 'aria-label="Code" >' in page, "the code field is shown"
    assert call(port, "POST", owner_auth.LOGIN_ROUTE,
                {"passphrase": PASSPHRASE, "code": codes[0]})["status"] == 200
    j = call(port, "GET", owner_routes.SECURITY_ROUTE, headers=a)["json"]
    assert j["mfa"]["enabled"] and j["mfa"]["recovery_left"] == 9
    got = call(port, "POST", "/api/owner/mfa/recovery", {"passphrase": PASSPHRASE,
                                                         "code": codes[1]}, a)
    assert got["status"] == 200 and len(got["json"]["recovery_codes"]) == 10
    new = got["json"]["recovery_codes"]
    assert call(port, "POST", "/api/owner/mfa/disable",
                {"passphrase": PASSPHRASE, "code": codes[2]}, a)["status"] == 401, "old codes gone"
    assert call(port, "POST", "/api/owner/mfa/disable",
                {"passphrase": PASSPHRASE, "code": new[0]}, a)["status"] == 200
    assert call(port, "POST", owner_auth.LOGIN_ROUTE, {"passphrase": PASSPHRASE})["status"] == 200


def test_trusted_local_changes_nothing(brain):
    brain["cred"].trust_local(owner_auth.TRUSTED_LOCAL_ACCEPTANCE)
    httpd = _start(brain, exposed=None)
    port = httpd.server_address[1]
    try:
        j = call(port, "GET", owner_routes.SECURITY_ROUTE)["json"]
        assert j["mode"] == "trusted-local" and j["devices"] == [] and j["current"] is None
        assert j["mfa"]["available"] is False
        for path, body in (("/api/owner/mfa/begin", {"passphrase": "x"}),
                           ("/api/owner/passphrase", {"current": "x", "new": "y" * 20}),
                           ("/api/owner/sessions/others", {}),
                           ("/api/owner/providers/save", {"name": "corp"})):
            assert call(port, "POST", path, body)["status"] == 409, path
        assert brain["cred"].trusted_local()
        page = call(port, "GET", "/owner/login")["raw"].decode()
        assert "no login is needed" in page
    finally:
        httpd.shutdown()
        httpd.server_close()


def test_first_run_sets_the_passphrase_from_a_browser_with_the_setup_code(brain):
    httpd = _start(brain)
    port = httpd.server_address[1]
    cred = brain["cred"]
    try:
        assert call(port, "GET", "/owner/setup")["status"] == 200
        assert "/owner/setup" in call(port, "GET", "/owner/login")["raw"].decode()
        code = cred.setup_code()
        assert cred.setup_path().read_text().strip() == code
        got = call(port, "POST", owner_routes.SETUP_ROUTE,
                   {"setup_code": "wrong", "passphrase": PASSPHRASE})
        assert got["status"] == 401 and not cred.configured()
        got = call(port, "POST", owner_routes.SETUP_ROUTE,
                   {"setup_code": code, "passphrase": "short"})
        assert got["status"] == 400 and not cred.configured()
        got = call(port, "POST", owner_routes.SETUP_ROUTE,
                   {"setup_code": code, "passphrase": PASSPHRASE})
        assert got["status"] == 200 and cred.configured()
        me = cookie(got)
        assert call(port, "GET", owner_routes.SECURITY_ROUTE, headers=me)["status"] == 200
        assert not cred.setup_path().exists() and cred.setup_code() is None
        got = call(port, "POST", owner_routes.SETUP_ROUTE,
                   {"setup_code": code, "passphrase": "someone else's pass"})
        assert got["status"] == 409
        assert "already has its owner" in call(port, "GET", "/owner/setup")["raw"].decode()
    finally:
        httpd.shutdown()
        httpd.server_close()


def test_pairing_a_node_from_the_settings(server, monkeypatch):
    port = server["port"]
    a = login(port)
    got = call(port, "POST", "/api/owner/nodes/pair", {"label": "devbox"}, a)
    assert got["status"] == 409 and got["json"]["kind"] == "NodeLinksOff"
    monkeypatch.setenv(nodes.LINKS_ENV, "1")
    monkeypatch.setenv(owner_auth.PUBLIC_ORIGIN_ENV, "http://mentis.tail1234.ts.net:8773")
    got = call(port, "POST", "/api/owner/nodes/pair", {"label": "devbox"}, a)
    assert got["status"] == 200, got
    j = got["json"]
    _, origin, secret = j["code"].split(".")
    assert bytes.fromhex(origin).decode() == "http://mentis.tail1234.ts.net:8773"
    assert j["commands"][0] == f"mentis-server node join {j['code']} --token-file ~/.mentis/node.token"
    row = server["cred"].data()["node_pairing"][-1]
    assert row["node"] == j["node"] and row["sha256"] == nodes.code_digest(secret)
    assert call(port, "POST", "/api/owner/nodes/pair", {"label": "x"})["status"] == 401


# -- OIDC against a stub issuer on loopback ----------------------------------------------------

class Issuer:
    """A minimal OpenID provider: discovery, and a token endpoint that checks PKCE and the client."""

    def __init__(self):
        self.codes = {}
        self.claims_override = {}
        issuer = self

        class H(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def _json(self, code, body):
                raw = json.dumps(body).encode()
                self.send_response(code)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def do_GET(self):
                if self.path == "/.well-known/openid-configuration":
                    return self._json(200, {"issuer": issuer.url,
                                            "authorization_endpoint": issuer.url + "/authorize",
                                            "token_endpoint": issuer.url + "/token",
                                            "code_challenge_methods_supported": ["S256"]})
                self._json(404, {})

            def do_POST(self):
                form = urllib.parse.parse_qs(self.rfile.read(
                    int(self.headers["Content-Length"])).decode())
                basic = base64.b64decode(self.headers["Authorization"].split()[1]).decode()
                if basic != "mentis-client:s3cret":
                    return self._json(401, {"error": "invalid_client"})
                held = issuer.codes.pop(form["code"][0], None)
                if held is None:
                    return self._json(400, {"error": "invalid_grant"})
                verifier = form["code_verifier"][0]
                challenge = base64.urlsafe_b64encode(
                    hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
                if challenge != held["challenge"]:
                    return self._json(400, {"error": "invalid_grant", "why": "pkce"})
                now = int(time.time())
                claims = {"iss": issuer.url, "aud": "mentis-client", "sub": held["sub"],
                          "exp": now + 300, "iat": now, "nonce": held["nonce"],
                          "email": "owner@example.com", **issuer.claims_override}
                part = lambda o: base64.urlsafe_b64encode(json.dumps(o).encode()).decode()\
                    .rstrip("=")                                       # noqa: E731
                self._json(200, {"access_token": "at", "token_type": "Bearer",
                                 "id_token": f"{part({'alg': 'RS256'})}.{part(claims)}.sig"})

        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.url = f"http://127.0.0.1:{self.httpd.server_address[1]}"
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()

    def authorize(self, location, sub="user-42"):
        q = urllib.parse.parse_qs(urllib.parse.urlsplit(location).query)
        assert q["code_challenge_method"] == ["S256"] and q["response_type"] == ["code"]
        code = "code-" + q["state"][0][:8]
        self.codes[code] = {"challenge": q["code_challenge"][0], "nonce": q["nonce"][0],
                            "sub": sub}
        return code, q["state"][0], q["redirect_uri"][0]

    def close(self):
        self.httpd.shutdown()
        self.httpd.server_close()


@pytest.fixture
def issuer():
    i = Issuer()
    yield i
    i.close()


def _configure(server, issuer):
    oidc.save(server["st"].path, name="corp", label="Corp", issuer=issuer.url,
              client_id="mentis-client", client_secret="s3cret")


def _begin(port, provider="corp", headers=None):
    got = call(port, "GET", f"/owner/oidc/start?provider={provider}&next=/quiet2", headers=headers)
    assert got["status"] == 302, got
    browser = [v.split(";", 1)[0] for k, v in got["headers"].items()
               if k.lower() == "set-cookie" and v.startswith(owner_routes.OIDC_COOKIE)][0]
    return got["headers"]["Location"], {"Cookie": browser}


def _callback(port, code, state, browser):
    return call(port, "GET", f"/owner/oidc/callback?code={code}&state={state}", headers=browser)


def test_oidc_is_off_until_configured_and_its_secret_never_shown(server, issuer):
    port = server["port"]
    assert "Sign in with" not in call(port, "GET", "/owner/login")["raw"].decode()
    assert call(port, "GET", "/owner/oidc/start?provider=corp")["status"] == 404
    a = login(port)
    got = call(port, "POST", "/api/owner/providers/save",
               {"name": "corp", "label": "Corp", "issuer": issuer.url,
                "client_id": "mentis-client", "client_secret": "s3cret"}, a)
    assert got["status"] == 401, "the passphrase afresh"
    got = call(port, "POST", "/api/owner/providers/save",
               {"name": "corp", "label": "Corp", "issuer": "http://example.com",
                "client_id": "mentis-client", "client_secret": "s3cret",
                "passphrase": PASSPHRASE}, a)
    assert got["status"] == 400, "plain http only on loopback"
    got = call(port, "POST", "/api/owner/providers/save",
               {"name": "corp", "label": "Corp", "issuer": issuer.url,
                "client_id": "mentis-client", "client_secret": "s3cret",
                "passphrase": PASSPHRASE}, a)
    assert got["status"] == 200
    j = call(port, "GET", owner_routes.SECURITY_ROUTE, headers=a)
    assert j["json"]["providers"][0]["has_secret"] and "s3cret" not in j["raw"].decode()
    assert "Sign in with Corp" in call(port, "GET", "/owner/login")["raw"].decode()


def test_an_unlinked_oidc_sign_in_gets_no_session(server, issuer):
    _configure(server, issuer)
    port = server["port"]
    location, browser = _begin(port)
    code, state, _ = issuer.authorize(location)
    got = _callback(port, code, state, browser)
    assert got["status"] == 403 and "not linked" in got["raw"].decode()
    assert not any(k.lower() == "set-cookie" and v.startswith(owner_auth.COOKIE_PREFIX)
                   for k, v in got["headers"].items())


def test_linking_then_signing_in_with_oidc(server, issuer):
    _configure(server, issuer)
    port = server["port"]
    a = login(port)
    assert call(port, "POST", "/api/owner/oidc/link", {"provider": "oidc:corp"}, a)["status"] \
        == 401
    got = call(port, "POST", "/api/owner/oidc/link", {"provider": "oidc:corp",
                                                      "passphrase": PASSPHRASE}, a)
    assert got["status"] == 200
    browser = {"Cookie": [v.split(";", 1)[0] for k, v in got["headers"].items()
                          if k.lower() == "set-cookie"][0]}
    code, state, redirect = issuer.authorize(got["json"]["redirect"])
    assert redirect.endswith(oidc.CALLBACK_PATH)
    got = _callback(port, code, state, browser)
    assert got["status"] == 200, got["raw"]
    j = call(port, "GET", owner_routes.SECURITY_ROUTE, headers=a)["json"]
    assert j["providers"][0]["bound"][0]["subject"] == "user-42"
    # now a plain sign-in works, and the session says how it was made
    location, browser = _begin(port)
    code, state, _ = issuer.authorize(location)
    got = _callback(port, code, state, browser)
    assert got["status"] == 200 and b"/quiet2" in got["raw"]
    me = cookie(got)
    j = call(port, "GET", owner_routes.SECURITY_ROUTE, headers=me)["json"]
    mine = [d for d in j["devices"] if d["current"]][0]
    assert mine["provider"] == "oidc:corp"
    # the state is single use, the browser must be the one that began, the nonce must match
    assert _callback(port, code, state, browser)["status"] == 400
    location, _ = _begin(port)
    code, state, _ = issuer.authorize(location)
    assert _callback(port, code, state, {"Cookie": "x=y"})["status"] == 401
    location, browser = _begin(port)
    code, state, _ = issuer.authorize(location)
    issuer.claims_override = {"nonce": "another"}
    assert _callback(port, code, state, browser)["status"] == 401
    issuer.claims_override = {"aud": "someone-else"}
    location, browser = _begin(port)
    code, state, _ = issuer.authorize(location)
    assert _callback(port, code, state, browser)["status"] == 401
    issuer.claims_override = {}
    # unlinking ends what it gave
    assert call(port, "POST", "/api/owner/bindings/remove",
                {"provider": "oidc:corp", "subject": "user-42"}, a)["status"] == 200
    assert call(port, "GET", owner_routes.SECURITY_ROUTE, headers=me)["status"] == 401


def test_a_stolen_code_without_the_verifier_is_refused(issuer):
    p = oidc.Provider(name="corp", issuer=issuer.url, client_id="mentis-client",
                      client_secret="s3cret")
    flights = oidc.Flights()
    location, browser = oidc.start(p, flights, redirect_uri="http://127.0.0.1/cb")
    code, state, _ = issuer.authorize(location)
    pending = flights.take(state)
    pending.verifier = oidc.pkce_pair()[0]
    with pytest.raises(PermissionError):
        oidc.finish(p, pending, code=code, browser=browser)


def test_principal_classes_are_named():
    assert principals.principal_of({"kind": "cookie"}) == principals.DEVICE
    assert principals.principal_of({"kind": "bearer"}) == principals.DEVICE
    assert principals.principal_of({"kind": "node"}) == principals.NODE
    for k in ("agent", "human", "scheduled-activity", "trusted-local", None, ""):
        assert principals.principal_of({"kind": k}) is None

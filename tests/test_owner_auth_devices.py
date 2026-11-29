"""ONE OWNER, SEVERAL DEVICES, ONE SERVER (server readiness, `mentis.owner_auth`).

Per-device sessions (label, device, created, last used, public id), listing them and ending one
while the others keep working; a Secure cookie only by explicit configuration; and an EXPOSED
server (bound off loopback, or given MENTIS_PUBLIC_ORIGIN) that refuses trusted-local, gates
every API read on an owner session, and refuses a write from another origin. A loopback-only
server keeps its old behaviour, which is what both Windows installations run.
"""
from __future__ import annotations

import http.client
import json
import os
import subprocess
import sys
import threading
from http.server import ThreadingHTTPServer

import pytest

from mentis import owner_auth
from mentis.web import _Handler, _State, _host_allowed, fixture

PASSPHRASE = "a fixture passphrase for devices"
SECRET = "a-boot-secret-for-this-test"
FIREFOX_LINUX = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0"
CHROME_WIN = ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) "
              "Chrome/142.0.0.0 Safari/537.36")


@pytest.fixture
def brain(tmp_path, monkeypatch):
    monkeypatch.setenv(owner_auth.CREDENTIAL_ENV, str(tmp_path / "own.owner-auth.json"))
    monkeypatch.delenv(owner_auth.PUBLIC_ORIGIN_ENV, raising=False)
    monkeypatch.delenv(owner_auth.COOKIE_SECURE_ENV, raising=False)
    built = fixture.build(str(tmp_path / "brain"))
    st = _State(str(tmp_path / "brain"))
    yield {"st": st, "who": built["who"], "cred": owner_auth.for_brain(st.path),
           "tmp": tmp_path}
    st.agents.close()
    st.corpus.close()


def _start(brain, exposed=None):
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


@pytest.fixture
def exposed(brain):
    brain["cred"].set_passphrase(PASSPHRASE)
    httpd = _start(brain, exposed="bound to 192.0.2.10")
    yield {**brain, "port": httpd.server_address[1]}
    httpd.shutdown()
    httpd.server_close()


def call(port, method, path, body=None, headers=None, client=True):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
    h = {"X-Mentis-Client": "1"} if client else {}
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


def login(port, ua=FIREFOX_LINUX, **extra):
    got = call(port, "POST", owner_auth.LOGIN_ROUTE, {"passphrase": PASSPHRASE, **extra},
               {"User-Agent": ua})
    assert got["status"] == 200, got
    return got


def cookie_of(answer) -> dict:
    return {"Cookie": answer["headers"].get("Set-Cookie").split(";", 1)[0]}


def write(port, headers, name="device probe"):
    return call(port, "POST", "/api/conversations", {"name": name}, headers)


# -- sessions per device ------------------------------------------------------------------------

def test_each_login_records_its_device_and_the_listing_holds_no_secret(server):
    laptop = cookie_of(login(server["port"], FIREFOX_LINUX))
    desktop = cookie_of(login(server["port"], CHROME_WIN, label="desk"))
    got = call(server["port"], "GET", owner_auth.SESSIONS_ROUTE, headers=laptop)
    assert got["status"] == 200, got
    rows = got["json"]["sessions"]
    assert [r["device"] for r in rows] == ["Firefox on Linux", "Chrome on Windows"]
    assert [r["label"] for r in rows] == ["", "desk"]
    assert [r["current"] for r in rows] == [True, False]
    assert all(len(r["id"]) == owner_auth.SESSION_ID_LEN and r["created"] and r["last_used"]
               and r["expires"] for r in rows)
    text = got["raw"].decode()
    for secret in (laptop["Cookie"].split("=", 1)[1], desktop["Cookie"].split("=", 1)[1]):
        assert secret not in text
    assert "sha256" not in text
    info = call(server["port"], "GET", owner_auth.SESSION_INFO_ROUTE, headers=desktop)["json"]
    assert info["session"] == rows[1]["id"] and info["exposed"] is False


def test_the_session_listing_needs_an_owner_session(server):
    got = call(server["port"], "GET", owner_auth.SESSIONS_ROUTE)
    assert got["status"] == 401 and got["json"]["kind"] == "OwnerAuthRequired"


def test_ending_one_device_leaves_the_other_working(server):
    port = server["port"]
    laptop = cookie_of(login(port, FIREFOX_LINUX))
    desktop = cookie_of(login(port, CHROME_WIN))
    assert write(port, laptop)["status"] == 200
    assert write(port, desktop)["status"] == 200
    rows = call(port, "GET", owner_auth.SESSIONS_ROUTE, headers=desktop)["json"]["sessions"]
    laptop_id = next(r["id"] for r in rows if r["device"] == "Firefox on Linux")
    ended = call(port, "POST", owner_auth.SESSION_REVOKE_ROUTE, {"id": laptop_id}, desktop)
    assert ended["status"] == 200 and ended["json"] == {"ok": True, "ended": laptop_id,
                                                        "was_current": False}
    assert "Set-Cookie" not in ended["headers"]
    refused = write(port, laptop)
    assert refused["status"] == 401 and refused["json"]["kind"] == "OwnerAuthRequired"
    assert write(port, desktop)["status"] == 200
    again = call(port, "POST", owner_auth.SESSION_REVOKE_ROUTE, {"id": laptop_id}, desktop)
    assert again["status"] == 404


def test_ending_ones_own_session_clears_its_cookie(server):
    port = server["port"]
    mine = cookie_of(login(port))
    sid = call(port, "GET", owner_auth.SESSION_INFO_ROUTE, headers=mine)["json"]["session"]
    ended = call(port, "POST", owner_auth.SESSION_REVOKE_ROUTE, {"id": sid}, mine)
    assert ended["json"]["was_current"] is True
    assert "Max-Age=0" in ended["headers"].get("Set-Cookie")


def test_revoking_needs_an_owner_session_and_a_whole_id(server):
    port = server["port"]
    mine = cookie_of(login(port))
    sid = call(port, "GET", owner_auth.SESSION_INFO_ROUTE, headers=mine)["json"]["session"]
    assert call(port, "POST", owner_auth.SESSION_REVOKE_ROUTE, {"id": sid})["status"] == 401
    assert call(port, "POST", owner_auth.SESSION_REVOKE_ROUTE, {"id": sid[:8]},
                mine)["status"] == 404
    assert write(port, mine)["status"] == 200


def test_last_used_moves_only_after_its_interval(brain, monkeypatch):
    cred = brain["cred"]
    cred.set_passphrase(PASSPHRASE)
    t = [1_000_000.0]
    monkeypatch.setattr(owner_auth, "_now", lambda: t[0])
    token, _ = cred.issue(kind="cookie", device="Firefox on Linux")
    first = cred.sessions()[0]["last_used"]
    t[0] += 10
    stamp = cred.path.stat().st_mtime_ns
    assert cred.check_request(token) is not None
    assert cred.path.stat().st_mtime_ns == stamp          # no write within the interval
    t[0] += owner_auth.LAST_USED_EVERY_S
    assert cred.check_request(token) is not None
    assert cred.sessions()[0]["last_used"] > first


def test_sessions_survive_a_restart_of_the_process(brain):
    cred = brain["cred"]
    cred.set_passphrase(PASSPHRASE)
    token, _ = cred.issue(kind="cookie", device="x")
    fresh = owner_auth.Credential(cred.path)          # what a restarted server holds
    assert fresh.check_request(token) is not None
    assert [s["device"] for s in fresh.sessions()] == ["x"]


@pytest.mark.skipif(os.name == "nt", reason="POSIX modes")
def test_the_credential_file_is_readable_by_its_user_alone(brain):
    old = os.umask(0o002)
    try:
        brain["cred"].set_passphrase(PASSPHRASE)
        assert brain["cred"].path.stat().st_mode & 0o777 == 0o600
        brain["cred"].issue(kind="cookie")
        assert brain["cred"].path.stat().st_mode & 0o777 == 0o600
    finally:
        os.umask(old)


def test_console_lists_and_ends_one_session(brain, capsys):
    cred = brain["cred"]
    cred.set_passphrase(PASSPHRASE)
    keep, _ = cred.issue(kind="cookie", device="Chrome on Windows")
    drop, _ = cred.issue(kind="cookie", device="Firefox on Linux")
    assert owner_auth.main(["sessions", "--file", str(cred.path)]) == 0
    out = capsys.readouterr().out
    assert keep not in out and drop not in out and "sha256" not in out
    rows = json.loads(out)["sessions"]
    sid = next(r["id"] for r in rows if r["device"] == "Firefox on Linux")
    assert owner_auth.main(["revoke-session", sid, "--file", str(cred.path)]) == 0
    fresh = owner_auth.Credential(cred.path)
    assert fresh.check(drop) is None and fresh.check(keep) is not None
    with pytest.raises(SystemExit):
        owner_auth.main(["revoke-session", sid, "--file", str(cred.path)])


@pytest.mark.parametrize("ua, want", [
    (FIREFOX_LINUX, "Firefox on Linux"), (CHROME_WIN, "Chrome on Windows"),
    ("Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 "
     "(KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1", "Safari on iPhone"),
    ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) "
     "Chrome/142.0.0.0 Safari/537.36 Edg/142.0.0.0", "Edge on Windows"),
    ("curl/8.14.1", "curl"), ("", ""), (None, "")])
def test_device_names(ua, want):
    assert owner_auth.device_name(ua) == want


# -- cookies over HTTPS -------------------------------------------------------------------------

def test_the_cookie_is_not_secure_by_default(server):
    assert "Secure" not in login(server["port"])["headers"].get("Set-Cookie")


@pytest.mark.parametrize("env", [
    {owner_auth.PUBLIC_ORIGIN_ENV: "https://mentis.example.ts.net"},
    {owner_auth.COOKIE_SECURE_ENV: "1"}])
def test_the_cookie_is_secure_when_https_is_configured(server, monkeypatch, env):
    for name, value in env.items():
        monkeypatch.setenv(name, value)
    port = server["port"]
    headers = {"Origin": "https://mentis.example.ts.net"} if owner_auth.PUBLIC_ORIGIN_ENV in env \
        else {}
    got = call(port, "POST", owner_auth.LOGIN_ROUTE, {"passphrase": PASSPHRASE}, headers)
    assert got["status"] == 200, got
    assert got["headers"].get("Set-Cookie").endswith("; Secure")
    out = call(port, "POST", owner_auth.LOGOUT_ROUTE, {}, {**headers, **cookie_of(got)})
    assert out["headers"].get("Set-Cookie").endswith("; Secure")


def test_a_forwarded_proto_header_does_not_make_the_cookie_secure(server):
    got = call(server["port"], "POST", owner_auth.LOGIN_ROUTE, {"passphrase": PASSPHRASE},
               {"X-Forwarded-Proto": "https", "Forwarded": "proto=https"})
    assert "Secure" not in got["headers"].get("Set-Cookie")


# -- exposure -----------------------------------------------------------------------------------

@pytest.mark.parametrize("raw, want", [
    ("https://Mentis.Example.ts.net/", "https://mentis.example.ts.net"),
    ("https://mentis.lan:8443", "https://mentis.lan:8443"),
    ("https://mentis.lan:443", "https://mentis.lan"),
    ("http://[::1]:8800", "http://[::1]:8800")])
def test_public_origins(monkeypatch, raw, want):
    monkeypatch.setenv(owner_auth.PUBLIC_ORIGIN_ENV, raw)
    assert owner_auth.public_origin() == want
    assert owner_auth.exposure("127.0.0.1") == f"{owner_auth.PUBLIC_ORIGIN_ENV}={want}"


@pytest.mark.parametrize("raw", ["mentis.lan", "ftp://x", "https://x/path", "https://u@x",
                                 "https://x?q=1", "https://x:99999"])
def test_what_is_not_a_public_origin_is_refused(monkeypatch, raw):
    monkeypatch.setenv(owner_auth.PUBLIC_ORIGIN_ENV, raw)
    with pytest.raises(owner_auth.RefusedExposure):
        owner_auth.exposure("127.0.0.1")


@pytest.mark.parametrize("host, exposed", [
    ("127.0.0.1", False), ("localhost", False), ("::1", False), ("[::1]", False),
    ("127.0.0.2", False), ("0.0.0.0", True), ("::", True), ("192.168.1.20", True),
    ("100.101.102.103", True), ("mentis.lan", True)])
def test_a_bind_address_off_loopback_is_exposure(monkeypatch, host, exposed):
    monkeypatch.delenv(owner_auth.PUBLIC_ORIGIN_ENV, raising=False)
    assert (owner_auth.exposure(host) is not None) is exposed


def test_the_public_origins_host_is_admitted_and_others_are_not(monkeypatch):
    monkeypatch.delenv("MENTIS_ALLOWED_HOSTS", raising=False)
    monkeypatch.delenv(owner_auth.PUBLIC_ORIGIN_ENV, raising=False)
    assert not _host_allowed("mentis.home.arpa")
    monkeypatch.setenv(owner_auth.PUBLIC_ORIGIN_ENV, "https://mentis.home.arpa")
    assert _host_allowed("mentis.home.arpa") and _host_allowed("mentis.home.arpa:443")
    assert not _host_allowed("evil.example")


def test_an_exposed_server_gates_every_api_read(exposed):
    port = exposed["port"]
    for path in ("/api/conversations", "/api/participants", "/fluid/api/posts",
                 "/api/pulse", owner_auth.SESSIONS_ROUTE, "/api/artifacts/x"):
        got = call(port, "GET", path)
        assert got["status"] == 401 and got["json"]["kind"] == "OwnerAuthRequired", path
    probe = call(port, "GET", "/api/server")
    assert probe["status"] == 200
    # without a session: which release, never where anything is or which Brain
    assert set(probe["json"]) == {"release", "code", "draining", "owner_session_required"}
    assert exposed["st"].path not in probe["raw"].decode()
    assert b"corpus" not in probe["raw"] and b"process" not in probe["raw"]
    info = call(port, "GET", owner_auth.SESSION_INFO_ROUTE)
    assert info["status"] == 200 and info["json"]["exposed"] is True
    assert call(port, "GET", owner_auth.LOGIN_PAGE, client=False)["status"] == 200
    mine = cookie_of(login(port))
    assert call(port, "GET", "/api/conversations", headers=mine)["status"] == 200
    full = call(port, "GET", "/api/server", headers=mine)["json"]
    assert "process" in full and "corpus_id" in full       # the owner still gets everything
    token = call(port, "POST", owner_auth.LOGIN_ROUTE,
                 {"passphrase": PASSPHRASE, "token": True})["json"]["token"]
    assert call(port, "GET", "/api/participants",
                headers={"Authorization": f"Bearer {token}"})["status"] == 200


def test_an_exposed_server_gives_a_hand_started_session_no_grant_without_the_owner(exposed):
    """A manual-session grant reads the Brain through /api/worker: on an exposed server it is
    the owner's to ask for (a bearer token), not any caller's."""
    port = exposed["port"]
    body = {"corpus": exposed["st"].path, "runtime": "claude"}
    got = call(port, "POST", "/api/worker/session", body)
    assert got["status"] == 401 and got["json"]["kind"] == "OwnerAuthRequired", got
    token = call(port, "POST", owner_auth.LOGIN_ROUTE,
                 {"passphrase": PASSPHRASE, "token": True})["json"]["token"]
    got = call(port, "POST", "/api/worker/session", body,
               {"Authorization": f"Bearer {token}"})
    assert got["status"] != 401, got
    assert call(port, "POST", "/api/worker/session/end", {"grant": "x"})["status"] != 401


def test_a_loopback_server_still_hands_out_session_grants_as_before(server):
    got = call(server["port"], "POST", "/api/worker/session",
               {"corpus": server["st"].path, "runtime": "claude"})
    assert got["status"] != 401, got


def test_a_hand_started_session_sends_the_owners_token_when_it_has_one(monkeypatch):
    from mentis import worker
    seen = {}

    class Answer:
        def __enter__(self):
            return self

        def __exit__(self, *a):
            return False

        def read(self):
            return b"{}"

    def fake(req, timeout):
        seen.update(req.headers)
        return Answer()

    monkeypatch.setattr("urllib.request.urlopen", fake)
    monkeypatch.setenv(owner_auth.TOKEN_ENV, "tok")
    worker._session_post("http://127.0.0.1:1", worker.SESSION_ROUTE, {})
    assert seen.get("Authorization") == "Bearer tok"
    seen.clear()
    monkeypatch.delenv(owner_auth.TOKEN_ENV)
    worker._session_post("http://127.0.0.1:1", worker.SESSION_ROUTE, {})
    assert "Authorization" not in seen


def test_a_loopback_server_still_answers_reads_without_a_session(server):
    assert call(server["port"], "GET", "/api/conversations")["status"] == 200


def test_an_exposed_server_ignores_trusted_local_switched_on_while_running(exposed):
    exposed["cred"].trust_local(owner_auth.TRUSTED_LOCAL_ACCEPTANCE)
    got = write(exposed["port"], {})
    assert got["status"] == 401 and got["json"]["kind"] == "OwnerAuthRequired"
    assert call(exposed["port"], "GET", "/api/conversations")["status"] == 401
    info = call(exposed["port"], "GET", owner_auth.SESSION_INFO_ROUTE)["json"]
    assert info["authenticated"] is False


def test_trusted_local_is_not_given_to_a_caller_the_front_says_is_remote(brain):
    brain["cred"].trust_local(owner_auth.TRUSTED_LOCAL_ACCEPTANCE)
    httpd = _start(brain)
    port = httpd.server_address[1]
    try:
        local = {"X-Mentis-Boot-Secret": SECRET, "X-Mentis-Peer": "127.0.0.1"}
        remote = {"X-Mentis-Boot-Secret": SECRET, "X-Mentis-Peer": "192.168.1.50"}
        forged = {"X-Mentis-Boot-Secret": "not-it", "X-Mentis-Peer": "192.168.1.50"}
        assert write(port, local)["status"] == 200
        assert write(port, {})["status"] == 200                # Windows today: unchanged
        assert write(port, forged)["status"] == 200            # a peer told without the secret
        got = write(port, remote)
        assert got["status"] == 401 and got["json"]["kind"] == "OwnerAuthRequired"
    finally:
        httpd.shutdown()
        httpd.server_close()


@pytest.mark.parametrize("host", ["0.0.0.0", "192.0.2.10"])
def test_serving_off_loopback_in_trusted_local_mode_refuses_to_start(tmp_path, host):
    cred_file = tmp_path / "c.owner-auth.json"
    owner_auth.Credential(cred_file).trust_local("test")
    env = {**os.environ, owner_auth.CREDENTIAL_ENV: str(cred_file)}
    env.pop(owner_auth.PUBLIC_ORIGIN_ENV, None)
    got = subprocess.run([sys.executable, "-m", "mentis.web", str(tmp_path / "nobrain"),
                          "--host", host, "--port", "1"], env=env, capture_output=True,
                         text=True, timeout=120)
    assert got.returncode == 3, got
    assert "trusted-local" in got.stderr and "reached over a network" in got.stderr


def test_a_public_origin_on_loopback_also_refuses_trusted_local(tmp_path):
    cred_file = tmp_path / "c.owner-auth.json"
    owner_auth.Credential(cred_file).trust_local("test")
    env = {**os.environ, owner_auth.CREDENTIAL_ENV: str(cred_file),
           owner_auth.PUBLIC_ORIGIN_ENV: "https://mentis.example.ts.net"}
    got = subprocess.run([sys.executable, "-m", "mentis.web", str(tmp_path / "nobrain"),
                          "--host", "127.0.0.1", "--port", "1"], env=env,
                         capture_output=True, text=True, timeout=120)
    assert got.returncode == 3 and "trusted-local" in got.stderr, got


def test_behind_a_front_on_a_network_address_python_refuses_trusted_local_too(tmp_path):
    """Behind the Rust front Python binds loopback, but `--answers-at` is the front's public
    address: off loopback, that is exposure as well."""
    cred_file = tmp_path / "c.owner-auth.json"
    owner_auth.Credential(cred_file).trust_local("test")
    env = {**os.environ, owner_auth.CREDENTIAL_ENV: str(cred_file)}
    env.pop(owner_auth.PUBLIC_ORIGIN_ENV, None)
    got = subprocess.run([sys.executable, "-m", "mentis.web", str(tmp_path / "nobrain"),
                          "--host", "127.0.0.1", "--port", "1",
                          "--answers-at", "http://192.0.2.10:8800"], env=env,
                         capture_output=True, text=True, timeout=120)
    assert got.returncode == 3 and "bound to 192.0.2.10" in got.stderr, got


# -- Origin ------------------------------------------------------------------------------------

def test_a_write_from_a_foreign_origin_is_refused(server):
    port = server["port"]
    mine = cookie_of(login(port))
    for origin in ("https://evil.example", "null", "http://evil.example:1"):
        got = write(port, {**mine, "Origin": origin})
        assert got["status"] == 403 and got["json"]["kind"] == "PermissionError", origin
    got = call(port, "POST", owner_auth.LOGIN_ROUTE, {"passphrase": PASSPHRASE},
               {"Origin": "https://evil.example"})
    assert got["status"] == 403                              # no login CSRF either
    assert write(port, {**mine, "Origin": f"http://127.0.0.1:{port}"})["status"] == 200
    assert write(port, {**mine, "Origin": "http://localhost:5190"})["status"] == 200
    assert write(port, mine)["status"] == 200               # a tool sends no Origin


def test_an_exposed_server_admits_only_its_own_origin(exposed, monkeypatch):
    monkeypatch.setenv(owner_auth.PUBLIC_ORIGIN_ENV, "https://mentis.example.ts.net")
    port = exposed["port"]
    mine = cookie_of(login(port))
    assert write(port, {**mine, "Origin": "http://localhost:5190"})["status"] == 403
    assert write(port, {**mine, "Origin": "https://other.example.ts.net"})["status"] == 403
    assert write(port, {**mine, "Origin": "https://mentis.example.ts.net"})["status"] == 200
    assert write(port, {**mine, "Origin": f"http://127.0.0.1:{port}"})["status"] == 200

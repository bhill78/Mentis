"""THE SERVER'S OWN SCHEDULED-ACTIVITY AUTHORITY (owner decision 2026-11-28).

"Scheduled Magnets and previously authorized background activities must not require an
authenticated browser session to remain operational ... A server-side activity must use its own
appropriately scoped authority and credentials rather than relying on a browser session ...
Explicit authority revocation must remain effective."

What is checked here, on a passphrase installation with no owner session at all:
  - the credential is the serving process's own, in memory, and opens the two private activation
    steps for a due collection by the recorded author -- and nothing else;
  - logging out and ending every session leave it working;
  - the owner's explicit revocation stops it, survives a passphrase change, and is restored only
    by the owner.
"""
from __future__ import annotations

import base64
import http.client
import json
import threading
from http.server import ThreadingHTTPServer

import pytest

from mentis import owner_auth
from mentis.magnet import activation as X
from mentis.magnet import due as D
from mentis.web import BOOT_SECRET_HEADER, _Handler

from tests.test_magnet_due_runner import MAGNET, Door, built, world  # noqa: F401 -- fixtures

SECRET = "front-s3cret"


def _serve_private(world):
    attrs = {"state": world.state, "boot_secret": SECRET}
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), type("H", (_Handler,), attrs))
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    world.servers.append(httpd)
    return httpd.server_address[1]


def _post(port, path, body: bytes, token=None):
    headers = {"Content-Type": "application/json", "Content-Length": str(len(body)),
               "X-Mentis-Client": "1", BOOT_SECRET_HEADER: SECRET}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
    try:
        conn.request("POST", path, body, headers)
        answer = conn.getresponse()
        return answer.status, json.loads(answer.read() or b"{}")
    finally:
        conn.close()


def _preflight(port, mid, public: dict, token):
    wire = json.dumps({"protocol": X.PROTOCOL, "magnet": mid,
                       "public_body_base64": base64.b64encode(
                           json.dumps(public).encode()).decode()}).encode()
    return _post(port, f"/private/magnets/{mid}/activate/preflight", wire, token)


def _cred(world):
    return owner_auth.for_brain(world.state.path)


def _due_op(world):
    found = D.due(world.state)
    assert found, "the Magnet is due"
    return found[0]["op"]


@pytest.fixture()
def due_world(world, tmp_path, monkeypatch):
    """A passphrase installation of THIS TEST'S OWN (never the suite's shared credential, whose
    session every other worker is using), with no owner session live."""
    monkeypatch.setenv(owner_auth.CREDENTIAL_ENV, str(tmp_path / "owner-auth.json"))
    _cred(world).set_passphrase(_suite_passphrase())
    assert _cred(world).configured() and not _cred(world).trusted_local()
    assert _cred(world).sessions() == []
    world.define(MAGNET)
    world.collected_by(MAGNET)
    yield world


def test_the_credential_is_made_in_memory_and_never_written(due_world):
    cred = _cred(due_world)
    token = cred.scheduled_token()
    assert token == cred.scheduled_token(), "one per process"
    assert token not in cred.path.read_text(encoding="utf-8")
    assert cred.check(token) is None, "it is not an owner session"
    assert cred.sessions() == [] or all(s["kind"] != owner_auth.SCHEDULED_ACTIVITY
                                        for s in cred.sessions())


def test_a_due_collection_passes_the_owner_gate_with_no_browser_session(due_world):
    port = _serve_private(due_world)
    token = _cred(due_world).scheduled_token()
    status, answer = _preflight(port, MAGNET, {"author": due_world.who, "op": _due_op(due_world)},
                                token)
    assert status == 200
    assert answer.get("state") == "ready", answer


def test_without_the_credential_the_private_step_is_still_refused_401(due_world):
    port = _serve_private(due_world)
    _, answer = _preflight(port, MAGNET, {"author": due_world.who, "op": _due_op(due_world)},
                           None)
    assert answer["state"] == "refused" and answer["status"] == 401, answer
    _, answer = _preflight(port, MAGNET, {"author": due_world.who, "op": _due_op(due_world)},
                           "sched-not-this-process")
    assert answer["state"] == "refused" and answer["status"] == 401, answer


@pytest.mark.parametrize("what", ["a press", "another Magnet's key", "another author"])
def test_the_credential_collects_a_due_slot_by_the_recorded_author_and_nothing_else(due_world,
                                                                                    what):
    port = _serve_private(due_world)
    token = _cred(due_world).scheduled_token()
    body = {"author": due_world.who, "op": _due_op(due_world)}
    if what == "a press":
        body["op"] = "collect-now"
    elif what == "another Magnet's key":
        body["op"] = D.op_for("mag-0000000000000000", "every3600s@1")
    else:
        others = [p["id"] for p in due_world.corpus.entries_of_kind("participant")
                  if p["id"] != due_world.who]
        if not others:
            pytest.skip("the fixture has one Participant")
        body["author"] = others[0]
    _, answer = _preflight(port, MAGNET, body, token)
    assert answer["state"] == "refused" and answer["status"] == 403, answer
    assert answer["body"]["kind"] == "ScheduledActivityScope"


def test_the_credential_opens_no_other_door(due_world):
    port = _serve_private(due_world)
    token = _cred(due_world).scheduled_token()
    status, answer = _post(port, "/api/owner/sessions/revoke", b'{"id": "0000000000000000"}',
                           token)
    assert status == 401, answer
    status, _ = _post(port, "/fluid/api/magnets/" + MAGNET + "/activate",
                      json.dumps({"author": due_world.who, "op": _due_op(due_world)}).encode(),
                      token)
    assert status == 401, "the public door is a client's and still asks for an owner session"


def test_logging_out_and_ending_every_session_leave_scheduled_activity_working(due_world):
    cred = _cred(due_world)
    port = _serve_private(due_world)
    token = cred.scheduled_token()
    session, _ = cred.login(_suite_passphrase(), kind="bearer", label="browser", device="test")
    assert cred.revoke(session)
    cred.revoke_all()
    _, answer = _preflight(port, MAGNET, {"author": due_world.who, "op": _due_op(due_world)},
                           token)
    assert answer.get("state") == "ready", answer


def test_explicit_revocation_stops_it_at_the_door_and_in_the_pass(due_world):
    cred = _cred(due_world)
    port = _serve_private(due_world)
    token = cred.scheduled_token()
    cred.set_scheduled(False, "owner said stop")
    _, answer = _preflight(port, MAGNET, {"author": due_world.who, "op": _due_op(due_world)},
                           token)
    assert answer["state"] == "refused" and answer["status"] == 401, answer
    door = Door()
    out = D.one_pass(due_world.state, activate=door, acquire=False)
    assert door.asked == [], "nothing is asked once the owner revoked it"
    assert out["revoked"] and out["collected"] == []
    assert "revoked" in out["not_collected"][0]["why"]


def test_a_revocation_survives_a_new_passphrase_and_only_the_owner_restores_it(due_world):
    cred = _cred(due_world)
    cred.set_scheduled(False, "owner said stop")
    cred.set_passphrase(_suite_passphrase())
    assert cred.scheduled_state()["allowed"] is False
    assert cred.scheduled_session(cred.scheduled_token()) is None
    cred.set_scheduled(True, "owner allowed it again")
    assert cred.scheduled_session(cred.scheduled_token())["kind"] == owner_auth.SCHEDULED_ACTIVITY


def test_the_console_says_revokes_and_restores(due_world, capsys):
    path = str(_cred(due_world).path)
    assert owner_auth.main(["scheduled", "status", "--file", path]) == 0
    assert json.loads(capsys.readouterr().out)["scheduled_activity"]["allowed"] is True
    assert owner_auth.main(["scheduled", "revoke", "--why", "away", "--file", path]) == 0
    said = json.loads(capsys.readouterr().out)["scheduled_activity"]
    assert said["allowed"] is False and said["why"] == "away"
    assert owner_auth.main(["scheduled", "allow", "--file", path]) == 0
    assert json.loads(capsys.readouterr().out)["scheduled_activity"]["allowed"] is True


def test_the_runner_presents_the_credential_and_nothing_a_browser_holds(due_world, monkeypatch):
    sent = {}

    class Conn:
        def __init__(self, host, port, timeout):
            pass

        def request(self, method, path, raw, headers):
            sent.update(headers)

        def getresponse(self):
            class A:
                status = 201

                def read(self, n):
                    return b'{"post": "ent-aaaaaaaaaaaa"}'
            return A()

        def close(self):
            pass

    monkeypatch.setattr(D.http.client, "HTTPConnection", Conn)
    due_world.state.answers_at = "http://127.0.0.1:9"
    D.front_door(due_world.state)(MAGNET, {"author": due_world.who, "op": "x"})
    assert sent["Authorization"] == f"Bearer {_cred(due_world).scheduled_token()}"
    assert "Cookie" not in sent and BOOT_SECRET_HEADER not in sent


def _suite_passphrase():
    from tests.conftest import OWNER_PASSPHRASE
    return OWNER_PASSPHRASE


@pytest.mark.parametrize("sid", ["é" * 16, "zzzzzzzzzzzzzzzz", "0" * 15])
def test_a_session_id_that_is_not_a_whole_hex_id_ends_nothing_and_raises_nothing(tmp_path, sid):
    """Review note (server readiness): a non-ASCII id reached `compare_digest` and answered 500."""
    cred = owner_auth.Credential(tmp_path / "owner-auth.json")
    cred.set_passphrase("a-passphrase-long-enough")
    cred.issue(kind="bearer", label="x", ttl_s=60)
    assert cred.revoke_id(sid) is False
    assert len(cred.sessions()) == 1


def test_revocation_fails_closed_without_a_readable_credential(due_world):
    """Review finding 1: a missing or damaged credential file is not "allowed"."""
    cred = _cred(due_world)
    token = cred.scheduled_token()
    cred.path.write_text("{not json", encoding="utf-8")
    assert cred.scheduled_state()["allowed"] is False
    assert cred.scheduled_session(token) is None
    door = Door()
    out = D.one_pass(due_world.state, activate=door, acquire=False)
    assert door.asked == [] and out["revoked"]
    cred.path.unlink()
    assert cred.scheduled_session(token) is None

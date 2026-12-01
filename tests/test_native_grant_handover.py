"""A native run's grant handed to Python for the one call it comes with (Rust-first M3).

A run the Rust front dispatched holds its grant in the front alone. An operation Python still
answers is forwarded with the grant beside the boot secret (`web.NATIVE_GRANT_HEADER`); Python
admits the call under exactly that grant, and nothing else: not without the secret, not for
another token, not beyond what it grants, and not once the front has stopped saying it. The front
side (what it says, and that it takes out a caller's own) is `tests/native_grant_handover.rs`.
"""
from __future__ import annotations

import hashlib
import http.client
import json
import threading
from http.server import ThreadingHTTPServer

import pytest

from mentis import owner_auth
from mentis.web import BOOT_SECRET_HEADER, NATIVE_GRANT_HEADER, _Handler, _State, fixture
from mentis.worker import CAPABILITY_HEADER

SECRET = "boot-secret-of-this-test"
TOKEN = "a-native-run-s-own-token"


@pytest.fixture
def server(tmp_path, monkeypatch):
    monkeypatch.setenv(owner_auth.CREDENTIAL_ENV, str(tmp_path / "own.owner-auth.json"))
    fixture.build(str(tmp_path / "brain"))
    st = _State(str(tmp_path / "brain"))
    handler = type("H", (_Handler,), {"state": st, "boot_secret": SECRET})
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    cv = st.cv
    owner = cv.create_participant("@HandOwner", about="the owner of this test")
    agent = cv.create_participant("@HandAgent")
    conversation = cv.open_conversation("Hand-over", attributed_to=owner)
    for one in (owner, agent):
        cv.join(one, conversation, attributed_to=owner)
    turn = cv.say(conversation, owner, [{"type": "text", "text": "@HandAgent look around"}],
                  addressed_to=[agent])
    request = cv.expect(turn, of=agent, kind="result", by=owner)
    grant = {"instance": "exe-handed", "scope": "worker", "operations": [],
             "expectation": request, "run": None, "conversation": conversation,
             "participant": agent, "runtime": "claude", "persona": None, "host": None,
             "delivered": []}
    yield {"port": httpd.server_address[1], "st": st, "grant": grant}
    httpd.shutdown()
    httpd.server_close()
    st.agents.close()
    st.corpus.close()


def handed(grant, token=TOKEN):
    return json.dumps({"key": hashlib.sha256(token.encode()).hexdigest(), "grant": grant})


def ask(server, op="orient", *, token=TOKEN, secret=SECRET, said=None, args=None,
        path="/api/worker"):
    headers = {"Content-Type": "application/json", CAPABILITY_HEADER: token}
    if secret is not None:
        headers[BOOT_SECRET_HEADER] = secret
    if said is not None:
        headers[NATIVE_GRANT_HEADER] = said
    conn = http.client.HTTPConnection("127.0.0.1", server["port"], timeout=30)
    body = {"corpus": server["st"].path, "op": op, "args": args or {}}
    conn.request("POST", path, body=json.dumps(body).encode(), headers=headers)
    answered = conn.getresponse()
    out = answered.status, json.loads(answered.read())
    conn.close()
    return out


def test_a_handed_grant_admits_the_call_with_exactly_its_authority(server):
    from mentis.worker import permitted
    status, body = ask(server, said=handed(server["grant"]))
    assert status == 200, body
    assert sorted(body["you_may"]) == sorted(permitted("worker", []))
    # What Python answers a run it granted the same: the same authority.
    st = server["st"]
    own = st.agents.authority
    own.authorise_for("exe-own", {k: v for k, v in server["grant"].items()
                                  if k not in ("instance", "host")})
    token = own._grant("exe-own", st.path)
    status, same = ask(server, token=token, secret=None)
    assert status == 200, same
    assert same["you_may"] == body["you_may"]


@pytest.mark.parametrize("secret", [None, "", "not-the-boot-secret"])
def test_without_the_front_s_secret_a_handed_grant_is_nothing(server, secret):
    status, body = ask(server, secret=secret, said=handed(server["grant"]))
    assert status == 403 and "live worker grant" in body["error"], body


def test_a_grant_handed_for_another_token_is_nothing(server):
    status, body = ask(server, said=handed(server["grant"], token="some-other-token"))
    assert status == 403 and "live worker grant" in body["error"], body


@pytest.mark.parametrize("spoil", [
    lambda g: {**g, "corpus": "elsewhere"},
    lambda g: {k: v for k, v in g.items() if k != "scope"},
    lambda g: {**g, "scope": ""},
    lambda g: {**g, "operations": "coordinate"},
    lambda g: {**g, "instance": None},
    lambda g: {**g, "participant": None},
    lambda g: {**g, "expectation": None},
    lambda g: {**g, "expectation": ""},
    lambda g: {**g, "scope": "manual-session"},
    lambda g: {**g, "scope": "transient-read"},
    lambda g: {**g, "delivered": [1]},
    lambda g: [g],
])
def test_what_is_not_exactly_a_grant_is_nothing(server, spoil):
    status, body = ask(server, said=handed(spoil(server["grant"])))
    assert status == 403 and "live worker grant" in body["error"], body


@pytest.mark.parametrize("said", ["not json", "[]", "{}"])
def test_a_header_that_says_nothing_is_nothing(server, said):
    status, body = ask(server, said=said)
    assert status == 403, body


def test_a_handed_grant_is_never_wider_than_it_says(server):
    from mentis.worker import AUTHORITY, permitted
    outside = sorted(set(AUTHORITY) - set(permitted("worker", [])))[0]
    status, body = ask(server, outside, said=handed(server["grant"]))
    assert status == 403 and "not admissible" in body["error"], body
    # The owner's word as it stands now still binds it (`_authority_now`): a grant claiming
    # operations the record does not hold for its request is held to the record's.
    wider = {**server["grant"], "scope": "organising", "operations": list(AUTHORITY)}
    status, body = ask(server, outside, said=handed(wider))
    assert status == 403 and "not admissible" in body["error"], body


def test_a_handed_grant_is_held_for_its_call_alone(server):
    st = server["st"]
    assert ask(server, said=handed(server["grant"]))[0] == 200
    assert st.agents.authority.grant_for(TOKEN, st.path) is None
    status, body = ask(server)
    assert status == 403 and "live worker grant" in body["error"], body


def test_it_opens_no_other_route(server):
    status, body = ask(server, said=handed(server["grant"]), path="/api/conversations")
    assert status == 403, body


# -- a hand-started session's grant, held by the front alone (M3, session_grant) ---------------

def session_grant(server):
    from mentis.worker import AUTHORITY
    agent = server["grant"]["participant"]
    return {"instance": "6f1c1d0e-0000-4000-8000-00000000a11d", "scope": "manual-session",
            "operations": list(AUTHORITY), "expectation": None, "run": None,
            "conversation": None, "participant": agent, "runtime": "claude",
            "persona": None, "host": "devbox", "delivered": []}


def test_a_handed_session_grant_admits_exactly_a_session_s_authority(server):
    from mentis.worker import SESSION_SCOPE, permitted
    status, body = ask(server, said=handed(session_grant(server)))
    assert status == 200, body
    assert sorted(body["you_may"] + body["you_may_only_under_a_request"]) == sorted(
        permitted(SESSION_SCOPE))
    # What Python answers a session it granted itself: the same authority.
    st = server["st"]
    token, _ = st.agents.authority.grant_session(
        st.path, runtime="claude", participant=server["grant"]["participant"], host="devbox")
    status, same = ask(server, token=token, secret=None)
    assert status == 200, same
    assert (same["you_may"], same["you_may_only_under_a_request"]) == (
        body["you_may"], body["you_may_only_under_a_request"])
    # And it is held for its call alone.
    assert st.agents.authority.grant_for(TOKEN, st.path) is None


@pytest.mark.parametrize("spoil", [
    lambda g: {**g, "expectation": "opr-somebody-s-request"},
    lambda g: {**g, "conversation": "ent-a-conversation"},
    lambda g: {**g, "run": "opr-a-run"},
    lambda g: {**g, "persona": "ent-a-persona"},
    lambda g: {**g, "operations": None},
    lambda g: {**g, "operations": ["coordinate"]},
    lambda g: {**g, "operations": g["operations"] + ["delegate"]},
    lambda g: {**g, "delivered": ["ent-told"]},
    lambda g: {**g, "instance": None},
    lambda g: {**g, "participant": None},
    lambda g: {**g, "runtime": None},
])
def test_what_is_not_exactly_a_session_grant_is_nothing(server, spoil):
    status, body = ask(server, said=handed(spoil(session_grant(server))))
    assert status == 403 and "live worker grant" in body["error"], body


def session_route(server, body, *, said=None, secret=SECRET):
    from mentis.web import SESSIONS_HELD_HEADER
    headers = {"Content-Type": "application/json", "X-Mentis-Client": "1"}
    if secret is not None:
        headers[BOOT_SECRET_HEADER] = secret
    if said is not None:
        headers[SESSIONS_HELD_HEADER] = said
    conn = http.client.HTTPConnection("127.0.0.1", server["port"], timeout=30)
    conn.request("POST", "/api/worker/session", body=json.dumps(body).encode(),
                 headers=headers)
    answered = conn.getresponse()
    out = answered.status, json.loads(answered.read())
    conn.close()
    return out


@pytest.fixture
def lost_session(server):
    """A session this record shows started and not ended, whose grant Python's table does not
    hold: as one the front issued, which Python never held. Asked by its Participant's name, so
    the front forwards its renewal to Python (`session_grant::asked`)."""
    st = server["st"]
    status, started = session_route(server, {"runtime": "claude", "host": "devbox"})
    assert status == 200, started
    assert st.agents.authority.end_session(started["grant"], st.path) is not None
    return {"runtime": "claude", "host": "devbox", "participant": started["participant"],
            "continues": started["execution"]}


def test_a_session_the_front_holds_is_not_granted_again(server, lost_session):
    for said in (json.dumps([lost_session["continues"], "another"]), "true"):
        status, body = session_route(server, lost_session, said=said)
        assert status == 403 and "no live grant" in body["error"], body


@pytest.mark.parametrize("secret,said", [
    (None, None),                     # the front says nothing: Python's own table decides
    ("not-the-boot-secret", "true"),  # not the front's word
    (SECRET, '["another-execution"]'),
    (SECRET, '"true"'),
    (SECRET, "not json"),
])
def test_only_the_front_s_word_for_this_session_holds_it(server, lost_session, secret, said):
    status, body = session_route(server, lost_session, said=said, secret=secret)
    assert status == 200, body
    assert body["execution"] == lost_session["continues"]


def test_the_front_s_word_is_for_its_call_alone():
    from mentis.authority import Authority, front_holds
    from mentis.worker import SESSION_SCOPE
    authority = Authority()
    with front_holds(frozenset({"exe-front"})):
        assert authority.session_held("exe-front", "/b")
        assert not authority.session_held("exe-other", "/b")
    with front_holds(True):
        assert authority.session_held("exe-other", "/b")
    assert not authority.session_held("exe-front", "/b")
    token, execution = authority.grant_session("/b", runtime="claude", participant="ent-p")
    assert authority.session_held(execution, "/b")
    assert authority.grant_for(token, "/b")["scope"] == SESSION_SCOPE

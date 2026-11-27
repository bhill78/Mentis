"""ONE SERVER, ONE BRAIN, TWO CLIENTS (server-readiness, shared-Brain workstream).

Two independent owner clients -- each with its own login and its own cookie jar, as two
browsers or devices would be -- against one server over one Brain:

  * each holds its own session; ending one leaves the other working;
  * a Conversation one opens, and the posts each writes, are read by the other;
  * the other hears where the record moved through `/api/pulse?since=` (what Fluid and
    Quiet Chat poll), without reloading anything;
  * two edits of the same item made at the same moment do not fork its line: exactly one
    becomes the next version and the other is refused, naming the version that is current
    (`versions._refuse_if_moved`). The same holds for an edit racing a deletion.

Requests are made with `http.client` per client (not the suite's urllib opener, which
would add the suite's own bearer session), so each client sends only its own cookie.
"""
from __future__ import annotations

import http.client
import json
import threading
from http.server import ThreadingHTTPServer

import pytest

from mentis import owner_auth
from mentis.web import _Handler, _State, fixture

PASSPHRASE = "a fixture passphrase for two clients"


@pytest.fixture
def server(tmp_path, monkeypatch):
    monkeypatch.setenv(owner_auth.CREDENTIAL_ENV, str(tmp_path / "own.owner-auth.json"))
    built = fixture.build(str(tmp_path / "brain"))
    st = _State(str(tmp_path / "brain"))
    handler = type("H", (_Handler,), {"state": st})
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    owner_auth.for_brain(st.path).set_passphrase(PASSPHRASE)
    yield {"port": httpd.server_address[1], "st": st, "me": built["who"]["@brian"]}
    httpd.shutdown()
    httpd.server_close()
    st.agents.close()
    st.corpus.close()


class Client:
    """One device: its own connection per call and its own cookie, nothing shared."""

    def __init__(self, port):
        self.port, self.cookie = port, None

    def call(self, method, path, body=None):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=30)
        h = {"X-Mentis-Client": "1"}
        if self.cookie:
            h["Cookie"] = self.cookie
        data = None
        if body is not None:
            data = json.dumps(body).encode()
            h["Content-Type"] = "application/json"
        conn.request(method, path, body=data, headers=h)
        r = conn.getresponse()
        raw, sc = r.read(), r.headers.get("Set-Cookie")
        conn.close()
        if sc and sc.startswith(owner_auth.COOKIE_PREFIX):
            self.cookie = sc.split(";", 1)[0]
        return r.status, (json.loads(raw) if raw else None)

    def login(self):
        status, got = self.call("POST", owner_auth.LOGIN_ROUTE, {"passphrase": PASSPHRASE})
        assert status == 200, got
        return self


def _turn_texts(client, cid):
    status, conv = client.call("GET", f"/api/conversations/{cid}")
    assert status == 200, conv
    return [(t["id"], t["parts"][0]["text"]) for t in conv["turns"]]


def test_two_clients_share_one_conversation_and_hear_each_other(server):
    a, b = Client(server["port"]).login(), Client(server["port"]).login()
    assert a.cookie != b.cookie, "two logins are two sessions"
    me = server["me"]

    status, tok = b.call("GET", "/api/pulse")
    assert status == 200
    status, opened = a.call("POST", "/fluid/api/conversations",
                            {"author": me, "name": "two clients", "op": "two-clients-open"})
    assert status == 201, opened
    cid = opened["conversation"]

    # B hears that this Conversation moved, by the token it last saw, and can read it
    status, moved = b.call("GET", "/api/pulse?since=" + tok["token"].split("/")[0])
    assert status == 200 and cid in moved["moved"]["conversations"], moved
    status, conv = b.call("GET", f"/api/conversations/{cid}")
    assert status == 200 and conv["name"] == "two clients"

    status, pa = a.call("POST", "/fluid/api/posts", {"author": me, "conversation": cid,
                                                     "text": "from A", "action": "record-only",
                                                     "op": "two-clients-a"})
    assert status == 200 and pa["replayed"] is False, pa
    status, again = b.call("GET", "/api/pulse?since=" + moved["token"].split("/")[0])
    assert cid in again["moved"]["conversations"]
    status, pb = b.call("POST", "/fluid/api/posts", {"author": me, "conversation": cid,
                                                     "text": "from B", "action": "record-only",
                                                     "op": "two-clients-b"})
    assert status == 200, pb
    assert [t for _, t in _turn_texts(a, cid)] == ["from A", "from B"]
    assert _turn_texts(a, cid) == _turn_texts(b, cid)

    # The same write sent again by the other client with the same key is one write.
    status, replay = b.call("POST", "/fluid/api/posts", {"author": me, "conversation": cid,
                                                         "text": "from A", "action": "record-only",
                                                         "op": "two-clients-a"})
    assert replay.get("replayed") is True or "error" in replay, replay
    assert len(_turn_texts(a, cid)) == 2, "a replayed key never adds a post"

    # Ending A's session leaves B's: one device logging out is not every device.
    status, out = a.call("POST", owner_auth.LOGOUT_ROUTE, {})
    assert status == 200, out
    status, refused = a.call("POST", "/fluid/api/posts", {"author": me, "conversation": cid,
                                                          "text": "after logout", "action": "record-only"})
    assert status == 401 and refused["kind"] == "OwnerAuthRequired"
    status, still = b.call("POST", "/fluid/api/posts", {"author": me, "conversation": cid,
                                                        "text": "B still here", "action": "record-only"})
    assert status == 200, still
    assert [t for _, t in _turn_texts(b, cid)] == ["from A", "from B", "B still here"]


def test_two_clients_editing_the_same_post_do_not_fork_it_over_http(server):
    a, b = Client(server["port"]).login(), Client(server["port"]).login()
    me = server["me"]
    _, opened = a.call("POST", "/fluid/api/conversations", {"author": me, "name": "edits"})
    cid = opened["conversation"]
    _, posted = a.call("POST", "/fluid/api/posts", {"author": me, "conversation": cid,
                                                    "text": "first words", "action": "record-only"})
    tid = posted["post"]
    answers = {}
    go = threading.Barrier(2)

    def edit(name, client):
        go.wait()
        answers[name] = client.call("POST", f"/fluid/api/posts/{tid}/edit",
                                    {"attributed_to": me, "text": f"edited by {name}"})

    threads = [threading.Thread(target=edit, args=(n, c)) for n, c in (("A", a), ("B", b))]
    [t.start() for t in threads]
    [t.join(30) for t in threads]
    won = [n for n, (s, _) in answers.items() if s == 200]
    assert won, answers
    _assert_one_line(server["st"].corpus, tid)
    current = dict(_turn_texts(b, cid))[tid]
    if len(won) == 1:
        lost = ({"A", "B"} - set(won)).pop()
        assert current == f"edited by {won[0]}"
        assert answers[lost][1]["code"] == "version-moved", answers[lost]
    else:
        # The two arrived one after the other: both are versions, in order, and the line is one.
        assert current in ("edited by A", "edited by B")


def _assert_one_line(corpus, root):
    """Every version of `root` is superseded by at most one later entry: no fork."""
    from mentis.conversation import versions
    sup = versions.supersedes_relation(corpus)
    seen, frontier = set(), [root]
    while frontier:
        cur = frontier.pop()
        later = corpus.links(relation=sup, to=cur)
        assert len(later) <= 1, f"{cur} has {len(later)} successors: the line forked"
        for link in later:
            nxt = link["link"]["from"]
            if nxt and nxt not in seen:
                seen.add(nxt)
                frontier.append(nxt)


# -- the race itself, made deterministic -----------------------------------------------------------

@pytest.fixture
def world(tmp_path):
    from mentis import api
    built = fixture.build(str(tmp_path / "brain"))
    corpus = api.open_corpus(str(tmp_path / "brain"), access="write")
    brain = api.brain(corpus)
    cv = brain.conversations
    me = built["who"]["@brian"]
    cid = cv.open_conversation("race", about="", attributed_to=me)
    tid = cv.say(cid, me, [{"type": "text", "text": "first words"}])
    yield {"cv": cv, "corpus": corpus, "me": me, "tid": tid}
    corpus.close()


def _both_past_their_checks(monkeypatch, corpus):
    """Hold each thread at its first transaction until both have made every check that
    precedes it: exactly the interleaving two simultaneous requests can have."""
    barrier = threading.Barrier(2, timeout=20)
    real = corpus.atomic
    mine = threading.local()

    def atomic():
        if not getattr(mine, "waited", False):
            mine.waited = True
            barrier.wait()
        return real()
    monkeypatch.setattr(corpus, "atomic", atomic)


def _race(*calls):
    out = [None] * len(calls)

    def run(i, fn):
        try:
            out[i] = ("ok", fn())
        except Exception as exc:                                         # noqa: BLE001
            out[i] = ("refused", exc)
    threads = [threading.Thread(target=run, args=(i, fn)) for i, fn in enumerate(calls)]
    [t.start() for t in threads]
    [t.join(30) for t in threads]
    return out


def test_simultaneous_edits_of_one_turn_leave_one_version_and_refuse_the_other(world, monkeypatch):
    from mentis.conversation import versions
    cv, corpus, me, tid = world["cv"], world["corpus"], world["me"], world["tid"]
    _both_past_their_checks(monkeypatch, corpus)
    got = _race(lambda: versions.edit(cv, tid, by=me, text="edited by A"),
                lambda: versions.edit(cv, tid, by=me, text="edited by B"))
    kinds = sorted(k for k, _ in got)
    assert kinds == ["ok", "refused"], got
    refused = next(v for k, v in got if k == "refused")
    won = next(v for k, v in got if k == "ok")
    assert isinstance(refused, versions.Refused)
    assert refused.refusal["code"] == "version-moved"
    assert refused.refusal["current"] == won["version"]
    _assert_one_line(corpus, tid)
    line = versions.lineage(corpus, tid)
    assert [v["id"] for v in line["versions"]] == [tid, won["version"]]


def test_an_edit_racing_a_delete_never_edits_a_deleted_turn(world, monkeypatch):
    from mentis.conversation import versions
    cv, corpus, me, tid = world["cv"], world["corpus"], world["me"], world["tid"]
    _both_past_their_checks(monkeypatch, corpus)
    got = _race(lambda: versions.edit(cv, tid, by=me, text="edited"),
                lambda: versions.delete(cv, tid, by=me, because="gone"))
    assert sorted(k for k, _ in got) == ["ok", "refused"], got
    _assert_one_line(corpus, tid)
    refused = next(v for k, v in got if k == "refused")
    assert refused.refusal["code"] == "version-moved"

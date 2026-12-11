"""WS-I: independent contribution, session identity, explainable refusals, durable
reporting (`docs/modernization/CONTRACT.md`).

Against a real HTTP server and, for the outbox, the real MCP server started as
the machine-wide registration starts it -- with its outbox in the test's own
temp folder, never `%LOCALAPPDATA%`.
"""

from __future__ import annotations

import json
import threading
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from mentis import web
from mentis.outbox import Outbox, pending_all
from mentis.session_identity import default_alias
from mentis.worker import CAPABILITY_HEADER, SESSION_ROUTE
from tests.test_manual_session import _mcp, _post, _text, world  # noqa: F401


def _start(world, runtime="codex", **extra):
    st, url = world["st"], world["url"]
    status, grant = _post(url + SESSION_ROUTE,
                          {"corpus": st.path, "runtime": runtime, **extra},
                          {"X-Mentis-Client": "1"})
    assert status == 200, grant

    def op(op_name, **args):
        return _post(url + "/api/worker",
                     {"corpus": st.path, "op": op_name, "args": args},
                     {CAPABILITY_HEADER: grant["grant"]})
    return grant, op


def _acts(cv, act):
    return [a for a in cv.corpus.operational(act=act)]


# -- identity -----------------------------------------------------------------

def test_one_participant_per_runtime_and_host(world):
    cv = world["st"].cv
    a1, _ = _start(world, "claude", host="ALPHA")
    a2, _ = _start(world, "claude", host="ALPHA")
    b, _ = _start(world, "claude", host="BETA")
    c, _ = _start(world, "codex", host="ALPHA")
    assert a1["participant"] == a2["participant"]
    assert a1["execution"] != a2["execution"]          # each session its own run
    assert len({a1["participant"], b["participant"], c["participant"]}) == 3
    assert a1["alias"] == "@Claude-CLI-ALPHA" and b["alias"] == "@Claude-CLI-BETA"
    assert c["alias"] == "@Codex-CLI-ALPHA" and a1["host"] == "ALPHA"
    about = cv.corpus.read([a1["participant"]])[0]["body"]["about"]
    assert "independently launched CLI agent" in about
    started = [a for a in _acts(cv, "manual-session-started")
               if a["execution"] == b["execution"]]
    assert started[0]["detail"]["host_claimed"] == "BETA"


def test_a_named_participant_and_never_the_owner(world):
    named, _ = _start(world, "claude", host="ALPHA", participant="Cleanup-Agent")
    assert named["alias"] == "@Cleanup-Agent"
    again, _ = _start(world, "claude", host="BETA",
                      participant=named["participant"])
    assert again["participant"] == named["participant"]
    # ANOTHER RUNTIME IS ANOTHER AUTHOR (D2; release review A-1): a codex
    # session may not act as the claude agent, before any dispatched run too.
    status, said = _post(world["url"] + SESSION_ROUTE,
                         {"corpus": world["st"].path, "runtime": "codex",
                          "participant": named["participant"]},
                         {"X-Mentis-Client": "1"})
    assert status == 403 and "codex session may not act as it" in said["error"], said
    st, url = world["st"], world["url"]
    for who in (world["owner"], "@brian"):
        status, said = _post(url + SESSION_ROUTE,
                             {"corpus": st.path, "runtime": "claude",
                              "participant": who}, {"X-Mentis-Client": "1"})
        assert status >= 400 and "owner" in said["error"], said


def test_a_session_cannot_bind_as_an_existing_agent(world):
    """Review finding (HIGH): a session named an existing agent (@Caretaker)
    and wrote, withdrew and released as it. Only a CLI session participant
    may be bound, or a new name."""
    st, url, cv = world["st"], world["url"], world["st"].cv
    caretaker = cv.resolve_participant("@Caretaker")
    before = len(cv.corpus.operational(actor=caretaker))
    for who in ("@Caretaker", "Caretaker", "@caretaker", caretaker, "@Nadia"):
        status, said = _post(url + SESSION_ROUTE,
                             {"corpus": st.path, "runtime": "claude",
                              "participant": who}, {"X-Mentis-Client": "1"})
        assert status == 403, (who, said)
        assert said["refusal"]["boundary"] == "ownership"
        assert said["refusal"]["who"] == "the owner"
        assert any("without --participant" in r
                   for r in said["refusal"]["recovery"])
    assert len(cv.corpus.operational(actor=caretaker)) == before


def test_a_session_participant_run_on_its_own_runtime_stays_bindable(world):
    """D2: a run Mentis dispatched as a CLI Participant on its own runtime is
    the same author; its next session is still it. A run on another runtime
    is somebody else speaking as it, and refuses it."""
    st, url, cv = world["st"], world["url"], world["st"].cv
    first, _ = _start(world, "claude", host="ALPHA", participant="Helper-CLI")
    run = "11111111-2222-3333-4444-555555555555"
    cv.record_act(actor=first["participant"], act="execution-started",
                  execution=run, runtime="claude")
    cv.record_act(actor=first["participant"], act="turn-said",
                  execution=run, runtime="claude")
    status, said = _post(url + SESSION_ROUTE,
                         {"corpus": st.path, "runtime": "claude",
                          "participant": "Helper-CLI"}, {"X-Mentis-Client": "1"})
    assert status == 200 and said["participant"] == first["participant"], said
    # ... but not by a session of another runtime, once Mentis runs it.
    status, said = _post(url + SESSION_ROUTE,
                         {"corpus": st.path, "runtime": "codex",
                          "participant": "Helper-CLI"}, {"X-Mentis-Client": "1"})
    assert status == 403 and said["refusal"]["boundary"] == "ownership", said
    cv.record_act(actor=first["participant"], act="execution-started",
                  execution="22222222-2222-3333-4444-555555555555",
                  runtime="codex")
    status, said = _post(url + SESSION_ROUTE,
                         {"corpus": st.path, "runtime": "claude",
                          "participant": "Helper-CLI"}, {"X-Mentis-Client": "1"})
    assert status == 403 and said["refusal"]["boundary"] == "ownership", said
    assert "codex" in said["refusal"]["why"]


def test_the_host_is_recorded_as_claimed(world):
    cv = world["st"].cv
    grant, op = _start(world, "claude", host="ANYWHERE")
    _, opened = op("open_conversation", name="Claimed")
    acts = cv.history(execution=grant["execution"])
    assert acts and all((a.get("detail") or {}).get("host_claimed") == "ANYWHERE"
                        and "host" not in (a.get("detail") or {}) for a in acts)


def test_every_act_records_the_host(world):
    cv = world["st"].cv
    grant, op = _start(world, "claude", host="GAMMA")
    status, opened = op("open_conversation", name="Hosted")
    assert status == 200, opened
    for a in cv.history(execution=grant["execution"]):
        assert a["actor"] == grant["participant"]
        assert (a.get("detail") or {}).get("host_claimed") == "GAMMA", a


# -- authorized_by ------------------------------------------------------------

def test_authorized_by_is_stored_apart_from_the_actor(world):
    cv = world["st"].cv
    grant, op = _start(world, "claude", host="ALPHA")
    _, opened = op("open_conversation", name="Cleanup")
    said = {"source": "owner-in-chat", "note": "clean up the temp folders"}
    status, request = op("record_request", conversation=opened["conversation"],
                         text="Clean the temp folders", authorized_by=said)
    assert status == 200, request
    exp = cv._act(request["expectation"])
    assert exp["actor"] == grant["participant"]
    assert exp["detail"]["authorized_by"] == {**said, "request": None}
    words = cv.corpus.read([request["turn"]])[0]["body"]["parts"][0]["text"]
    assert ("Authorized by the owner in chat (clean up the temp folders); "
            f"executed by {grant['alias']}.") in words
    # Every act of that call carries it too, beside the host.
    recorded = cv._act(request["recorded"])
    assert recorded["detail"]["authorized_by"]["source"] == "owner-in-chat"
    assert recorded["detail"]["host_claimed"] == "ALPHA"
    # And any other write: a ladder record under the request defaults to it.
    status, got = op("record_material", kind="note", body={"text": "n"},
                     authorized_by={"source": "request",
                                    "request": request["expectation"]})
    assert status == 200, got
    act = cv._act(got["act"])
    assert act["detail"]["authorized_by"] == {
        "source": "request", "note": "", "request": request["expectation"]}


def test_a_malformed_authorization_is_a_validation_refusal(world):
    _, op = _start(world)
    status, said = op("record_material", kind="note", body={"text": "n"},
                      authorized_by={"source": "my manager"})
    assert status == 403
    assert said["refusal"]["boundary"] == "validation"


# -- the narrowed default ------------------------------------------------------

def test_coordination_needs_a_recorded_request(world, monkeypatch):
    monkeypatch.setattr(web, "dispatch_soon", lambda st, **kw: None)
    _, op = _start(world)
    for name, args in (("delegate", {"participant": world["owner"], "work": "w"}),
                       ("summon_participant", {"alias": "Helper"}),
                       ("attach_follow_up", {"work": "opr-000000000000"}),
                       ("change_workflow", {"expectation": "opr-000000000000",
                                            "workflow": "x"}),
                       ("resume_intake", {"expectation": "all"})):
        status, said = op(name, **args)
        assert status == 403, (name, said)
        refusal = said["refusal"]
        assert refusal["op"] == name and refusal["boundary"] == "coordination"
        assert any("record_request" in r and "under" in r
                   for r in refusal["recovery"]), refusal
        assert refusal["who"]
    # The contribution ops, reads and opening hold without one.
    status, _ = op("orient")
    assert status == 200
    status, opened = op("open_conversation", name="Mine")
    assert status == 200
    status, _ = op("record_material", kind="note", body={"text": "seen"})
    assert status == 200
    # Under a request it recorded, coordinating is admitted.
    _, request = op("record_request", conversation=opened["conversation"],
                    text="the work")
    status, summoned = op("summon_participant", alias="Helper",
                          conversation=opened["conversation"],
                          under=request["expectation"])
    assert status == 200, summoned


# -- contribute ----------------------------------------------------------------

def test_contribute_every_kind_into_one_contributions_conversation(world,
                                                                    monkeypatch):
    sent = []
    monkeypatch.setattr(web, "dispatch_soon", lambda st, **kw: sent.append(kw))
    st, cv = world["st"], world["st"].cv
    grant, op = _start(world, "claude", host="ALPHA")
    other, op2 = _start(world, "codex", host="BETA")
    out = {}
    for kind in ("finding", "problem", "observation", "proposed-work"):
        status, got = op("contribute", kind=kind, text=f"a {kind}",
                         evidence=["tests/test_x.py: 3 failed",
                                   "commit 1a2b3c4"])
        assert status == 200, (kind, got)
        assert got["stands"] is False and got["dispatched"] is False
        out[kind] = got
    status, theirs = op2("contribute", kind="observation", text="from codex")
    assert status == 200, theirs
    # ONE Contributions Conversation per Brain, whoever contributes.
    cids = {g["conversation"] for g in list(out.values()) + [theirs]}
    assert len(cids) == 1
    cid = cids.pop()
    assert cv.conversation_name(cid) == "Contributions"
    assert world["owner"] in cv.participants(cid)
    # Attributed, not standing; material only for finding and problem.
    for kind, got in out.items():
        turn = cv.corpus.read([got["turn"]])[0]
        assert turn["attributed_to"] == grant["participant"]
        act = cv._act(got["recorded"])
        assert act["actor"] == grant["participant"]
        assert act["detail"]["kind"] == kind and act["detail"]["stands"] is False
        if kind in ("finding", "problem"):
            entry = st.corpus.read([got["material"]])[0]
            assert entry["definition"]["name"] == kind
            assert st.corpus.stands(got["material"])["stands"] is False
        else:
            assert got["material"] is None
    # Proposed work: unassigned, owner-addressed, no parent, nothing dispatched.
    proposed = out["proposed-work"]["expectation"]
    exp = cv._act(proposed)
    assert exp["caused_by"] is None and exp["about"] == []
    assert cv.assigned_carrier(proposed)["carrier"] is None
    assert exp["detail"]["addressed_to"] == world["owner"]
    addressed = cv.addressees_of(out["proposed-work"]["turn"])["all"]
    assert addressed == [world["owner"]]
    assert sent == []
    # ... and the owner sees it in Work Overview as unassigned owner-addressed.
    status, overview = op("work_overview", conversation=cid)
    assert status == 200, overview
    item = next(i for i in overview["items"] if i["expectation"] == proposed)
    assert item["state"] == "unassigned"
    assert item["proposed_work"] is True
    assert item["addressed_to"] == world["owner"]
    assert item["proposed_by"] == grant["participant"]


def test_contribute_records_regarding_and_refuses_what_is_not_held(world):
    cv = world["st"].cv
    _, op = _start(world)
    _, opened = op("open_conversation", name="Mine")
    _, request = op("record_request", conversation=opened["conversation"],
                    text="the work")
    status, got = op("contribute", kind="finding", text="a later finding",
                     evidence=[request["turn"]],
                     regarding=[request["expectation"]])
    assert status == 200, got
    assert cv._act(got["recorded"])["detail"]["regarding"] == [
        request["expectation"]]
    status, said = op("contribute", kind="finding", text="x",
                      regarding=["opr-000000000000"])
    assert status == 403 and said["refusal"]["boundary"] == "validation"
    status, said = op("contribute", kind="rumour", text="x")
    assert status == 403 and said["refusal"]["boundary"] == "validation"


def test_the_incident_replayed(world):
    """2026-11-10: an owner-authorized cleanup session, no request recorded,
    finds a real defect. Recording it as discovered work is refused -- now
    saying what to do -- and `contribute` keeps it."""
    _, op = _start(world, "claude", host="ALPHA")
    status, said = op("record_discovered_work",
                      work="cleanup.ps1 deletes the live Brain's WAL")
    assert status == 403
    refusal = said["refusal"]
    assert refusal["op"] == "record_discovered_work"
    assert refusal["boundary"] == "lineage"
    assert any(r.startswith("contribute(") for r in refusal["recovery"])
    assert any("record_request" in r and "under=" in r
               for r in refusal["recovery"])
    assert "contribute(" in said["error"]           # the words say it too
    status, got = op("contribute", kind="problem",
                     text="cleanup.ps1 deletes the live Brain's WAL",
                     evidence=["tools/cleanup.ps1 line 40"],
                     authorized_by={"source": "owner-in-chat",
                                    "note": "owner asked for a temp cleanup"})
    assert status == 200 and got["material"], got


def test_a_refusal_is_rendered_by_the_bridge(world):
    got = _mcp(world, "claude", [("record_discovered_work", {"work": "x"})])
    result = got[2]["result"]
    assert result.get("isError")
    text = result["content"][0]["text"]
    assert text.startswith("NotPermitted:")
    assert "boundary: lineage" in text
    assert "recovery: contribute(" in text
    assert "who can lift it:" in text


# -- op_key --------------------------------------------------------------------

def test_the_same_op_key_twice_is_one_act(world):
    cv = world["st"].cv
    _, op = _start(world)
    first = op("contribute", kind="observation", text="once", op_key="k-1")
    second = op("contribute", kind="observation", text="once", op_key="k-1")
    assert first[0] == second[0] == 200
    assert second[1]["replayed"] is True
    assert {k: v for k, v in second[1].items() if k not in ("replayed", "op_key")
            } == first[1]
    assert len(_acts(cv, "contribution-recorded")) == 1
    # A new key is a new act; the same key for another write is refused.
    status, _ = op("contribute", kind="observation", text="once", op_key="k-2")
    assert status == 200 and len(_acts(cv, "contribution-recorded")) == 2
    status, said = op("contribute", kind="observation", text="other",
                      op_key="k-1")
    assert status == 403 and said["refusal"]["boundary"] == "validation"
    assert len(_acts(cv, "contribution-recorded")) == 2


def test_op_keys_are_per_participant(world):
    cv = world["st"].cv
    _, op = _start(world, "claude", host="ALPHA")
    _, op2 = _start(world, "codex", host="ALPHA")
    assert op("contribute", kind="observation", text="t", op_key="same")[0] == 200
    got = op2("contribute", kind="observation", text="t", op_key="same")
    assert got[0] == 200 and "replayed" not in got[1]
    assert len(_acts(cv, "contribution-recorded")) == 2


def test_a_replayed_delegation_dispatches_once(world, monkeypatch):
    sent = []
    monkeypatch.setattr(web, "dispatch_soon", lambda st, **kw: sent.append(kw))
    cv = world["st"].cv
    _, op = _start(world)
    _, opened = op("open_conversation", name="Mine")
    _, request = op("record_request", conversation=opened["conversation"],
                    text="the work")
    _, helper = op("summon_participant", alias="Helper",
                   conversation=opened["conversation"],
                   under=request["expectation"])
    args = {"participant": helper["participant"], "work": "do it",
            "under": request["expectation"], "op_key": "d-1"}
    a = op("delegate", **args)
    b = op("delegate", **args)
    assert a[0] == b[0] == 200, (a, b)
    assert b[1]["replayed"] is True
    assert b[1]["expectation"] == a[1]["expectation"]
    assert len(sent) == 1


# -- the outbox ----------------------------------------------------------------

class _LosingProxy:
    """Forwards to the server, and for the first `contribute` forwards it and
    then drops the connection without answering: the server committed, the
    client never heard."""

    def __init__(self, target, mode="drop"):
        self.target, self.dropped, self.calls = target, 0, []
        self.mode = mode
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                body = self.rfile.read(int(self.headers["Content-Length"]))
                try:
                    op = json.loads(body).get("op")
                except ValueError:
                    op = None
                outer.calls.append(op)
                if (outer.mode == "front-503" and op == "contribute"
                        and outer.dropped == 0):
                    # THE RUST FRONT'S WORDS when Python is not reached
                    # (crates/mentis-server/src/front/answers.rs): nothing done.
                    outer.dropped += 1
                    data = json.dumps({"error": "Mentis was restarting, so "
                                       "this request did not reach it and "
                                       "nothing was done."}).encode()
                    self.send_response(503)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(data)))
                    self.end_headers()
                    self.wfile.write(data)
                    return
                req = urllib.request.Request(
                    outer.target + self.path, data=body, method="POST",
                    headers={k: v for k, v in self.headers.items()
                             if k.lower() not in ("host", "content-length")})
                try:
                    with urllib.request.urlopen(req, timeout=30) as fh:
                        status, data = fh.status, fh.read()
                except urllib.error.HTTPError as exc:
                    status, data = exc.code, exc.read()
                if op == "contribute" and outer.dropped == 0:
                    outer.dropped += 1
                    self.close_connection = True
                    return                      # nothing written back
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def log_message(self, *a):
                pass

        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{self.httpd.server_address[1]}"

    def close(self):
        self.httpd.shutdown()
        self.httpd.server_close()


def test_a_lost_answer_is_resent_and_recorded_once(world):
    cv = world["st"].cv
    proxy = _LosingProxy(world["url"])
    try:
        got = _mcp({**world, "url": proxy.url}, "claude", [
            ("contribute", {"kind": "problem", "text": "lost on the wire"}),
            ("orient", {}),
        ])
    finally:
        proxy.close()
    lost = got[2]["result"]
    assert lost.get("isError")
    assert "KEPT IN THIS SESSION'S OUTBOX" in lost["content"][0]["text"]
    assert not got[3]["result"].get("isError")
    # Sent twice -- once lost, once resent before `orient` -- recorded once.
    assert proxy.calls.count("contribute") == 2
    acts = _acts(cv, "contribution-recorded")
    assert len(acts) == 1
    keyed = [a for a in _acts(cv, "operation-keyed")
             if a["detail"]["op"].startswith("worker:contribute:")]
    assert len(keyed) == 1
    assert pending_all(default_alias("claude"), world["outbox"]) == []


def test_a_write_never_sent_is_sent_at_the_next_start(world):
    """The session crashed after keeping the write and before sending it."""
    cv = world["st"].cv
    box = Outbox(default_alias("codex"), world["outbox"],
                 execution="00000000-dead-dead-dead-000000000001")
    box.put("contribute", {"kind": "observation", "text": "kept, never sent",
                           "op_key": "crash-1"})
    assert len(box.pending()) == 1
    _mcp(world, "codex", [("orient", {})])
    acts = _acts(cv, "contribution-recorded")
    assert len(acts) == 1
    assert box.pending() == []
    # A later start finds nothing to send, and nothing is recorded twice.
    _mcp(world, "codex", [("orient", {})])
    assert len(_acts(cv, "contribution-recorded")) == 1


def test_the_bridge_gives_every_write_a_key(world):
    cv = world["st"].cv
    _mcp(world, "codex", [("contribute", {"kind": "observation", "text": "k"})])
    keyed = [a for a in _acts(cv, "operation-keyed")
             if a["detail"]["op"].startswith("worker:contribute:")]
    assert len(keyed) == 1
    assert pending_all(default_alias("codex"), world["outbox"]) == []


def test_a_front_503_keeps_the_write_and_it_is_resent(world):
    """Review finding (HIGH): the front's "did not reach it and nothing was
    done" 503 was acknowledged -- the write dropped. Kept by status now."""
    cv = world["st"].cv
    proxy = _LosingProxy(world["url"], mode="front-503")
    try:
        got = _mcp({**world, "url": proxy.url}, "claude", [
            ("contribute", {"kind": "problem", "text": "during a restart"}),
            ("orient", {}),
        ])
    finally:
        proxy.close()
    first = got[2]["result"]
    assert first.get("isError")
    assert "KEPT IN THIS SESSION'S OUTBOX" in first["content"][0]["text"]
    assert proxy.calls.count("contribute") == 2
    assert len(_acts(cv, "contribution-recorded")) == 1
    assert pending_all(default_alias("claude"), world["outbox"]) == []


def test_answer_lost_is_decided_by_status():
    from mentis.worker import NoOwner, NotPermitted, OwnerError, _answer_lost
    assert _answer_lost(NoOwner("x"))
    assert _answer_lost(OwnerError("nothing was done", status=503))
    assert _answer_lost(OwnerError("bad gateway", status=502))
    assert _answer_lost(OwnerError("anything", lost=True))
    assert _answer_lost(ConnectionResetError("cut"))
    assert not _answer_lost(OwnerError("malformed", status=400))
    assert not _answer_lost(NotPermitted("no"))


def test_a_live_sessions_outbox_is_left_alone(world):
    """Two sessions of one participant: one never resends the other's writes
    while the other is alive."""
    cv = world["st"].cv
    other = Outbox(default_alias("codex"), world["outbox"],
                   execution="00000000-1111-2222-3333-444444444444")
    other.put("contribute", {"kind": "observation", "text": "in flight",
                             "op_key": "live-1"})
    assert other.hold()                         # that session is alive
    try:
        _mcp(world, "codex", [("orient", {})])
        assert _acts(cv, "contribution-recorded") == []
        assert len(other.pending()) == 1
    finally:
        other.release()
    _mcp(world, "codex", [("orient", {})])      # gone now: resent once
    assert len(_acts(cv, "contribution-recorded")) == 1


def test_a_gone_sessions_place_bound_write_is_resent_as_that_session(world):
    """Review finding (MED): a resend ran under the new session's execution,
    so a write in a Conversation the old session opened was refused and
    silently acknowledged. It is resent as the old session (`continues`)."""
    st, cv = world["st"], world["st"].cv
    old, op = _start(world, "codex")
    _, opened = op("open_conversation", name="Opened by the old session")
    cid = opened["conversation"]
    box = Outbox(default_alias("codex"), world["outbox"],
                 execution=old["execution"])
    box.put("open_topic", {"name": "kept", "conversation": cid,
                           "op_key": "place-1"})
    st.agents.authority._grants.clear()          # the old session is gone
    got = _mcp(world, "codex", [("orient", {})])
    assert not got[2]["result"].get("isError")
    topics = [a for a in _acts(cv, "topic-opened") if a["conversation"] == cid]
    assert len(topics) == 1 and topics[0]["execution"] == old["execution"]
    assert box.pending() == []


def test_a_refused_resend_is_told_to_the_agent(world):
    st, cv = world["st"], world["st"].cv
    theirs = cv.open_conversation("Not the session's", attributed_to=world["owner"])
    box = Outbox(default_alias("codex"), world["outbox"],
                 execution="00000000-dead-dead-dead-000000000002")
    box.put("open_topic", {"name": "kept", "conversation": theirs,
                           "op_key": "refused-1"})
    got = _mcp(world, "codex", [("orient", {})])
    texts = [c["text"] for c in got[2]["result"]["content"]]
    assert any("REFUSED" in t and "open_topic" in t for t in texts), texts
    assert box.pending() == []


def test_the_keyed_act_carries_the_sessions_annotations(world):
    cv = world["st"].cv
    _, op = _start(world, "claude", host="DELTA")
    status, _ = op("contribute", kind="observation", text="k", op_key="ann-1",
                   authorized_by={"source": "owner-in-chat", "note": "n"})
    assert status == 200
    keyed = [a for a in _acts(cv, "operation-keyed")
             if a["detail"]["op"] == "worker:contribute:ann-1"]
    assert len(keyed) == 1
    assert keyed[0]["detail"]["host_claimed"] == "DELTA"
    assert keyed[0]["detail"]["authorized_by"]["source"] == "owner-in-chat"
    assert keyed[0]["caused_by"].startswith("opkey:")


# -- second review: a CLI participant is not an agent, and is never locked out --

def test_the_default_is_never_locked_out(world):
    """If this runtime and host's default was nonetheless run as another
    runtime's agent, the next default session takes `-2` instead of being
    refused -- and is told which default it is not, and why (D2 d)."""
    cv = world["st"].cv
    first, _ = _start(world, "claude", host="ALPHA")
    assert "not_default" not in first
    cv.record_act(actor=first["participant"], act="execution-started",
                  execution="11111111-2222-3333-4444-555555555555",
                  runtime="codex")
    again, _ = _start(world, "claude", host="ALPHA")
    assert again["alias"] == "@Claude-CLI-ALPHA-2"
    assert again["participant"] != first["participant"]
    told = again["not_default"]
    assert told["default"] == "@Claude-CLI-ALPHA"
    assert told["default_participant"] == first["participant"]
    assert "codex" in told["why"]
    assert told["said"].startswith("This session is @Claude-CLI-ALPHA-2, not")
    started = [a for a in _acts(cv, "manual-session-started")
               if a["execution"] == again["execution"]][0]
    assert started["detail"]["not_default"]["default"] == "@Claude-CLI-ALPHA"
    third, _ = _start(world, "claude", host="ALPHA")
    assert third["participant"] == again["participant"]


def test_the_default_runs_and_receives_work_and_stays_the_default(world):
    """D2 a/b: work addressed to the default and a run of it on its own
    runtime leave the next session the default itself, not `-2`."""
    from mentis.conversation import text
    cv = world["st"].cv
    first, _ = _start(world, "claude", host="ALPHA")
    cid = cv.open_conversation("Asks the CLI", attributed_to=world["owner"])
    t = cv.say(cid, world["owner"], [text("CLI, do this")],
               addressed_to=[first["participant"]])
    cv.expect(t, of=first["participant"], kind="result", by=world["owner"])
    cv.record_act(actor=first["participant"], act="execution-started",
                  execution="11111111-2222-3333-4444-555555555555",
                  runtime="claude")
    again, _ = _start(world, "claude", host="ALPHA")
    assert again["participant"] == first["participant"], again
    assert again["alias"] == "@Claude-CLI-ALPHA" and "not_default" not in again


def test_a_cli_participant_is_dispatched_only_on_its_own_runtime(world):
    """D2 b: another runtime, or @ManualSession (no runtime of its own), is
    refused before start; with none named it is bound to its own runtime."""
    from mentis.conversation import text
    from mentis.session_identity import dispatch_refusal, own_runtime
    from mentis.web.dispatch import CLI_RUNTIME_SOURCE, dispatch
    from mentis.worker import SESSION_PARTICIPANT
    st, cv = world["st"], world["st"].cv
    grant, _ = _start(world, "claude", host="ALPHA")
    cli = grant["participant"]
    assert own_runtime(cv, cli) == "claude"
    cid = cv.open_conversation("Asks the CLI", attributed_to=world["owner"])
    turn = cv.say(cid, world["owner"], [text("CLI, do this")],
                  addressed_to=[cli])
    exp = cv.expect(turn, of=cli, kind="result", by=world["owner"])
    got = dispatch(st, conversation=cid, turn=turn, participant=cli,
                   work="do this", expectation=exp, runtime="codex")
    assert got["ok"] is False and got["before_execution_started"] is True
    assert got["refusal"]["boundary"] == "ownership"
    assert "codex" in got["refusal"]["why"]
    assert any("own runtime, claude" in r for r in got["refusal"]["recovery"])
    assert not [a for a in cv.corpus.operational(actor=cli)
                if a["act"] == "execution-started"]
    shared = cv.resolve_participant(SESSION_PARTICIPANT)
    assert dispatch_refusal(cv, shared)[1] is not None
    # Its own runtime: past the identity check, and bound to that runtime.
    dispatch(st, conversation=cid, turn=turn, participant=cli,
             work="do this", expectation=exp)
    failed = [a for a in cv.corpus.operational(caused_by=exp)
              if a["act"] == "delivery-failed"
              and (a["detail"] or {}).get("stage") == "cli-session-participant"]
    assert len(failed) == 1                       # only the codex attempt
    bound = [a for a in cv.corpus.operational(caused_by=exp)
             if a["act"] == "runtime-bound"]
    assert bound and bound[-1]["detail"]["runtime"] == "claude"
    assert bound[-1]["detail"]["source"] == CLI_RUNTIME_SOURCE


def test_a_session_delegates_to_a_cli_participant_on_its_own_runtime(
        world, monkeypatch):
    monkeypatch.setattr(web, "dispatch_soon", lambda st, **kw: None)
    cli, _ = _start(world, "codex", host="ALPHA")
    _, op = _start(world, "claude", host="ALPHA")
    _, opened = op("open_conversation", name="Mine")
    _, request = op("record_request", conversation=opened["conversation"],
                    text="work")
    status, said = op("delegate", participant=cli["participant"], work="w",
                      conversation=opened["conversation"], runtime="claude",
                      under=request["expectation"])
    assert status == 403, said
    assert said["refusal"]["boundary"] == "ownership"
    assert said["refusal"]["op"] == "delegate"
    status, said = op("delegate", participant=cli["participant"], work="w",
                      conversation=opened["conversation"],
                      under=request["expectation"])
    assert status == 200, said


def test_an_owner_configured_participant_is_not_bindable(world):
    st, url, cv = world["st"], world["url"], world["st"].cv
    named, _ = _start(world, "claude", host="ALPHA", participant="Helper-X")
    cv.declare_runtime_default(named["participant"], "codex", by=world["owner"])
    status, said = _post(url + SESSION_ROUTE,
                         {"corpus": st.path, "runtime": "claude",
                          "participant": "Helper-X"}, {"X-Mentis-Client": "1"})
    assert status == 403 and said["refusal"]["boundary"] == "ownership", said
    # A default naming its own runtime is not another agent (D2 c).
    own, _ = _start(world, "claude", host="ALPHA", participant="Helper-Own")
    cv.declare_runtime_default(own["participant"], "claude", by=world["owner"])
    status, said = _post(url + SESSION_ROUTE,
                         {"corpus": st.path, "runtime": "claude",
                          "participant": "Helper-Own"}, {"X-Mentis-Client": "1"})
    assert status == 200, said
    # Work addressed to it by somebody else no longer makes it an agent (D2 a).
    other, _ = _start(world, "claude", host="ALPHA", participant="Helper-Y")
    cid = cv.open_conversation("Asks Y", attributed_to=world["owner"])
    from mentis.conversation import text
    t = cv.say(cid, world["owner"], [text("Y, please")])
    cv.expect(t, of=other["participant"], kind="result", by=world["owner"])
    status, said = _post(url + SESSION_ROUTE,
                         {"corpus": st.path, "runtime": "claude",
                          "participant": "Helper-Y"}, {"X-Mentis-Client": "1"})
    assert status == 200 and said["participant"] == other["participant"], said


def test_work_assigned_to_it_or_away_never_decides(world):
    """D2 a: receiving work never makes a CLI Participant unbindable -- work
    assigned TO it by somebody else and work recorded of it but assigned AWAY
    alike."""
    st, url, cv = world["st"], world["url"], world["st"].cv
    from mentis.conversation import text
    from mentis.session_identity import bindable_problem
    to, _ = _start(world, "claude", host="ALPHA", participant="Helper-To")
    away, _ = _start(world, "claude", host="ALPHA", participant="Helper-Away")
    cid = cv.open_conversation("Reassigned", attributed_to=world["owner"])
    t = cv.say(cid, world["owner"], [text("somebody, please")])
    e1 = cv.expect(t, of=world["owner"], kind="result", by=world["owner"])
    cv.assign(e1, to["participant"], by=world["owner"])
    e2 = cv.expect(t, of=away["participant"], kind="result", by=world["owner"])
    cv.assign(e2, world["owner"], by=world["owner"])
    assert bindable_problem(cv, to["participant"]) is None
    assert bindable_problem(cv, away["participant"]) is None
    for alias, code in (("Helper-To", 200), ("Helper-Away", 200)):
        status, said = _post(url + SESSION_ROUTE,
                             {"corpus": st.path, "runtime": "claude",
                              "participant": alias}, {"X-Mentis-Client": "1"})
        assert status == code, (alias, said)


def test_orient_and_tools_say_which_ops_need_a_request(world):
    """Live experiment: a session's orient and tools/list offered the
    coordinating ops as if no request were needed. Through the real bridge:
    they say `under`, and the door refuses them without it."""
    from mentis.worker import SESSION_NEEDS_UNDER
    got = _mcp(world, "claude", [
        ("orient", {}),
        ("attach_follow_up", {"work": "opr-000000000000"}),
        ("delegate", {"participant": world["owner"], "work": "w"}),
        ("summon_participant", {"alias": "Helper"}),
        ("resume_intake", {"expectation": "all"}),
    ])
    tools = {t["name"]: t for t in got[1]["result"]["tools"]}
    for name in SESSION_NEEDS_UNDER:
        assert "under=<a request this session recorded" in \
            tools[name]["description"], name
    assert "under=" not in tools["contribute"]["description"]
    err, orient = _text(got[2])
    assert not err
    for name in ("attach_follow_up", "delegate", "summon_participant",
                 "resume_intake"):
        assert name not in orient["you_may"]
        assert name in orient["you_may_only_under_a_request"]
    assert "contribute" in orient["you_may"]
    for i in range(3, 7):
        result = got[i]["result"]
        assert result.get("isError")
        assert "boundary: coordination" in result["content"][0]["text"]


def test_history_says_how_far_an_acts_provenance_goes(world):
    """D2 f: a session's acts read as native-cli with a session-claimed
    runtime and a client-claimed host; a dispatched run's as mentis,
    server-bound and node-bound; an act of no execution says nothing."""
    from mentis.worker import PROVENANCE
    cv = world["st"].cv
    grant, op = _start(world, "claude", host="ALPHA")
    _, opened = op("open_conversation", name="Provenance")
    run = "33333333-2222-3333-4444-555555555555"
    cv.record_act(actor=grant["participant"], act="execution-started",
                  execution=run, runtime="claude")
    cv.record_act(actor=grant["participant"], act="turn-said",
                  execution=run, runtime="claude")
    cv.record_act(actor=world["owner"], act="turn-said")
    status, got = op("history", participant=grant["participant"])
    assert status == 200, got
    by_exec = {}
    for row in got["acts"]:
        by_exec.setdefault(row["execution"], set()).add(
            tuple(sorted((row.get("provenance") or {}).items())))
    assert by_exec[grant["execution"]] == {
        tuple(sorted(PROVENANCE["native-cli"].items()))}
    assert by_exec[run] == {tuple(sorted(PROVENANCE["mentis"].items()))}
    status, got = op("history", participant=world["owner"])
    assert all("provenance" not in r for r in got["acts"]
               if not r.get("execution"))


def test_a_cli_participants_declared_default_is_judged_as_its_runtime(world):
    """D2 b/c: a default naming its own runtime runs it there; a default
    naming another is another runtime, refused like one named."""
    from mentis.session_identity import dispatch_refusal
    cv = world["st"].cv
    grant, _ = _start(world, "claude", host="ALPHA")
    cli = grant["participant"]
    cv.declare_runtime_default(cli, "claude", by=world["owner"])
    assert dispatch_refusal(cv, cli) == ("claude", None)
    cv.declare_runtime_default(cli, "codex", by=world["owner"])
    own, refused = dispatch_refusal(cv, cli)
    assert own == "claude" and refused is not None
    assert "codex" in refused.as_dict()["why"]
    # Not a CLI Participant: nothing here applies.
    assert dispatch_refusal(cv, world["owner"]) == (None, None)

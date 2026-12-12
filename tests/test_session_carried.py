"""A hand-started session's carried capabilities (agent accessibility D3).

WHAT MUST HOLD, through the real door with a real session grant:
  - without a request a session posts and replies in a Conversation of this
    record (where `record_request` may write) and is refused elsewhere; a
    post answers nothing and is refused a claim;
  - it returns a file without a request, posts its reference, and record_
    request carries one as a part, keeping the attachment's identity;
  - it reads an artifact held in a Conversation its Participant takes part
    in, and its own returns, and is refused one in a Conversation it does
    not take part in;
  - under a request it carries it answers and claims it, asks the owner,
    waits for input, waits on other work and reads a workspace the request
    was routed from, exactly as a run carrying that request would;
  - under a request it does not carry every carried op is refused on
    ownership; a dispatched run's `under` is still refused.
"""

from __future__ import annotations

import base64
import hashlib
import json
import urllib.error
import urllib.request

from mentis import artifacts
from mentis.fluid import workspace_manifest as wm
from mentis.operational import session_grants
from mentis.worker import (ALL_TOOLS, CAPABILITY_HEADER, SESSION_CARRIED,
                           SESSION_CARRIED_UNDER, SESSION_NEEDS_UNDER,
                           SESSION_ROUTE, SESSION_SCOPE, SESSION_UNDER_OPTIONAL,
                           _read_for_return, permitted, session_tools)
from tests._loop import world  # noqa: F401
from tests.test_agent_request_routing import ask


def _post(world, path, body, headers):  # noqa: F811
    req = urllib.request.Request(
        world["base"] + path, method="POST", data=json.dumps(body).encode(),
        headers={"Content-Type": "application/json", **headers})
    try:
        with urllib.request.urlopen(req, timeout=30) as r:
            return r.status, json.loads(r.read())
    except urllib.error.HTTPError as exc:
        return exc.code, json.loads(exc.read() or b"{}")


_keys = iter(range(10 ** 6))


def a_session(world, runtime="codex"):  # noqa: F811
    status, grant = _post(world, SESSION_ROUTE,
                          {"corpus": world["state"].path, "runtime": runtime},
                          {"X-Mentis-Client": "1"})
    assert status == 200, grant

    def op(name, **args):
        args.setdefault("op_key", f"k-{next(_keys)}")
        return _post(world, "/api/worker",
                     {"corpus": world["state"].path, "op": name, "args": args},
                     {CAPABILITY_HEADER: grant["grant"]})
    return grant, op


def returned(op, data=b"session notes\n", **more):
    return op("return_artifact", bytes_b64=base64.b64encode(data).decode(),
              sha256=hashlib.sha256(data).hexdigest(), claimed_name="notes.txt",
              media_type="text/plain", **more)


def owner_attached(world, conversation, data=b"owner's file"):  # noqa: F811
    """A file the owner attached to a post in `conversation`."""
    cv, owner = world["cv"], world["who"]["@brian"]
    held = artifacts.hold(world["state"].corpus, cv, data, act=artifacts.SUBMITTED,
                          actor=owner, source="owner", door="test",
                          conversation=conversation)
    cv.say(conversation, owner, [artifacts.part(held["admission"])])
    return held["admission"]


def boundary(answer):
    status, body = answer
    assert status == 403, body
    return (body.get("refusal") or {}).get("boundary"), body


# -- what a session is shown --------------------------------------------------

def test_the_carried_ops_are_offered_with_words_saying_when_under_is_needed():
    held = set(permitted(SESSION_SCOPE))
    assert set(SESSION_CARRIED_UNDER) <= held
    assert not set(SESSION_CARRIED) & held and "arm_detached" not in held
    assert "submit_job" in held and "initiate_release" not in held
    shown = {t["name"]: t for t in session_tools(
        [t for t in ALL_TOOLS if t["name"] in held])}
    for name in SESSION_CARRIED_UNDER:
        assert "under" in shown[name]["inputSchema"]["properties"], name
        words = shown[name]["description"]
        if name in SESSION_NEEDS_UNDER:
            assert words.startswith("Hand-started session: only with under="), name
        else:
            assert words.startswith(SESSION_UNDER_OPTIONAL[name]), name
    assert {"conversation", "reply_to"} <= set(
        shown["respond"]["inputSchema"]["properties"])
    assert "parts" in shown["record_request"]["inputSchema"]["properties"]


def test_orient_lists_what_needs_a_request(world):  # noqa: F811
    _, op = a_session(world)
    status, got = op("orient")
    assert status == 200, got
    later = set(got["you_may_only_under_a_request"])
    assert {"request_input", "await_work", "workspace_objects", "submit_job"} <= later
    assert not {"respond", "return_artifact", "read_artifact"} & later
    assert "respond" in got["you_may"]


# -- without a request: posting ------------------------------------------------

def test_a_session_posts_and_replies_and_is_refused_elsewhere(world):  # noqa: F811
    cv = world["cv"]
    grant, op = a_session(world)
    cid = cv.open_conversation("The owner's", attributed_to=world["who"]["@brian"])
    status, posted = op("respond", conversation=cid, text="A note from the CLI.")
    assert status == 200, posted
    turn = posted["turn"]
    assert cv.conversation_of(turn) == cid
    entry = world["state"].corpus.read([turn])[0]
    assert entry["attributed_to"] == grant["participant"]
    said = cv._act(posted["said_act"])
    assert said["act"] == "turn-said" and said["execution"] == grant["execution"]
    assert said["caused_by"] is None
    assert not (said.get("detail") or {}).get("answers_request")
    status, reply = op("respond", conversation=cid, reply_to=turn,
                       parts=[{"type": "text", "text": "and a reply"}])
    assert status == 200, reply
    assert world["state"].corpus.links(frm=reply["turn"], relation="replies-to")
    # Somewhere that is not a Conversation of this record.
    status, said = op("respond", conversation=turn, text="nowhere")
    assert status == 403, said
    assert "is not a Conversation" in said["error"]
    status, said = op("respond", text="no Conversation named")
    assert status == 403, said
    # A reply to a post in another Conversation.
    other = cv.open_conversation("Elsewhere", attributed_to=world["who"]["@brian"])
    status, said = op("respond", conversation=other, reply_to=turn, text="x")
    assert status == 403 and "is not a post in" in said["error"], said
    # A post answers nothing: a claim is refused, not ignored.
    assert boundary(op("respond", conversation=cid, text="done",
                       fulfils=True))[0] == "lineage"


# -- without a request: files ---------------------------------------------------

def test_a_session_returns_a_file_posts_it_and_records_a_request_with_it(world):  # noqa: F811
    cv, corpus = world["cv"], world["state"].corpus
    grant, op = a_session(world)
    status, held = returned(op)
    assert status == 200, held
    ref = held["ref"]
    made = artifacts.producing_act(corpus, cv, ref)
    assert made["actor"] == grant["participant"]
    assert made["conversation"] is None and made["caused_by"] is None
    # Its own return it reads.
    status, got = op("read_artifact", ref=ref)
    assert status == 200, got
    assert base64.b64decode(got["bytes_b64"]) == b"session notes\n"
    cid = cv.open_conversation("Shared", attributed_to=world["who"]["@brian"])
    status, posted = op("respond", conversation=cid,
                        parts=[{"type": "text", "text": "the notes"},
                               artifacts.part(ref, corpus=corpus)])
    assert status == 200, posted
    # Now held in that Conversation: a run reaching it reaches the file.
    got, why = artifacts.in_conversation(corpus, cv, cid, ref)
    assert got is not None and got["because"] == "posted-in-conversation", why
    # Recorded as a request's part, with its identity kept.
    status, request = op("record_request", conversation=cid, text="Use these notes",
                         parts=[artifacts.part(ref, corpus=corpus)])
    assert status == 200, request
    parts = corpus.read([request["turn"]])[0]["body"]["parts"]
    assert parts[0]["type"] == "text" and parts[1]["ref"] == ref
    assert ref in artifacts.asked_with(corpus, cv, request["expectation"])
    # Somebody else's ref the session cannot reach is refused as a part.
    elsewhere = cv.open_conversation("Private", attributed_to=world["who"]["@brian"])
    theirs = owner_attached(world, elsewhere)
    status, said = op("record_request", conversation=cid, text="x",
                      parts=[artifacts.part(theirs, corpus=corpus)])
    assert status == 403 and "not reachable" in said["error"], said
    status, said = op("respond", conversation=cid,
                      parts=[artifacts.part(theirs, corpus=corpus)])
    assert status == 403 and "not reachable" in said["error"], said


def test_a_session_reads_where_it_takes_part_and_nowhere_else(world):  # noqa: F811
    cv = world["cv"]
    grant, op = a_session(world)
    me = grant["participant"]
    owner = world["who"]["@brian"]
    posted_in = cv.open_conversation("Posted in", attributed_to=owner)
    addressed_in = cv.open_conversation("Addressed in", attributed_to=owner)
    joined = cv.open_conversation("Joined", attributed_to=owner)
    apart = cv.open_conversation("Apart", attributed_to=owner)
    refs = {c: owner_attached(world, c, data=c.encode())
            for c in (posted_in, addressed_in, joined, apart)}
    assert boundary(op("read_artifact", ref=refs[posted_in]))[1]
    op("respond", conversation=posted_in, text="I was here")
    cv.say(addressed_in, owner, [{"type": "text", "text": "over to you"}],
           addressed_to=[me])
    cv.join(me, joined)
    for c in (posted_in, addressed_in, joined):
        status, got = op("read_artifact", ref=refs[c])
        assert status == 200, (c, got)
        assert base64.b64decode(got["bytes_b64"]) == c.encode()
    status, said = op("read_artifact", ref=refs[apart])
    assert status == 403, said
    assert "takes part in" in said["error"]
    # Another session's file reaches this one only where its returner posted it.
    _, theirs = a_session(world, runtime="claude")
    _, held = returned(theirs, data=b"from the other session")
    assert op("read_artifact", ref=held["ref"])[0] == 403
    theirs("respond", conversation=apart, parts=[artifacts.part(held["ref"])])
    assert op("read_artifact", ref=held["ref"])[0] == 403
    theirs("respond", conversation=joined, parts=[artifacts.part(held["ref"])])
    status, got = op("read_artifact", ref=held["ref"])
    assert status == 200, got


def test_the_bridge_reads_a_session_s_file_wherever_it_is(tmp_path):
    work, elsewhere = tmp_path / "started-here", tmp_path / "elsewhere"
    work.mkdir()
    elsewhere.mkdir()
    (elsewhere / "a.txt").write_bytes(b"outside")
    try:
        _read_for_return({"path": "../elsewhere/a.txt"}, str(work))
        raise AssertionError("a run is bounded to its directory")
    except PermissionError:
        pass
    sent = _read_for_return({"path": "../elsewhere/a.txt"}, str(work),
                            bounded=False)
    assert base64.b64decode(sent["bytes_b64"]) == b"outside"
    try:
        _read_for_return({"path": "../elsewhere"}, str(work), bounded=False)
        raise AssertionError("a directory is not a file")
    except PermissionError as exc:
        assert "not a regular file" in str(exc)


# -- under a request it carries ---------------------------------------------------

def recorded(world, op, name="Session work"):  # noqa: F811
    cid = world["cv"].open_conversation(name, attributed_to=world["who"]["@brian"])
    status, request = op("record_request", conversation=cid, text="Fix the cache",
                         authorized_by={"source": "owner-in-chat",
                                        "note": "asked in the terminal"})
    assert status == 200, request
    return cid, request


def test_under_its_request_a_session_answers_and_claims_it(world):  # noqa: F811
    cv = world["cv"]
    grant, op = a_session(world)
    cid, request = recorded(world, op)
    under = request["expectation"]
    status, progress = op("respond", under=under, text="Halfway there.")
    assert status == 200, progress
    assert cv.conversation_of(progress["turn"]) == cid
    assert cv.expectation_state(under)["response_present"] is not None
    status, done = op("respond", under=under, text="Done.", fulfils=True)
    assert status == 200, done
    assert done["claim"] and done["reconciled"]["recorded"] == "met", done
    said = cv._act(done["said_act"])
    assert said["detail"]["answers_request"] == under
    assert said["execution"] == grant["execution"]


def test_under_its_request_a_session_asks_waits_and_returns_into_it(world):  # noqa: F811
    cv = world["cv"]
    _, op = a_session(world)
    cid, request = recorded(world, op)
    under = request["expectation"]
    status, asked = op("request_decision", under=under,
                       question="Ship it tonight?",
                       because="the owner decides when it ships",
                       options=[{"label": "Ship", "consequence": "now"},
                                {"label": "Wait", "consequence": "Monday"}],
                       presentation={"version": 1, "type": "choice",
                                     "scope": "the cache fix",
                                     "stages": ["deployment"], "primary": None,
                                     "primary_reason": "nothing to point at"},
                       on=request["turn"])
    assert status == 200, asked
    status, held = returned(op, under=under)
    assert status == 200, held
    made = cv._act(held["act"])
    assert made["caused_by"] == under and made["conversation"] == cid
    assert made["turn"] == request["turn"]
    status, got = op("read_artifact", ref=held["ref"], under=under)
    assert status == 200, got
    _, other = recorded(world, op, name="Other work")
    status, waits = op("await_work", under=under,
                       expectation=other["expectation"])
    assert status == 200, waits
    assert cv._act(waits["awaiting"])["caused_by"] == under
    status, verdict = op("record_verdict", under=under, verdict="pass",
                         summary="reviewed")
    assert status == 200, verdict


def test_under_its_request_a_session_waits_for_input(world):  # noqa: F811
    _, op = a_session(world)
    cid, request = recorded(world, op)
    under = request["expectation"]
    owner = world["who"]["@brian"]
    post = world["cv"].say(cid, owner, [{"type": "text", "text": (
        "Fill in the window.\n\n```form version=1 name=cutover\n"
        "when: text \"When may it start?\" required\n```")}])
    status, waits = op("request_input", under=under, post=post, block="cutover")
    assert status == 200, waits
    assert world["cv"]._act(waits["expectation"])["caused_by"] == under
    status, answered = op("answer", under=under, post=post, block="cutover",
                          field="when", value="after the merge")
    assert status == 200, answered
    # Outside the request's Conversation the block is out of reach.
    elsewhere = world["cv"].open_conversation("Elsewhere", attributed_to=owner)
    other = world["cv"].say(elsewhere, owner, [{"type": "text", "text": (
        "```form version=1 name=x\nwhen: text \"When?\" required\n```")}])
    assert boundary(op("request_input", under=under, post=other,
                       block="x"))[0] == "place"


def test_under_a_granted_routed_request_a_session_reads_its_workspace(world):  # noqa: F811
    cv = world["cv"]
    grant, op = a_session(world)
    wid = wm.create(world["root"], {"name": "Evidence", "objects": [
        {"kind": "magnet", "ref": "mag-one",
         "provenance": {"source": {"kind": "magnet", "ref": "mag-chosen"}}}]})["id"]
    status, got = ask(world, {"workspace": wid})
    assert status == 200, got
    request = got["expectations"][0]
    assert boundary(op("workspace_objects", workspace=wid))[1]
    assert boundary(op("workspace_objects", workspace=wid,
                       under=request))[0] == "ownership"
    session_grants.grant(cv, actor=world["who"]["@brian"],
                         participant=grant["participant"], request=request,
                         because="carry this from the terminal")
    status, objects = op("workspace_objects", workspace=wid, under=request)
    assert status == 200, objects
    assert [o["ref"] for o in objects["objects"]] == ["mag-one"]


def test_under_a_request_it_does_not_carry_every_carried_op_is_refused(world):  # noqa: F811
    cv = world["cv"]
    _, op = a_session(world)
    owner = world["who"]["@brian"]
    cid = cv.open_conversation("Owner's", attributed_to=owner)
    turn = cv.say(cid, owner, [{"type": "text", "text": "do it"}])
    theirs = cv.expect(turn, of=None, kind="result", by=owner, because="do it")
    for name, args in (("respond", {"text": "x"}),
                       ("request_decision", {"question": "q?", "because": "b"}),
                       ("await_work", {"expectation": theirs}),
                       ("record_verdict", {"verdict": "pass", "summary": "s"}),
                       ("read_artifact", {"ref": "adm-000000000000"}),
                       ("workspace_objects", {"workspace": "wsp-000000000000"}),
                       ("return_artifact", {"bytes_b64": ""})):
        got = boundary(op(name, under=theirs, **args))
        assert got[0] == "ownership", (name, got)
    # Without `under` the ops that need a request say so.
    for name in ("await_work", "record_verdict", "request_input"):
        status, said = op(name, expectation=theirs, verdict="pass", summary="s")
        assert status == 403, (name, said)


def a_session_as(world, runtime, **extra):  # noqa: F811
    status, grant = _post(world, SESSION_ROUTE,
                          {"corpus": world["state"].path, "runtime": runtime,
                           "host": "ALPHA", **extra},
                          {"X-Mentis-Client": "1"})
    assert status == 200, grant

    def op(name, **args):
        args.setdefault("op_key", f"k-{next(_keys)}")
        return _post(world, "/api/worker",
                     {"corpus": world["state"].path, "op": name, "args": args},
                     {CAPABILITY_HEADER: grant["grant"]})
    return grant, op


def test_another_session_s_request_is_not_carried_by_an_unrelated_session(world):  # noqa: F811
    """Release review A-1 (2026-12-11): any session could act under a request
    any other session recorded. Only the same agent carries it: its own
    Participant, or an earlier identity of the same runtime on the same host;
    anyone else takes it up or is granted it."""
    claude, claude_op = a_session_as(world, "claude")
    _, request = recorded(world, claude_op)
    theirs = request["expectation"]
    _, codex_op = a_session_as(world, "codex")
    for name, args in (("respond", {"text": "x"}),
                       ("request_decision", {"question": "q?", "because": "b"}),
                       ("await_work", {"expectation": theirs}),
                       ("record_verdict", {"verdict": "pass", "summary": "s"}),
                       ("read_artifact", {"ref": "adm-000000000000"}),
                       ("return_artifact", {"bytes_b64": ""})):
        got = boundary(codex_op(name, under=theirs, **args))
        assert got[0] == "ownership", (name, got)
    # The same agent under a drifted identity (`-2`) still carries it.
    again, again_op = a_session_as(
        world, "claude", participant=f"{claude['alias']}-2")
    assert again["participant"] != claude["participant"]
    status, said = again_op("respond", under=theirs, text="Still on it.")
    assert status == 200, said
    # It records an outcome on it, but the claim stays the recorder's.
    status, said = again_op("record_outcome", expectation=theirs, result="partial",
                            outcome="Half of it.", op_key="k-lineage-outcome")
    assert status == 200, said
    assert said.get("claim_why_not"), said
    # An unrelated session records none: it may say what it found instead.
    status, said = codex_op("record_outcome", expectation=theirs, result="done",
                            outcome="x", op_key="k-unrelated-outcome")
    assert status == 403, said
    status, said = codex_op("contribute", kind="observation", text="Found this about it.",
                            regarding=[theirs], op_key="k-unrelated-note")
    assert status == 200, said
    # Claude's own session does, of course.
    status, said = claude_op("respond", under=theirs, text="Halfway.")
    assert status == 200, said

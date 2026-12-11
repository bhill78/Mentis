"""A run's permission question that nothing can consume any more is closed.

Run consent (and the policy that asked the owner a run's permission question)
was retired on 2026-12-10. A question it left open in a Brain is history: a
server starting closes it as lapsed (`runs.retire_unconsumable`), and a late
answer to it is refused. Lapsed is not answered and not withdrawn: Needs You
drops it, nothing is allowed, and every other decision is left as it is.
"""

from __future__ import annotations

import json
import urllib.request

from mentis.operational.runs import retire_unconsumable
from tests._loop import a_conversation, say, world  # noqa: F401


def _get(world, path):
    req = urllib.request.Request(world["base"] + path, headers={"X-Mentis-Client": "1"})
    with urllib.request.urlopen(req) as r:
        return json.loads(r.read())


def _post(world, path, body):
    req = urllib.request.Request(world["base"] + path, method="POST",
                                 data=json.dumps(body).encode(),
                                 headers={"Content-Type": "application/json",
                                          "X-Mentis-Client": "1"})
    with urllib.request.urlopen(req) as r:
        return json.loads(r.read())


def _needs_you(world):
    return {i["key"] for i in _get(world, "/fluid/api/needs-you/items")["items"]}


def _question(world, form):
    return world["cv"].decision_form(form)["questions"][0]


def _left_open(world):
    """A permission question as the retired policy wrote it, on a run of owner-asked work,
    whose server died before it was answered or closed."""
    from mentis.worker import _decision_form
    cv = world["cv"]
    cid = a_conversation(world)
    turn = say(world, cid, "work on the repository")["turn"]
    exp = cv.expect(turn, of=world["steward"], kind="result", by=world["who"]["@brian"])
    start = cv.record_act(actor=world["steward"], act="execution-started", conversation=cid,
                          turn=turn, execution="inst-c", runtime="claude", caused_by=exp,
                          because="test", detail={"workspace": "C:/repo"})
    s = cv._act(start)

    def act(name, **kw):
        kw.setdefault("caused_by", exp)
        return cv.record_act(actor=s["actor"], act=name, execution="inst-c",
                             runtime="claude", **kw)

    got = _decision_form(
        cv, {"because": "the agent asked permission for this while it works",
             "questions": [{"question": "steward asks to write notes.txt?",
                            "because": "it waits for your answer",
                            "options": [{"label": "Allow once", "consequence": "x"},
                                        {"label": "Deny", "consequence": "y"}]}],
             "on": turn},
        actor=s["actor"], parent=exp, here=cid, wrote=None, act=act, where=lambda c: c,
        form_detail={"permission": True, "run": start,
                     "tool": {"title": "Write notes", "kind": "execute"},
                     "operation": {"summary": "Write notes"}},
        execution="inst-c")
    return cid, exp, start, got["form"]


def test_a_server_start_closes_only_what_a_dead_server_left(world):
    cid, exp, run, orphan = _left_open(world)
    cv = world["cv"]
    assert _question(world, orphan)["open"] and orphan in _needs_you(world)
    asking = say(world, cid, "which way should this go?")["turn"]
    genuine = cv.expect(asking, of=world["who"]["@brian"], kind="decision",
                        by=world["steward"])
    assert cv.retire_permission_question(genuine, reason="run-ended") is None
    retired = retire_unconsumable(cv)
    assert len(retired) == 1
    q = _question(world, orphan)
    assert q["lapsed"]["reason"] == "server-restarted" and q["lapsed"]["by"] == "mentis"
    assert not q["open"] and not q["answered"] and q["withdrawn"] is None
    assert orphan not in _needs_you(world)
    assert not cv.expectation_state(genuine)["response_present"]
    assert genuine in _needs_you(world)
    # once: a second start finds nothing to close
    assert retire_unconsumable(cv) == []


def test_a_late_answer_to_a_lapsed_question_is_refused(world):
    cid, exp, run, form = _left_open(world)
    cv = world["cv"]
    retire_unconsumable(cv)
    drawn = cv.decision_form(form)
    q = drawn["questions"][0]
    late = _post(world, f"/api/conversations/{cid}/turns",
                 {"author": world["who"]["@brian"], "text": "Allow once",
                  "action": "record-only", "replies_to": drawn["post"], "addressed_to": [],
                  "chose": {"expectation": q["expectation"], "option": 0,
                            "label": "Allow once"}})
    assert "no longer asked" in late["error"] and late["lapsed"]
    assert not [a for a in cv.history(caused_by=q["expectation"])
                if a["act"] == "decision-answered"]
    assert not [a for a in cv.history(caused_by=exp) if a["act"] == "work-resumed"]
    assert _question(world, form)["answer"] is None

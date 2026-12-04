"""`withdraw_decision` acts only where the run may act, and only on its own questions.

rev2 F1 (12-04): the only check was that the question's asker is the same PARTICIPANT, and one
participant runs in many pieces of work, so a run dispatched into Conversation B closed the owner's
open decision in Conversation A. The question's Conversation must now pass the run's `_where` (the
Conversation it was dispatched into, or one this execution opened), as every other act on an
existing expectation does. Each refusal changes nothing in the record.
"""
from __future__ import annotations

import pytest

from mentis.worker import NotPermitted
from tests._loop import _coordinator, _written, a_conversation, world  # noqa: F401

QUESTION = "Ship the candidate as it is?"
OPTIONS = [{"label": "Ship it", "consequence": "it goes out today"},
           {"label": "Wait", "consequence": "nothing ships until it is corrected"}]


def _op(world, name, args, grant):
    from mentis.web import _surface
    from mentis.worker import _operate
    return _operate(_surface(world["state"]), name, args, grant)


def _ask(world, grant):
    out = _op(world, "request_decision", {
        "question": QUESTION, "options": OPTIONS, "because": "only the owner can choose",
        "presentation": {"version": 1, "type": "action_approval",
                         "scope": "Ship this synthetic candidate today or defer shipment.",
                         "stages": ["deployment"], "primary": None,
                         "primary_reason": "Fixture shipment decision."}}, grant)
    return out["expectation"]


def _closed(world, q):
    return any(c.get("act") == "expectation-met" for c in world["cv"]._children(q))


def _refused(world, q, grant):
    before = _written(world)
    with pytest.raises(NotPermitted) as got:
        _op(world, "withdraw_decision", {"questions": [q], "because": "not needed"}, grant)
    assert not _closed(world, q), "the refused withdrawal closed the question"
    assert _written(world) == before, "a refusal wrote something"
    return str(got.value)


def test_a_run_in_another_conversation_cannot_withdraw_its_participants_question(world):
    cv = world["cv"]
    coach = cv.create_participant("@Coach")
    a, b = a_conversation(world, "A: shipping"), a_conversation(world, "B: unrelated work")
    _, _, grant_a = _coordinator(world, a, carrier=coach)
    _, _, grant_b = _coordinator(world, b, carrier=coach)
    q = _ask(world, grant_a)
    assert cv._act(q)["conversation"] == a
    said = _refused(world, q, grant_b)
    assert "dispatched into" in said and a in said


def test_another_askers_question_in_the_same_conversation_is_refused(world):
    cv = world["cv"]
    coach, other = cv.create_participant("@Coach"), cv.create_participant("@Other")
    a = a_conversation(world, "A")
    _, _, grant_coach = _coordinator(world, a, carrier=coach)
    _, _, grant_other = _coordinator(world, a, carrier=other)
    q = _ask(world, grant_other)
    assert "asked by somebody else" in _refused(world, q, grant_coach)


def test_the_owners_own_decision_is_refused(world):
    cv = world["cv"]
    coach = cv.create_participant("@Coach")
    a = a_conversation(world, "A")
    _, parent, grant = _coordinator(world, a, carrier=coach)
    owner = world["who"]["@brian"]
    turn = cv._act(parent)["turn"]
    q = cv.expect(turn, of=owner, kind="decision", by=owner, because="the owner's own",
                  conversation=a)
    assert "asked by somebody else" in _refused(world, q, grant)


def test_the_run_that_asked_withdraws_it_where_it_was_asked(world):
    cv = world["cv"]
    coach = cv.create_participant("@Coach")
    a = a_conversation(world, "A")
    _, _, grant_a = _coordinator(world, a, carrier=coach)
    q = _ask(world, grant_a)
    out = _op(world, "withdraw_decision",
              {"questions": [q], "because": "replaced", "superseded_by": ["opr-x"]}, grant_a)
    assert out["withdrawn"] == [q] and _closed(world, q)
    met = [c for c in cv._children(q) if c.get("act") == "expectation-met"]
    assert met[0]["conversation"] == a
    assert met[0]["detail"]["lapsed"] == {"reason": "withdrawn-by-asker", "by": coach,
                                          "superseded_by": ["opr-x"]}


def test_one_question_out_of_place_refuses_the_whole_withdrawal(world):
    cv = world["cv"]
    coach = cv.create_participant("@Coach")
    a, b = a_conversation(world, "A"), a_conversation(world, "B")
    _, _, grant_a = _coordinator(world, a, carrier=coach)
    _, _, grant_b = _coordinator(world, b, carrier=coach)
    here, there = _ask(world, grant_b), _ask(world, grant_a)
    before = _written(world)
    with pytest.raises(NotPermitted):
        _op(world, "withdraw_decision", {"questions": [here, there], "because": "x"}, grant_b)
    assert not _closed(world, here) and not _closed(world, there)
    assert _written(world) == before

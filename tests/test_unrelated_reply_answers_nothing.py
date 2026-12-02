"""A request counts as answered only when a response or an explicit resolution addresses THAT request.

THE DEFECT (owner decision, 2026-12-01 18:55). A request with no Turn was compared with every reply link
in the record (`_replies_to(None)`), so once its responder had replied to anything, anywhere, the request
read as answered and disappeared from Needs You. An unrelated reply must never do that.
"""

from __future__ import annotations

from tests._loop import a_conversation, say, world  # noqa: F401


def _turnless_request(world, cid, who):
    cv = world["cv"]
    return cv.expect(None, of=who, kind="decision", by=world["who"]["@brian"],
                     conversation=cid, because="needs a choice")


def test_an_unrelated_reply_does_not_answer_a_request_with_no_turn(world):
    cv = world["cv"]
    cid = a_conversation(world)
    ada = cv.create_participant("@Ada")
    request = _turnless_request(world, cid, ada)
    assert cv.expectation_state(request)["response_present"] is False
    first = say(world, cid, "something else", action="record-only")["turn"]
    say(world, cid, "an unrelated reply", action="record-only", author=ada, replies_to=first)
    state = cv.expectation_state(request)
    assert state["response_present"] is False
    assert state["replies_from_expected"] == []
    assert cv._replies_to(None) == []


def test_an_explicit_resolution_still_answers_a_request_with_no_turn(world):
    cv = world["cv"]
    cid = a_conversation(world)
    ada = cv.create_participant("@Ada")
    request = _turnless_request(world, cid, ada)
    cv._c.record_operational(actor=ada, act="expectation-met", conversation=cid,
                             because="done", caused_by=request, about=[request], detail={})
    assert cv.expectation_state(request)["response_present"] is True


def test_a_reply_to_the_requests_own_turn_still_answers_it(world):
    cv = world["cv"]
    cid = a_conversation(world)
    ada = cv.create_participant("@Ada")
    asked = say(world, cid, "@Ada what do you think?", action="record-only")["turn"]
    request = cv.expect(asked, of=ada, kind="decision", by=world["who"]["@brian"])
    assert cv.expectation_state(request)["response_present"] is False
    say(world, cid, "my view", action="record-only", author=ada, replies_to=asked)
    assert cv.expectation_state(request)["response_present"] is True


def test_a_withdrawal_by_the_responder_closes_a_request_with_no_turn(world):
    cv = world["cv"]
    cid = a_conversation(world)
    ada = cv.create_participant("@Ada")
    request = _turnless_request(world, cid, ada)
    other = cv.expect(None, of=ada, kind="decision", by=world["who"]["@brian"],
                      conversation=cid, because="a second, unrelated ask")
    cv._c.record_operational(actor=ada, act="expectation-met", conversation=cid,
                             because="not needed", caused_by=request, about=[request],
                             detail={"withdrawn": True})
    state = cv.expectation_state(request)
    assert state["response_present"] is True and state["withdrawn"] is not None
    # the withdrawal addresses THAT request only
    assert cv.expectation_state(other)["response_present"] is False


def test_the_imported_record_copy_of_the_rule_agrees(world):
    from mentis.spine import imported
    cv = world["cv"]
    cid = a_conversation(world)
    ada = cv.create_participant("@Ada")
    request = _turnless_request(world, cid, ada)
    first = say(world, cid, "something else", action="record-only")["turn"]
    say(world, cid, "an unrelated reply", action="record-only", author=ada, replies_to=first)
    assert imported._open_here(cv._c, cv._act(request), ada, {}) is True

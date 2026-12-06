"""demoE E2-4 (12-06): `delegate` accepted any id of the run's lineage as `review_of`; E2's
Caretaker named the Builder's `work-delegated` act, so no verdict of that review could count.

`delegate` now reads a `work-delegated` act as the Work it handed out (the gate reads it the same
way), and refuses any other act in words.
"""

from __future__ import annotations

import pytest

from tests._loop import a_conversation, runs, say, world  # noqa: F401


def _delegated_work(world, runs):
    from mentis.web import _surface
    from mentis.worker import _operate

    cv = world["cv"]
    ada = world["who"]["@Ada"]
    cid = a_conversation(world)
    asked = say(world, cid, "@Ada coordinate it", action="ask-participant",
                dispatch=[{"participant": ada, "work": "coordinate it", "runtime": "codex"}])
    builder = cv.create_participant("@Builder")
    built = _operate(_surface(world["state"]), "delegate",
                     {"participant": builder, "work": "build it"}, runs[-1])
    return cv, asked["expectations"][0], built


def test_review_of_the_work_delegated_act_is_recorded_as_the_work_it_handed_out(world, runs):
    from mentis.web import _surface
    from mentis.worker import _operate

    cv, parent, built = _delegated_work(world, runs)
    assert built["delegation"] != built["expectation"]
    reviewer = cv.create_participant("@Independent")
    asked = _operate(_surface(world["state"]), "delegate",
                     {"participant": reviewer, "work": "review the build",
                      "review_of": built["delegation"]}, runs[-1])
    repo = cv._act(asked["expectation"])["detail"]["repository"]
    assert repo["review_of"] == built["expectation"]


def test_review_of_an_act_that_is_not_a_work_is_refused_in_words(world, runs):
    from mentis.web import _surface
    from mentis.worker import NotPermitted, _operate

    cv, parent, built = _delegated_work(world, runs)
    # an act of this lineage that is neither a Work nor the delegation of one
    other = cv.record_act(actor=world["who"]["@Ada"], act="note-recorded", caused_by=parent,
                          detail={"text": "a note"})
    reviewer = cv.create_participant("@Independent")
    with pytest.raises(NotPermitted) as refused:
        _operate(_surface(world["state"]), "delegate",
                 {"participant": reviewer, "work": "review it", "review_of": other}, runs[-1])
    words = str(refused.value)
    assert "note-recorded" in words and "not a Work" in words and "expectation" in words, words


def test_review_of_the_work_itself_is_unchanged(world, runs):
    from mentis.web import _surface
    from mentis.worker import _operate

    cv, parent, built = _delegated_work(world, runs)
    reviewer = cv.create_participant("@Independent")
    asked = _operate(_surface(world["state"]), "delegate",
                     {"participant": reviewer, "work": "review the build",
                      "review_of": built["expectation"]}, runs[-1])
    assert cv._act(asked["expectation"])["detail"]["repository"]["review_of"] == built["expectation"]
    asked = _operate(_surface(world["state"]), "delegate",
                     {"participant": reviewer, "work": "review mine", "review_of": parent}, runs[-1])
    assert cv._act(asked["expectation"])["detail"]["repository"]["review_of"] == parent

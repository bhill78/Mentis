"""An implicit Reviewer-Persona delegation is a gate-countable review."""

from __future__ import annotations

import pathlib
import sqlite3
import sys

from tests._loop import a_conversation, runs, say, world  # noqa: F401

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "tools" / "env"))
import acceptance as ac  # noqa: E402


def test_an_implicit_reviewer_persona_verdict_counts_for_the_delegating_work(
        world, runs):
    from mentis.web import _surface
    from mentis.worker import _operate

    cv = world["cv"]
    ada = world["who"]["@Ada"]
    cid = a_conversation(world)
    asked = say(world, cid, "@Ada implement it", action="ask-participant",
                dispatch=[{"participant": ada, "work": "implement it",
                           "runtime": "codex"}])
    work = asked["expectations"][0]
    reviewer = cv.create_participant("@Independent")
    persona = cv.define_persona("Independent Reviewer", "Review the change.")
    delegated = _operate(
        _surface(world["state"]), "delegate",
        {"participant": reviewer, "work": "review the change", "persona": persona},
        runs[-1])
    request = delegated["expectation"]
    assert cv._act(request)["detail"]["repository"]["review_of"] == work

    cv.record_act(
        actor=reviewer, act="review-verdict", conversation=cid,
        caused_by=request, about=[request], execution="review-run",
        runtime="claude", detail={"verdict": "pass", "commit": "abcdef0",
                                  "runtime": "claude", "summary": "accepted"})
    with sqlite3.connect(pathlib.Path(runs[-1]["corpus"]) / "corpus.db") as con:
        verdicts = ac._brain_verdicts(con)
    assert len(verdicts) == 1
    assert verdicts[0]["head"] == "abcdef0"
    assert verdicts[0]["lane"] == f"mentis:{work}"

"""Evidence-informed operational selection (owner, 2026-12-03; LEARNING-FROM-
WORK recommendation 6 as authorized): among places selection already found
eligible within the owner's standing policy, comparable recorded work may pass
over one it shows to be evidently worse. Absent, insufficient, conflicting or
non-comparable evidence is no preference, and nothing here writes suitability.
"""
import threading

import pytest

from mentis import evidence as E
from mentis import suitability as S
from mentis.core import requirements as R
from mentis.core.service import MentisService
from mentis.execution import FakeExecution
from tests._catalogue_world import backend, model
from tests.test_outcome_evidence import act, owner_verdict, review, start, work
from tests.test_suitability import cv  # noqa: F401


def tally(runtime, model_, attempts, verified, rejected, corrected=0, cost=None):
    return {"runtime": runtime, "model": model_, "attempts": attempts,
            "verified": verified, "rejected": rejected, "corrected": corrected,
            "cost": float(cost or 0.0), "cost_reported": attempts if cost is not None else 0,
            "currency": "USD" if cost is not None else None, "evidence": []}


PLACES = [("claude", "claude", "m-a"), ("codex", "codex", "m-b")]


def test_absent_evidence_is_no_preference():
    got = E.prefer(PLACES, [])
    assert got["deferred"] == {} and got["places"] == {"claude": None, "codex": None}
    assert "too little" in got["said"]


def test_insufficient_evidence_is_no_preference():
    got = E.prefer(PLACES, [tally("claude", "m-a", 3, 3, 0), tally("codex", "m-b", 9, 0, 9)])
    assert got["deferred"] == {}                  # claude has fewer than MIN_ATTEMPTS


def test_a_clear_lead_defers_the_evidently_worse_place():
    got = E.prefer(PLACES, [tally("claude", "m-a", 6, 5, 1, corrected=1),
                            tally("codex", "m-b", 6, 1, 4, corrected=3)])
    assert set(got["deferred"]) == {"codex"}
    assert got["deferred"]["codex"].startswith("comparable recorded work favours claude")
    assert "score" not in str(got)


def test_conflicting_evidence_is_no_preference():
    got = E.prefer(PLACES, [tally("claude", "m-a", 6, 5, 1, corrected=4),
                            tally("codex", "m-b", 6, 1, 4, corrected=1)])
    assert got["deferred"] == {} and "more corrected" in got["said"]


def test_evidence_about_another_model_is_not_comparable():
    got = E.prefer(PLACES, [tally("claude", "m-a", 6, 6, 0),
                            tally("codex", "m-OTHER", 6, 0, 6)])
    assert got["deferred"] == {} and got["places"]["codex"] is None


def test_equal_outcomes_at_much_less_cost_per_verified_outcome():
    got = E.prefer(PLACES, [tally("claude", "m-a", 4, 4, 0, cost=2.0),
                            tally("codex", "m-b", 4, 4, 0, cost=8.0)])
    assert set(got["deferred"]) == {"codex"} and "less cost" in got["deferred"]["codex"]
    unknown = E.prefer(PLACES, [tally("claude", "m-a", 4, 4, 0, cost=2.0),
                                tally("codex", "m-b", 4, 4, 0)])
    assert unknown["deferred"] == {}               # a cost not reported is unknown, not zero


def test_never_every_place():
    three = PLACES + [("kimi", "kimi", "m-c")]
    got = E.prefer(three, [tally("claude", "m-a", 6, 3, 3), tally("codex", "m-b", 6, 3, 3, cost=1.0),
                           tally("kimi", "m-c", 6, 3, 3, cost=1.0)])
    assert len(got["deferred"]) < 3


# -- reading comparable work from the record --------------------------------------------

def _attempt(cv, *, persona="ent-persona00001", requires=(), exploratory=False,
             model_="m-a", runtime="claude", verdict=None, retry=False, cost=None):
    req = {"requires": list(requires), "solution": {"value": "specified"},
           "reasoning": {"value": "substantial"}}
    if exploratory:
        req["exploratory"] = {"value": True}
    exp = work(cv, persona=persona, workflow="ent-wf0000000001", requirements=req)
    for k in range(2 if retry else 1):
        begun = cv.record_act(actor="builder", act="execution-started", runtime=runtime,
                              execution=f"x-{exp}-{k}", caused_by=exp,
                              detail={"effective_model": model_, "persona": persona})
        act(cv, "result-returned", begun, execution=f"x-{exp}-{k}", terminal="reported_done",
            **({"cost": {"amount": cost, "currency": "USD"}} if cost is not None else {}))
    if verdict == "pass":
        review(cv, exp, "pass")
    elif verdict == "rejected":
        owner_verdict(cv, exp, "rejected")
    return exp


def test_comparable_counts_only_comparable_attempts(cv):
    for _ in range(3):
        _attempt(cv, verdict="pass", cost=1.5)
    _attempt(cv, verdict="rejected", retry=True)
    _attempt(cv, persona="ent-persona00002", verdict="rejected")      # another Persona
    _attempt(cv, requires=["build_ui"], verdict="rejected")            # other capabilities
    _attempt(cv, exploratory=True, verdict="rejected")                 # exploratory work
    mine = _attempt(cv)
    profile = E.work_profile(cv, mine)
    assert profile == {"persona": "ent-persona00001", "workflow": "ent-wf0000000001",
                       "requires": [], "solution": "specified", "reasoning": "substantial"}
    got = E.comparable(cv, profile, exclude=mine)
    assert len(got) == 1
    t = got[0]
    assert (t["runtime"], t["model"], t["attempts"], t["verified"], t["rejected"],
            t["corrected"], t["cost_reported"]) == ("claude", "m-a", 5, 3, 1, 1, 3)
    assert t["cost"] == 4.5


def test_exploratory_work_is_never_steered_by_evidence(cv):
    exp = _attempt(cv, exploratory=True)
    assert E.work_profile(cv, exp) is None
    assert E.comparable(cv, None) == []


def test_comparable_reads_follow_the_bound_not_the_history(cv):
    """THE TENFOLD-HISTORY GUARD for the dispatch-time read."""
    for _ in range(4):
        _attempt(cv, verdict="pass")
    mine = _attempt(cv)
    store = cv._c._store

    def statements():
        seen = []
        store._conn.set_trace_callback(seen.append)
        try:
            E.comparable(cv, E.work_profile(cv, mine), exclude=mine)
        finally:
            store._conn.set_trace_callback(None)
        return [q for q in seen if q and q.lstrip().upper().startswith("SELECT")]

    small = len(statements())
    for _ in range(3 * E.COMPARABLE_MOST):
        _attempt(cv, persona="ent-persona00009")          # history that is not comparable
    for _ in range(2 * E.COMPARABLE_MOST):
        _attempt(cv, verdict="pass")
    large = len(statements())
    # At most COMPARABLE_MOST requests answered, however many are comparable.
    assert large <= small * (E.COMPARABLE_MOST + 1)
    assert large <= 1 + E.COMPARABLE_SCAN + E.COMPARABLE_MOST * 60


# -- selection ----------------------------------------------------------------------------

def _svc(tmp_path):
    ex = FakeExecution([backend("claude", [model("claude-sonnet-5")]),
                        backend("codex", [model("claude-sonnet-5")])])
    svc = MentisService(str(tmp_path / "instances"), execution=ex)
    svc._capacity_read(threading.Event())
    return svc


def _select(svc, **kw):
    req, _ = R.derive(solution="specified", reasoning="substantial")
    return svc.execution_select(need=R.need(req), requirements=req,
                                standing=[dict(s) for s in S.LEGACY_STANDING], **kw)


def _cands(sel):
    return {(c["runtime"], c["model"]): c for c in sel.inputs["selection"]["candidates"]}


def test_selection_without_evidence_is_unchanged(tmp_path):
    svc = _svc(tmp_path)
    sel = _select(svc)
    assert "evidence" not in sel.inputs
    # Evidence about nothing eligible here is no evidence: recorded exactly as before.
    other = _select(_svc(tmp_path / "b"), evidence={"profile": {}, "tallies": [
        tally("kimi", "m-x", 9, 9, 0)]})
    assert "evidence" not in other.inputs and other.because == sel.because


@pytest.mark.parametrize("worse", ["claude", "codex"])
def test_selection_passes_over_what_comparable_work_shows_worse(tmp_path, worse):
    svc = _svc(tmp_path)
    better = "codex" if worse == "claude" else "claude"
    evidence = {"profile": {"persona": None}, "tallies": [
        tally(better, "claude-sonnet-5", 6, 5, 1), tally(worse, "claude-sonnet-5", 6, 1, 5)]}
    sel = _select(svc, evidence=evidence)
    assert sel.runtime == better
    assert sel.inputs["evidence"]["deferred"] == {
        worse: sel.inputs["evidence"]["deferred"][worse]}
    why = _cands(sel)[(worse, "claude-sonnet-5")]["why"]
    assert "comparable recorded work favours " + better in why
    assert any("comparable recorded work" in b for b in sel.because)


def test_selection_with_insufficient_evidence_chooses_as_before(tmp_path):
    svc = _svc(tmp_path)
    plain = _select(svc).runtime
    svc2 = _svc(tmp_path / "again")
    sel = _select(svc2, evidence={"profile": {}, "tallies": [tally("claude", "claude-sonnet-5", 2, 0, 2)]})
    assert sel.runtime == plain and sel.inputs["evidence"]["deferred"] == {}


def test_a_named_runtime_is_never_overridden_by_evidence(tmp_path):
    svc = _svc(tmp_path)
    evidence = {"profile": {}, "tallies": [tally("codex", "claude-sonnet-5", 6, 6, 0),
                                           tally("claude", "claude-sonnet-5", 6, 0, 6)]}
    assert _select(svc, runtime="claude", evidence=evidence).runtime == "claude"


def test_evidence_never_changes_suitability(tmp_path, cv):
    before = S.standing(cv)
    for _ in range(5):
        _attempt(cv, verdict="rejected")
    mine = _attempt(cv)
    E.comparable(cv, E.work_profile(cv, mine), exclude=mine)
    assert S.standing(cv) == before
    assert not cv.history(act="suitability-proposed")

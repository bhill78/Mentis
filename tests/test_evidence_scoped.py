"""`per_execution(cv, expectation=X)` reads only X's part of the record and
answers exactly what the whole-record reading answers, filtered to X
(incident 2026-11-28: the whole-record read, once per prior request on every
delegate, was 40% of DAY-TO-DAY's GIL under four or five agents)."""
import random

import pytest

from mentis import evidence as E
from tests.test_suitability import cv  # noqa: F401


def whole(cv, x):
    acts, positions, requests, verdicts = E._whole_reads(cv)
    return [r for r in E._attempts(acts, positions, requests, verdicts)
            if r["expectation"] == x]


def rec(cv, act, actor="builder", **kw):
    kw.setdefault("about", ())
    kw["about"] = kw["about"] or ()
    return cv.record_act(actor=actor, act=act, **kw)


def work(cv, because="build the thing", **detail):
    return rec(cv, "expectation-recorded", actor="owner", because=because,
               detail=detail)


def start(cv, cause, execution, model="m", about=(), actor="builder"):
    return rec(cv, "execution-started", actor=actor, runtime="codex",
               execution=execution, caused_by=cause, about=about,
               detail={"effective_model": model, "selected_effort": "medium"})


def everything_equal(cv, ids):
    checked = 0
    for x in ids:
        scoped, expected = E.per_execution(cv, expectation=x), whole(cv, x)
        assert len(scoped) == len(expected), (x, scoped, expected)
        for got, want in zip(scoped, expected):
            assert got == want, (x, {k: (got.get(k), want.get(k)) for k in want
                                     if got.get(k) != want.get(k)})
        checked += bool(scoped)
    return checked


def test_scoped_equals_whole_on_shapes_the_record_holds(cv):
    """Shared handles, retries, before-start failures, reconciliation (also
    across requests), owner verdicts naming a result, review_of and
    delegated reviews, an implementer's own verdict, stops, a met naming
    only its request, a legacy start found by `about`, claimed_by alone."""
    x1, x2, x3, x4, x5, x6 = (work(cv) for _ in range(6))
    s1 = start(cv, x1, "session")
    r1 = rec(cv, "result-returned", caused_by=s1, execution="session",
             detail={"terminal": "reported_done"})
    c1 = rec(cv, "outcome-claimed", caused_by=x1, execution="session",
             about=[x1], detail={"result": "met", "claimed_by": "session"})
    s2 = start(cv, x2, "session")                    # x2 reuses x1's handle
    delegation = rec(cv, "work-delegated", actor="owner", caused_by=x2)
    # caused by neither a request nor a start: attributed by handle alone
    rec(cv, "result-returned", caused_by=delegation, execution="session",
        detail={"terminal": "failed"})
    s1b = start(cv, x1, "session", model="m2")       # x1's retry
    rec(cv, "expectation-met", caused_by=x1, execution="session",
        detail={"reconciled_from": c1, "reconciled_by": "mentis"})
    # x6's met reconciles x1's claim, on its handle: x1's evidence, not x6's
    rec(cv, "expectation-met", caused_by=x6, execution="session",
        detail={"reconciled_from": c1, "reconciled_by": "mentis"})
    review_req = work(cv, repository={"review_of": x1})
    rec(cv, "review-verdict", actor="reviewer", caused_by=review_req,
        about=[review_req], detail={"verdict": "pass"})
    rec(cv, "review-verdict", actor="builder", caused_by=review_req,
        about=[review_req], detail={"verdict": "pass"})
    rec(cv, E.RESULT_VERDICT, actor="owner", caused_by=x1, about=[x1],
        detail={"verdict": "rejected", "result": r1})
    rec(cv, E.RESULT_VERDICT, actor="owner", caused_by=x2, about=[x2],
        detail={"verdict": "accepted", "result": r1})   # names x1's result
    rec(cv, "delivery-failed", caused_by=x3,
        detail={"before_execution_started": True, "stage": "selection-or-summon"},
        because="every eligible runtime is exhausted")
    s3 = start(cv, x3, "h3")
    rec(cv, "delivery-failed", caused_by=s3, execution="h3",
        detail={"terminal": "failed", "runtime_evidence": {"error_kind": "backend_exited"}})
    rec(cv, "execution-stop-asked", actor="owner", caused_by=s3, execution="h3")
    child_delegation = rec(cv, "work-delegated", actor="owner", caused_by=x4)
    child = rec(cv, "expectation-recorded", actor="owner", caused_by=child_delegation,
                because="review the change", detail={})
    rec(cv, "work-delegated", actor="owner", caused_by=child_delegation,
        about=[child])
    s4 = start(cv, x4, "h4")
    rec(cv, "outcome-claimed", caused_by=x4, about=[x4], detail={"result": "met"})
    rec(cv, "expectation-met", caused_by=x4)       # names only its request
    rec(cv, "review-verdict", actor="reviewer", caused_by=child, about=[child],
        detail={"verdict": "block"})
    start(cv, x4, "h4b")                           # retry after the review began
    rec(cv, "review-verdict", actor="builder", caused_by=child, about=[child],
        execution="h4", detail={"verdict": "pass"})
    legacy_cause = rec(cv, "work-delegated", actor="owner", caused_by=None)
    s5 = start(cv, legacy_cause, "h5", about=[x5])  # found by `about` only
    rec(cv, "result-returned", caused_by=s5, execution="h5",
        detail={"terminal": "reported_done"})
    rec(cv, "delivery-failed", caused_by=x5, execution=None,
        detail={"claimed_by": "h5", "terminal": "failed"})
    del s2, s1b, s4

    ids = [x1, x2, x3, x4, x5, x6, child, review_req, legacy_cause, delegation]
    assert everything_equal(cv, ids) >= 5
    rows = E.per_execution(cv, expectation=x1)
    assert [r["started"] for r in rows] == [s1, rows[1]["started"]]
    assert E.per_execution(cv, expectation=x6) == []


@pytest.mark.parametrize("seed", range(6))
def test_scoped_equals_whole_on_random_records(cv, seed):
    """Random records over a few requests and handles: every request, and
    every other act asked about, reads the same scoped as whole."""
    rnd = random.Random(seed)
    requests, acts, handles = [], [], ["h1", "h2", "h3"]
    for _ in range(4):
        requests.append(work(cv))
    starts, facts = [], {}
    for _ in range(160):
        kind = rnd.random()
        x = rnd.choice(requests)
        h = rnd.choice(handles)
        if kind < 0.08:
            parent = rnd.choice(acts) if acts and rnd.random() < 0.5 else None
            detail = ({"repository": {"review_of": rnd.choice(requests)}}
                      if rnd.random() < 0.4 else {})
            requests.append(rec(cv, "expectation-recorded", actor="owner",
                                caused_by=parent, detail=detail,
                                because=rnd.choice(["review the work",
                                                    "build it"])))
            acts.append(requests[-1])
        elif kind < 0.25:
            if rnd.random() < 0.1 and acts:
                s = start(cv, rnd.choice(acts), h, about=[x])
            else:
                s = start(cv, x, h, actor=rnd.choice(["builder", "other"]))
            starts.append((s, h))
            acts.append(s)
        elif kind < 0.75:
            name = rnd.choice(E._FACTS)
            choice = rnd.random()
            if starts and choice < 0.4:
                cause, h = rnd.choice(starts)
            elif choice < 0.7:
                cause = x
            else:
                cause = rnd.choice(acts) if acts else x
            detail = {}
            if name == "delivery-failed" and rnd.random() < 0.3:
                detail["before_execution_started"] = True
            execution = h if rnd.random() < 0.8 else None
            if facts and rnd.random() < 0.25:
                # as `completion.reconcile` writes one: under the act it
                # reconciles from, on that act's handle
                ref = rnd.choice(list(facts))
                detail["reconciled_from"] = ref
                cause, execution = facts[ref]
            if execution:
                detail["claimed_by"] = execution
            acts.append(rec(cv, name, caused_by=cause, execution=execution,
                            detail=detail))
            facts[acts[-1]] = (cause, execution)
        elif kind < 0.87:
            acts.append(rec(cv, E.RESULT_VERDICT, actor="owner", caused_by=x,
                            about=[x], detail={
                                "verdict": rnd.choice(["accepted", "rejected"]),
                                "result": rnd.choice(acts) if acts and rnd.random() < 0.5 else None}))
        else:
            r = rnd.choice(requests)
            acts.append(rec(cv, "review-verdict",
                            actor=rnd.choice(["reviewer", "builder", "other"]),
                            caused_by=r, about=[r],
                            execution=rnd.choice([None, *handles]),
                            detail={"verdict": rnd.choice(["pass", "block"])}))
    others = rnd.sample(acts, min(15, len(acts)))
    assert everything_equal(cv, requests + others) >= 1


def test_unscoped_reads_the_whole_record_as_before(cv):
    x = work(cv)
    s = start(cv, x, "h")
    rows = E.per_execution(cv)
    assert [r["started"] for r in rows if r["expectation"] == x] == [s]
    acts, positions, requests, verdicts = E._whole_reads(cv)
    assert rows == E._attempts(acts, positions, requests, verdicts)


def test_scoped_read_does_not_read_the_whole_record(cv, monkeypatch):
    """Asked about one expectation, nothing reads every act of `_ACTS`, and
    the whole-record verdict index is not built."""
    x = work(cv)
    start(cv, x, "h")
    seen = []
    real = cv.history

    def history(**kw):
        seen.append(kw)
        return real(**kw)
    monkeypatch.setattr(cv, "history", history)
    import mentis.operational.completion as completion
    monkeypatch.setattr(completion, "verdict_index",
                        lambda *a, **k: pytest.fail("whole-record verdict index"))
    E.substantive_failure(cv, x)
    for kw in seen:
        assert set(kw) - {"act"}, f"unscoped read {kw}"


def test_scoped_read_never_scans_a_table(cv):
    """Owner, 2026-11-28: an ordinary operation's cost must not grow with
    unrelated history. Every statement the scoped read runs is planned by
    SQLite as an indexed SEARCH -- no SCAN of any table -- including the
    `about`/`detail` lookups, which the reference index answers."""
    import re
    import sqlite3
    x = work(cv)
    s = start(cv, x, "h")
    rec(cv, "result-returned", caused_by=s, execution="h",
        detail={"terminal": "reported_done"})
    rv = work(cv, because="review the work", repository={"review_of": x})
    rec(cv, "review-verdict", actor="reviewer", caused_by=rv, about=[rv],
        detail={"verdict": "block"})
    rec(cv, E.RESULT_VERDICT, actor="owner", caused_by=x, about=[x],
        detail={"verdict": "rejected"})
    store = cv._c._store
    seen = []
    store._conn.set_trace_callback(seen.append)
    try:
        assert E.substantive_failure(cv, x)["failure_class"] == "substantive"
        E.per_execution(cv, expectation=rv)
    finally:
        store._conn.set_trace_callback(None)
    selects = [q for q in seen if q and q.lstrip().upper().startswith("SELECT")]
    assert any("ref_index" in q for q in selects)
    plan = sqlite3.connect(f"file:{store.path}?mode=ro", uri=True)
    try:
        for q in selects:
            for row in plan.execute("EXPLAIN QUERY PLAN " + q):
                detail = row[-1]
                assert not re.match(r"SCAN (?!json_each|CONSTANT ROW)", detail), (q, detail)
    finally:
        plan.close()


def test_naming_reads_the_index_lag_and_falls_back_where_it_cannot_say(cv):
    """Acts after the index's mark (a writer that did not keep it) are still
    found, by `seq`; a target the id pattern does not take is not answered
    from the index (None), so the caller asks the way it always did."""
    x = work(cv)
    v = rec(cv, E.RESULT_VERDICT, actor="owner", caused_by=x, about=[x],
            detail={"verdict": "rejected"})
    r = work(cv, repository={"review_of": x})
    store = cv._c._store
    assert [a["id"] for a in store.operational_naming(
        x, kinds=[f"act:{E.RESULT_VERDICT}"])] == [v]
    store._conn.execute("UPDATE ref_index_mark SET op_seq = op_seq - 2")
    store._conn.execute("DELETE FROM ref_index WHERE src IN (?, ?)", (v, r))
    assert [a["id"] for a in store.operational_naming(
        x, kinds=[f"act:{E.RESULT_VERDICT}"])] == [v]
    assert [a["id"] for a in store.operational_naming(
        x, kinds=["detail:expectation-recorded"])] == [r]
    assert store.operational_naming("not-an-id", kinds=["detail:x"]) is None
    assert E.per_execution(cv, expectation=x) == whole(cv, x)

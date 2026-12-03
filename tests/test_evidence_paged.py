"""The unscoped evidence report is one bounded page (LEARNING-FROM-WORK G6:
`GET /api/evidence/models` answered 503 after 6.4 s on both servers).

Paged through, the pages count every attempt exactly once and add up to the
whole record's answer; a page reads the same few rows however long the record
is; the scopes narrow it to comparable work."""
import json

import pytest

from mentis import evidence as E
from tests.test_outcome_evidence import act, owner_verdict, result, review, start, work
from tests.test_suitability import cv  # noqa: F401


def _seed(cv):
    """Requests with several attempts, a before-start failure, verdicts, a
    Persona and a Workflow on some, Disciplines on some run ends."""
    made, tag = [], len(cv.history(act="execution-started"))   # handles unique per seed
    for i in range(7):
        exp = work(cv, **({"workflow": "ent-wf0000000001"} if i % 2 else {}),
                   routing={"requirements": {"requires": ["build_ui"] if i % 3 == 0 else []}})
        if i == 3:
            act(cv, "delivery-failed", exp, before_execution_started=True,
                stage="selection-or-summon")
        for k in range(1 + i % 2):
            begun = start(cv, exp, execution=f"h{tag}-{i}-{k}", model="m1" if i < 4 else "m2",
                          **({"persona": "ent-persona00001"} if i % 2 == 0 else {}))
            result(cv, begun, execution=f"h{tag}-{i}-{k}",
                   runtime_evidence={"disciplines": ["ent-disc00000001"] if k else []})
        if i == 2:
            owner_verdict(cv, exp, "rejected")
        if i == 4:
            review(cv, exp, "pass")
        made.append(exp)
    return made


def _whole(cv, **scope):
    """The old whole-record answer: every attempt of a recorded request."""
    rows = [r for r in E.per_execution(cv) if r["expectation"] is not None]
    keep = [r for r in rows if E._in_scope(cv, r, **scope)]
    return sorted(json.dumps(r, sort_keys=True) for r in keep)


def _paged(cv, limit, **scope):
    rows, cursor, pages = [], None, 0
    while True:
        got, page = E._page(cv, limit=limit, cursor=cursor)
        rows += [r for r in got if E._in_scope(cv, r, **scope)]
        pages += 1
        assert page["limit"] == limit and page["read"] <= limit
        cursor = page["more"]
        if cursor is None:
            return sorted(json.dumps(r, sort_keys=True) for r in rows), pages
        assert int(cursor) >= 0


@pytest.mark.parametrize("limit", [1, 2, 3, 5, 100])
def test_pages_count_each_attempt_once_and_add_up_to_the_whole(cv, limit):
    _seed(cv)
    paged, pages = _paged(cv, limit)
    assert paged == _whole(cv)
    assert len(paged) == len(set(paged))
    if limit == 1:
        assert pages > len(paged)          # every dispatch act read, one a page


def test_report_page_totals_equal_the_whole_record(cv):
    _seed(cv)
    total, cursor = 0, None
    while True:
        got = E.report(cv, limit=4, cursor=cursor)
        total += got["attempts"]
        cursor = got["page"]["more"]
        if cursor is None:
            break
    assert total == len(_whole(cv))
    one = E.report(cv)
    assert set(one) == {"models", "attempts", "page"}
    assert one["page"] == {"limit": E.PAGE_DEFAULT, "read": one["page"]["read"], "more": None}


def test_expectation_answer_is_unchanged_and_carries_no_page(cv):
    made = _seed(cv)
    got = E.report(cv, expectation=made[3])
    assert "page" not in got and got["attempts"] == 3   # before-start + two starts


@pytest.mark.parametrize("scope", [
    {"persona": "ent-persona00001"}, {"workflow": "ent-wf0000000001"},
    {"discipline": "ent-disc00000001"}, {"requires": ["build_ui"]},
    {"persona": "ent-persona00001", "requires": ["build_ui"]}])
def test_scopes_narrow_to_the_work_asked_about(cv, scope):
    _seed(cv)
    paged, _ = _paged(cv, 3, **scope)
    assert paged == _whole(cv, **scope)
    assert 0 < len(paged) < len(_whole(cv))
    assert E.report(cv, **scope)["attempts"] == len(paged)


def test_since_ends_the_page_and_until_passes_over(cv):
    made = _seed(cv)
    starts = [a for a in cv.history(act="execution-started")]
    middle = starts[len(starts) // 2]["at"]
    got = E.report(cv, since=middle)
    assert got["page"]["more"] is None
    assert 0 < got["attempts"] < len(_whole(cv))
    later = E.report(cv, until=middle - 1e-9)
    assert later["attempts"] + got["attempts"] >= len(_whole(cv)) - 1
    assert made


@pytest.mark.parametrize("kw,words", [
    ({"limit": "0"}, "limit is a whole number from 1 to 100"),
    ({"limit": "101"}, "limit is a whole number from 1 to 100"),
    ({"limit": "x"}, "limit is a whole number from 1 to 100"),
    ({"cursor": "-1"}, "cursor is not one this report gave"),
    ({"cursor": "99999999999999999999"}, "cursor is not one this report gave"),
    ({"since": "1e9"}, "since is seconds since the epoch"),
    ({"until": "1."}, "until is seconds since the epoch"),
    ({"until": " 1"}, "until is seconds since the epoch")])
def test_bad_asks_are_refused_in_words(kw, words):
    with pytest.raises(E.EvidenceAsk, match=words):
        E.asked(**kw)


def test_asked_reads_the_words():
    assert E.asked(limit="7", cursor="12", since="1.5", until="3",
                   requires=" b,a,,b ") == {"limit": 7, "cursor": 12, "since": 1.5,
                                            "until": 3.0, "requires": ["a", "b"]}


def test_a_page_reads_the_same_rows_however_long_the_record_is(cv):
    """THE TENFOLD-HISTORY GUARD: what one page reads follows the page, not
    the record, and every statement is an indexed SEARCH (no SCAN)."""
    import re
    import sqlite3
    _seed(cv)
    store = cv._c._store

    def statements():
        seen = []
        store._conn.set_trace_callback(seen.append)
        try:
            E.report(cv, limit=5, persona="ent-persona00001", workflow="ent-wf0000000001",
                     discipline="ent-disc00000001")
        finally:
            store._conn.set_trace_callback(None)
        return [q for q in seen if q and q.lstrip().upper().startswith("SELECT")]

    small = statements()
    for _ in range(9):
        _seed(cv)
    large = statements()
    assert len(large) <= len(small) + 2, (len(small), len(large))
    plan = sqlite3.connect(f"file:{store.path}?mode=ro", uri=True)
    try:
        for q in large:
            for row in plan.execute("EXPLAIN QUERY PLAN " + q):
                assert not re.match(r"SCAN (?!json_each|CONSTANT ROW)", row[-1]), (q, row[-1])
    finally:
        plan.close()

"""Lineage totals of a Work (`operational.lineage`): what it took, read from
the record -- the request, its delegated children and reviews, the later
requests that revise, continue or regard it -- with every run counted once
and every measure no run reported said as unknown, never as zero."""

from __future__ import annotations

from mentis.conversation import text as text_part
from mentis.operational import completion as C
from mentis.operational.lineage import MOST_REQUESTS, lineage
from tests._loop import a_conversation, world  # noqa: F401


def _request(world, cid, *, caused_by=None, detail=None, text="build it"):
    cv = world["cv"]
    owner = world["who"]["@brian"]
    turn = cv.say(cid, owner, [text_part(text)])
    return cv.expect(turn, of=world["steward"], kind="result", by=owner,
                     caused_by=caused_by, detail=detail or {})


def _run(cv, exp, cid, who, *, execution, end=True, detail=None):
    start = cv.record_act(actor=who, act="execution-started", conversation=cid,
                          execution=execution, runtime="claude", caused_by=exp)
    if end:
        cv.record_act(actor=who, act="result-returned", conversation=cid,
                      execution=execution, runtime="claude", caused_by=start,
                      detail={"terminal": "reported_done", **(detail or {})})
    return start


def _delegate(cv, parent, cid, who, child):
    return cv.record_act(actor=who, act="work-delegated", conversation=cid,
                         caused_by=parent, about=[child],
                         detail={"participant": who})


def _relation(value, ref):
    return {"routing": {"requirements": {"relation": {
        "value": value, "ref": ref, "source": "stated"}}}}


def test_a_work_with_no_runs_reports_nothing_as_unknown(world):
    cv = world["cv"]
    cid = a_conversation(world)
    exp = _request(world, cid)
    got = lineage(cv, exp)
    assert got["requests"]["total"] == 1 and got["requests"]["original"] == 1
    assert got["runs"]["total"] == 0
    assert got["tokens"] == {k: None for k in got["tokens"]}
    assert got["cost"] == [] and got["tokens_by_model"] == []
    assert got["time"]["execution_s"] is None and got["time"]["waiting_s"] is None
    assert got["coverage"]["missing"]["tokens"] == 0
    assert lineage(cv, "opr-000000000000") is None


def test_totals_cover_children_reviews_and_corrections_once(world):
    cv, who = world["cv"], world["steward"]
    cid = a_conversation(world)
    exp = _request(world, cid)
    _run(cv, exp, cid, who, execution="i-1", detail={
        "tokens": {"input": 100, "output": 10, "cached_read": 80},
        "tokens_cover": "main-loop",
        "tokens_by_model": [{"model": "m-a", "tokens": {"input": 120}}],
        "cost": {"amount": 1.5, "currency": "USD"}})
    # a second attempt of the same request, which reported nothing
    _run(cv, exp, cid, who, execution="i-2")
    child = _request(world, cid, caused_by=exp, text="part of it")
    _delegate(cv, exp, cid, who, child)
    _run(cv, child, cid, who, execution="i-3", detail={
        "tokens": {"input": 5, "output": 1},
        "tokens_by_model": [{"model": "m-a", "tokens": {"input": 5}},
                            {"model": "m-b", "tokens": {"output": 1}}],
        "cost": {"amount": 0.25, "currency": "USD"}})
    # a review of the original, delegated under it
    review = _request(world, cid, caused_by=exp, text="review it",
                      detail={"repository": {"review_of": exp}})
    _delegate(cv, exp, cid, who, review)
    vstart = _run(cv, review, cid, who, execution="i-4", end=False)
    cv.record_act(actor=who, act="review-verdict", conversation=cid,
                  caused_by=vstart, detail={"verdict": "block"})
    # a correction in the same Conversation, revising the child, which also
    # REGARDS the original: reachable by two paths, counted once
    fix = _request(world, cid, text="fix it", detail=_relation("revises", [child]))
    C.link_regarding(cv, fix, [exp], who)
    _run(cv, fix, cid, who, execution="i-5", detail={
        "tokens": {"input": 7}, "cost": {"amount": 2, "currency": "EUR"}})
    # discovered side work and a decision under the original are not lineage
    q = cv.say(cid, who, [text_part("which?")])
    cv.expect(q, of=world["who"]["@brian"], kind="decision", by=who,
              caused_by=exp)

    got = lineage(cv, exp)
    roles = {m["request"]: m["role"] for m in got["members"]}
    assert roles == {exp: "original", child: "delegated", review: "review",
                     fix: "correction"}
    assert got["requests"] == {"total": 4, "original": 1, "delegated": 1,
                               "review": 1, "correction": 1,
                               "continuation": 0}
    assert got["corrective_cycles"] == 1
    assert got["runs"] == {"total": 5, "ended": 4, "open": 1, "retries": 1,
                           "resumptions": 0, "failed_before_start": 0}
    assert got["verdicts"]["review_block"] == 1
    assert got["tokens"]["input"] == 112 and got["tokens"]["output"] == 11
    assert got["tokens"]["cached_read"] == 80
    assert got["tokens"]["reasoning"] is None and got["tokens"]["total"] is None
    by_model = {r["model"]: r for r in got["tokens_by_model"]}
    assert by_model["m-a"]["runs"] == 2 and by_model["m-a"]["tokens"]["input"] == 125
    assert by_model["m-b"]["tokens"]["input"] is None
    costs = {r["currency"]: r for r in got["cost"]}
    assert costs["USD"]["amount"] == 1.75 and costs["USD"]["runs"] == 2
    assert costs["USD"]["basis"] == "reported"
    assert costs["EUR"]["amount"] == 2 and costs["EUR"]["runs"] == 1
    cov = got["coverage"]
    assert cov["runs"] == 5 and cov["ended"] == 4
    assert cov["reported"]["tokens"] == 3 and cov["missing"]["tokens"] == 2
    assert cov["missing"]["cost"] == 2 and cov["missing"]["reasoning"] == 5
    assert cov["main_loop_only"] == 1
    t = got["time"]
    assert t["execution_s"] >= 0
    assert t["elapsed_s"] >= t["execution_s"] - 1e-9
    assert t["waiting_s"] >= 0
    # the correction says what it follows
    assert lineage(cv, fix)["follows"] == [
        {"request": child, "via": "revises"}, {"request": exp, "via": "regards"}]


def test_a_regards_link_from_a_turn_is_not_a_request_member(world):
    cv, who = world["cv"], world["steward"]
    cid = a_conversation(world)
    exp = _request(world, cid)
    note = cv.say(cid, who, [text_part("found later")])
    C.link_regarding(cv, note, [exp], who)
    assert lineage(cv, exp)["requests"]["total"] == 1


def test_the_walk_is_bounded(world):
    cv = world["cv"]
    cid = a_conversation(world)
    exp = _request(world, cid)
    prev = exp
    for _ in range(MOST_REQUESTS + 2):
        prev = _request(world, cid, detail=_relation("continues", [prev]))
    got = lineage(cv, exp)
    assert got["truncated"] is True
    assert got["requests"]["total"] == MOST_REQUESTS


def test_the_work_detail_carries_the_lineage(world):
    from mentis.operational import work_overview as wo
    cv, who = world["cv"], world["steward"]
    cid = a_conversation(world)
    exp = _request(world, cid)
    _run(cv, exp, cid, who, execution="i-1")
    got = wo.detail(cv, exp, viewer=wo.owner_of(cv), runtime={})
    assert got["lineage"]["runs"]["total"] == 1
    assert got["lineage"]["coverage"]["missing"]["tokens"] == 1


def test_work_overview_answers_one_work_s_lineage_when_asked(world):
    from mentis.web import _surface
    from mentis.worker import _operate
    cv, who = world["cv"], world["steward"]
    cid = a_conversation(world)
    exp = _request(world, cid)
    _run(cv, exp, cid, who, execution="i-1", detail={"tokens": {"input": 3}})
    surface = _surface(world["state"])
    got = surface.work_lineage(exp)
    assert got["work"] == exp and got["lineage"]["tokens"]["input"] == 3
    refused = surface.work_lineage("opr-000000000000")
    assert refused["refused"] is True and "not a request" in refused["why_not"]
    assert "lineage" not in surface.work_overview(None, None)


def test_the_fluid_work_rows_carry_lineage_only_when_asked(world):
    from mentis.fluid import home
    cid = a_conversation(world)
    exp = _request(world, cid)
    plain = home.work(world["state"], [exp])["work"][0]
    assert "lineage" not in plain
    asked = home.work(world["state"], [exp], lineage=True)["work"][0]
    assert asked["lineage"]["requests"]["total"] == 1

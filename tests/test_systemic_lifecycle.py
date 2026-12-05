"""Mechanical corrections that replace reliance on agent compliance
(C-responsibilities, 2026-11-28, corrections 1, 2, 3, 5 and 6).

  1  a detached helper has a deadline and is handed this server's own report
     address; unreported past its deadline it no longer counts as continuing
     the request -- decided when the record is read, with no timer;
  2  the owner's reply to the post of the one open request they asked here is
     handed to that work when posted; ambiguous replies stay the carrier's to
     judge; a delegation carries the follow-ups handed to its work by
     reference;
  3  a Workflow whose `projects` do not cover the work is delivered by
     reference, not in full;
  5  the `review_of` tool text says where an unnamed review works, as the
     code does;
  6  a child's partial result handed back to a parent somebody carries is not
     "stopped".
"""

from __future__ import annotations

import time
import types

import pytest

from mentis.operational import completion, detached
from mentis.web import _surface
from mentis.worker import NotPermitted, _operate
from tests._loop import _coordinator, a_conversation, say, world  # noqa: F401
from tests.test_delegate_coordinate import _present


def operate(world, grant, name, **args):
    return _operate(_surface(world["state"]), name, args, grant)


def _later(monkeypatch, seconds):
    """Read the record as if `seconds` had passed: only `detached`'s clock."""
    real = time.time
    monkeypatch.setattr(detached, "time",
                        types.SimpleNamespace(time=lambda: real() + seconds))


def _arm(world, grant, post=None, **more):
    post = post or operate(world, grant, "respond",
                           text="Deployment armed; its helper will report.")["turn"]
    return operate(world, grant, "arm_detached", what="deploy commit 4037e33",
                   result_location="release/REPORT.md", arming_post=post,
                   **more)


def _partial(world, grant):
    from tests.respond_grant import bind_run
    if any((a.get("detail") or {}).get("run") == grant["run"]
           for a in world["cv"].corpus.operational(act="turn-said")):
        grant = bind_run(world["cv"], grant)
    return operate(world, grant, "respond", text="Work remains.",
                   outcome={"result": "partly", "summary": "waiting"})


def _item(world, expectation):
    from mentis.operational.work_overview import detail
    return detail(world["cv"], expectation, viewer=world["who"]["@brian"],
                  runtime=None)


# -- 1. detached helpers have a deadline and this server's address -----------

def test_an_arm_is_handed_this_servers_report_url_and_a_bounded_deadline(world):
    world["state"].answers_at = world["base"]
    _, parent, grant = _coordinator(world, a_conversation(world))
    before = time.time()
    armed = _arm(world, grant)
    assert armed["report_url"] == (f"{world['base']}/api/detached/"
                                   f"{armed['operation']}/report")
    assert before + detached.DEADLINE_MOST_S - 5 <= armed["expires_at"] \
        <= time.time() + detached.DEADLINE_MOST_S
    act = world["cv"]._act(armed["operation"])
    assert act["detail"]["report_to"] == world["base"]
    # the helper can report there with the tool, as told
    from tools.report_detached import main
    import os
    os.environ["MENTIS_DETACHED_TOKEN_T"] = armed["report_token"]
    try:
        assert main(["--report-url", armed["report_url"], "--token-env",
                     "MENTIS_DETACHED_TOKEN_T", "--result", "succeeded",
                     "--summary", "deployed"]) == 0
    finally:
        del os.environ["MENTIS_DETACHED_TOKEN_T"]
    ops = detached.operations(world["cv"], parent)
    assert ops[0]["report"] and not ops[0]["expired"]


def test_a_caller_may_shorten_the_deadline_never_lengthen_it(world):
    _, _, grant = _coordinator(world, a_conversation(world))
    promise = operate(world, grant, "respond", text="Armed; it will report.")["turn"]
    with pytest.raises(NotPermitted, match="at most"):
        _arm(world, grant, promise, expires_in=detached.DEADLINE_MOST_S + 1)
    armed = _arm(world, grant, promise, expires_in=600)
    assert armed["expires_at"] <= time.time() + 600
    assert "report_url" not in armed      # no address known: none is invented


def test_an_unreported_helper_past_its_deadline_is_no_continuation(world, monkeypatch):
    cv = world["cv"]
    _, parent, grant = _coordinator(world, a_conversation(world))
    armed = _arm(world, grant, expires_in=60)
    sources = completion.continuation(cv, parent)["sources"]
    assert {"kind": "detached", "ref": armed["operation"]} in sources
    _later(monkeypatch, 120)
    assert completion.continuation(cv, parent)["sources"] == []
    out = _partial(world, grant)
    assert out["reconciled"]["no_continuation"] is True
    item = _item(world, parent)
    assert item["status_words"] == "stopped: detached helper expired without a report"
    assert item["detached"][0]["expired"]
    assert item["detached"][0]["status"].startswith("expired")
    # a late report is still taken, and then counts again
    report = detached.report(world["state"], armed["operation"], {
        "token": armed["report_token"], "result": "succeeded",
        "summary": "deployed late"})
    assert report["ok"]
    assert not detached.operations(cv, parent)[0]["expired"]


def test_an_arm_recorded_before_deadlines_expires_after_the_most(world, monkeypatch):
    cv = world["cv"]
    _, parent, grant = _coordinator(world, a_conversation(world))
    _arm(world, grant)
    _later(monkeypatch, detached.DEADLINE_MOST_S - 60)
    assert completion.continuation(cv, parent)["recorded"]
    _later(monkeypatch, detached.DEADLINE_MOST_S + 60)
    assert not completion.continuation(cv, parent)["recorded"]
    # an arm with no `expires_at` (written before this) is read the same way
    arm = {"at": 1000.0, "detail": {}}
    assert detached.deadline_of(arm) == 1000.0 + detached.DEADLINE_MOST_S


# -- 2. owner follow-ups attach at posting; delegations carry them ------------

def _carried(world, cid):
    """The owner asks @Coach for work; its run answers partly; the work is
    open and carried. Returns (coach, parent, answer post, grant)."""
    coach, parent, grant = _coordinator(world, cid)
    out = operate(world, grant, "respond", text="Candidate ready for a look.",
                  outcome={"result": "partly", "summary": "candidate shown",
                           "owner_wait": "the owner looks"})
    world["sent"].clear()
    return coach, parent, out["turn"], grant


def test_a_reply_to_open_carried_work_is_attached_when_posted(world):
    cv = world["cv"]
    cid = a_conversation(world)
    coach, parent, answer, _ = _carried(world, cid)
    follow = say(world, cid, "Keep the Mentis style; answer nothing unasked.",
                 replies_to=answer, action="ask-mentis")
    assert follow["attached_to"] == parent and follow["assigned"] is False
    req = follow["expectation"]
    assert [a["id"] for a in cv.follow_ups(parent)] == [follow["attached"]]
    assert cv.expectation_state(req)["satisfied_by"] == [follow["met"]]
    # nobody else carries it: no intake carrier was dispatched for it ...
    assert not [k for k in world["sent"] if k["expectation"] == req]
    # ... and the work's own carrier is resumed with it
    resumed = [k for k in world["sent"] if k["expectation"] == parent]
    assert len(resumed) == 1 and resumed[0]["participant"] == coach
    assert "Keep the Mentis style" in resumed[0]["work"]


def test_an_ambiguous_reply_is_left_to_its_carrier(world):
    cv = world["cv"]
    cid = a_conversation(world)
    a, b = _present(world, cid, "@Ann"), _present(world, cid, "@Bob")
    both = say(world, cid, "@Ann and @Bob each take half",
               action="ask-participant",
               dispatch=[{"participant": a, "work": "half one"},
                         {"participant": b, "work": "half two"}])
    world["sent"].clear()
    follow = say(world, cid, "Also keep it short.", replies_to=both["turn"],
                 action="ask-mentis")
    assert "attached_to" not in follow and follow["assigned"]
    for exp in both["expectations"]:
        assert not cv.follow_ups(exp)
    sent = next(k for k in world["sent"] if k["expectation"] == follow["expectation"])
    assert "attach_follow_up" in sent["work"]       # still the carrier's to judge


def test_a_post_that_replies_to_nothing_or_is_record_only_attaches_nothing(world):
    cv = world["cv"]
    cid = a_conversation(world)
    _, parent, answer, _ = _carried(world, cid)
    top = say(world, cid, "Separately: summarise the notes.", action="ask-mentis")
    assert "attached_to" not in top
    say(world, cid, "Noted.", replies_to=answer, action="record-only")
    assert not cv.follow_ups(parent)


def test_a_reply_naming_its_own_governance_is_carried_as_its_own(world):
    cid = a_conversation(world)
    _, parent, answer, _ = _carried(world, cid)
    rule = world["cv"].corpus.create_and_establish(
        kind="rule", body={"text": "Cite sources."},
        attributed_to=world["who"]["@brian"])
    follow = say(world, cid, "A new piece of work, under this rule.",
                 replies_to=answer, action="ask-mentis", governed=[rule])
    assert "attached_to" not in follow and follow["assigned"]
    assert not world["cv"].follow_ups(parent)


def test_a_delegation_carries_the_follow_ups_handed_to_its_work(world):
    cv = world["cv"]
    cid = a_conversation(world)
    coach, parent, answer, grant = _carried(world, cid)
    follow = say(world, cid, "Constraint: Perspectives answer nothing unasked.",
                 replies_to=answer, action="ask-mentis")
    builder = _present(world, cid, "@Builder")
    from tests.respond_grant import bind_run
    run = bind_run(cv, grant)
    first = operate(world, run, "delegate", participant=builder,
                    work="build it", return_to_me=True)
    if first.get("delegated") is False:      # shown the follow-up first
        first = operate(world, run, "delegate", participant=builder,
                        work="build it", return_to_me=True)
    follow_turn = cv._act(follow["expectation"])["turn"]
    act = cv._act(first["delegation"])
    assert follow_turn in act["detail"]["references"]
    # named references are kept, and the follow-up is not named twice
    again = operate(world, run, "delegate", participant=builder,
                    work="review it", references=[follow_turn, answer])
    refs = cv._act(again["delegation"])["detail"]["references"]
    assert refs == [follow_turn, answer]


# -- 3. `projects` at delivery -----------------------------------------------

@pytest.fixture
def gov(tmp_path):
    import mentis.api as api
    from tests._brains import new_brain
    new_brain(tmp_path / "corpus")
    corpus = api.open_corpus(str(tmp_path / "corpus"))
    cv = api.conversations(corpus)
    owner = cv.create_participant("brian")
    agent = cv.create_participant("Ada")
    conv = cv.open_conversation("Condense", about="t", attributed_to=owner)
    cv.join(owner, conv)
    cv.join(agent, conv)

    def workflow(projects):
        return corpus.create_and_establish(
            kind="workflow",
            body={"name": "Software change", "about": "changing Mentis code",
                  "text": "WORKFLOW-BODY-TEXT build, review, integrate",
                  "projects": list(projects),
                  "activities": [{"key": "do", "what": "do the work",
                                  "who": {"role": "the carrier"},
                                  "done_when": "done"}],
                  "decisions": [], "done_when": "done", "requires": []},
            attributed_to=owner)

    def deliver(wf, **kw):
        from mentis.conversation.condense import condense, render
        comp = cv.compose(conversation=conv, participant=agent,
                          behavioural=[wf])
        ds = condense(corpus, comp, **kw)
        return next(d for d in ds if d.component.source_id == wf), render(ds)
    yield types.SimpleNamespace(workflow=workflow, deliver=deliver)
    corpus.close()


def test_a_workflow_for_other_projects_is_delivered_by_reference(gov):
    from mentis.conversation.condense import FULL, REFERENCE, recorded
    wf = gov.workflow(["Mentis", "MARS"])
    d, text = gov.deliver(wf, repository={"path": r"C:\Work\homelab"},
                          question="set up tailscale")
    assert d.level == REFERENCE and d.projects == ("Mentis", "MARS")
    assert "WORKFLOW-BODY-TEXT" not in text
    assert ("[governs · workflow · by reference] Software change — changing "
            "Mentis code. Written for Mentis, MARS") in text
    assert f'resolve("{wf}")' in text
    assert recorded(d)["projects"] == ["Mentis", "MARS"]
    # its own repository, by folder name: in full
    d, text = gov.deliver(wf, repository=r"C:\Work\Mentis", question="x")
    assert d.level == FULL and "WORKFLOW-BODY-TEXT" in text


def test_no_repository_path_never_demotes(gov):
    """Review E-1: an unknown repository is not evidence of another project, and a
    checkout laid out the way the owner's rules prescribe is that project's."""
    from mentis.conversation.condense import FULL
    wf = gov.workflow(["Mentis", "MARS"])
    assert gov.deliver(wf, repository=None,
                       question="tidy the router")[0].level == FULL
    assert gov.deliver(wf, repository={"base": "origin/main"},
                       question="tidy the router")[0].level == FULL
    for checkout in (r"C:\Work\Mentis-wt\fix", r"C:\Work\Mentis-workspace\dayday\fix-composer",
                     r"C:\Work\MARS-wt\x", "/home/dev/src/mentis"):
        assert gov.deliver(wf, repository=checkout, question="x")[0].level == FULL, checkout
    # a caller that says nothing of the repository: unchanged, in full
    assert gov.deliver(wf, question="tidy the router")[0].level == FULL
    # a Workflow naming no projects is everybody's
    assert gov.deliver(gov.workflow([]), repository=None,
                       question="tidy the router")[0].level == FULL


def test_a_dispatched_run_for_another_repository_gets_the_reference(world, tmp_path):
    cv = world["cv"]
    cid = a_conversation(world)
    wf = cv.corpus.create_and_establish(
        kind="workflow",
        body={"name": "Software change", "about": "changing Mentis code",
              "text": "WORKFLOW-BODY-TEXT build, review, integrate",
              "projects": ["Mentis"], "activities": [], "decisions": [],
              "done_when": "done", "requires": []},
        attributed_to=world["who"]["@brian"])
    homelab = tmp_path / "homelab"
    homelab.mkdir()
    from mentis.web import dispatch as D
    worker = _present(world, cid, "@Worker")
    out = say(world, cid, "@Worker set up tailscale", action="ask-participant",
              dispatch=[{"participant": worker, "work": "set up tailscale",
                         "governed": [wf],
                         "repository": {"path": str(homelab)}}])
    spec = next(k for k in world["sent"] if k["expectation"] == out["expectations"][0])
    seen = {}

    def capture(spec_):
        seen["prompt"] = spec_.prompt
        from mentis.execution import RunResult
        now = time.time()
        return RunResult(run_id=spec_.run_id, backend=spec_.backend,
                         started=False, error_kind="test_stop", error="stop",
                         started_at=now, finished_at=now)
    from tests._loop import script_every_backend
    script_every_backend(world["state"].agents, capture)
    D.dispatch(world["state"], **spec)
    assert "WORKFLOW-BODY-TEXT" not in seen["prompt"]
    assert "Software change — changing Mentis code. Written for Mentis" in seen["prompt"]


# -- 5. the review_of tool text ----------------------------------------------

def test_review_of_says_an_unnamed_review_works_where_the_work_was_done():
    from mentis.worker import ACT_TOOLS
    delegate = next(t for t in ACT_TOOLS if t["name"] == "delegate")
    words = delegate["inputSchema"]["properties"]["review_of"]["description"]
    assert "works where the reviewed work was done" in words
    assert "defaults this to the Work being delegated" in words
    assert "verdict counts for that Work" in words
    assert "never works in the checkout" not in words


# -- 6. a child's return to its carried parent is not "stopped" ---------------

def test_a_childs_partial_return_to_its_carried_parent_continues(world):
    cv = world["cv"]
    cid = a_conversation(world)
    _, parent, grant = _coordinator(world, cid)
    builder = _present(world, cid, "@Builder")
    child = operate(world, grant, "delegate", participant=builder,
                    work="build part one", return_to_me=True)["expectation"]
    claim = completion.claim(cv, child, {"result": "partly",
                                         "summary": "half built"},
                             actor=builder, via="reply")
    d = cv._act(claim)["detail"]
    assert d["no_continuation"] is False
    assert {"kind": "parent", "ref": parent} in d["continuation"]["sources"]
    from mentis.operational.work import trunk_status
    assert trunk_status(cv, child)["state"]["value"] != "stopped-no-continuation"
    # once the parent is met, the child's return continues nothing
    cv.record_act(actor=world["who"]["@brian"], act="expectation-met",
                  conversation=cid, turn=cv._act(parent)["turn"],
                  caused_by=parent)
    assert not completion.continuation(cv, child)["recorded"]


def test_an_old_stopped_flag_on_a_returning_child_does_not_hold_the_trunk(world):
    """Claims written before correction 6 carry `no_continuation: true`; a
    returning child's no longer keeps its trunk in every scoped read."""
    from mentis.operational.work_overview import _in_scope
    cv = world["cv"]
    cid = a_conversation(world)
    _, parent, grant = _coordinator(world, cid)
    builder = _present(world, cid, "@Builder")
    child = operate(world, grant, "delegate", participant=builder,
                    work="build part one", return_to_me=True)["expectation"]
    cv.record_act(actor=builder, act="outcome-claimed", conversation=cid,
                  caused_by=child, detail={"result": "partly",
                                           "no_continuation": True})
    ctx = types.SimpleNamespace(descendants=lambda e: [
        a for a in cv.history() if a["id"] != e and _under(cv, a, e)])
    far_future = time.time() + 10 ** 6
    assert not _in_scope(ctx, cv._act(parent), far_future, {}, None)


def _under(cv, act, root):
    seen, at = set(), act
    while at and at.get("caused_by") and at["id"] not in seen:
        seen.add(at["id"])
        if at["caused_by"] == root:
            return True
        at = cv._act(at["caused_by"])
    return False


# -- an agent-named runtime is a preference capacity can override (owner, 2026-11-28) ------


def test_an_agent_named_runtime_yields_to_capacity_but_the_owners_binds(monkeypatch):
    from mentis.web import dispatch as D
    monkeypatch.setattr(D, "_owner_of", lambda cv: "ent-owner")
    judge = lambda rt: "exhausted" if rt == "codex" else None       # noqa: E731
    for who, expect in (("ent-agent", None), ("ent-owner", "codex")):
        monkeypatch.setattr(D, "recorded_runtime", lambda cv, e, who=who: {
            "runtime": "codex", "source": "named", "act": e, "supplied_by": who})
        got = D.resolve_runtime(object(), participant=None, expectation="opr-x",
                                named="codex", judge=judge)
        assert got["runtime"] == expect, (who, got)
    # with capacity, the agent's choice is honoured
    monkeypatch.setattr(D, "recorded_runtime", lambda cv, e: {
        "runtime": "claude", "source": "named", "act": e, "supplied_by": "ent-agent"})
    assert D.resolve_runtime(object(), participant=None, expectation="opr-x",
                             named="claude", judge=judge)["runtime"] == "claude"

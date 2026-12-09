"""A delegated child is given its own step of the Workflow, not the Workflow.

WHAT MUST HOLD, through the real dispatch path (only the run is scripted):
  - a child whose request records an activity ("<workflow>#<key>") is told
    the Workflow's name and that activity's `what` and `done_when`, as a
    composed component sourced from the Workflow entry, and the delivery
    record says so (`activity` on the row);
  - a resumed or continued run of the same request is told the same step,
    because dispatch reads it from the request every time;
  - a Workflow superseded since the delegation gives the step of its current
    standing version; one with no standing version gives none, and says why;
  - a run with no activity is composed exactly as before;
  - the Workflow's own text, its other activities and its `requires` do not
    reach the child.
"""

from __future__ import annotations

import time

import pytest

from mentis.bootstrap import baseline
from mentis.conversation import text
from mentis.execution import RunResult
from mentis.web import _State, fixture
from mentis.web import dispatch as D
from tests._loop import script_every_backend


@pytest.fixture()
def world(tmp_path, monkeypatch):
    """A fixture Brain served by a `_State` whose dispatches nothing else
    starts: each test dispatches what it means to, through `D.dispatch`."""
    import mentis.web as web
    root = tmp_path / "corpus"
    built = fixture.build(str(root))
    state = _State(str(root))
    monkeypatch.setattr(web, "dispatch_soon", lambda st, **kw: None)
    return {"state": state, "cv": state.cv, "who": built["who"]}


def a_conversation(world, name):
    cv = world["cv"]
    cid = cv.open_conversation(name, attributed_to=world["who"]["@brian"])
    cv.join(world["who"]["@brian"], cid)
    return cid


@pytest.fixture()
def flow(world):
    """The baseline's Software change Workflow, installed here, and every run
    recording the prompt it was sent and ending as done."""
    out = baseline.install(world["state"].corpus, "@brian")
    items = {k: r["entry"] for k, r in out["items"].items()}
    prompts = []

    def perform(spec):
        prompts.append(spec.prompt)
        now = time.time()
        return RunResult(run_id=spec.run_id, backend=spec.backend,
                         started=True, stop_reason="end_turn", text="done",
                         started_at=now, finished_at=now)

    script_every_backend(world["state"].agents, perform)
    return {"entry": items["software-change"], "items": items,
            "prompts": prompts}


def _child(world, cid, who, work, activity=None):
    """A delegated request as `delegate` records it: the label on the
    request's own detail, nothing else added."""
    cv = world["cv"]
    owner = world["who"]["@brian"]
    cv.join(who, cid)
    turn = cv.say(cid, owner, [text(work)],
                  addressed_to=[who])
    exp = cv.expect(turn, of=who, kind="result", by=owner,
                    detail={"returns_to": None,
                            **({"activity": activity} if activity else {})})
    return turn, exp


def _run(world, cid, turn, who, work, exp, **kw):
    return D.dispatch(world["state"], conversation=cid, turn=turn,
                      participant=who, work=work, expectation=exp, **kw)


def _sources(world, who):
    return [s for d in world["state"].corpus.deliveries(participant=who)
            for s in d["behavioural_sources"]]


def _row(world, flow_entry, key):
    got = world["state"].corpus.read([flow_entry])[0]
    return next(r for r in got["body"]["activities"] if r["key"] == key)


def test_a_child_with_an_activity_is_given_its_step(world, flow):
    cv = world["cv"]
    cid = a_conversation(world, "Build")
    bob = cv.create_participant("@Bob")
    label = f"{flow['entry']}#implement"
    turn, exp = _child(world, cid, bob, "implement the parser", label)
    got = _run(world, cid, turn, bob, "implement the parser", exp)
    assert got.get("ok") is not False, got
    prompt = flow["prompts"][-1]
    row = _row(world, flow["entry"], "implement")
    assert "Software change" in prompt
    assert f"Your step in this Workflow (implement): {row['what']}" in prompt
    assert f"Done when: {row['done_when']}" in prompt
    # The delivery record says where it came from, and that it is a step.
    step = [s for s in _sources(world, bob) if s.get("activity")]
    # ...and how much of it crossed, and why (the condensation level)
    assert [s.pop("level") for s in step] == ["full"]
    assert all(s.pop("level_why") for s in step)
    # ...and what it rendered as, by size and digest only (delivery observability, O2)
    assert all(s.pop("rendered_chars") > 0 for s in step)
    assert all(len(s.pop("rendered_sha256")) == 64 for s in step)
    assert step == [{"source_kind": "workflow", "source_id": flow["entry"],
                     "scope": "invocation:named", "supplied_as": "governance",
                     "tier": "governing", "activity": label,
                     "for_expectation": exp}]


def test_the_whole_workflow_does_not_reach_the_child(world, flow):
    cv = world["cv"]
    cid = a_conversation(world, "Build")
    bob, cy = cv.create_participant("@Bob"), cv.create_participant("@Cy")
    turn, exp = _child(world, cid, bob, "implement it",
                       f"{flow['entry']}#implement")
    _run(world, cid, turn, bob, "implement it", exp)
    prompt = flow["prompts"][-1]
    body = world["state"].corpus.read([flow["entry"]])[0]["body"]
    assert body["text"].strip() and body["text"].strip() not in prompt
    for other in body["activities"]:
        if other["key"] != "implement":
            assert other["what"] not in prompt, other["key"]
    # And it requires of the runtime exactly what a child without the
    # activity is required: the step adds nothing to selection.
    plain_turn, plain = _child(world, cid, cy, "implement it")
    _run(world, cid, plain_turn, cy, "implement it", plain)

    def started(e):
        return [a for a in cv.history(caused_by=e)
                if a["act"] == "execution-started"][-1]["detail"]

    assert (started(exp).get("requires_from")
            == started(plain).get("requires_from"))
    assert started(exp).get("requires") == started(plain).get("requires")


def test_a_placed_workflow_is_not_delivered_whole_to_a_child(world, flow):
    """Found by the independent review: placed as the owner's sheet places it
    (whole Brain, conditional on software change), the Workflow's condition
    is met by a child's own words, so the child got the carrier's whole
    procedure besides its step."""
    import json
    import pathlib
    sheet = pathlib.Path(__file__).resolve().parents[1] / "docs" / "governance" / "workflow-2026-10-29.json"
    when = next(i for i in json.loads(sheet.read_text(encoding="utf-8"))["items"]
                if i.get("kind") == "workflow")["placement"]["when"]
    cv = world["cv"]
    owner = world["who"]["@brian"]
    cv.place(flow["entry"], whole_brain=True, by=owner, because="as the sheet places it",
             delivery="conditional", when=when)
    cid = a_conversation(world, "Build")
    bob, cy = cv.create_participant("@Bob"), cv.create_participant("@Cy")
    work = "Part B1: in mentis/worker.py make delegate pass the persona; run the tests"
    turn, exp = _child(world, cid, bob, work, f"{flow['entry']}#implement")
    _run(world, cid, turn, bob, work, exp)
    prompt = flow["prompts"][-1]
    body = world["state"].corpus.read([flow["entry"]])[0]["body"]
    assert "Your step in this Workflow (implement)" in prompt
    assert body["text"].strip()[:80] not in prompt
    assert _row(world, flow["entry"], "plan-review")["what"][:60] not in prompt
    # the carrier, with no step, gets the Workflow at its placement's level:
    # conditional, however its words overlap the condition (delivery-fix F4;
    # it used to be the whole Workflow)
    plain_turn, plain = _child(world, cid, cy, work)
    _run(world, cid, plain_turn, cy, work, plain)
    assert body["text"].strip()[:80] not in flow["prompts"][-1]
    assert f'resolve("{flow["entry"]}")' in flow["prompts"][-1]
    assert "is not established" in flow["prompts"][-1]


def test_a_resumed_run_is_given_the_same_step(world, flow):
    cv = world["cv"]
    cid = a_conversation(world, "Build")
    bob = cv.create_participant("@Bob")
    turn, exp = _child(world, cid, bob, "implement it",
                       f"{flow['entry']}#verify")
    _run(world, cid, turn, bob, "implement it", exp)
    # Run again on the same request, with only the resumed work text -- as
    # `_resume` dispatches it -- and on a fresh session.
    _run(world, cid, turn, bob, "resumed: carry on with what is open", exp,
         new_instance=True)
    row = _row(world, flow["entry"], "verify")
    assert len(flow["prompts"]) == 2
    for prompt in flow["prompts"]:
        assert f"Your step in this Workflow (verify): {row['what']}" in prompt
    assert len([s for s in _sources(world, bob) if s.get("activity")]) == 2


def test_a_picked_up_label_is_read_from_the_assignment(world, flow):
    cv = world["cv"]
    cid = a_conversation(world, "Build")
    bob = cv.create_participant("@Bob")
    turn, exp = _child(world, cid, bob, "take it")
    # A pick-up of discovered work says the activity on its assignment.
    cv.assign(exp, bob, by=world["who"]["@brian"], because="picked up",
              detail={"activity": f"{flow['entry']}#integrate"})
    assert cv.activity_named(exp) == f"{flow['entry']}#integrate"
    _run(world, cid, turn, bob, "take it", exp)
    row = _row(world, flow["entry"], "integrate")
    assert (f"Your step in this Workflow (integrate): {row['what']}"
            in flow["prompts"][-1])


def test_a_superseded_workflow_gives_its_current_step(world, flow):
    c = world["state"].corpus
    old = flow["entry"]
    body = dict(c.read([old])[0]["body"])
    body["activities"] = [dict(r, what="Build it, revised.")
                          if r["key"] == "implement" else r
                          for r in body["activities"]]
    new = c.create_and_establish(kind="workflow", body=body,
                                 attributed_to=world["who"]["@brian"])
    c.write(body={"reason": "owner revised"},
            attributed_to=world["who"]["@brian"],
            link={"from": new, "to": old,
                  "relation": c.superseding_relation()})
    cv = world["cv"]
    cid = a_conversation(world, "Build")
    bob = cv.create_participant("@Bob")
    turn, exp = _child(world, cid, bob, "implement it", f"{old}#implement")
    _run(world, cid, turn, bob, "implement it", exp)
    prompt = flow["prompts"][-1]
    assert "Your step in this Workflow (implement): Build it, revised." in prompt
    step = [s for s in _sources(world, bob) if s.get("activity")]
    assert [(s["source_id"], s["activity"]) for s in step] == [
        (new, f"{new}#implement")]
    # The composition says the named version was replaced.
    comp = cv.compose(conversation=cid, participant=bob,
                      activity=f"{old}#implement")
    assert {"source_id": old, "why": "superseded", "delivered_instead": new} \
        .items() <= next(w for w in comp.withheld
                         if w.get("source_id") == old).items()


def test_a_workflow_that_does_not_stand_gives_no_step(world, flow):
    c, cv = world["state"].corpus, world["cv"]
    body = dict(c.read([flow["entry"]])[0]["body"], name="Never adopted")
    candidate = c.write(kind="workflow", body=body,
                        attributed_to=world["who"]["@brian"])
    cid = a_conversation(world, "Build")
    bob = cv.create_participant("@Bob")
    comp = cv.compose(conversation=cid, participant=bob,
                      activity=f"{candidate}#implement")
    assert not any(c_.activity for c_ in comp.components)
    why = next(w for w in comp.withheld if w.get("source_id") == candidate)
    assert "no standing version" in why["why"]
    # And an activity its standing version does not have.
    comp = cv.compose(conversation=cid, participant=bob,
                      activity=f"{flow['entry']}#no-such-step")
    assert not any(c_.activity for c_ in comp.components)
    assert any("no activity keyed" in w["why"] for w in comp.withheld)


def test_a_run_without_an_activity_is_unchanged(world, flow):
    cv = world["cv"]
    cid = a_conversation(world, "Build")
    bob = cv.create_participant("@Bob")
    turn, exp = _child(world, cid, bob, "implement it")
    assert cv.activity_named(exp) is None
    before = cv.compose(conversation=cid, participant=bob, question="x")
    after = cv.compose(conversation=cid, participant=bob, question="x",
                       activity=None)
    assert before.payload() == after.payload()
    assert before.sources() == after.sources()
    assert before.withheld == after.withheld
    _run(world, cid, turn, bob, "implement it", exp)
    assert "Your step in this Workflow" not in flow["prompts"][-1]
    assert not any("activity" in s for s in _sources(world, bob))


def test_the_prompt_opens_with_the_task_and_ends_by_restating_it(world, flow):
    """The task and its completion criteria are first and last; the renderer
    brief has its own heading; the governance is delivered once, between."""
    cv = world["cv"]
    cid = a_conversation(world, "Build")
    bob = cv.create_participant("@Bob")
    work = ("implement the parser\n\n"
            "- [ ] it parses nested lists\n"
            "- [ ] errors name the line\n")
    turn, exp = _child(world, cid, bob, work, f"{flow['entry']}#implement")
    got = _run(world, cid, turn, bob, work, exp)
    assert got.get("ok") is not False, got
    prompt = flow["prompts"][-1]
    row = _row(world, flow["entry"], "implement")
    done = f"Done when: {row['done_when']}"
    # opens with the work exactly as written, then the step's Done when
    assert prompt.startswith("# Your task\n\n" + work.strip("\n"))
    assert prompt.index(done) < prompt.index("---")
    # ends with the restated checklist and the step's Done when
    tail = prompt[prompt.rindex("# Before you return"):]
    assert prompt.endswith(tail) and len(tail.splitlines()) <= 15
    assert "- [ ] it parses nested lists" in tail
    assert "- [ ] errors name the line" in tail
    assert done in tail
    # one task heading; the renderer brief sits under its own
    assert prompt.count("# Your task") == 1
    assert prompt.count("\n# Your task") == 0
    assert "# The work" not in prompt
    assert prompt.count("# How to write your reply") == 1
    assert prompt.index("# How to write your reply") > prompt.index(done)
    # governance / step content is present exactly once
    step = f"Your step in this Workflow (implement): {row['what']}"
    assert prompt.count(step) == 1
    assert prompt.index(step) > prompt.index(done)


def test_a_prompt_with_no_checklist_points_back_to_the_task(world, flow):
    cv = world["cv"]
    cid = a_conversation(world, "Build")
    bob = cv.create_participant("@Bob")
    turn, exp = _child(world, cid, bob, "just do it")
    _run(world, cid, turn, bob, "just do it", exp)
    prompt = flow["prompts"][-1]
    assert prompt.startswith("# Your task\n\njust do it")
    tail = prompt[prompt.rindex("# Before you return"):]
    assert prompt.endswith(tail) and '"# Your task"' in tail
    assert len(tail.splitlines()) <= 15


def test_a_multi_line_done_when_is_carried_whole(world, flow):
    c = world["state"].corpus
    old = flow["entry"]
    body = dict(c.read([old])[0]["body"])
    two = "First criterion met.\nSecond criterion met."
    body["activities"] = [dict(r, done_when=two) if r["key"] == "implement"
                          else r for r in body["activities"]]
    new = c.create_and_establish(kind="workflow", body=body,
                                 attributed_to=world["who"]["@brian"])
    c.write(body={"reason": "owner revised"},
            attributed_to=world["who"]["@brian"],
            link={"from": new, "to": old,
                  "relation": c.superseding_relation()})
    cv = world["cv"]
    cid = a_conversation(world, "Build")
    bob = cv.create_participant("@Bob")
    turn, exp = _child(world, cid, bob, "implement it", f"{old}#implement")
    _run(world, cid, turn, bob, "implement it", exp)
    prompt = flow["prompts"][-1]
    block = f"Done when: {two}"
    assert prompt.startswith("# Your task\n\nimplement it\n\n" + block)
    tail = prompt[prompt.rindex("# Before you return"):]
    assert block in tail and prompt.endswith(tail)
    # the notes and the reply format come before the closing block
    assert prompt.rindex("# How to write your reply") < prompt.rindex(
        "# Before you return")


# -- delivery correction C3 and C5 ------------------------------------------

def test_the_step_carries_what_of_its_workflow_binds_it(world, flow):
    """C3: the decisions the Workflow reserves, the step's flags, and the
    Workflow's own completion and interruption reach the child with its step;
    the Workflow's text and evidence stay by reference. The task's `Done when`
    is the step's own, never the Workflow's."""
    cv = world["cv"]
    cid = a_conversation(world, "Build")
    bob = cv.create_participant("@Bob")
    turn, exp = _child(world, cid, bob, "integrate it",
                       f"{flow['entry']}#integrate")
    _run(world, cid, turn, bob, "integrate it", exp)
    prompt = flow["prompts"][-1]
    body = world["state"].corpus.read([flow["entry"]])[0]["body"]
    row = _row(world, flow["entry"], "integrate")
    assert ("Decisions this Workflow reserves (ask with `request_decision`; "
            "never make them yourself):") in prompt
    for decision in body["decisions"]:
        assert f"- {decision}" in prompt
    assert f"The whole Workflow is complete when: {body['done_when']}" in prompt
    assert f"If the work is interrupted: {body['interrupted']}" in prompt
    assert (f"The Workflow's text and the evidence it asks for: `resolve` "
            f"ref={flow['entry']}") in prompt
    assert body["evidence"] not in prompt
    task = prompt.split("# Your task", 1)[1].split("\n\n---\n\n", 1)[0]
    assert f"Done when: {row['done_when']}" in task
    assert body["done_when"] not in task


def test_a_flagged_step_says_its_flags(world, flow):
    c, cv = world["state"].corpus, world["cv"]
    body = dict(c.read([flow["entry"]])[0]["body"])
    body["activities"] = [dict(r, coordinates=True, default_tier="frontier",
                               authority_sensitive=True)
                          if r["key"] == "implement" else r
                          for r in body["activities"]]
    comp_entry = c.create_and_establish(kind="workflow", body=body,
                                        attributed_to=world["who"]["@brian"])
    cid = a_conversation(world, "Build")
    bob = cv.create_participant("@Bob")
    comp = cv.compose(conversation=cid, participant=bob,
                      activity=f"{comp_entry}#implement")
    step = next(c_ for c_ in comp.components if c_.activity)
    assert "Coordinates: carrying it out takes work" in step.text
    assert "Default tier: frontier" in step.text
    assert "Authority-sensitive: its work needs frontier, high" in step.text
    assert step.text.splitlines()[-1].startswith("Done when: ")


def test_brief_for_a_request_previews_its_step_as_dispatch_composes_it(world, flow):
    """C5: `brief` for a request composes with the step the request records,
    as its dispatched run is composed -- a composition preview, so the step
    it shows is the one the run was sent."""
    from mentis.web import _surface
    cv = world["cv"]
    cid = a_conversation(world, "Build")
    bob = cv.create_participant("@Bob")
    turn, exp = _child(world, cid, bob, "verify it", f"{flow['entry']}#verify")
    _run(world, cid, turn, bob, "verify it", exp)
    prompt = flow["prompts"][-1]
    comp = cv.compose(conversation=cid, participant=bob,
                      activity=f"{flow['entry']}#verify")
    step = next(c_ for c_ in comp.components if c_.activity).text
    assert step in prompt
    got = _surface(world["state"]).brief(cid, bob, expectation=exp)
    assert step in got["prepared"]["rendered"]
    plain = _surface(world["state"]).brief(cid, bob)
    assert "Your step in this Workflow" not in plain["prepared"]["rendered"]

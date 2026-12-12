"""Continuation, reassignment and authority information (delivery correction R1-R5, A1, A2).

Through the real posting route, the real dispatch path and the real `/api/worker` door (only
the run is scripted), what must hold:

  * R1: a resumed session is sent what governs the work NOW -- the same rendering a fresh run
    is given -- under a heading saying it re-establishes it, beside what the run may do; a
    change of governance before the run is what the run is sent;
  * R3: after `change_workflow`, the run that changed it cannot yet delegate a step of the new
    Workflow, and is told a continuation or new run must receive it first; the next run of the
    work receives it and may;
  * R4: an owner's reply continuing a request carries its Workflows and Disciplines and its
    activity, and the work above the continued request (what each level carried) stays told;
    an owner reply continuing the owner's OWN request is told that request's words (FU-1);
  * R5: a reassignment to another Persona keeps the step, what was carried and the references,
    in the prompt the next run is sent;
  * A1: every prompt says what the run may do -- never an operation its grant lacks, governed
    ones said as governed and where they were inherited from -- with capability,
    accessibility and the owner's own acts kept apart;
  * A2: every owner-only act is refused to a worker grant, and every proposal path named, and
    the ask, is permitted; a refusal of an owner-only act names that act in the list's own
    words, and any other refusal keeps the pointer alone (FU-3).
"""

from __future__ import annotations

import json
import urllib.error
import urllib.request

from mentis.conversation import text
from mentis.web import continuity as C
from mentis.web import dispatch as D
from tests._loop import a_conversation, say, world  # noqa: F401
from tests.test_execution_continuity import _resumed_with_a_follow_up, _sent_for, team  # noqa: F401
from tests.test_lineage_carry import _delegate, _dispatch, _operate, told  # noqa: F401
from tests.test_workflow_change import (_ask, _discipline, _finding, _run_sent,  # noqa: F401
                                        _workflow, door)

NEW_TEXT = "Reproduce the defect, fix it with a regression test, then integrate."


def _section(prompt: str, heading: str) -> str:
    """The section of a prompt under `heading`, up to the next split."""
    assert heading in prompt, prompt[:2000]
    return prompt.split(heading, 1)[1].split(D.SPLIT, 1)[0]


def _authority_line(prompt: str) -> str:
    section = _section(prompt, C.AUTHORITY_HEADING)
    return next(line for line in section.splitlines() if line.startswith("Authority ("))


def _named_operations(prompt: str) -> set[str]:
    from mentis.worker import AUTHORITY_ALLOWED
    said = _authority_line(prompt).split("): ", 1)[1].split(". Whatever", 1)[0]
    return {op for op in AUTHORITY_ALLOWED if op in said}


# -- R1 --------------------------------------------------------------------------------------------

def test_a_resumed_session_is_sent_what_governs_the_work_now(world, team):
    got = _resumed_with_a_follow_up(world, team, resumes=True)
    spec = got["spec"]
    sent = _sent_for(world, spec)
    assert sent == spec.continuation and sent.startswith(C.RESUME_NOTICE)
    assert "still stand unchanged" not in sent
    head = C.GOVERNS_NOW + "\n\n" + C.REESTABLISHED + "\n\n"
    assert head in sent
    governs = sent.split(head, 1)[1].split(D.SPLIT, 1)[0]
    # the same rendering the full prompt of this run carries
    assert governs.strip() and governs in spec.prompt
    assert sent.find(C.AUTHORITY_HEADING) < sent.find(C.GOVERNS_NOW)
    assert sent.find(C.GOVERNS_NOW) < sent.rfind("# Before you return")


def test_governance_changed_before_the_next_run_is_what_it_is_sent(world, team):
    rule = "Cite the Turn you are answering, every time."

    def change(cv, work):
        entry = cv.corpus.create_and_establish(
            kind="rule", body={"text": rule, "about": "citations"},
            attributed_to=world["who"]["@brian"])
        cv.place(entry, whole_brain=True, by=world["who"]["@brian"],
                 because="it applies everywhere now")

    got = _resumed_with_a_follow_up(world, team, resumes=True, between=change)
    spec = got["spec"]
    sent = _sent_for(world, spec)
    # whichever payload went -- a continuation, or the full prompt of a fresh session because
    # the governing material changed -- it carries the governance as it stands now
    assert rule in sent
    if sent == spec.continuation:
        assert rule in sent.split(C.GOVERNS_NOW, 1)[1]


def test_the_continuation_actually_sent_is_judged_against_the_window(world, team, monkeypatch):
    """CR2-1: the payload a resumed session is SENT -- the continuation, which R1 made large --
    is what is judged against the model's window, at the send, after everything added to it:
    marked when it does not fit (nothing cut, the Turn named first and last), judged on its own
    bytes; and sent untouched when it fits. The full prompt that was not sent is not marked."""
    monkeypatch.setattr(D, "_served_context", lambda svc, runtime, model: None)
    monkeypatch.setattr(D, "_context_window", lambda svc, runtime, model: 600)
    got = _resumed_with_a_follow_up(world, team, resumes=True)
    spec = got["spec"]
    sent = _sent_for(world, spec)
    assert spec.continuation and spec.continuation.startswith(C.RESUME_NOTICE)
    assert sent != spec.continuation
    assert sent.startswith("# Read this first: this prompt may not fit\n\n"), sent[:300]
    assert D.SPLIT + spec.continuation + D.SPLIT in sent, "nothing of the continuation is cut"
    # judged on the continuation's own bytes, not the full prompt's
    assert f"about {C.estimated_tokens(spec.continuation)} tokens" in sent.split(D.SPLIT, 1)[0]
    assert C.estimated_tokens(spec.continuation) != C.estimated_tokens(spec.prompt)
    assert sent.endswith("`.)") and "`resolve " in sent[-200:]
    assert not spec.prompt.startswith("# Read this first"), "the unsent payload is not marked"


def test_a_continuation_that_fits_is_sent_untouched(world, team, monkeypatch):
    monkeypatch.setattr(D, "_served_context", lambda svc, runtime, model: None)
    monkeypatch.setattr(D, "_context_window", lambda svc, runtime, model: 10 ** 9)
    got = _resumed_with_a_follow_up(world, team, resumes=True)
    spec = got["spec"]
    assert _sent_for(world, spec) == spec.continuation


# -- R3 --------------------------------------------------------------------------------------------

def test_a_changed_workflow_s_steps_are_delegable_only_once_a_run_has_received_it(world, door):
    cv = world["cv"]
    old = _workflow(world, "Research", "Investigate and report findings; build nothing.")
    new = _workflow(world, "Bug repair", NEW_TEXT)
    cid = a_conversation(world)
    builder = cv.create_participant("@Builder")
    asked = _ask(world, cid, "look into the slow page", work="[[switch]]",
                 governed=[old], coordinate=True)
    exp = asked["expectations"][0]
    found = _finding(world, cid)
    turn = cv._act(exp)["turn"]
    door["calls"]["[[switch]]"] = [
        ("change_workflow", {"workflow": new, "because": "it is a defect against the spec",
                             "evidence": [found, turn]}),
        # at once, in the same run: refused, and told what makes it delegable
        ("delegate", {"participant": builder, "work": "fix it", "activity": f"{new}#do"})]
    _run_sent(world, exp)
    status, said = door["answers"][-2]
    assert status == 200 and said.get("ok"), said
    status, said = door["answers"][-1]
    assert status == 403, said
    words = json.dumps(said)
    assert "governs this work now but was not delivered to this run" in words
    assert "A continuation or a new run of this work must receive the Workflow first" in words
    assert new not in door["ran"][-1]["grant"]["delivered"]
    # the next run of the work receives it, and may delegate its step
    door["calls"]["[[next]]"] = [
        ("delegate", {"participant": builder, "work": "fix it", "activity": f"{new}#do"})]
    answered = len(door["answers"])
    world["sent"].append({"conversation": cid, "turn": turn, "participant": world["steward"],
                          "work": "[[next]] carry on", "expectation": exp})
    _run_sent(world, exp)
    assert len(door["answers"]) == answered + 1
    assert NEW_TEXT in door["ran"][-1]["prompt"]
    assert new in door["ran"][-1]["grant"]["delivered"]
    status, said = door["answers"][-1]
    assert status == 200 and said.get("expectation"), said
    assert cv.activity_named(said["expectation"]) == f"{new}#do"


def test_a_workflow_never_named_for_the_work_keeps_the_plain_refusal(world, door):
    cv = world["cv"]
    other = _workflow(world, "Elsewhere", "Not this work's.")
    cid = a_conversation(world)
    builder = cv.create_participant("@Builder")
    asked = _ask(world, cid, "a plain request", work="[[plain]]", coordinate=True)
    door["calls"]["[[plain]]"] = [
        ("delegate", {"participant": builder, "work": "x", "activity": f"{other}#do"})]
    _run_sent(world, asked["expectations"][0])
    status, said = door["answers"][-1]
    assert status == 403
    words = json.dumps(said)
    assert "is not governing material this run was delivered" in words
    assert "must receive the Workflow first" not in words


# -- R4 --------------------------------------------------------------------------------------------

def _returned(world, cid, carrier, request) -> str:
    """The carrier's result for `request`, as a run's end records it: its Turn."""
    cv = world["cv"]
    started = max((a for a in cv.history(caused_by=request) if a["act"] == D.STARTED),
                  key=lambda a: a["at"])
    turn = cv.say(cid, carrier, [text("done: here is the plan")])
    cv.record_act(actor=carrier, act=D.RETURNED, conversation=cid, turn=turn,
                  caused_by=started["id"])
    return turn


def test_an_owner_reply_carries_the_workflow_and_its_step_not_disciplines(world, told):
    """R4 with the owner's scope item 6 (2026-10-29): only a Workflow is carried, with its step."""
    cv = world["cv"]
    flow = _workflow(world, "Build", "Build it in steps.")
    disc = _discipline(world, "Targeted tests")
    cid = a_conversation(world)
    ada = world["who"]["@Ada"]
    asked = say(world, cid, "@Ada build the cache", action="ask-participant",
                dispatch=[{"participant": ada, "work": "build", "governed": [flow, disc]}])
    exp = asked["expectations"][0]
    cv.assign(exp, ada, by=world["who"]["@brian"], because="the step it is on",
              detail={"activity": f"{flow}#do"})
    result = _returned(world, cid, ada, exp)
    again = say(world, cid, "carry on with the next part", replies_to=result,
                action="ask-participant",
                dispatch=[{"participant": ada, "work": "carry on"}])
    assert "error" not in again, again
    new = again["expectations"][0]
    detail = cv._act(new)["detail"]
    assert detail["governed"] == [flow] and detail["governed_from"] == "continued"
    assert detail["activity"] == f"{flow}#do" and detail["activity_from"] == "continued"
    assert cv.activity_named(new) == f"{flow}#do"
    # what the owner names on the reply wins, and carries no step of what it did not name
    other = say(world, cid, "now only the tests", replies_to=result,
                action="ask-participant",
                dispatch=[{"participant": ada, "work": "tests", "governed": [disc]}])
    assert "activity" not in (cv._act(other["expectations"][0])["detail"] or {})


def test_an_owner_reply_keeps_what_the_work_above_carried(world, told):
    cv = world["cv"]
    cid = a_conversation(world)
    ada = world["who"]["@Ada"]
    asked = say(world, cid, "@Ada plan the cache rework. Never touch billing.",
                action="ask-participant", dispatch=[{"participant": ada, "work": "plan"}])
    grant = told[-1]["grant"]
    bob = cv.create_participant("@Bob")
    out = _delegate(world, grant, bob, "plan the reads",
                    carry={"scope": "the read path only", "exclusions": ["the write path"]})
    child = out["expectation"]
    result = _returned(world, cid, bob, child)
    again = say(world, cid, "go on with the reads", replies_to=result,
                action="ask-participant", dispatch=[{"participant": bob, "work": "go on"}])
    assert "error" not in again, again
    prompt = told[-1]["prompt"]
    above = prompt.split("# The work above yours", 1)[1]
    assert "the read path only" in above and "the write path" in above
    assert "Never touch billing." in above
    assert asked["expectations"][0]


FIRST_WORDS = ("@Ada plan the cache rework. " + "Context words. " * 40
               + "Never touch the billing tables.")


def test_an_owner_reply_continuing_the_owner_s_own_request_is_told_its_words(world, told):
    """FU-1 (Q1): an owner reply continuing the owner's own request has only a Continued edge
    above it; its run is still told the first Turn's words in full, as the owner's request,
    and never its own words. A chain of two replies shows both earlier Turns, newest first. A
    plain fresh request is told nothing above it."""
    cv = world["cv"]
    cid = a_conversation(world)
    ada = world["who"]["@Ada"]
    asked = say(world, cid, FIRST_WORDS, action="ask-participant",
                dispatch=[{"participant": ada, "work": "plan"}])
    trunk = asked["expectations"][0]
    assert "# The work above yours" not in told[-1]["prompt"], "a fresh request: nothing above"
    result = _returned(world, cid, ada, trunk)
    again = say(world, cid, "carry on with the next part", replies_to=result,
                action="ask-participant", dispatch=[{"participant": ada, "work": "carry on"}])
    assert "error" not in again, again
    second = again["expectations"][0]
    act = cv._act(second)
    # the Continued edge: `caused_by` for open work, else `detail.continues_request` (R4)
    assert (act.get("caused_by") or (act.get("detail") or {}).get("continues_request")) == trunk, act
    above = _section(told[-1]["prompt"], "# The work above yours")
    assert f"The owner's request ({trunk}):\n> {FIRST_WORDS}" in above, above
    assert "Never touch the billing tables." in above
    assert "carry on with the next part" not in above, "its own request is not shown above it"
    assert "Earlier owner text" not in above and "Task context from" not in above
    # a chain of two owner replies: both earlier Turns, newest first, the earlier marked
    result = _returned(world, cid, ada, second)
    third = say(world, cid, "now also log every miss", replies_to=result,
                action="ask-participant", dispatch=[{"participant": ada, "work": "log"}])
    assert "error" not in third, third
    above = _section(told[-1]["prompt"], "# The work above yours")
    assert f"The owner's request ({second}):\n> carry on with the next part" in above, above
    assert (f"Earlier owner text ({trunk}); newer owner text above supersedes it where they "
            f"differ:\n> {FIRST_WORDS}") in above, above
    assert above.index(f"The owner's request ({second})") < above.index("Earlier owner text")
    assert "now also log every miss" not in above


def test_an_owner_reply_whose_continued_request_s_post_is_deleted_is_told_so(world, told):
    """FU-1: a continued request whose post was deleted is said, never silently left out."""
    from mentis.conversation.versions import delete
    cv = world["cv"]
    cid = a_conversation(world)
    ada = world["who"]["@Ada"]
    asked = say(world, cid, "@Ada keep the secret constraint", action="ask-participant",
                dispatch=[{"participant": ada, "work": "plan"}])
    trunk = asked["expectations"][0]
    result = _returned(world, cid, ada, trunk)
    delete(cv, asked["turn"], by=world["who"]["@brian"])
    again = say(world, cid, "carry on", replies_to=result, action="ask-participant",
                dispatch=[{"participant": ada, "work": "carry on"}])
    assert "error" not in again, again
    above = _section(told[-1]["prompt"], "# The work above yours")
    assert (f"The owner's request ({trunk}):\n> (deleted: what it said is not part of the "
            "work)") in above, above
    assert "keep the secret constraint" not in above


# -- R5 --------------------------------------------------------------------------------------------

def test_a_reassignment_keeps_the_step_the_carry_and_the_references_in_the_prompt(world, told):
    cv = world["cv"]
    cid = a_conversation(world)
    ada = world["who"]["@Ada"]
    say(world, cid, "@Ada plan the cache rework.", action="ask-participant",
        dispatch=[{"participant": ada, "work": "plan"}])
    grant = told[-1]["grant"]
    note = say(world, cid, "the read path is in reads.py", action="record-only")["turn"]
    bob, cy = cv.create_participant("@Bob"), cv.create_participant("@Cy")
    out = _delegate(world, grant, bob, "plan the reads", carry={"scope": "the read path"},
                    references=[note])
    child = out["expectation"]
    flow = _workflow(world, "Plan", "Plan in steps.")
    cv.assign(child, bob, by=world["who"]["@brian"], because="the step",
              detail={"activity": f"{flow}#do"})
    before = told[-1]["prompt"]
    cv.assign(child, cy, by=world["who"]["@brian"], because="another Persona",
              detail={"persona": None})
    _dispatch(world, {**out, "dispatch": {**out["dispatch"], "participant": cy}})
    after = told[-1]["prompt"]
    assert after is not before
    above = after.split("# The work above yours", 1)[1]
    assert "the read path" in above
    assert note in after
    assert "Your step in this Workflow" in after and "do the work" in after
    assert cv.activity_named(child) == f"{flow}#do"


# -- A-6 -------------------------------------------------------------------------------------------

def test_a_later_run_re_checks_and_re_renders_the_references_as_they_stand(world, told):
    """Every start of the work -- a continuation or a new run of it included -- reads the
    references again: a reference since deleted is said to be, and a required one
    refuses the start, recorded."""
    from mentis.conversation.versions import delete
    cv = world["cv"]
    cid = a_conversation(world)
    owner = world["who"]["@brian"]
    ada = world["who"]["@Ada"]
    say(world, cid, "@Ada plan it.", action="ask-participant",
        dispatch=[{"participant": ada, "work": "plan"}])
    grant = told[-1]["grant"]
    note = cv.say(cid, owner, [text("A note the work may read.")])
    contract = cv.say(cid, owner, [text("The contract.")])
    bob = cv.create_participant("@Bob")
    out = _delegate(world, grant, bob, "build", references=[note])
    assert f" {note} by @brian, " in told[-1]["prompt"]
    assert "NOT AVAILABLE" not in told[-1]["prompt"]
    delete(cv, note, by=owner)
    _dispatch(world, out)
    assert ("(referenced for this work): DELETED since it was referenced; it is no longer "
            "part of the work.") in told[-1]["prompt"]
    out = _delegate(world, grant, bob, "build to it",
                    references=[{"ref": contract, "required": True}])
    child = out["expectation"]
    delete(cv, contract, by=owner)
    def runs_of_it():
        # Counted by its task: an unrelated late run of the earlier work may still arrive.
        return sum(1 for t in told if t["prompt"].startswith("# Your task\n\nbuild to it\n"))
    assert runs_of_it() == 1
    _dispatch(world, out)
    assert runs_of_it() == 1, "the later start was refused"
    failed = [a for a in cv.history(caused_by=child) if a["act"] == "delivery-failed"]
    assert failed and contract in failed[-1]["because"]


# -- A1 --------------------------------------------------------------------------------------------

def test_every_prompt_says_what_the_run_may_do_and_never_more_than_its_grant(world, told):
    cv = world["cv"]
    cid = a_conversation(world)
    ada = world["who"]["@Ada"]
    for spec in ({}, {"coordinate": True}, {"authority": ["coordinate", "initiate_release"]}):
        out = say(world, cid, "@Ada plan it", action="ask-participant",
                  dispatch=[{"participant": ada, "work": "plan", **spec}])
        assert "error" not in out, out
        seen = told[-1]
        held = set(seen["grant"].get("operations") or ())
        assert _named_operations(seen["prompt"]) == held, (spec, _authority_line(seen["prompt"]))
        assert "scope organising" not in seen["prompt"]
        section = _section(seen["prompt"], C.AUTHORITY_HEADING)
        lines = section.strip("\n").splitlines()
        assert lines[1].startswith("Capability (where this run executes): Runs on: ")
        assert lines[2].startswith("Accessibility (what this run can read): ")
        assert lines[3].startswith("Owner-only (a signpost, not a permission")
    # a governed operation handed down is said as governed, inherited, and nothing more
    parent = out["expectations"][0]
    bob = cv.create_participant("@Bob")
    _delegate(world, told[-1]["grant"], bob, "run the job")
    child = told[-1]
    assert set(child["grant"].get("operations") or ()) == {"initiate_release"}
    line = _authority_line(child["prompt"])
    assert (f"governed operations only: initiate_release (inherited from {parent}; narrowed by the "
            "owner's words)") in line, line
    assert _named_operations(child["prompt"]) == {"initiate_release"}


def test_the_runs_on_line_names_the_node_and_not_this_machine_s_address():
    assert C.runs_on("legion", "http://127.0.0.1:8760").startswith(
        "Runs on: node legion, not the machine that serves Mentis; Mentis: through your "
        "`mentis` tools, which reach it from legion")
    assert "8760" not in C.runs_on("legion", "http://127.0.0.1:8760")
    assert C.runs_on("local", "http://127.0.0.1:8760") == C.runs_on(None, "http://127.0.0.1:8760")
    assert "http://127.0.0.1:8760" in C.runs_on(None, "http://127.0.0.1:8760")


# -- A2 --------------------------------------------------------------------------------------------

#: Pinned in both twins (`mentis_rules::permitted::owner_only_line`).
OWNER_ONLY_LINE = (
    "establish, adopt or retire governance (the owner's Manage Brain; you may propose with "
    "`request_adoption` or `propose_revision`); create a Magnet (the owner's Magnet panel); "
    "pair an execution node (`mentis-server node pair`, run by the owner on the server); deploy "
    "to DAY-TO-DAY or production (the owner's release promotion; `initiate_release`, where "
    "granted, reaches TEST only); grant operations to Work (the owner's grant on the request). "
    "To have one done, ask the owner with `request_decision`.")


def test_every_owner_only_act_is_refused_to_a_worker_grant(world):
    from mentis.worker import (AUTHORITY_ALLOWED, CAPABILITY_HEADER, OWNER_ASK, OWNER_ONLY,
                               owner_only_line, permitted)
    assert owner_only_line() == OWNER_ONLY_LINE
    worker = permitted("worker", None)
    assert OWNER_ASK in worker
    every = [permitted(scope, ops) for scope in (None, "worker", "organising", "intake",
                                                  "manual-session", "transient-read",
                                                  "magnet:ent-m", "magnet-synthesis:ent-m")
             for ops in (None, [], list(AUTHORITY_ALLOWED))]
    grant = world["state"].agents.authority._grant("fixture-worker", world["state"].path)
    for act, _place, proposals, door in OWNER_ONLY:
        for op in proposals:
            assert op in worker, (act, op)
        if door[0] == "route":
            # one door: a worker grant presented anywhere but /api/worker is refused
            req = urllib.request.Request(
                world["base"] + door[1], data=b"{}", method="POST",
                headers={"Content-Type": "application/json", "X-Mentis-Client": "1",
                         CAPABILITY_HEADER: grant})
            try:
                urllib.request.urlopen(req)
                raise AssertionError(f"{act}: {door[1]} admitted a worker grant")
            except urllib.error.HTTPError as refused:
                assert refused.code == 403, (act, refused.code)
                said = json.loads(refused.read().decode())["error"]
                assert "listed by `orient` as owner_only" in said, act
                # FU-3, CR4-2: the refusal names the act only where the path alone is that
                # act; the two routes whose act a body decides keep the pointer alone
                if door[1] in ("/api/entries", "/api/conversations/c-1/turns"):
                    assert said.endswith("listed by `orient` as owner_only"), (act, said)
                    assert not any(named in said for named, *_ in OWNER_ONLY), (act, said)
                else:
                    assert f"{act}: the owner does this (" in said, (act, said)
        elif door[0] == "command":
            assert all(door[1].replace(" ", "_") not in held for held in every), act
        else:
            op, target = door[1], door[2]
            assert op == "initiate_release" and target == "production", act
            # the operation is held only on explicit authority, and refuses the target itself
            # (`front::release::checked`, native; tested in mentis-server)
            assert op not in worker
    for held in every:
        for name in ("establish", "adopt", "place", "create_magnet", "pair", "promote",
                     "grant_authority"):
            assert name not in held


#: CR2-3: the operation names a run could try at its one entry point, `/api/worker`, for each
#: owner-only act (the deploy is tried with `initiate_release` itself, below).
OWNER_ONLY_WORKER_OPS = {
    "establish, adopt or retire governance": ("establish", "adopt", "place", "retire"),
    "create a Magnet": ("create_magnet", "magnet_create"),
    "pair an execution node": ("pair", "node_pair"),
    "deploy to DAY-TO-DAY or production": ("promote", "deploy"),
    "grant operations to Work": ("grant", "grant_authority"),
}


def _worker_call(world, token, op, args, route="/api/worker", body=None):
    from mentis.worker import CAPABILITY_HEADER
    req = urllib.request.Request(
        world["base"] + route, method="POST",
        data=json.dumps(body if body is not None else {"op": op, "args": args}).encode(),
        headers={"Content-Type": "application/json", "X-Mentis-Client": "1",
                 CAPABILITY_HEADER: token})
    try:
        with urllib.request.urlopen(req) as r:
            return r.status, json.loads(r.read() or b"{}")
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"{}")


def _worker_on_work(world, instance, delivered=()):
    """A worker grant for one run carrying a real request, minted as dispatch mints it."""
    cv = world["cv"]
    owner, agent = world["who"]["@brian"], world["who"]["@Ada"]
    cid = a_conversation(world)
    turn = cv.say(cid, owner, [text("Look into the slow page.")], addressed_to=[agent])
    exp = cv.expect(turn, of=agent, kind="result", by=owner, conversation=cid)
    authority = world["state"].agents.authority
    authority.authorise_for(instance, {
        "scope": "worker", "participant": agent, "expectation": exp, "conversation": cid,
        "runtime": "codex", "delivered": list(delivered)})
    return authority._grant(instance, world["state"].path), cid, exp


def test_each_owner_only_act_is_refused_at_a_worker_s_real_entry_points(world):
    """CR2-3: each owner-only act, tried with a worker grant at the routes the owner does it
    with -- on real records -- and at `/api/worker` under the names it could go by, is refused
    and nothing is done; the deploy is refused by `initiate_release` itself."""
    from mentis.worker import OWNER_ONLY
    cv, corpus = world["cv"], world["state"].corpus
    owner = world["who"]["@brian"]
    token, cid, exp = _worker_on_work(world, "owner-only-worker")
    # material of the worker's own, which only the owner may adopt
    status, said = _worker_call(world, token, "record_material", {
        "kind": "rule", "body": {"text": "Name the evidence before claiming done."}})
    assert status == 200, said
    eid = said["entry"]
    assert set(OWNER_ONLY_WORKER_OPS) == {act for act, *_ in OWNER_ONLY}
    before = len(cv.history())
    for act, _place, _proposals, door in OWNER_ONLY:
        for op in OWNER_ONLY_WORKER_OPS[act]:
            status, said = _worker_call(world, token, op, {"entry": eid, "because": "x"})
            assert status == 403, (act, op, status, said)
        if door[0] == "route":
            status, said = _worker_call(world, token, None, None, route=door[1], body={})
            assert status == 403, (act, door[1], status)
            assert "listed by `orient` as owner_only" in json.dumps(said), act
            # FU-3, CR4-2: the act is named only where the path alone is that act; the two
            # routes whose act a body decides keep the pointer alone
            if door[1] in ("/api/entries", "/api/conversations/c-1/turns"):
                assert said["error"].endswith("listed by `orient` as owner_only"), (act, said)
                assert not any(named in said["error"] for named, *_ in OWNER_ONLY), (act, said)
            else:
                assert f"{act}: the owner does this (" in said["error"], (act, said)
    # the owner's own doors on REAL records, presented with the worker's grant: refused, and
    # each refusal whose path alone is a governance act names it (FU-3)
    governance = "establish, adopt or retire governance: the owner does this ("
    for route, body in (
            (f"/api/entries/{eid}/adopt", {"attributed_to": owner, "because": "x"}),
            (f"/api/entries/{eid}/place", {"attributed_to": owner, "whole_brain": True})):
        status, said = _worker_call(world, token, None, None, route=route, body=body)
        assert status == 403, (route, status, said)
        assert "listed by `orient` as owner_only" in said["error"], (route, said)
        assert governance in said["error"], (route, said)
    # a refusal that is not an owner-only act's by its path alone keeps the pointer: no act is
    # named. Among them (CR4-2) the owner's routes whose act a body decides, whatever the body
    # carries -- an `establish` or a plain finding at `/api/entries`, a Turn that grants or one
    # that does not -- because the door reads no body before refusing
    for route, body in (
            ("/api/conversations", {"name": "Mine"}),
            ("/api/entries", {"kind": "finding", "body": {"text": "a plain finding"}}),
            ("/api/entries", {"kind": "rule", "body": {"text": "x"}, "establish": True}),
            (f"/api/conversations/{cid}/turns",
             {"author": owner, "text": "noted", "expectation": exp}),
            (f"/api/conversations/{cid}/turns",
             {"author": owner, "text": "grant it", "grants": ["initiate_release"],
              "expectation": exp})):
        status, said = _worker_call(world, token, None, None, route=route, body=body)
        assert status == 403, (route, status, said)
        assert said["error"].endswith("listed by `orient` as owner_only"), (route, said)
        assert not any(act in said["error"] for act, *_ in OWNER_ONLY), (route, said)
    # the deploy: `initiate_release` is not a worker's, whatever the target
    for environment in ("production", "day-to-day"):
        status, said = _worker_call(world, token, "initiate_release",
                                    {"release": "r1", "environment": environment})
        assert status == 403, (environment, status, said)
    assert not corpus.stands(eid)["stands"], "nothing the owner does was done"
    assert len(cv.history()) == before, "every refusal wrote nothing"


def test_each_proposal_path_named_is_accepted_by_its_real_handler(world):
    """CR2-3: the proposal paths the owner-only line names -- `request_adoption` and
    `propose_revision` -- each succeed through `/api/worker` with a worker grant and valid data,
    and neither establishes anything: the owner is asked."""
    from mentis.worker import OWNER_ONLY
    cv, corpus = world["cv"], world["state"].corpus
    owner = world["who"]["@brian"]
    named = {op for _act, _place, proposals, _door in OWNER_ONLY for op in proposals}
    assert named == {"request_adoption", "propose_revision"}
    standing = corpus.create_and_establish(
        kind="rule", body={"text": "Keep the page under a second."}, attributed_to=owner)
    token, cid, _exp = _worker_on_work(world, "proposal-worker", delivered=[standing])
    status, said = _worker_call(world, token, "record_material", {
        "kind": "lesson", "body": {"text": "Warm the cache before measuring."},
        "basis": [cid]})
    assert status == 200, said
    lesson = said["entry"]
    status, said = _worker_call(world, token, "request_adoption", {
        "entry": lesson, "because": "every measurement agreed once warmed"})
    assert status == 200 and said.get("request"), said
    assert not corpus.stands(lesson)["stands"] and cv.asks_about(lesson)
    status, said = _worker_call(world, token, "propose_revision", {
        "of": standing, "body": {"text": "Keep the page under half a second."},
        "because": "the target moved"})
    assert status == 200 and said.get("entry"), said
    candidate = said["entry"]
    assert corpus.stands(standing)["stands"] and not corpus.stands(candidate)["stands"]
    assert cv.asks_about(candidate)


def test_orient_names_the_owner_s_own_acts():
    from mentis.worker import OWNER_ONLY, owner_only_orient
    said = owner_only_orient()
    assert [row["act"] for row in said["owner_only"]] == [row[0] for row in OWNER_ONLY]
    assert said["owner_only"][0]["propose_with"] == ["request_adoption", "propose_revision"]
    assert "not a security boundary" in said["owner_only_why"]


#: Pinned in both twins (`mentis_rules::permitted::owner_act_line`).
GOVERNANCE_ACT_LINE = (
    "establish, adopt or retire governance: the owner does this (the owner's Manage Brain); "
    "you may propose with `request_adoption` or `propose_revision`. To have it done, ask the "
    "owner with `request_decision`.")


def test_a_refused_owner_act_is_named_in_the_list_s_own_words():
    """FU-3, narrowed by CR4-2: the one-door refusal of a request whose path alone says it
    would do an owner-only act names that act in the list's own words, after the door's
    wording; any other request -- the owner's body-dependent routes included -- gets the
    wording and its pointer alone."""
    from mentis.worker import (OWNER_ONLY, one_door_refusal, owner_act_at, owner_act_line,
                               owner_act_refused_by)
    assert owner_act_line("establish, adopt or retire governance") == GOVERNANCE_ACT_LINE
    assert owner_act_line("create a Magnet") == (
        "create a Magnet: the owner does this (the owner's Magnet panel). To have it done, ask "
        "the owner with `request_decision`.")
    assert owner_act_line("an act nobody listed") is None
    for act, _place, _proposals, door in OWNER_ONLY:
        line = owner_act_line(act)
        assert line.startswith(f"{act}: the owner does this (") and "\n" not in line
        if door[0] == "route":
            # the Magnet creation route is its act by path alone; `/api/entries` (also a plain
            # note, finding or candidate) and a Conversation's turns (a Turn need not grant)
            # are decided by a body the door does not read, so they name none
            body_decides = door[1] in ("/api/entries", "/api/conversations/c-1/turns")
            expected = None if body_decides else line
            assert owner_act_at("POST", door[1]) == expected, act
            assert owner_act_at("POST", door[1] + "?x=1") == expected, act
            assert owner_act_at("GET", door[1]) is None, act
        elif door[0] == "refused":
            assert owner_act_refused_by(door[1]) == line, act
    for path in ("/api/entries/ent-0123456789ab/adopt", "/api/entries/ent-0123456789ab/place",
                 "/api/entries/ent-0123456789ab/establish",
                 "/api/entries/ent-0123456789ab/supersede",
                 "/api/entries/ent-0123456789ab/revise"):
        assert owner_act_at("POST", path) == GOVERNANCE_ACT_LINE, path
    assert owner_act_at("POST", "/fluid/api/arrangements/arr-7/magnets") == owner_act_line(
        "create a Magnet")
    for method, path in (("POST", "/api/entries"), ("POST", "/api/entries?x=1"),
                         ("POST", "/api/conversations/c-9f3a/turns"),
                         ("POST", "/api/conversations/c-9f3a/turns?x=1"),
                         ("GET", "/api/pulse"), ("GET", "/api/entries/ent-0123456789ab"),
                         ("POST", "/api/conversations"),
                         ("POST", "/api/entries/ent-0123456789ab/edit"),
                         ("POST", "/api/entries/ent-0123456789ab/delete"),
                         ("POST", "/fluid/api/arrangements/home"),
                         ("POST", "/fluid/api/arrangements/home/magnets/mag-1/remove"),
                         ("POST", "/api/worker"), ("GET", "/api/conversations/c-9f3a/turns")):
        assert owner_act_at(method, path) is None, (method, path)
    assert owner_act_refused_by("submit_job") is None
    pointer = ("a worker grant authorises the four reads at /api/worker and nothing else; what "
               "only the owner does is listed by `orient` as owner_only")
    assert one_door_refusal(pointer, "GET", "/api/pulse") == pointer
    assert one_door_refusal(pointer, "POST", "/api/entries") == pointer
    assert one_door_refusal(pointer, "POST", "/api/conversations/c-9f3a/turns") == pointer
    assert one_door_refusal(pointer, "POST", "/api/entries/ent-0123456789ab/adopt") == (
        f"{pointer}. {GOVERNANCE_ACT_LINE}")

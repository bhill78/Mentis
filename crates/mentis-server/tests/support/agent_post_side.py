"""Python's side of `tests/agent_post.rs`: the owner's post that asks an agent for work.

    python agent_post_side.py seed <brain dir>               what the posts name; prints the ids
    python agent_post_side.py quoted <brain dir> <owner> <c1> <c4>   what the quoting posts name
    python agent_post_side.py run <brain dir> <steps.json> [posts]   one answer per step
    python agent_post_side.py managed <brain dir> <owner>    a Magnet's Conversation, managed

`seed` builds, through Mentis's own writers, every fact `posting.owe` reads: the owner, Participants
with a designated Persona, a review Persona, an intake designation, several designations, one whose
Persona doesn't stand, none; declared runtime defaults and declared runtime-auto; Topics; governing
material that requires a runtime capability; a Magnet's Conversation, one in Trash, a renamed one.

`run` is Fluid's command door (`fluid.commands.write_post`, which is `posting.post` and the answer's
shape), with ids and the clock pinned from the step. A step's `judge` stands in for the agent
service: the runtimes it says can't take work, and the capabilities each one lacks.
"""

from __future__ import annotations

import json
import os
import sys
from types import SimpleNamespace

from mentis import worker
from mentis.api import open_corpus
from mentis.conversation import anchors, versions
from mentis.conversation.erasure import ConversationNotWritable
from mentis.execution.mode import Refused as _ExecutionModeRefused
from mentis.fluid import commands
from mentis.spine import seam


def _pin(ids, at):
    ids = list(ids)
    seam._new_id = lambda prefix: ids.pop(0)        # noqa: E731
    seam._now = lambda: at                          # noqa: E731


def seed(root, carriers="one"):
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    cv = surface.cv
    owner = cv.create_participant("@brian", about="the owner")
    people = {name: cv.create_participant(f"@{name}") for name in (
        "coach", "checker", "builder", "auto", "plain", "intake", "several", "stale", "gem",
        "carried")}

    def persona(name):
        return cv.define_persona(name, f"Work as {name}.")

    coach_p, review_p, intake_p = persona("Coach"), persona("Independent Reviewer"), persona("Intake")
    one_p, two_p, chosen_p = persona("One"), persona("Two"), persona("Chosen")
    cv.designate_persona(people["coach"], coach_p, by=owner)
    cv.designate_persona(people["checker"], review_p, by=owner)
    if carriers in ("one", "several", "raising"):
        cv.designate_intake_carrier(people["intake"], intake_p, attributed_to=owner)
    if carriers == "several":
        cv.designate_intake_carrier(people["coach"], coach_p, attributed_to=owner)
    if carriers == "stale":
        # A designation whose Persona doesn't stand.
        unready = corpus.write(kind="persona", attributed_to=owner,
                               body={"name": "Unready", "about": "", "behaviour": "x"})
        link = corpus.write(body={"reason": "carries"}, attributed_to=owner, link={
            "from": people["intake"], "to": unready, "relation": "carries-intake"})
        corpus.establish(link, attributed_to=owner, reason="designated")

    def designation(who, which):
        link = corpus.write(body={"reason": "designated"}, attributed_to=owner,
                            link={"from": who, "to": which, "relation": "designated-as"})
        corpus.establish(link, attributed_to=owner, reason="designated")

    designation(people["several"], one_p)
    designation(people["several"], two_p)
    draft = corpus.write(kind="persona", body={"name": "Draft", "about": "", "behaviour": "x"},
                         attributed_to=owner)
    designation(people["stale"], draft)

    cv.declare_runtime_default(people["builder"], "claude", by=owner)
    cv.declare_runtime_default(people["auto"], None, by=owner)
    cv.declare_runtime_default(people["gem"], "codex", by=owner)
    cv.declare_runtime_default(people["carried"], "claude", by=owner)

    c1 = cv.open_conversation("Work", attributed_to=owner)
    c2 = cv.open_conversation("Binned", attributed_to=owner)
    c3 = cv.open_conversation("Old name", attributed_to=owner)
    c4 = cv.open_conversation("Browser work", attributed_to=owner)
    c5 = cv.open_conversation("A Magnet's", attributed_to=owner)
    c6 = cv.open_conversation("By reference", attributed_to=owner)
    for p in [owner, *people.values()]:
        cv.join(p, c1, attributed_to=owner)
    t1 = cv.open_topic(c1, "Caching", attributed_to=owner)
    t2 = cv.open_topic(c1, "Releases", attributed_to=owner)
    elsewhere = cv.open_topic(c3, "Elsewhere", attributed_to=owner)

    discipline = corpus.create_and_establish(
        kind="discipline",
        body={"name": "Browser checks", "about": "UI work", "text": "Check it in a browser.",
              "requires": ["drive_browser"]},
        attributed_to=owner)
    cv.place(discipline, c4, by=owner, because="applies here", delivery="full")
    cv.place(discipline, c6, by=owner, because="by reference here", delivery="reference")

    # What carrying a Persona requires: a Discipline placed on it.
    carried_p = persona("Carries")
    carried_d = corpus.create_and_establish(
        kind="discipline",
        body={"name": "Live", "about": "live work", "text": "Deliver live.",
              "requires": ["build_ui"]},
        attributed_to=owner)
    cv.place(carried_d, carried_p, by=owner, because="carried")
    cv.designate_persona(people["carried"], carried_p, by=owner)

    cv.record_act(actor=owner, act="own-conversation-claimed", conversation=c5,
                  detail={"magnet": "mag-1"})
    cv.change_conversation_state(c2, "trash", by=owner)
    renamed = cv.rename_conversation(c3, "New name", by=owner)["version"]
    cv.say(c1, owner, [{"type": "text", "text": "an earlier post"}])
    earlier = _earlier_work(cv, corpus, owner, people, c1, c4, review_p)
    if carriers == "raising":
        earlier.update(_raising(root, cv, corpus, owner, people["coach"], c1))
    # A directory a task may be given, beside the Brain.
    workspace = os.path.join(os.path.dirname(os.path.abspath(root)), "workspace")
    os.makedirs(workspace, exist_ok=True)
    earlier["workspace"] = workspace
    corpus.close()
    print(json.dumps({"owner": owner, **people, "coach_p": coach_p, "review_p": review_p,
                      "chosen_p": chosen_p, "c1": c1, "c2": c2, "c3": c3, "c4": c4, "c5": c5,
                      "c6": c6, "t1": t1, "t2": t2, "elsewhere": elsewhere, "renamed": renamed,
                      "discipline": discipline, **earlier}))


def _raising(root, cv, corpus, owner, coach, c1):
    """Work Fluid routed whose Magnet definition Python raises on past `message_context.accepted`
    (a saved question of a Magnet whose definition names another id: `Unreadable`), each run
    ended: one whose empty runs asked the owner to retry or park it, and one under a decision
    form. The context's Brain is this folder's, so both doors answer on this one folder in turn."""
    from mentis.magnet import _path as definition_path
    from turns_side import route_managed
    unreadable = "mag-unreadable0"
    where = definition_path(root, unreadable)
    where.parent.mkdir(parents=True, exist_ok=True)
    where.write_text(json.dumps({"id": "mag-a1c7e2f09b3d4e68", "conversation": c1,
                                 "schema_version": 1}), encoding="utf-8")
    out = {}

    def say(who, words, to=(), replies_to=None):
        return cv.say(c1, who, [{"type": "text", "text": words}], addressed_to=list(to),
                      replies_to=replies_to)

    def managed(name, execution, detail=None):
        parts = [{"type": "text", "text": f"please do {name}"}]
        turn = cv.say(c1, owner, parts, addressed_to=[coach], written_by=owner)
        exp = cv.expect(turn, of=coach, kind="result", by=owner, detail=detail or {})
        route_managed(cv, corpus, owner, turn, parts, c1,
                      perspective={"id": "top-none", "question_ref": "adm-none",
                                   "question_digest": "0" * 64},
                      change=lambda c: c.update(magnet=unreadable))
        start = cv.record_act(actor=coach, act="execution-started", conversation=c1,
                              execution=execution, runtime="codex", caused_by=exp)
        reply = say(coach, f"{name} is returned", replies_to=turn)
        cv.record_act(actor=coach, act="result-returned", conversation=c1, turn=reply,
                      execution=execution, runtime="codex", caused_by=start,
                      detail={"terminal": "reported_done"})
        out[f"{name}_turn"], out[name] = turn, exp
        return exp

    child = managed("u_empty_work", "exe-0000000000000120", detail={
        "requires": ["call_mentis_tools"], "constraints": {"model": "m-1", "effort": "high"}})
    asked_on = say(coach, "u_empty: retry or park?", to=[owner])
    out["u_empty_post"] = asked_on
    out["u_empty"] = cv.expect(
        asked_on, of=owner, kind="decision", by=coach, caused_by=child,
        detail={"options": [{"label": "retry"}, {"label": "park"}], "recovery": "empty-run",
                "retry_of": child, "carrier": coach})
    parent = managed("u_form_work", "exe-0000000000000121")
    post = say(coach, "decide u_form", to=[owner])
    made = cv.record_act(actor=coach, act="decision-form", conversation=c1, turn=post,
                         caused_by=parent, detail={"questions": []})
    out["u_form_post"] = post
    out["u_form_q0"] = cv.expect(
        post, of=owner, kind="decision", by=coach, caused_by=parent,
        detail={"form": made, "index": 0, "question": "u_form 0?",
                "options": [{"label": "yes"}, {"label": "no, keep it"}]})
    return out


def _earlier_work(cv, corpus, owner, people, c1, c4, review_p):
    """The work the replies answer, each shape a reply reads: requests with and without
    authority, results and their runs, a question asked under work whose claim of met waits on
    it, a delegation, requirements and a Workflow to inherit, a moved runtime."""
    from mentis.operational import completion as C
    coach, checker, builder, auto = (people[n] for n in ("coach", "checker", "builder", "auto"))
    out = {}

    def say(who, words, cid=c1, to=(), replies_to=None):
        return cv.say(cid, who, [{"type": "text", "text": words}], addressed_to=list(to),
                      replies_to=replies_to)

    def work(name, carrier, cid=c1, *, detail=None, authority=None, by=owner, caused_by=None):
        turn = say(by, f"please do {name}", cid, [carrier])
        exp = cv.expect(turn, of=carrier, kind="result", by=by, detail=detail or {},
                        caused_by=caused_by)
        if authority is not None:
            cv.grant_authority(exp, authority, by=by, source="explicit",
                               because="the author said what this work may organise")
        out[f"{name}_turn"], out[name] = turn, exp
        return turn, exp

    def run(name, exp, who, execution, cid=c1, *, runtime="codex", ended=True):
        start = cv.record_act(actor=who, act="execution-started", conversation=cid,
                              execution=execution, runtime=runtime, caused_by=exp)
        if ended:
            reply = say(who, f"{name} is returned", cid, replies_to=out[f"{name}_turn"])
            cv.record_act(actor=who, act="result-returned", conversation=cid, turn=reply,
                          execution=execution, runtime=runtime, caused_by=start,
                          detail={"terminal": "reported_done"})
            out[f"{name}_result"] = reply
        return start

    work("ordinary", coach)
    _, authorised = work("authorised", coach, authority=["open_topic", "coordinate"])
    done_turn, done = work("done", coach, detail={
        "constraints": {"runtime": "codex", "model": "gpt-x", "source": "named",
                        "supplied_by": owner},
        "routing": {"difficulty": "complex", "required_tier": "frontier",
                    "tier_sources": ["difficulty"]}})
    run("done", done, coach, "exe-0000000000000001")
    follow = say(owner, "a follow on to that result", replies_to=out["done_result"])
    out["follow"] = follow

    workflow = corpus.create_and_establish(
        kind="workflow",
        body={"name": "Checked build", "about": "x", "text": "build",
              "activities": [{"key": "implement", "what": "make it",
                              "who": {"role": "a worker"}, "done_when": "committed"}],
              "decisions": [], "done_when": "built", "requires": ["build_ui"]},
        attributed_to=owner)
    out["workflow"] = workflow
    _, governed = work("governed", builder, detail={
        "governed": [workflow, workflow],
        "routing": {"advisory_tier": "economy"}})
    run("governed", governed, builder, "exe-0000000000000002", runtime="claude")
    _, loose = work("loose", builder, detail={"governed": [workflow]})
    run("loose", loose, builder, "exe-0000000000000003")
    _, stated = work("stated", auto, detail={"routing": {"requirements": {
        "solution": {"value": "specified", "source": "stated", "from": []},
        "reasoning": {"value": "light", "source": "stated", "from": []},
        "relation": {"value": "new", "ref": [], "source": "default"}}}})
    cv.record_act(actor=owner, act="work-reassigned", conversation=c1, caused_by=stated,
                  detail={"to_runtime": "gemini"})

    # A question the work asked, with the claim of met that waits on its answer.
    _, asking = work("asking", coach, authority=["coordinate"])
    start = run("asking", asking, coach, "exe-0000000000000004", ended=False)
    question = say(coach, "which way should this go?", to=[owner])
    out["decision"] = cv.expect(question, of=owner, kind="decision", by=coach,
                                caused_by=asking)
    out["question"] = question
    claim = C.claim(cv, asking, {"result": "met", "summary": "did it", "evidence": ["abc"]},
                    actor=coach, execution="exe-0000000000000004", runtime="codex",
                    via="reply", conversation=c1)
    cv.record_act(actor=coach, act="result-returned", conversation=c1,
                  execution="exe-0000000000000004", runtime="codex", caused_by=start,
                  detail={"terminal": "reported_done"})
    assert C.reconcile(cv, asking, claim)["recorded"] == "pending"

    # A second question holding a claim of met, answered by a post that only records.
    _, asking = work("asking2", coach)
    start = run("asking2", asking, coach, "exe-0000000000000006", ended=False)
    question = say(coach, "ship it as it is?", to=[owner])
    cv.expect(question, of=owner, kind="decision", by=coach, caused_by=asking)
    out["question2"] = question
    claim = C.claim(cv, asking, {"result": "met", "summary": "did it", "evidence": ["abc"]},
                    actor=coach, execution="exe-0000000000000006", runtime="codex",
                    via="reply", conversation=c1)
    cv.record_act(actor=coach, act="result-returned", conversation=c1,
                  execution="exe-0000000000000006", runtime="codex", caused_by=start,
                  detail={"terminal": "reported_done"})
    assert C.reconcile(cv, asking, claim)["recorded"] == "pending"

    # Decisions asked under work, as forms and as posts of their own.
    options = [{"label": "yes"}, {"label": "no, keep it"}]

    def form(name, asker, parent, count=1, permission=False):
        post = say(asker, f"decide {name}", to=[owner])
        detail = {"questions": []}
        if permission:
            detail["permission"] = True
        made = cv.record_act(actor=asker, act="decision-form", conversation=c1, turn=post,
                             caused_by=parent, detail=detail)
        out[name + "_post"] = post
        for n in range(count):
            out[f"{name}_q{n}"] = cv.expect(
                post, of=owner, kind="decision", by=asker, caused_by=parent,
                detail={"form": made, "index": n, "question": f"{name} {n}?",
                        "options": options})

    for name, execution in (("formed", "exe-0000000000000007"), ("worded", "exe-0000000000000008"),
                            ("dropped", "exe-0000000000000009"), ("open", "exe-000000000000000a")):
        _, parent = work(name + "_work", coach)
        run(name + "_work", parent, coach, execution)
        form(name, coach, parent, count=2 if name == "formed" else 1)
    form("permitted", coach, out["open_work"], permission=True)
    # A form asked under work Fluid routed whose frozen context no longer holds (no Magnet claims
    # the Conversation): the answer closing it resumes that work, `resume_dispatch` raises reading
    # its words, and the whole post rolls back.
    managed_turn, managed = work("managed_work", coach)
    run("managed_work", managed, coach, "exe-000000000000000d")
    cv.record_act(actor=owner, act="agent-request-routed", conversation=c1, turn=managed_turn,
                  detail={"managed_context_version": 1,
                          "managed_context": {"policy": "magnet-ordinary-v1"}})
    form("managed", coach, managed)
    # A child that asked and returned: the answer resumes the work it returns to.
    _, over = work("over_work", coach)
    run("over_work", over, coach, "exe-000000000000000b")
    turn = say(coach, "part of that", to=[checker])
    child = cv.expect(turn, of=checker, kind="result", by=coach, caused_by=over,
                      detail={"returns_to": coach})
    cv.record_act(actor=coach, act="work-delegated", conversation=c1, turn=turn,
                  caused_by=over, about=[child], detail={"participant": checker})
    out["asker_turn"], out["asker"] = turn, child
    run("asker", child, checker, "exe-000000000000000c")
    form("handed_form", checker, child)
    # A decision asked as its own post, with options and without.
    for name, said in (("single", options), ("bare", None), ("single2", options)):
        _, parent = work(name + "_work", coach)
        asked_on = say(coach, f"{name}?", to=[owner])
        out[name + "_post"] = asked_on
        out[name] = cv.expect(asked_on, of=owner, kind="decision", by=coach, caused_by=parent,
                              detail={"options": said} if said else {})

    # Two authorised requests on one post.
    both = say(owner, "two pieces", to=[checker])
    for name in ("first", "second"):
        out[name] = cv.expect(both, of=checker, kind="result", by=owner)
        cv.grant_authority(out[name], ["coordinate"], by=owner, source="explicit",
                           because="the author said what this work may organise")
    out["both"] = both
    _, running = work("running", coach, authority=["coordinate"])
    run("running", running, coach, "exe-0000000000000005", ended=False)
    out["silent"] = say(owner, "a note that asks nothing")

    # Ordinary work that asked a question: answering it continues the work, authority or not.
    _, wondering = work("wondering", coach)
    plain_question = say(coach, "keep the old name?", to=[owner])
    cv.expect(plain_question, of=owner, kind="decision", by=coach, caused_by=wondering)
    out["plain_question"] = plain_question

    # Work handed on under other work.
    _, parent = work("parent", coach, authority=["coordinate"])
    handed = say(coach, "part of it", to=[checker], replies_to=out["parent_turn"])
    child = cv.expect(handed, of=checker, kind="result", by=coach, caused_by=parent,
                      detail={"returns_to": coach})
    cv.record_act(actor=coach, act="work-delegated", conversation=c1, turn=handed,
                  caused_by=parent, about=[child],
                  detail={"participant": checker, "return_expected": True})
    out["handed"], out["child"] = handed, child

    # Work in another Conversation, answered from here.
    work("away", coach, c4, authority=["coordinate"])
    # Findings put to the owner (`ask_about_findings`), one already pursued elsewhere, a decision
    # to withdraw; questions about runs that ended with nothing reported; and a running run's
    # permission question.
    _, found_under = work("found", coach)

    def finding(words, why="seen on the way"):
        turn = say(coach, words)
        exp = cv.expect(turn, of=None, kind="result", by=coach, because=why,
                        caused_by=found_under)
        cv.record_act(actor=coach, act="work-discovered", conversation=c1, turn=turn,
                      about=[exp], because=why)
        return exp

    from mentis.operational import ask_about_findings
    brain = SimpleNamespace(conversations=cv)

    def offer(name, findings):
        asked = ask_about_findings(
            brain, findings, conversation=c1, by=coach, owner=owner, caused_by=found_under,
            originating_turn=out["found_turn"], question="Finished. What about these?")
        out[name], out[name + "_post"] = asked["expectation"], asked["turn"]

    for name in ("f1", "f2", "f3", "f4", "f5"):
        out[name] = finding(f"Rename the old flags, part {name}. " * (8 if name == "f2" else 1))
    offer("multi", [out["f1"], out["f2"]])
    offer("alone", [out["f3"]])
    offer("taken_back", [out["f4"]])
    offer("overlap", [out["f1"], out["f5"]])
    for name in ("empty", "parked", "refused"):
        _, child = work(name + "_work", coach, detail={
            "requires": ["call_mentis_tools"], "constraints": {"model": "m-1", "effort": "high"}})
        run(name + "_work", child, coach,
            "exe-0000000000000" + {"empty": "0d", "parked": "0e", "refused": "0f"}[name] + "0")
        if name == "refused":
            # A managed request whose context no longer checks: a retry is refused and audited.
            cv.record_act(actor=owner, act="agent-request-routed", conversation=c1,
                          turn=out["refused_work_turn"],
                          detail={"managed_context_version": 0, "own": ["agent", "ent-gone"],
                                  "managed_context": {"managed_context_version": 0}})
        asked_on = say(coach, f"{name}: retry or park?", to=[owner])
        out[name + "_post"] = asked_on
        out[name] = cv.expect(
            asked_on, of=owner, kind="decision", by=coach, caused_by=child,
            detail={"options": [{"label": "retry"}, {"label": "park"}], "recovery": "empty-run",
                    "retry_of": child, "carrier": coach})
    form("asking", coach, out["running"], permission=True)
    form("gave_up", coach, out["running"], permission=True)
    assert cv.retire_permission_question(out["gave_up_q0"], reason="timed-out")
    work("review", checker, detail={"persona": review_p,
                                    "routing": {"review": True, "required_tier": "frontier"}})
    return out


def quoted(root, owner, c1, c4, c5):
    """Anchors to quote and material taken back, added to a seeded Brain for the quoting steps: an
    anchor on a Turn, one on a Turn linked into another Conversation, one on a Turn deleted since,
    and one on a Turn in a Magnet's Conversation. Prints their ids."""
    corpus = open_corpus(root)
    cv = worker.Surface(root, corpus=corpus).cv

    def say(words, cid=c1):
        return cv.say(cid, owner, [{"type": "text", "text": words}])

    def anchor(turn):
        return anchors.create_anchor(cv, {"version": turn, "type": "version"}, by=owner)["anchor"]

    quoted = say("worth quoting")
    linked = say("shared with the browser work")
    cv.link_into(linked, c4, by=owner)
    gone = say("to be taken back")
    magnet_post = say("in the magnet room", cid=c5)
    out = {"quoted": quoted, "quoted_anchor": anchor(quoted), "linked": linked,
           "linked_anchor": anchor(linked), "gone": gone, "gone_anchor": anchor(gone),
           "magnet_post": magnet_post, "magnet_anchor": anchor(magnet_post)}
    versions.delete(cv, gone, by=owner)
    corpus.close()
    print(json.dumps(out))


#: A Magnet with a definition, for the managed-request steps (`managed`).
MANAGED_MAGNET = "mag-00000000000000a1"


def managed(root, owner):
    """A Magnet whose definition is kept, the Conversation it claims, a post there and an anchor on
    it: what `POST /fluid/api/posts` answers as that Conversation's managed request. Prints ids."""
    from mentis import magnet
    from mentis.magnet.schema import magnet_config
    corpus = open_corpus(root)
    cv = worker.Surface(root, corpus=corpus).cv
    seed = {"sources": [], "selection": {}, "collection": {"mode": "one-time"},
            "synthesis": {"mode": "manual"},
            "notifications": {"newItems": False, "changes": False, "failures": False},
            "presentation": {"renderer": "disc"}}
    with magnet.boundary(root):
        magnet.write(root, MANAGED_MAGNET,
                     magnet.wire(magnet_config({**seed, "id": MANAGED_MAGNET}, "seed")))
    c7 = cv.open_conversation("A managed Magnet's", attributed_to=owner)
    cv.record_act(actor=owner, act="own-conversation-claimed", conversation=c7,
                  detail={"magnet": MANAGED_MAGNET})
    post = cv.say(c7, owner, [{"type": "text", "text": "in the managed room"}])
    anchor = anchors.create_anchor(cv, {"version": post, "type": "version"}, by=owner)["anchor"]
    corpus.close()
    print(json.dumps({"c7": c7, "managed_post": post, "managed_anchor": anchor,
                      "managed_magnet": MANAGED_MAGNET}))


#: Bytes a browser attaches, and what it claims them to be.
ATTACHED = [
    (b"\x89PNG\r\n\x1a\nnot really a picture", "image/png"),
    ("# Notes\n\ncaf\u00e9 \U0001f600\n".encode(), "text/markdown; charset=utf-8"),
    (b"%PDF-1.4 a page", "application/pdf"),
    (b"\x00\x01\x02 opaque", None),
    (b"plain words", "image/png"),
    (b"<p>markup</p>", "TEXT/HTML"),
    (b"{}", "application/json"),
    (b"GIF89a....", None),
]


def stage(root):
    """`artifacts.stage` of each, as `POST /api/artifacts` answers it."""
    from mentis import artifacts
    out = [{"hex": data.hex(), "claim": claim,
            "answer": json.dumps(artifacts.stage(str(root), data, claim), default=str)}
           for data, claim in ATTACHED]
    print(json.dumps(out))


class Judge:
    """`execution_usable`, as the catalogue the step describes answers it."""

    def __init__(self, said):
        self.said = said

    def execution_usable(self, runtime, requires=(), model=None, holds=None, tier=None):
        if runtime in self.said.get("unavailable", ()):
            return f"{runtime} is not available"
        unmet = sorted(set(requires) & set(self.said.get("lacks", {}).get(runtime, ())))
        return f"{runtime} cannot be given work requiring {unmet}" if unmet else None


def run(root, steps_file, door="write_post"):
    """`door`: `write_post` (the post operation), or `posts`: the whole `POST /fluid/api/posts`
    handler (`commands.post_command`), naming the serving Brain as Quiet's page does, with the
    managed request's own starts collected rather than dispatched."""
    with open(steps_file, encoding="utf-8") as fh:
        steps = json.load(fh)
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    started = []
    if door == "posts":
        from mentis.fluid.inspect import brain_key
        commands._hand_on = lambda st, start: started.append(start)  # noqa: E731
    out = []
    for s in steps:
        _pin(s["ids"], s["at"])
        st = SimpleNamespace(cv=surface.cv, corpus=corpus, path=root,
                             agents=Judge(s.get("judge") or {}), requests_started=set())
        started.clear()
        try:
            if door == "posts":
                status, answer, later = commands.post_command(
                    st, s["body"], written_by=lambda: "unattributed-local-request",
                    brain=brain_key(corpus))
                later = later + [{"expectation": x["expectation"], "because": x.get("because"),
                                  "work": x.get("work")} for x in started]
            else:
                status, answer, later = commands.write_post(
                    st, s["body"], written_by=lambda: "unattributed-local-request")
        except ConversationNotWritable:
            out.append({"status": 409})
            continue
        except _ExecutionModeRefused as exc:
            out.append({"status": 400, "body": exc.body()})
            continue
        except Exception as exc:                          # noqa: BLE001
            # As production answers a POST that raised (`fluid.commands.handle_post`).
            out.append({"status": 400,
                        "body": {"error": str(exc), "kind": type(exc).__name__}})
            continue
        if status == 200:
            answer = {k: answer[k] for k in answer if k != "cursor"}
            out.append({"status": status, "answer": answer,
                        # Why and in what words each first run is asked; a resumption's are
                        # read from the record at its dispatch.
                        "dispatch": [[kw["expectation"]] + (
                            [None, None] if kw.get("resumed_from")
                            else [kw.get("because"), kw.get("work")])
                            for kw in later]})
        else:
            out.append({"status": status, "body": answer})
    print(json.dumps(out))
    corpus.close()


if __name__ == "__main__":
    {"seed": lambda: seed(*sys.argv[2:]),
     "quoted": lambda: quoted(*sys.argv[2:]),
     "stage": lambda: stage(*sys.argv[2:]),
     "managed": lambda: managed(*sys.argv[2:]),
     "run": lambda: run(*sys.argv[2:])}[sys.argv[1]]()

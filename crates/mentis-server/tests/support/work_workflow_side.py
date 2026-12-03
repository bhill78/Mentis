"""Python's side of `tests/work_workflow.rs`: `POST /fluid/api/work/<id>/workflow`
(`mentis.fluid.commands.change_workflow`).

    python work_workflow_side.py seed <brain dir>
    python work_workflow_side.py seed_no_owner <brain dir>
    python work_workflow_side.py run <brain dir> <steps.json>
"""

from __future__ import annotations

import json
import sys
from types import SimpleNamespace

from mentis import worker
from mentis.api import open_corpus
from mentis.conversation import erasure, versions
from mentis.conversation import workflow_change as wc
from mentis.conversation.erasure import ConversationNotWritable
from mentis.fluid import commands
from mentis.spine import seam


def _pin(ids, at):
    ids = list(ids)
    seam._new_id = lambda prefix: f"{prefix}-{ids.pop(0)}"  # noqa: E731
    seam._now = lambda: at  # noqa: E731


def _standing_workflow(corpus, owner, name, *, projects=None):
    body = {
        "name": name,
        "about": f"when doing {name}",
        "activities": [
            {"key": "do", "what": f"carry out {name}", "done_when": "verified"}
        ],
    }
    if projects is not None:
        body["projects"] = list(projects)
    return corpus.create_and_establish(
        kind="workflow", body=body, attributed_to=owner
    )


def seed(root):
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    cv = surface.cv
    owner = cv.create_participant("@brian", about="the owner")
    builder = cv.create_participant("@builder")
    reviewer = cv.create_participant("@reviewer")

    c1 = cv.open_conversation("Work", attributed_to=owner)
    c_trash = cv.open_conversation("Binned", attributed_to=owner)
    c_erased = cv.open_conversation("Erased", attributed_to=owner)
    for c in (c1, c_trash, c_erased):
        cv.join(owner, c, attributed_to=owner)
        cv.join(builder, c, attributed_to=owner)
        cv.join(reviewer, c, attributed_to=owner)

    # Standing Workflows and a non-Workflow standing rule
    wf_research = _standing_workflow(corpus, owner, "Research", projects=["alpha"])
    wf_build = _standing_workflow(corpus, owner, "Software change", projects=["beta"])

    # Superseded Workflow v1 -> v2 (standing)
    wf_sup_v1 = _standing_workflow(corpus, owner, "Revised flow")
    wf_sup_v2 = _standing_workflow(corpus, owner, "Revised flow v2")
    corpus.write(
        body={"reason": "updated workflow"},
        attributed_to=owner,
        link={"from": wf_sup_v2, "to": wf_sup_v1, "relation": "supersedes"},
    )

    # Unestablished Workflow
    wf_unestablished = corpus.write(
        kind="workflow",
        body={
            "name": "Draft flow",
            "about": "never",
            "activities": [{"key": "a", "what": "b", "done_when": "c"}],
        },
        attributed_to=owner,
    )

    # Deleted Workflow
    wf_deleted = _standing_workflow(corpus, owner, "Retired flow")
    versions.delete(cv, wf_deleted, by=owner, because="retired")

    # Ambiguous standing Workflows sharing a name
    wf_dup1 = _standing_workflow(corpus, owner, "Ambiguous")
    wf_dup2 = _standing_workflow(corpus, owner, "Ambiguous")

    # Non-Workflow standing material (rule) to verify non-Workflow governed entries stay untouched
    disc_rule = corpus.create_and_establish(
        kind="rule",
        body={"about": "Keep tests green", "text": "Never weaken tests."},
        attributed_to=owner,
    )

    # Posts & expectations in c1
    p_ask = cv.say(
        c1, owner, [{"type": "text", "text": "Investigate caching"}], addressed_to=[builder]
    )
    p_ev = cv.say(c1, builder, [{"type": "text", "text": "Found root cause in cache"}])

    exp_active = cv.record_act(
        actor=owner,
        act="expectation-recorded",
        conversation=c1,
        turn=p_ask,
        about=[builder],
        detail={
            "expects": "work",
            "governed": [disc_rule, wf_research],
            "repository": "/repos/alpha",
        },
    )
    # Record a carrier change first (to verify owner change clears pending_carrier_change!)
    # Wait: put it on a second active work item or on exp_active? Putting a carrier change on
    # exp_carrier_changed lets us test both a fresh work item (exp_active) AND clearing a pending
    # carrier change!
    p_ask2 = cv.say(
        c1, owner, [{"type": "text", "text": "Second work"}], addressed_to=[builder]
    )
    exp_carrier = cv.record_act(
        actor=owner,
        act="expectation-recorded",
        conversation=c1,
        turn=p_ask2,
        about=[builder],
        detail={"expects": "work", "governed": [wf_research]},
    )
    carrier_change = wc.check(
        cv,
        exp_carrier,
        wf_sup_v2,
        because="carrier discovered more work",
        evidence=[p_ev],
        role=wc.CARRIER,
    )
    wc.record(cv, carrier_change, by=builder)

    # Decision expectation (not a trunk)
    exp_decision = cv.record_act(
        actor=builder,
        act="expectation-recorded",
        conversation=c1,
        turn=p_ev,
        caused_by=exp_active,
        about=[owner],
        detail={"expects": "decision", "question": "Proceed?"},
    )

    # Delegated leaf (not a trunk) and delegated trunk (delegated work of its own -> IS a trunk)
    exp_del_leaf = cv.record_act(
        actor=builder,
        act="expectation-recorded",
        conversation=c1,
        turn=p_ev,
        caused_by=exp_active,
        about=[reviewer],
        detail={"expects": "work"},
    )
    cv.record_act(
        actor=builder,
        act="work-delegated",
        conversation=c1,
        turn=p_ev,
        caused_by=exp_active,
        about=[exp_del_leaf],
        detail={},
    )

    exp_del_trunk = cv.record_act(
        actor=builder,
        act="expectation-recorded",
        conversation=c1,
        turn=p_ev,
        caused_by=exp_active,
        about=[reviewer],
        detail={"expects": "work", "governed": [wf_research]},
    )
    cv.record_act(
        actor=builder,
        act="work-delegated",
        conversation=c1,
        turn=p_ev,
        caused_by=exp_active,
        about=[exp_del_trunk],
        detail={},
    )
    exp_del_grandchild = cv.record_act(
        actor=reviewer,
        act="expectation-recorded",
        conversation=c1,
        turn=p_ev,
        caused_by=exp_del_trunk,
        about=[builder],
        detail={"expects": "work"},
    )
    cv.record_act(
        actor=reviewer,
        act="work-delegated",
        conversation=c1,
        turn=p_ev,
        caused_by=exp_del_trunk,
        about=[exp_del_grandchild],
        detail={},
    )

    # Met expectation
    p_met = cv.say(c1, owner, [{"type": "text", "text": "Already finished"}])
    exp_met = cv.record_act(
        actor=owner,
        act="expectation-recorded",
        conversation=c1,
        turn=p_met,
        about=[builder],
        detail={"expects": "work", "governed": [wf_research]},
    )
    cv.record_act(
        actor=builder,
        act="expectation-met",
        conversation=c1,
        turn=p_met,
        caused_by=exp_met,
        about=[exp_met],
        detail={},
    )

    # Expectation in Trashed Conversation
    p_trash = cv.say(c_trash, owner, [{"type": "text", "text": "Trashed work"}])
    exp_trash = cv.record_act(
        actor=owner,
        act="expectation-recorded",
        conversation=c_trash,
        turn=p_trash,
        about=[builder],
        detail={"expects": "work", "governed": [wf_research]},
    )
    cv.change_conversation_state(c_trash, "trash", by=owner)

    # Expectation in Permanently Deleted (erased) Conversation
    p_erased = cv.say(c_erased, owner, [{"type": "text", "text": "Erased work"}])
    exp_erased = cv.record_act(
        actor=owner,
        act="expectation-recorded",
        conversation=c_erased,
        turn=p_erased,
        about=[builder],
        detail={"expects": "work", "governed": [wf_research]},
    )
    cv.change_conversation_state(c_erased, "trash", by=owner)
    token = erasure.impact(cv, c_erased)["token"]
    erasure.delete(cv, c_erased, by=owner, token=token)

    corpus.close()
    print(
        json.dumps(
            {
                "owner": owner,
                "builder": builder,
                "c1": c1,
                "wf_research": wf_research,
                "wf_build": wf_build,
                "wf_sup_v1": wf_sup_v1,
                "wf_sup_v2": wf_sup_v2,
                "wf_unestablished": wf_unestablished,
                "wf_deleted": wf_deleted,
                "wf_dup1": wf_dup1,
                "wf_dup2": wf_dup2,
                "disc_rule": disc_rule,
                "p_ask": p_ask,
                "p_ev": p_ev,
                "exp_active": exp_active,
                "exp_carrier": exp_carrier,
                "exp_decision": exp_decision,
                "exp_del_leaf": exp_del_leaf,
                "exp_del_trunk": exp_del_trunk,
                "exp_met": exp_met,
                "exp_trash": exp_trash,
                "exp_erased": exp_erased,
            }
        )
    )


def seed_no_owner(root):
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    cv = surface.cv
    agent = cv.create_participant("@agent")
    c1 = cv.open_conversation("Ownerless", attributed_to=agent)
    cv.join(agent, c1, attributed_to=agent)
    p = cv.say(c1, agent, [{"type": "text", "text": "Work without owner"}])
    exp = cv.record_act(
        actor=agent,
        act="expectation-recorded",
        conversation=c1,
        turn=p,
        about=[agent],
        detail={"expects": "work"},
    )
    corpus.close()
    print(json.dumps({"exp": exp, "p": p}))


def run(root, steps_file):
    with open(steps_file, encoding="utf-8") as fh:
        steps = json.load(fh)
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    out = []
    for s in steps:
        _pin(s["ids"], s["at"])
        st = SimpleNamespace(
            cv=surface.cv,
            corpus=corpus,
            brain=surface.brain,
            path=root,
        )
        writer = lambda: "unattributed-local-request"  # noqa: E731
        try:
            status, answer, _later = commands.change_workflow(
                st, s["expectation"], s["body"], written_by=writer
            )
        except ConversationNotWritable as exc:
            out.append({"status": 409, "body": {**exc.refusal, "refused": True}})
            continue
        if status == 200:
            answer = {k: answer[k] for k in answer if k != "cursor"}
        out.append({"status": status, "body": answer})
    print(json.dumps(out))
    corpus.close()


if __name__ == "__main__":
    {
        "seed": lambda: seed(*sys.argv[2:]),
        "seed_no_owner": lambda: seed_no_owner(*sys.argv[2:]),
        "run": lambda: run(sys.argv[2], sys.argv[3]),
    }[sys.argv[1]]()

"""Python's side of `tests/native_workflow.rs`: requests whose Workflow changed, and what
`conversation.workflow_change` says of each.

    python native_workflow_side.py <brain dir>

Prints, per case, the request and Python's `authority_widened`, `authority_line`,
`pending_carrier_change` (the act's id) and `authority_snapshot`.
"""

from __future__ import annotations

import json
import sys

from mentis.api import brain, create_corpus
from mentis.conversation import text
from mentis.conversation import workflow_change as W
from mentis.operational import consent as C


def seed(root):
    corpus = create_corpus(root)
    cv = brain(corpus).conversations
    owner = cv.create_participant("@Owner", about="the owner")
    agent = cv.create_participant("@Agent")
    helper = cv.create_participant("@Helper")
    c = cv.open_conversation("Workflow authority", attributed_to=owner)
    for p in (owner, agent, helper):
        cv.join(p, c, attributed_to=owner)
    research = corpus.create_and_establish(
        kind="workflow", body={"name": "Research", "about": "", "text": "Read."},
        attributed_to=owner)
    change = corpus.create_and_establish(
        kind="workflow", body={"name": "Software change", "about": "", "text": "Build."},
        attributed_to=owner)
    finding = cv.say(c, agent, [text("The work is a change, not research.")], addressed_to=[owner])

    def request(words, by=owner, of=agent, detail=None, caused_by=None):
        turn = cv.say(c, by, [text(words)], addressed_to=[of], written_by=by)
        extra = {} if caused_by is None else {"caused_by": caused_by}
        return cv.expect(turn, of=of, kind="result", by=by,
                         detail={"governed": [research], **(detail or {})}, **extra)

    def changed(expectation, *, role, by, because="it is a change now"):
        return W.record(cv, W.check(cv, expectation, change, because=because,
                                    evidence=[finding], role=role), by=by)

    def recorded_with(expectation, authority, *, role="carrier"):
        """A change as one recorded when the work could do only `authority`."""
        act = cv._act(expectation)
        return cv.record_act(
            actor=agent, act="expectation-assigned", conversation=act["conversation"],
            turn=act["turn"], caused_by=expectation, about=[], because="narrower then",
            detail={"governed": [change], W.CHANGE: {
                "from": [research], "to": [change, "ent-000000000000"], "evidence": [finding],
                "role": role, "authority": authority}})

    def consent_set(expectation, mode, workspaces=()):
        act = cv._act(expectation)
        return cv.record_act(
            actor=owner, act=C.SET, conversation=act["conversation"], turn=act["turn"],
            caused_by=expectation, because="the owner set it",
            detail={"scope": "task", "consent": {"mode": mode, "workspaces": list(workspaces),
                                                 "categories": list(C.DEFAULT_CATEGORIES)}})

    narrow = {"operations": [], "follow_up": "ask",
              "consent": {"mode": "ask", "workspaces": [], "categories": [], "research": False}}
    cases = {}
    cases["plain"] = request("Look into it.")

    cases["owner_change"] = request("Look into it, then decide.")
    changed(cases["owner_change"], role="owner", by=owner)

    cases["carrier_change"] = request(
        "Look, under task consent.",
        detail={"consent": {"mode": "task", "workspaces": ["/srv/work"],
                            "categories": ["read", "edit"]}})
    changed(cases["carrier_change"], role="carrier", by=agent, because="the finding says so")
    cases["child_of_changed"] = request("A part of it.", by=agent, of=helper,
                                        caused_by=cases["carrier_change"])

    cases["carrier_then_consent"] = request("Look, then be authorised.")
    changed(cases["carrier_then_consent"], role="carrier", by=agent)
    consent_set(cases["carrier_then_consent"], "task", ["/srv/work"])

    cases["widened"] = request(
        "Everything allowed since.",
        detail={"consent": {"mode": "all", "workspaces": ["C:\\Work\\it's", "/srv/w"],
                            "categories": ["read", "network", "edit"]},
                "follow_up": {"depth": 2}})
    cv.record_act(actor=owner, act="authority-granted", conversation=c,
                  turn=cv._act(cases["widened"])["turn"], caused_by=cases["widened"],
                  because="granted", detail={"operations": ["delegate"]})
    # The owner's word came before the change was recorded narrower than the work now is.
    recorded_with(cases["widened"], narrow)

    cases["authorised_after"] = request("Narrow, then the owner widens.")
    recorded_with(cases["authorised_after"], narrow)
    consent_set(cases["authorised_after"], "all")

    cases["widened_again"] = request("Narrow, authorised, narrow again.")
    recorded_with(cases["widened_again"], narrow)
    consent_set(cases["widened_again"], "task", ["/srv/a"])
    recorded_with(cases["widened_again"], narrow)

    cases["equal"] = request("Nothing wider.", detail={"follow_up": "unrestricted"})
    recorded_with(cases["equal"], {**narrow, "follow_up": "unrestricted"})

    out = {}
    for name, expectation in cases.items():
        pending = W.pending_carrier_change(cv, expectation)
        out[name] = {"request": expectation, "python": {
            "widened": W.authority_widened(cv, expectation),
            "line": W.authority_line(cv, expectation),
            "pending": pending["id"] if pending else None,
            "snapshot": W.authority_snapshot(cv, expectation)}}
    print(json.dumps(out, ensure_ascii=False))
    corpus.close()


seed(sys.argv[1])

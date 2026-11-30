"""Python's side of `tests/native_persona.rs`: the Persona each request's run is given.

    python native_persona_side.py <brain dir>   seeds, and prints each request and its Persona
"""

from __future__ import annotations

import json
import sys

from mentis.api import brain, create_corpus
from mentis.conversation import text
from mentis.web.dispatch import ASSIGNING, delegated_persona, started_persona


def seed(root):
    corpus = create_corpus(root)
    cv = brain(corpus).conversations
    owner = cv.create_participant("@Owner", about="the owner")
    agent = cv.create_participant("@Agent")
    helper = cv.create_participant("@Helper")
    c = cv.open_conversation("Personas", attributed_to=owner)
    for p in (owner, agent, helper):
        cv.join(p, c, attributed_to=owner)

    def persona(name):
        return corpus.create_and_establish(
            kind="persona", body={"name": name, "about": "", "behaviour": f"Be the {name}."},
            attributed_to=owner)

    builder, reviewer, planner, guide = (persona(n) for n in
                                         ("Builder", "Reviewer", "Planner", "Guide"))

    def request(words, by=owner, of=agent, caused_by=None, detail=None):
        turn = cv.say(c, by, [text(words)], addressed_to=[of], written_by=by)
        extra = {} if caused_by is None else {"caused_by": caused_by}
        return cv.expect(turn, of=of, kind="result", by=by, detail=detail, **extra), turn

    def act(name, by, caused_by, turn=None, about=(), detail=None, execution=None,
            runtime=None):
        return cv.record_act(actor=by, act=name, conversation=c, turn=turn,
                             caused_by=caused_by, about=list(about), detail=detail or {},
                             execution=execution, runtime=runtime)

    parent, _ = request("The trunk.")
    cases = {}
    # Delegated with a Persona.
    child, turn = request("A review.", by=agent, of=helper, caused_by=parent)
    act("work-delegated", agent, parent, turn=turn, about=[child],
        detail={"participant": helper, "persona": reviewer})
    cases["delegated"] = (child, helper)
    # Delegated with none, then run once with one: the carrier's own earlier start.
    plain, turn = request("A part.", by=agent, of=helper, caused_by=parent)
    act("work-delegated", agent, parent, turn=turn, about=[plain],
        detail={"participant": helper, "persona": None})
    cases["delegated-none"] = (plain, helper)
    # Picked up under another request, with its Persona.
    found, turn = request("Found.", by=agent, of=helper, caused_by=parent)
    other, _ = request("Another trunk.")
    act("expectation-assigned", agent, found, turn=turn, about=[helper],
        detail={"picked_up_under": other})
    act("work-delegated", agent, other, turn=turn, about=[found],
        detail={"participant": helper, "persona": planner})
    cases["picked-up"] = (found, helper)
    # An assignment that names one, then a later one that names none.
    assigned, turn = request("Assigned.")
    act("expectation-assigned", owner, assigned, turn=turn, about=[agent],
        detail={"persona": builder})
    act("expectation-assigned", owner, assigned, turn=turn, about=[agent], detail={})
    cases["assigned"] = (assigned, agent)
    # The request's own.
    own, _ = request("Own.", detail={"persona": guide})
    cases["own"] = (own, agent)
    # Chosen when posting: on the start alone. Another actor's start does not count.
    posted, turn = request("Posted.")
    act("execution-started", agent, posted, turn=turn, execution="exe-1", runtime="codex",
        detail={"persona": planner})
    act("execution-started", helper, posted, turn=turn, execution="exe-2", runtime="codex",
        detail={"persona": guide})
    cases["started"] = (posted, agent)
    bare, _ = request("Bare.")
    cases["none"] = (bare, agent)
    out = {}
    for name, (exp, carrier) in cases.items():
        # The retry's reading (`retry_dispatches`), which reads every place a caller reads.
        said = next((a["detail"].get("persona") for a in sorted(
            cv.history(caused_by=exp), key=lambda a: a["at"], reverse=True)
            if a["act"] == ASSIGNING and (a.get("detail") or {}).get("persona")), None) \
            or delegated_persona(cv, exp) \
            or ((cv._act(exp) or {}).get("detail") or {}).get("persona") \
            or started_persona(cv, exp, carrier)
        out[name] = {"request": exp, "persona": said}
    corpus.close()
    print(json.dumps(out))


seed(sys.argv[1])

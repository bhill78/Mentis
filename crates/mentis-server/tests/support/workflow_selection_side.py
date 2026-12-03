"""Python's side of `tests/workflow_selection_front.rs`: a small Brain where a Workflow can be
chosen in the composer, and another is placed on the conversation as its default.

    python workflow_selection_side.py <brain dir>      builds it; prints the ids

Through Mentis's own writers: the owner, a worker with nothing declared, an intake carrier with
its Persona, one conversation, a Workflow to choose ("Chosen flow") and one placed on the
conversation ("Placed flow"), neither requiring a runtime capability.
"""

from __future__ import annotations

import json
import sys

from mentis.api import brain, create_corpus


def workflow(corpus, owner, name, what):
    return corpus.create_and_establish(
        kind="workflow",
        body={"name": name, "about": f"{name} for the selection test", "text": what,
              "activities": [{"key": "do", "what": what, "who": {"role": "a worker"},
                              "done_when": "done"}],
              "decisions": [], "done_when": "done"},
        attributed_to=owner)


def seed(root):
    corpus = create_corpus(root)
    cv = brain(corpus).conversations
    owner = cv.create_participant("@owner", about="the owner")
    plain = cv.create_participant("@plain")
    intake = cv.create_participant("@intake")
    intake_p = cv.define_persona("Intake", "Take up what is asked of nobody.")
    cv.designate_intake_carrier(intake, intake_p, attributed_to=owner)
    c = cv.open_conversation("Work", attributed_to=owner)
    for p in (owner, plain, intake):
        cv.join(p, c, attributed_to=owner)
    chosen = workflow(corpus, owner, "Chosen flow", "Follow the chosen flow.")
    placed = workflow(corpus, owner, "Placed flow", "Follow the placed flow.")
    cv.place(placed, c, by=owner, because="the conversation's default Workflow",
             delivery="reference")
    corpus.close()
    print(json.dumps({"owner": owner, "plain": plain, "intake": intake, "c": c,
                      "chosen": chosen, "placed": placed}))


if __name__ == "__main__":
    seed(sys.argv[1])

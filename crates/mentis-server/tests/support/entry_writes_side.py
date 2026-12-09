"""Python oracle for the owner generic-entry authoring route."""

from __future__ import annotations

import json
import sys
from types import SimpleNamespace

from mentis import web
from mentis.api import conversations, open_corpus
from mentis.spine import seam


def seed(root):
    corpus = open_corpus(root)
    cv = conversations(corpus)
    owner = cv.create_participant("@brian", about="the owner")
    home = cv.open_conversation("Work", attributed_to=owner)
    turn = cv.say(home, owner, [{"type": "text", "text": "Original words."}])
    note = corpus.create_and_establish(
        kind="note", body={"text": "measured"}, attributed_to=owner)
    rule = corpus.create_and_establish(
        kind="rule", body={"text": "Measure everywhere."}, attributed_to=owner)
    print(json.dumps({"owner": owner, "home": home, "note": note,
                      "rule": rule, "turn": turn}))
    corpus.close()


def seed_refusals(root):
    """A Brain `mentis brain create` made, with what the entry acts refuse or carry forward."""
    from mentis.conversation import ladder_writes, versions
    from mentis.conversation.owner import _owner
    corpus = open_corpus(root)
    cv = conversations(corpus)
    owner = _owner(cv)
    other = cv.create_participant("@other", attributed_to=owner)
    home = cv.open_conversation("Refusals", attributed_to=owner)
    topic = cv.open_topic(home, "Planning", attributed_to=owner)

    def made(kind, **body):
        return corpus.create_and_establish(
            kind=kind, body=body, attributed_to=owner)

    note = made("note", text="measured")
    rule = made("rule", text="Measure first.")
    persona = made("persona", name="Carer", behaviour="Care.")
    successor = made("persona", name="Carer", behaviour="Care twice.")
    cv.designate_intake_carrier(other, persona, attributed_to=owner)
    cv.designate_persona(other, persona, by=owner)
    discipline = made("discipline", name="Checks", text="Check.")
    # Carried at its level (delivery-fix F1): every new version of the Persona keeps it so.
    cv.place(discipline, where=persona, by=owner, because="carried",
             delivery="conditional", when="checking the work")
    levelled = made("rule", text="Measure with a level.")
    cv.place(levelled, home, by=owner, because="here", delivery="conditional",
             when="measuring anything")
    levelled_other = made("rule", text="Measure by reference.")
    cv.place(levelled_other, home, by=owner, because="here", delivery="reference")
    candidate = corpus.write(
        kind="rule", body={"text": "Maybe."}, attributed_to=other)
    ladder_writes.request(cv, entry=candidate, by=other, because="ready")
    doomed = made("rule", text="Doomed.")
    versions.delete(cv, doomed, by=owner, because="gone")
    print(json.dumps({
        "owner": owner, "other": other, "home": home, "topic": topic,
        "note": note, "rule": rule, "persona": persona,
        "successor": successor, "discipline": discipline,
        "candidate": candidate, "doomed": doomed, "levelled": levelled,
        "levelled_other": levelled_other}))
    corpus.close()


def run(root, steps_file):
    with open(steps_file, encoding="utf-8") as fh:
        steps = json.load(fh)
    corpus = open_corpus(root)
    cv = conversations(corpus)
    st = SimpleNamespace(cv=cv, corpus=corpus, brain=None, path=root, agents=None)
    out = []
    for step in steps:
        ids = list(step["ids"])
        seam._new_id = lambda prefix, ids=ids: ids.pop(0)
        seam._now = lambda at=step["at"]: at
        out.append(web._routes(st, step["path"], {}, step["body"], "POST"))
    print(json.dumps(out))
    corpus.close()


if __name__ == "__main__":
    {"seed": lambda: seed(sys.argv[2]),
     "seed-refusals": lambda: seed_refusals(sys.argv[2]),
     "run": lambda: run(sys.argv[2], sys.argv[3])}[sys.argv[1]]()

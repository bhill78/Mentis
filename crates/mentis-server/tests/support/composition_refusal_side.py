"""Requests whose governing material cannot be composed (delivery-fix F5), each for its own reason.

`seed ROOT`: a Brain with four requests, each in its own Conversation, carried by its own agent:

- `persona`: the agent wears a Persona whose record no longer says its name;
- `placement`: a rule is placed at the Conversation by a link whose body is not JSON;
- `step`: the request was delegated for a step of a Workflow, placed where the work is, whose
  step says who carries it in a shape nothing reads (`who` is not an object);
- `composer`: the Conversation's own record no longer says its name (orientation fails).

The records are made by the ordinary writes and then damaged in place, as a damaged Brain is:
nothing Mentis writes today makes them so, and the composer must refuse them all the same.

`repair ROOT WORKFLOW`: the step's `who` reads again, so the request can be retried.
"""

from __future__ import annotations

import json
import sqlite3
import sys
from contextlib import contextmanager
from pathlib import Path

from mentis.api import brain, create_corpus
from mentis.conversation import text


STEP = {"name": "Build", "about": "Build things.",
        "activities": [{"key": "build", "what": "Build it.", "done_when": "It is built."}]}


@contextmanager
def damageable(root):
    """The record with its append-only triggers lifted for one transaction, then put back."""
    db = sqlite3.connect(Path(root) / "corpus.db")
    triggers = db.execute(
        "SELECT name, sql FROM sqlite_master WHERE type = 'trigger' "
        "AND tbl_name = 'entry'").fetchall()
    try:
        with db:
            for name, _ in triggers:
                db.execute(f'DROP TRIGGER "{name}"')
            yield db
            for _, sql in triggers:
                db.execute(sql)
    finally:
        db.close()


def seed(root: str) -> None:
    corpus = create_corpus(root)
    cv = brain(corpus).conversations
    owner = cv.create_participant("@Owner", about="the owner")
    out = {"owner": owner}

    def request(name, *, detail=None):
        agent = cv.create_participant(f"@Agent{name.title()}")
        conversation = cv.open_conversation(f"Uncomposable {name}", attributed_to=owner)
        cv.join(owner, conversation, attributed_to=owner)
        cv.join(agent, conversation, attributed_to=owner)
        turn = cv.say(conversation, owner, [text(f"Do the {name} work.")],
                      addressed_to=[agent], written_by=owner)
        made = cv.expect(turn, of=agent, kind="result", by=owner, detail=detail)
        out[name] = made
        out[f"{name}_agent"] = agent
        out[f"{name}_conversation"] = conversation
        return agent, conversation

    persona = corpus.create_and_establish(
        kind="persona", body={"name": "Nameless", "behaviour": "Care."},
        attributed_to=owner)
    request("persona", detail={"persona": persona})
    out["persona_entry"] = persona

    _, conversation = request("placement")
    rule = corpus.create_and_establish(
        kind="rule", body={"text": "Placed here."}, attributed_to=owner)
    cv.place(rule, conversation, by=owner, because="here")
    out["placed_rule"] = rule

    workflow = corpus.create_and_establish(
        kind="workflow",
        body=STEP, attributed_to=owner)
    _, conversation = request("step", detail={"activity": f"{workflow}#build"})
    # Placed where the work is too, so the whole procedure is composed beside the step.
    cv.place(workflow, conversation, by=owner, because="here", delivery="reference")
    out["workflow"] = workflow

    request("composer")
    corpus.close()

    with damageable(root) as db:
        db.execute("UPDATE entry SET body = json_remove(body, '$.name') WHERE id = ?",
                   (persona,))
        db.execute("UPDATE entry SET body = '{not json' WHERE link_from = ? AND link_relation = "
                   "'scoped-to'", (rule,))
        db.execute("UPDATE entry SET body = json_set(body, '$.activities[0].who', 'anyone') "
                   "WHERE id = ?", (workflow,))
        db.execute("UPDATE entry SET body = json_remove(body, '$.name') WHERE id = ?",
                   (out["composer_conversation"],))
    print(json.dumps(out))


def repair(root: str, workflow: str) -> None:
    with damageable(root) as db:
        db.execute("UPDATE entry SET body = ? WHERE id = ?", (json.dumps(STEP), workflow))


if __name__ == "__main__":
    {"seed": lambda: seed(sys.argv[2]),
     "repair": lambda: repair(sys.argv[2], sys.argv[3])}[sys.argv[1]]()

"""Python oracle for the six generic owner-governance entry writes."""

from __future__ import annotations

import json
import sys

from mentis import web
from mentis.web import fixture
from mentis.conversation import ladder_writes
from mentis.spine import seam


def seed(root):
    fixture.build(root)
    st = web._State(root, root)
    cv, corpus = st.cv, st.corpus
    owner = cv.resolve_participant("@brian")
    agent = cv.resolve_participant("@Ada")
    conversation = cv.open_conversation("npgov oracle", attributed_to=owner)
    other_conversation = cv.open_conversation("npgov other", attributed_to=owner)

    def material(kind, body, by=agent):
        return ladder_writes.record(
            cv, kind=kind, body=body, basis=[conversation], by=by,
            context={"conversation": conversation},
        )["entry"]

    def requested(text):
        entry = material("lesson", {"text": text, "limits": "oracle"})
        request = ladder_writes.request(
            cv, by=agent, because="agent asks the owner", entry=entry,
            context={"conversation": conversation},
        )
        return entry, request["request"]

    adopt, adopt_request = requested("adopt this")
    decline, decline_request = requested("decline this")
    brain_rule = material("rule", {"text": "governs the whole brain"})
    ladder_writes.request(
        cv, by=agent, because="agent asks for a brain rule", entry=brain_rule,
        context={"conversation": conversation},
    )
    establish = material("rule", {"text": "establish directly"}, by=owner)
    old = material("rule", {"text": "old rule"}, by=owner)
    corpus.establish(old, attributed_to=owner, reason="old stood")
    successor = material("rule", {"text": "new rule"}, by=owner)
    corpus.establish(successor, attributed_to=owner, reason="successor stands")
    deleted_also = material("rule", {"text": "deleted sibling"}, by=owner)
    deletion = corpus.write(kind="deletion", body={"reason": "gone"}, attributed_to=owner)
    corpus.write(
        body={"reason": "gone"}, attributed_to=owner,
        link={"from": deletion, "to": deleted_also,
              "relation": corpus.superseding_relation()},
    )
    replacement_old = material("rule", {"text": "replace this"}, by=owner)
    corpus.establish(replacement_old, attributed_to=owner, reason="old stood")
    replacement = material("rule", {"text": "proposed successor"}, by=agent)
    corpus.propose_supersession(
        replacement, [replacement_old], attributed_to=agent,
        reason="agent proposed it",
    )
    corpus.propose_supersession(
        other_conversation, [conversation], attributed_to=agent,
        reason="invalid conversation proposal",
    )
    challenged = material("rule", {"text": "challenged rule"}, by=owner)
    corpus.establish(challenged, attributed_to=owner, reason="it stands")
    dispute = ladder_writes.challenge(
        cv, target=challenged, because="agent objects", by=agent,
        context={"conversation": conversation},
    )["disputed"]
    # delivery-fix F1/F2: placements with a level, carried, compared and adopted.
    def placed(entry, where=conversation, **declared):
        cv.place(entry, where, by=owner, because="placed with a level", **declared)

    def proposed(old, text):
        new = material("rule", {"text": text}, by=agent)
        corpus.propose_supersession(new, [old], attributed_to=agent, reason="better")
        return new

    placed_old = material("rule", {"text": "placed conditionally"}, by=owner)
    corpus.establish(placed_old, attributed_to=owner, reason="it stands")
    placed(placed_old, delivery="conditional", when="releasing the product")
    placed_new = proposed(placed_old, "placed conditionally, better")
    clash_old = material("rule", {"text": "placed by reference"}, by=owner)
    corpus.establish(clash_old, attributed_to=owner, reason="it stands")
    placed(clash_old, delivery="reference")
    clash_new = proposed(clash_old, "placed in full by its proposer")
    placed(clash_new)
    level_old = material("rule", {"text": "level old"}, by=owner)
    corpus.establish(level_old, attributed_to=owner, reason="it stands")
    placed(level_old, delivery="reference")
    level_new = material("rule", {"text": "level new"}, by=owner)
    corpus.establish(level_new, attributed_to=owner, reason="it stands")
    placed(level_new)
    scoped = material("rule", {"text": "adopt me with a level"})
    bad_scope = material("rule", {"text": "adopt me with a scope nobody reads"})
    held_cand = material("rule", {"text": "already placed by reference"})
    placed(held_cand, delivery="reference")
    persona_old = cv.define_persona("Carrier", "carry", attributed_to=owner)
    carried = material("rule", {"text": "carried by the Persona"}, by=owner)
    corpus.establish(carried, attributed_to=owner, reason="it stands")
    placed(carried, persona_old, delivery="conditional", when="changing code")
    persona_new = corpus.write(kind="persona", body={"name": "Carrier", "behaviour": "carry well"},
                               attributed_to=agent)
    corpus.propose_supersession(persona_new, [persona_old], attributed_to=agent, reason="better")
    ids = locals()
    print(json.dumps({name: ids[name] for name in (
        "owner", "agent", "conversation", "other_conversation", "adopt", "adopt_request", "decline", "brain_rule",
        "decline_request", "establish", "old", "successor", "replacement_old",
        "replacement", "deleted_also", "challenged", "dispute",
        "placed_old", "placed_new", "clash_old", "clash_new", "level_old", "level_new",
        "scoped", "bad_scope", "held_cand", "persona_old", "persona_new", "carried",
    )}))
    st.corpus.close()


def run(root, steps_file):
    with open(steps_file, encoding="utf-8") as fh:
        steps = json.load(fh)
    st = web._State(root, root)
    out = []
    for step in steps:
        ids = list(step["ids"])
        seam._new_id = lambda prefix, ids=ids: ids.pop(0)
        seam._now = lambda at=step["at"]: at
        try:
            body = web._routes(st, step["path"], {}, step["body"], "POST")
            status = 200
        except (web._BadRequest, ValueError) as exc:
            body = {"error": str(exc), "kind": type(exc).__name__}
            status = 400
        out.append({"status": status, "body": body,
                    "body_raw": json.dumps(body)})
    print(json.dumps(out))
    st.corpus.close()


if __name__ == "__main__":
    {"seed": lambda: seed(sys.argv[2]),
     "run": lambda: run(sys.argv[2], sys.argv[3])}[sys.argv[1]]()

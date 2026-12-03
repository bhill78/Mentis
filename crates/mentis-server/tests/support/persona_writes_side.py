"""Python's side of `tests/persona_writes.rs`: Personas, Conversation instructions, and
Participant rename / runtime-default / designated-persona.

    persona_writes_side.py seed <brain dir>               seeded Brain with owner; prints ids
    persona_writes_side.py seed-ownerless <brain dir>     Brain without owner; prints ids
    persona_writes_side.py run <brain dir> <steps.json>   one answer per step
"""

from __future__ import annotations

import json
import sys
from types import SimpleNamespace

from mentis import web
from mentis.api import conversations, open_corpus
from mentis.conversation import erasure
from mentis.conversation.erasure import ConversationNotWritable
from mentis.spine import seam


class _FakeAgents:
    def __init__(self, known):
        self._known = list(known)

    def runtime_names(self):
        return sorted(self._known)


def seed(root):
    corpus = open_corpus(root)
    cv = conversations(corpus)
    owner = cv.create_participant("@brian", about="the owner")
    ada = cv.create_participant("@Ada", about="an agent")
    bob = cv.create_participant("@Bob", about="second agent")

    # Unestablished participant (tests rename without establishing)
    unest = corpus.write(
        kind="participant",
        body={"alias": "@Draft", "about": "not established"},
        attributed_to=owner,
    )

    # Renamed participants: one from a reserved name, one multi-hop
    quill = corpus.create_and_establish(
        kind="participant", body={"alias": "@Codex", "about": ""}, attributed_to=owner
    )
    quill_v2 = cv.rename_participant(quill, "@Quill", by=owner)["version"]
    grace = cv.create_participant("@Grace", about="multi-hop")
    cv.rename_participant(grace, "@Hopper", by=owner)
    cv.rename_participant(grace, "@Admiral", by=owner)

    # Intake carrier participant + persona
    caretaker = cv.create_participant("@Caretaker", about="intake")
    intake_persona = cv.define_persona(
        "CaretakerPersona", "Carry unaddressed requests.", about="intake", attributed_to=owner
    )
    intake_link = corpus.write(
        body={"reason": "carries intake"},
        attributed_to=owner,
        link={"from": caretaker, "to": intake_persona, "relation": "carries-intake"},
    )
    corpus.establish(intake_link, attributed_to=owner, reason="established")

    # Personas: standing, proposed (unestablished), and superseded
    standing_a = cv.define_persona(
        "Researcher", "Investigate carefully.", about="research", attributed_to=owner
    )
    standing_b = cv.define_persona(
        "Reviewer", "Review thoroughly.", about="review", attributed_to=owner
    )
    proposed_p = cv.propose_persona(
        "ProposedPersona", "Not established yet.", about="draft", attributed_to=ada
    )
    superseded_p = cv.define_persona(
        "OldPersona", "Retired behaviour.", about="old", attributed_to=owner
    )
    corpus.write(
        body={"reason": "retired"},
        attributed_to=owner,
        link={"from": standing_b, "to": superseded_p, "relation": corpus.superseding_relation()},
    )

    # An unestablished designated-as link on `ada` to verify `_links_now` ends unestablished links
    corpus.write(
        body={"reason": "suggested designation"},
        attributed_to=ada,
        link={"from": ada, "to": standing_a, "relation": "designated-as"},
    )

    # Conversations: active, renamed, trashed, permanently deleted (erased)
    c1 = cv.open_conversation("Work", attributed_to=owner)
    renamed_conv = cv.open_conversation("OldTitle", attributed_to=owner)
    conv_v2 = cv.rename_conversation(renamed_conv, "NewTitle", by=owner)["version"]
    binned = cv.open_conversation("Binned", attributed_to=owner)
    cv.change_conversation_state(binned, "trash", by=owner)
    erased = cv.open_conversation("ErasedConv", attributed_to=owner)
    cv.say(erased, owner, [{"type": "text", "text": "secret line to erase"}])
    cv.change_conversation_state(erased, "trash", by=owner)
    imp = erasure.impact(cv, erased)
    erasure.delete(cv, erased, by=owner, token=imp["token"])

    ids = {
        "owner": owner,
        "ada": ada,
        "bob": bob,
        "unest": unest,
        "quill": quill,
        "quill_v2": quill_v2,
        "grace": grace,
        "caretaker": caretaker,
        "intake_persona": intake_persona,
        "standing_a": standing_a,
        "standing_b": standing_b,
        "proposed_p": proposed_p,
        "superseded_p": superseded_p,
        "c1": c1,
        "renamed_conv": renamed_conv,
        "conv_v2": conv_v2,
        "binned": binned,
        "erased": erased,
    }
    corpus.close()
    print(json.dumps(ids))


def seed_ownerless(root):
    corpus = open_corpus(root)
    cv = conversations(corpus)
    ada = cv.create_participant("@Ada", about="an agent")
    c1 = cv.open_conversation("Work", attributed_to=ada)
    p1 = cv.define_persona("Helper", "Help.", about="", attributed_to=ada)
    corpus.close()
    print(json.dumps({"ada": ada, "c1": c1, "p1": p1}))


def run(root, steps_file):
    with open(steps_file, encoding="utf-8") as fh:
        steps = json.load(fh)
    corpus = open_corpus(root)
    cv = conversations(corpus)
    out = []
    for s in steps:
        ids = list(s["ids"])
        seam._new_id = lambda prefix, ids=ids: ids.pop(0)
        seam._now = lambda at=s["at"]: at
        known = s.get("known_runtimes")
        agents = _FakeAgents(known) if known is not None else None
        st = SimpleNamespace(cv=cv, corpus=corpus, brain=None, path=root, agents=agents)
        try:
            answer = web._routes(st, s["path"], {}, s["body"], "POST")
        except ConversationNotWritable as exc:
            out.append(
                {
                    "status": 409,
                    "body": {
                        **exc.refusal,
                        "refused": True,
                        "kind": "ConversationNotWritable",
                    },
                }
            )
            continue
        except (web._BadRequest, ValueError) as exc:
            out.append({"status": 400, "body": {"error": str(exc), "kind": type(exc).__name__}})
            continue
        out.append({"status": 200, "body": answer})
    print(json.dumps(out))
    corpus.close()


if __name__ == "__main__":
    {
        "seed": lambda: seed(sys.argv[2]),
        "seed-ownerless": lambda: seed_ownerless(sys.argv[2]),
        "run": lambda: run(sys.argv[2], sys.argv[3]),
    }[sys.argv[1]]()

"""Python's side of `tests/add_participant.rs`: bringing a Participant into a Conversation.

    python add_participant_side.py seed <brain dir>               what the steps name; prints ids
    python add_participant_side.py run <brain dir> <steps.json>   one answer per step

`seed` builds, through Mentis's own writers, what the route reads: the owner, Participants renamed
(one to a name no runtime goes by, from one that does), two of one name, names no Participant may
newly take that a record already holds, Conversations -- renamed, and in Trash with one
participant already there.

`run` is the route itself (`web._routes`, `POST /api/conversations/<id>/participants`), with ids
and the clock pinned from the step.
"""

from __future__ import annotations

import json
import sys
from types import SimpleNamespace

from mentis import web
from mentis.api import conversations, open_corpus
from mentis.conversation.erasure import ConversationNotWritable
from mentis.spine import seam


def seed(root):
    corpus = open_corpus(root)
    cv = conversations(corpus)
    owner = cv.create_participant("@brian", about="the owner")

    def held(alias):
        """A Participant the record holds under a name nobody may newly take."""
        return corpus.create_and_establish(
            kind="participant", body={"alias": alias, "about": ""}, attributed_to=owner)

    ada = cv.create_participant("@Ada", about="first of the name")
    twin = held("@Ada")
    runtime = held("@claude")
    spaced = held("@old name")
    quill = held("@Codex")
    cv.rename_participant(quill, "@Quill", by=owner)
    grace = cv.create_participant("@Grace")
    cv.rename_participant(grace, "@Hopper", by=owner)
    cv.rename_participant(grace, "@Admiral", by=owner)

    c1 = cv.open_conversation("Work", attributed_to=owner)
    c2 = cv.open_conversation("Second", attributed_to=owner)
    binned = cv.open_conversation("Binned", attributed_to=owner)
    cv.join(ada, binned, attributed_to=owner)
    cv.change_conversation_state(binned, "trash", by=owner)
    old = cv.open_conversation("Old name", attributed_to=owner)
    version = cv.rename_conversation(old, "New name", by=owner)["version"]
    corpus.close()
    print(json.dumps({"owner": owner, "ada": ada, "twin": twin, "runtime": runtime,
                      "spaced": spaced, "quill": quill, "grace": grace, "c1": c1, "c2": c2,
                      "binned": binned, "old": old, "version": version}))


def run(root, steps_file):
    with open(steps_file, encoding="utf-8") as fh:
        steps = json.load(fh)
    corpus = open_corpus(root)
    cv = conversations(corpus)
    st = SimpleNamespace(cv=cv, corpus=corpus, brain=None, path=root, agents=None)
    out = []
    for s in steps:
        ids = list(s["ids"])
        seam._new_id = lambda prefix, ids=ids: ids.pop(0)
        seam._now = lambda at=s["at"]: at
        path = f"/api/conversations/{s['conversation']}/participants"
        try:
            answer = web._routes(st, path, {}, s["body"], "POST")
        except ConversationNotWritable as exc:
            out.append({"status": 409, "body": {**exc.refusal, "refused": True,
                                                "kind": "ConversationNotWritable"}})
            continue
        out.append({"status": 200, "body": answer})
    print(json.dumps(out))
    corpus.close()


if __name__ == "__main__":
    {"seed": lambda: seed(sys.argv[2]),
     "run": lambda: run(sys.argv[2], sys.argv[3])}[sys.argv[1]]()

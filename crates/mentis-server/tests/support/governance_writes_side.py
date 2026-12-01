"""Python's side of `tests/governance_writes.rs`: the owner's governance writes.

    governance_writes_side.py seed <brain dir>               what the steps name; prints ids
    governance_writes_side.py run <brain dir> <steps.json>   one answer per step

`seed` builds, through Mentis's own writers, the owner, an agent, evidence of both families, a
Conversation open and one in Trash, and proposals waiting.

`run` is the route itself (`web._routes`), with ids and the clock pinned from the step, answering
a refusal as `_api` does.
"""

from __future__ import annotations

import json
import sys
from types import SimpleNamespace

from mentis import suitability, web
from mentis.api import conversations, open_corpus
from mentis.conversation.erasure import ConversationNotWritable
from mentis.spine import seam


def seed(root):
    corpus = open_corpus(root)
    cv = conversations(corpus)
    owner = cv.create_participant("@brian", about="the owner")
    agent = cv.create_participant("@Ada", about="an agent")
    home = cv.open_conversation("Work", attributed_to=owner)
    binned = cv.open_conversation("Binned", attributed_to=owner)
    cv.change_conversation_state(binned, "trash", by=owner)
    entry = corpus.write(kind="note", body={"text": "evidence"}, attributed_to=owner)
    act = cv.record_act(actor=agent, act="something-measured", because="measured")

    def propose(**body):
        statement = suitability.validate(
            {"reasoning_max": "deep", "basis": "measured — twice", "evidence": [act, entry],
             "proposed_by": agent, **body}, cv)
        return cv.record_act(actor=agent, act=suitability.PROPOSED,
                             because=statement["basis"], about=statement["evidence"],
                             detail=statement)

    ids = {"owner": owner, "agent": agent, "home": home, "binned": binned, "entry": entry,
           "act": act, "one": propose(pattern="claude-*", open=True),
           "two": propose(pattern="gpt-*", runtimes=["codex"]),
           "replacing": propose(pattern="claude-opus-5", supersedes="legacy-tier:claude-opus-5"),
           "stale": propose(pattern="x", supersedes="legacy-tier:gpt-6-luna"),
           "gone": propose(pattern="evidence-gone")}
    corpus.close()
    print(json.dumps(ids))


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
        try:
            answer = web._routes(st, s["path"], {}, s["body"], "POST")
        except ConversationNotWritable as exc:
            out.append({"status": 409, "body": {**exc.refusal, "refused": True,
                                                "kind": "ConversationNotWritable"}})
            continue
        except (web._BadRequest, ValueError) as exc:
            out.append({"status": 400, "body": {"error": str(exc), "kind": type(exc).__name__}})
            continue
        out.append({"status": 200, "body": answer})
    print(json.dumps(out))
    corpus.close()


if __name__ == "__main__":
    {"seed": lambda: seed(sys.argv[2]),
     "run": lambda: run(sys.argv[2], sys.argv[3])}[sys.argv[1]]()

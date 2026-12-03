"""Python oracle for the owner's timer-mark route."""

from __future__ import annotations

import json
import sys

from mentis import worker
from mentis.api import open_corpus
from mentis.conversation import responses, text, timers, versions
from mentis.conversation.owner import _owner
from mentis.conversation.versions import Refused
from mentis.spine import seam


TIMER = ("Track this.\n\n```timer version=1 name=focus title=\"Focus\" "
         "box=25m break=5m\n```")


def seed(root):
    corpus = open_corpus(root)
    cv = worker.Surface(root, corpus=corpus).cv
    owner = cv.create_participant("@Owner", about="the owner")
    conversation = cv.open_conversation("Timers", attributed_to=owner)
    cv.join(owner, conversation, attributed_to=owner)
    post = cv.say(conversation, owner, [text(TIMER)])
    versions.edit(cv, post, text=TIMER + "\nLater.", by=owner)
    version = responses.current_version(corpus, post)["id"]
    corpus.close()
    print(json.dumps({"owner": owner, "conversation": conversation,
                      "post": post, "version": version}))


def run(root, steps_file):
    steps = json.load(open(steps_file, encoding="utf-8"))
    corpus = open_corpus(root)
    cv = worker.Surface(root, corpus=corpus).cv
    owner = _owner(cv)
    out = []
    for step in steps:
        ids = iter(step["ids"])
        seam._new_id = lambda _prefix, ids=ids: next(ids)
        seam._now = lambda at=step["at"]: at
        body = step["body"]
        try:
            got = timers.mark(
                cv, step["post"], step["block"], action=body.get("action"),
                by=owner, part=body.get("part", 0), at=body.get("at"),
                run=body.get("run"), replaces=body.get("replaces") or [],
                reason=body.get("reason"), now=step["at"],
                written_by="unattributed-local-request", op=body.get("op"))
            state = timers.timer_state(
                cv, step["post"], step["block"], holder=owner,
                part=body.get("part", 0), now=step["at"],
                tz=body.get("tz"), midnight=body.get("midnight"),
                utc_offset=body.get("utc_offset", 0))
            answer = {**got, "you": owner, "state": state}
        except Refused as refused:
            answer = {**refused.refusal, "refused": True}
        out.append({"status": 200, "answer": answer})
    corpus.close()
    print(json.dumps(out))


if __name__ == "__main__":
    {"seed": lambda: seed(sys.argv[2]),
     "run": lambda: run(sys.argv[2], sys.argv[3])}[sys.argv[1]]()

"""Python's side of `tests/native_restart.rs`, through Mentis's own writers.

    python native_restart_side.py seed <brain dir>             one request under Approve All
    python native_restart_side.py narrow <brain dir> <run>     the owner narrows its consent
"""

from __future__ import annotations

import json
import sys

from mentis.api import brain, create_corpus, open_corpus
from mentis.conversation import text
from mentis.fluid.inspect import brain_key
from mentis.operational import consent as C


def seed(root):
    corpus = create_corpus(root)
    cv = brain(corpus).conversations
    owner = cv.create_participant("@Owner", about="the owner")
    agent = cv.create_participant("@Agent")
    c = cv.open_conversation("Native restart", attributed_to=owner)
    for p in (owner, agent):
        cv.join(p, c, attributed_to=owner)
    turn = cv.say(c, owner, [text("Do the long work.")], addressed_to=[agent], written_by=owner)
    request = cv.expect(
        turn, of=agent, kind="result", by=owner,
        detail={"consent": {"mode": C.ALL, "workspaces": [],
                            "categories": list(C.DEFAULT_CATEGORIES)}})
    print(json.dumps({"brain": brain_key(corpus), "request": request, "owner": owner,
                      "agent": agent}))
    corpus.close()


def narrow(root, run):
    corpus = open_corpus(root)
    cv = brain(corpus).conversations
    owner = next(a for a in cv.history(act="expectation-recorded"))["actor"]
    act = C.set_task(cv, run, owner=owner, because="narrowed while it ran",
                     consent={"mode": C.ASK, "workspaces": [],
                              "categories": list(C.DEFAULT_CATEGORIES)})
    print(json.dumps({"act": act}))
    corpus.close()


{"seed": lambda: seed(sys.argv[2]),
 "narrow": lambda: narrow(sys.argv[2], sys.argv[3])}[sys.argv[1]]()

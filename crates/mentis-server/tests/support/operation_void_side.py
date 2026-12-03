"""Python oracle for the owner's operation-void route."""

from __future__ import annotations

import json
import sys
from types import SimpleNamespace

from mentis import web
from mentis.api import conversations, open_corpus
from mentis.conversation import anchors
from mentis.spine import seam


def seed(root):
    corpus = open_corpus(root)
    cv = conversations(corpus)
    owner = cv.create_participant("@Owner", about="the owner")
    other = cv.create_participant("@Other")
    anchors.record_outcome(cv, owner, "decision:landed",
                           {"route": "post", "value": "landed"},
                           {"turn": "ent-landed", "number": 1})
    corpus.close()
    print(json.dumps({"owner": owner, "other": other}))


def run(root, steps_file):
    with open(steps_file, encoding="utf-8") as fh:
        steps = json.load(fh)
    corpus = open_corpus(root)
    cv = conversations(corpus)
    st = SimpleNamespace(cv=cv, corpus=corpus, brain=None, path=root, agents=None)
    out = []
    for step in steps:
        ids = iter(step["ids"])
        seam._new_id = lambda prefix, ids=ids: next(ids)
        seam._now = lambda at=step["at"]: at
        out.append({"status": 200,
                    "body": web._routes(st, "/api/operations/void", {},
                                        step["body"], "POST")})
    corpus.close()
    print(json.dumps(out))


if __name__ == "__main__":
    {"seed": lambda: seed(sys.argv[2]),
     "run": lambda: run(sys.argv[2], sys.argv[3])}[sys.argv[1]]()

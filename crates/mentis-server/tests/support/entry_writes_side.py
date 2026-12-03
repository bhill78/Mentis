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
     "run": lambda: run(sys.argv[2], sys.argv[3])}[sys.argv[1]]()

"""Python's side of `tests/summary_writes.rs`: the owner keeping and correcting record summaries.

    python summary_writes_side.py seed <brain dir>              what the requests name; prints the ids
    python summary_writes_side.py run <brain dir> <steps.json>  per step, the answer and the file

`run` is the route (`web.ladder.routes`) with the clock pinned from the step. A step may first
overwrite the summaries file (`file`).
"""

from __future__ import annotations

import json
import pathlib
import sys
from types import SimpleNamespace

from mentis import record_summaries, worker
from mentis.api import open_corpus
from mentis.conversation import text
from mentis.web import ladder


def seed(root):
    corpus = open_corpus(root)
    cv = worker.Surface(root, corpus=corpus).cv
    owner = cv.create_participant("@brian", about="the owner")
    agent = cv.create_participant("@coach")
    lesson = corpus.write(kind="lesson", attributed_to=agent, body={
        "text": "Strip dangling links before migrating a chart. Then measure it again.",
        "limits": "charts only"})
    persona = cv.define_persona("Keeper", "Keeps the ladder tidy and says what it did.")
    unnamed = corpus.write(kind="persona", attributed_to=owner,
                           body={"name": "  ", "about": "", "behaviour": "x"})
    said = cv.say(cv.open_conversation("Work", about="the work", attributed_to=owner), agent,
                  [text("A post has parts and no statement of its own.")])
    print(json.dumps({"owner": owner, "agent": agent, "lesson": lesson, "persona": persona,
                      "unnamed": unnamed, "post": said}))
    corpus.close()


def run(root, steps_file):
    with open(steps_file, encoding="utf-8") as fh:
        steps = json.load(fh)
    corpus = open_corpus(root)
    st = SimpleNamespace(cv=worker.Surface(root, corpus=corpus).cv, corpus=corpus, path=root)
    held = pathlib.Path(root) / "presentation" / "record-summaries.json"
    out = []
    for s in steps:
        if "file" in s:
            held.parent.mkdir(parents=True, exist_ok=True)
            held.write_bytes(s["file"].encode("utf-8"))
        at = s["at"]
        record_summaries.time.time = lambda at=at: at          # noqa: B023
        answer = ladder.routes(st, s["path"], {}, s["body"], "POST", None)
        out.append({"answer": answer,
                    "file": held.read_bytes().decode("utf-8") if held.exists() else None})
    print(json.dumps(out))
    corpus.close()


if __name__ == "__main__":
    {"seed": lambda: seed(sys.argv[2]), "run": lambda: run(sys.argv[2], sys.argv[3])}[sys.argv[1]]()

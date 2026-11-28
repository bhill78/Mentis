"""Python's side of `tests/opkeys.rs`: `mentis.opkeys.keyed` over a script of keyed calls.

    python opkeys_side.py <brain dir> <steps.json>

Each step's operation writes one act (`opkeys-test-wrote`, detail `{"call": <args without
op_key>}`) and answers the step's `answer`. Act ids and times come from the step, in the order
the store asks for them, so the Rust side can write the same rows. Prints one JSON answer per
step: the operation's answer, or `{"refused": {"op", "why", "recovery"}}`.
"""

from __future__ import annotations

import json
import sys

from mentis import opkeys
from mentis.api import open_corpus
from mentis.conversation import Conversations
from mentis.spine import seam
from mentis.worker import NotPermitted


def main(root: str, steps_file: str) -> None:
    with open(steps_file, encoding="utf-8") as fh:
        steps = json.load(fh)
    corpus = open_corpus(root)
    cv = Conversations(corpus)
    out = []
    for step in steps:
        ids, times = list(step["ids"]), list(step["times"])
        seam._new_id = lambda prefix, ids=ids: ids.pop(0)   # noqa: E731
        seam._now = lambda times=times: times.pop(0)       # noqa: E731

        def run(call, step=step):
            cv.record_act(actor=step["participant"], act="opkeys-test-wrote",
                          execution=step.get("execution"), runtime=step.get("runtime"),
                          detail={"call": call})
            return step["answer"]
        try:
            got = opkeys.keyed(corpus, cv, participant=step["participant"], op=step["op"],
                               args=step["args"], run=run, execution=step.get("execution"),
                               runtime=step.get("runtime"))
        except NotPermitted as exc:
            got = {"refused": {"op": exc.op, "why": exc.why, "recovery": exc.recovery}}
        out.append(got)
    print(json.dumps(out))
    getattr(corpus, "close", lambda: None)()


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])

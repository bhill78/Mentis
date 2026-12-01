"""Python's side of `tests/delegate_runtime.rs`: `turns_side.py`'s door over a step script, with
the agent service a server holds (`MentisService`) standing on the catalogue each step names
(`FakeExecution`, its backends and capacity) and the clock pinned to the step, so a delegation's
named runtime, model and effort and a declared default are judged as the server judges them.

Usage:
  delegate_runtime_side.py declare <root> <participant> <runtime> <by>
  delegate_runtime_side.py run <root> <steps.json>
"""
from __future__ import annotations

import json
import sys
import tempfile
import threading
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import turns_side as T  # noqa: E402
from mentis import worker  # noqa: E402
from mentis.api import open_corpus  # noqa: E402
from mentis.core.service import MentisService  # noqa: E402
from mentis.execution import FakeExecution  # noqa: E402


def declare(root, participant, runtime, by):
    corpus = open_corpus(root)
    cv = worker.Surface(root, corpus=corpus).cv
    print(json.dumps(cv.declare_runtime_default(participant, runtime, by=by)))
    corpus.close()


def run(root, steps_file):
    with open(steps_file, encoding="utf-8") as fh:
        steps = json.load(fh)
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    out = []
    with tempfile.TemporaryDirectory() as home:
        for s in steps:
            T._pin(s["ids"], s["at"])
            T._pin_detached(surface, s)
            at = s["at"]
            time.time = lambda: at                       # noqa: E731
            catalogue = s.get("catalogue")
            if catalogue is None:
                surface.agents = None
            else:
                svc = MentisService(home, execution=FakeExecution(
                    catalogue["backends"], capacity=catalogue.get("capacity") or {}))
                svc._capacity_read(threading.Event())
                surface.agents = svc
            grant = {**s["grant"], "corpus": root}
            out.append(T.door(surface, corpus, s["op"], s["args"], grant))
    print(json.dumps(out))
    corpus.close()


if __name__ == "__main__":
    {"declare": lambda: declare(*sys.argv[2:6]),
     "run": lambda: run(sys.argv[2], sys.argv[3])}[sys.argv[1]]()

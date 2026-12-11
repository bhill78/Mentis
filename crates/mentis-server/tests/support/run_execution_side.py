"""The Brain `tests/run_execution.rs` reads: runs, one with its Execution Mode recorded and the
permission questions an earlier release answered for it, one ended with what MARS applied.

    python run_execution_side.py seed <brain dir>             what the Brain holds; prints the ids
"""

from __future__ import annotations

import json
import os
import sys

from mentis import worker
from mentis.api import open_corpus
from mentis.conversation import text


def seed(root: str) -> None:
    corpus = open_corpus(root)
    cv = worker.Surface(root, corpus=corpus).cv
    ws = os.path.join(root, "workspace")
    other = os.path.join(root, "other")
    os.makedirs(ws, exist_ok=True)
    os.makedirs(other, exist_ok=True)
    owner = cv.create_participant("@Owner", about="the owner")
    agent = cv.create_participant("@Agent")
    conversation = cv.open_conversation("Run execution", attributed_to=owner)
    cv.join(owner, conversation, attributed_to=owner)
    cv.join(agent, conversation, attributed_to=owner)

    def request(words: str):
        turn = cv.say(conversation, owner, [text(words)])
        return turn, cv.expect(turn, of=agent, kind="result", by=owner)

    def start(turn, req, execution, **detail):
        return cv.record_act(actor=agent, act="execution-started", conversation=conversation,
                             turn=turn, execution=execution, runtime="codex", caused_by=req,
                             detail={"workspace": ws, **detail})

    t1, r1 = request("@Agent build it")
    run1 = start(t1, r1, "execution-one",
                 execution_mode={"requested": "sandboxed", "effective": "sandboxed",
                                 "source": "selected", "mechanism": "codex sandbox",
                                 "isolation": "sandbox", "permission_enforcement": None,
                                 "ack_act": r1, "selected_by": None})
    t2, r2 = request("@Agent and test it")
    run2 = start(t2, r2, "execution-two")
    t3, r3 = request("@Agent an ended one")
    run3 = start(t3, r3, "execution-three")
    cv.record_act(actor=agent, act="result-returned", conversation=conversation, turn=t3,
                  execution="execution-three", runtime="codex", caused_by=run3,
                  detail={"runtime_evidence": {"consent_applied": {
                      "enforced_by": "client", "mode": "task",
                      "execution_mode": {"name": "sandboxed", "isolation": "sandbox",
                                         "mechanism": "codex sandbox"}}}})
    for n, (form, by, answer) in enumerate([("frm-1", "task", "allowed"),
                                            ("frm-2", "owner", "refused"),
                                            ("frm-3", "all", "allowed")]):
        cv.record_act(actor="mentis", act="operation-answered", conversation=conversation,
                      turn=t1, execution="execution-one", runtime="codex", caused_by=run1,
                      detail={"form": form, "answer": answer, "by": by,
                              "operation": {"summary": f"run step {n}", "kind": "test"}})
    print(json.dumps({"owner": owner, "agent": agent, "conversation": conversation,
                      "request": r1, "run1": run1, "run2": run2, "run3": run3,
                      "workspace": ws, "other": other}))
    corpus.close()


if __name__ == "__main__":
    {"seed": lambda: seed(sys.argv[2])}[sys.argv[1]]()

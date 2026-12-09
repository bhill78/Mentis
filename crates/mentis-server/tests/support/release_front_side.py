"""Seed the governed Work used by governed_release_front.rs."""

import json
import pathlib
import sqlite3
import sys

from mentis.api import brain, open_corpus
from mentis.conversation import text


if len(sys.argv) > 2 and sys.argv[2] == "count-resumed":
    db = sqlite3.connect(
        f"file:{pathlib.Path(sys.argv[1]) / 'corpus.db'}?mode=ro", uri=True)
    print(db.execute(
        "SELECT count(*) FROM operational WHERE act = 'work-resumed' AND caused_by = ?",
        (sys.argv[3],)).fetchone()[0])
    db.close()
    raise SystemExit(0)

if len(sys.argv) > 2 and sys.argv[2] == "failure-state":
    db = sqlite3.connect(
        f"file:{pathlib.Path(sys.argv[1]) / 'corpus.db'}?mode=ro", uri=True)
    expectation = sys.argv[3]
    print(json.dumps({
        "armed": db.execute(
            "SELECT count(*) FROM operational WHERE act = 'detached-armed' AND caused_by = ?",
            (expectation,)).fetchone()[0],
        "reported_failed": db.execute(
            "SELECT count(*) FROM operational WHERE act = 'detached-reported' AND caused_by = ? "
            "AND json_extract(detail, '$.result') = 'failed'",
            (expectation,)).fetchone()[0],
        "resumed": db.execute(
            "SELECT count(*) FROM operational WHERE act = 'work-resumed' AND caused_by = ?",
            (expectation,)).fetchone()[0],
    }))
    db.close()
    raise SystemExit(0)

if len(sys.argv) > 2 and sys.argv[2] == "stands":
    # Whether each entry named stands (owner_only_front.rs): established and in force.
    corpus = open_corpus(sys.argv[1])
    print(json.dumps({e: bool(corpus.stands(e)["stands"]) for e in sys.argv[3:]}))
    corpus.close()
    raise SystemExit(0)

corpus = open_corpus(sys.argv[1])
cv = brain(corpus).conversations
owner = cv.create_participant("@ReleaseOwner", about="fixture owner")
agent = cv.create_participant("@ReleaseAgent")
conversation = cv.open_conversation("Governed release fixture", attributed_to=owner)
cv.join(owner, conversation, attributed_to=owner)
cv.join(agent, conversation, attributed_to=owner)
turn = cv.say(conversation, owner, [text("Release TEST when the gate is ready")],
              addressed_to=[agent])
expectation = cv.expect(turn, of=agent, kind="result", by=owner)
cv.grant_authority(expectation, ["initiate_release"], by=owner, source="explicit",
                   because="this fixture Work may release TEST")
run = cv.record_act(actor=agent, act="execution-started", conversation=conversation,
                    turn=turn, execution="exe-release", runtime="release-test",
                    caused_by=expectation)
cv.record_act(actor=agent, act="result-returned", conversation=conversation, turn=turn,
              execution="exe-release", runtime="release-test", caused_by=run,
              detail={"terminal": "completed"})
cv.record_act(actor=owner, act="supervision-set", because="fixture controls its event",
              detail={"enabled": False})
# An established rule a worker may propose to revise (owner_only_front.rs, `with-rule`).
rule = (corpus.create_and_establish(kind="rule", body={"text": "Keep the page under a second."},
                                    attributed_to=owner)
        if len(sys.argv) > 2 and sys.argv[2] == "with-rule" else None)
print(json.dumps({"owner": owner, "agent": agent, "conversation": conversation,
                  "turn": turn, "expectation": expectation, "run": run, "rule": rule}))
corpus.close()

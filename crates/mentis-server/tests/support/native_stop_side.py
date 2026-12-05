"""Seed one owner request, a child request, a grandchild request dispatched but not yet started,
and an unrelated request for native owner-stop tests."""

from __future__ import annotations

import json
import sys

from mentis import worker
from mentis.api import open_corpus
from mentis.conversation import text


def seed(root: str) -> None:
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    cv = surface.cv
    owner = cv.create_participant("@Owner", about="the owner")
    agent = cv.create_participant("@Agent")
    conversation = cv.open_conversation("Native stop", attributed_to=owner)
    cv.join(owner, conversation, attributed_to=owner)
    cv.join(agent, conversation, attributed_to=owner)

    root_turn = cv.say(conversation, owner, [text("@Agent own this line")])
    root_request = cv.expect(root_turn, of=agent, kind="result", by=owner)
    child_turn = cv.say(conversation, agent, [text("@Agent continue below it")])
    child_request = cv.expect(
        child_turn, of=agent, kind="result", by=agent, caused_by=root_request
    )
    # Dispatched below the child but not started: its run is registered before any durable start.
    pending_turn = cv.say(conversation, agent, [text("@Agent and then this")])
    pending_request = cv.expect(
        pending_turn, of=agent, kind="result", by=agent, caused_by=child_request
    )
    other_turn = cv.say(conversation, owner, [text("@Agent unrelated work")])
    other_request = cv.expect(other_turn, of=agent, kind="result", by=owner)

    def start(turn: str, request: str, execution: str) -> str:
        return cv.record_act(
            actor=agent,
            act="execution-started",
            conversation=conversation,
            turn=turn,
            execution=execution,
            runtime="codex",
            caused_by=request,
        )

    root_run = start(root_turn, root_request, "execution-root")
    child_run = start(child_turn, child_request, "execution-child")
    other_run = start(other_turn, other_request, "execution-other")
    print(
        json.dumps(
            {
                "owner": owner,
                "agent": agent,
                "conversation": conversation,
                "root_turn": root_turn,
                "root_request": root_request,
                "child_turn": child_turn,
                "child_request": child_request,
                "pending_request": pending_request,
                "other_turn": other_turn,
                "other_request": other_request,
                "root_run": root_run,
                "child_run": child_run,
                "other_run": other_run,
            }
        )
    )
    corpus.close()


seed(sys.argv[1])

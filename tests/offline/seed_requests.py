"""Make a Brain holding owner requests, as an installation that moves offline would bring one.

Test fixture only, run on the build host and never in the air-gapped target. The Python-free
core has no door yet that turns an owner's post into a request for an agent, and a Brain it
creates declares too little for the library that does. So the offline acceptance makes this
Brain here, transfers it, and the Rust core dispatches its requests.

    python tests/offline/seed_requests.py NEW_BRAIN --request NAME=RUNTIME[/MODEL]=TEXT ...
"""

from __future__ import annotations

import argparse
import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[2]))

from mentis.api import brain, create_corpus  # noqa: E402
from mentis.conversation import text  # noqa: E402


def parse_request(spec: str) -> tuple[str, dict[str, str], str]:
    name, placed, words = spec.split("=", 2)
    runtime, _, model = placed.partition("/")
    constraints = {"runtime": runtime}
    if model:
        constraints["model"] = model
    return name, constraints, words


def seed(root: str, requests: list[str]) -> dict[str, object]:
    corpus = create_corpus(root)
    try:
        cv = brain(corpus).conversations
        owner = cv.create_participant("@Owner", about="the owner")
        agent = cv.create_participant("@Offline", about="offline acceptance agent")
        conversation = cv.open_conversation("Offline agent execution", attributed_to=owner)
        cv.join(owner, conversation, attributed_to=owner)
        cv.join(agent, conversation, attributed_to=owner)
        made = {}
        for spec in requests:
            name, constraints, words = parse_request(spec)
            turn = cv.say(
                conversation, owner, [text(words)], addressed_to=[agent], written_by=owner
            )
            made[name] = cv.expect(
                turn, of=agent, kind="result", by=owner, detail={"constraints": constraints}
            )
        return {"owner": owner, "agent": agent, "conversation": conversation, "requests": made}
    finally:
        corpus.close()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("brain")
    parser.add_argument("--request", action="append", required=True)
    arguments = parser.parse_args()
    print(json.dumps(seed(arguments.brain, arguments.request)))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

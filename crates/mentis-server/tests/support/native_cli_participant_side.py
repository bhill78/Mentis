"""Python's side of `tests/native_cli_participant.rs`: requests addressed to CLI Participants (D2).

    python native_cli_participant_side.py <brain dir>   seeds, and prints each request and what
                                                        `session_identity.dispatch_refusal` says
"""

from __future__ import annotations

import json
import sys

from mentis.api import brain, create_corpus
from mentis.conversation import text
from mentis.session_identity import WRITTEN_BY, describe, dispatch_refusal
from mentis.worker import SESSION_PARTICIPANT


def seed(root):
    corpus = create_corpus(root)
    cv = brain(corpus).conversations
    owner = cv.create_participant("@Owner", about="the owner")
    agent = cv.create_participant("@Agent")

    def cli(alias, runtime):
        pid = cv.create_participant(alias, about=describe(runtime, "hostA"), written_by=WRITTEN_BY)
        cv.record_act(actor=pid, act="manual-session-started", execution=f"session-{alias}",
                      runtime=runtime, detail={"scope": "manual-session", "host_claimed": "hostA"})
        return pid

    claude = cli("@Claude-CLI-hostA", "claude")
    defaulted = cli("@Codex-CLI-hostA", "codex")
    cv.declare_runtime_default(defaulted, "claude", by=owner)
    shared = cv.create_participant(SESSION_PARTICIPANT, about="the shared session participant")
    c = cv.open_conversation("CLI work", attributed_to=owner)
    for p in (owner, agent, claude, defaulted, shared):
        cv.join(p, c, attributed_to=owner)

    def request(of, detail=None):
        turn = cv.say(c, owner, [text("Please.")], addressed_to=[of], written_by=owner)
        return cv.expect(turn, of=of, kind="result", by=owner, detail=detail)

    named = {"runtime": "codex", "model": None, "effort": None, "requires": [],
             "supplied_by": owner, "source": "named", "field_sources": {"runtime": "named"}}
    cases = {
        "own runtime": (request(claude), claude, None),
        "another runtime named": (request(claude, {"constraints": named}), claude, "codex"),
        "another runtime defaulted": (request(defaulted), defaulted, None),
        "no runtime of its own": (request(shared), shared, None),
        "an agent": (request(agent), agent, None),
    }
    out = {}
    for name, (req, who, runtime) in cases.items():
        own, refused = dispatch_refusal(cv, who, runtime)
        out[name] = {"request": req, "own": own, "refused": refused is not None,
                     "why": refused.as_dict()["why"] if refused is not None else None}
    corpus.close()
    print(json.dumps(out))


if __name__ == "__main__":
    seed(sys.argv[1])

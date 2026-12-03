"""Python's `message_context.prepare` and `bind` over one seeded Magnet Brain, for the native
constructor's oracle (`message_context::constructor_tests`).

Seeds a Brain at argv[1] with an owner, an agent, a Magnet whose own Conversation is claimed,
the agent's asking post and a saved Perspective question, then prints, for each case, what
Python's constructor answered: the frozen context and its binding, or the refusal.
"""

from __future__ import annotations

import json
import sys
from pathlib import Path
from types import SimpleNamespace

from mentis import artifacts
from mentis.api import brain, create_corpus
from mentis.conversation import text
from mentis.conversation.versions import Refused, flow_text
from mentis.fluid import message_context as M
from mentis.fluid.inspect import brain_key
from mentis.magnet import snapshot as S

MAGNET = "mag-a1c7e2f09b3d4e68"


def seed(root: str) -> dict:
    corpus = create_corpus(root)
    cv = brain(corpus).conversations
    owner = cv.create_participant("@Owner", about="the owner")
    agent = cv.create_participant("@Agent")
    conversation = cv.open_conversation("Managed constructor", attributed_to=owner)
    cv.join(owner, conversation, attributed_to=owner)
    cv.join(agent, conversation, attributed_to=owner)
    cv.record_act(actor=owner, act="own-conversation-claimed", conversation=conversation,
                  detail={"magnet": MAGNET})
    fixture = (Path(__file__).parents[4] / "tests" / "fixtures" / "magnet-conformance"
               / "activation" / "artifacts" / "complete.bin")
    raw = json.loads(json.loads(fixture.read_bytes())["definition"]["raw"])
    raw["conversation"] = conversation
    path = Path(root) / "presentation" / "magnets" / f"{MAGNET}.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(raw, ensure_ascii=False, indent=2), encoding="utf-8")
    asked_parts = [text("Fill in the form, Résumé — please.")]
    asked = cv.say(conversation, agent, asked_parts, written_by=agent)
    topic = cv.open_topic(conversation, "Saved question", attributed_to=owner)
    held = artifacts.hold(
        corpus, cv,
        json.dumps({"text": "What did this Magnet retain?"}, separators=(",", ":")).encode(),
        act=artifacts.SUBMITTED, actor=owner, source=f"magnet-perspective:{MAGNET}",
        door="magnet-perspective", claimed_name="question.json",
        claimed_media_type="application/json")
    for event, extra in (("created", {"data": {"name": "Saved question"}}),
                         ("question", {"snapshot": {"ref": held["admission"],
                                                    "digest": held["digest"]},
                                       "data": {"text": "What did this Magnet retain?"}})):
        cv.record_act(actor=owner, act="magnet-perspective-event", conversation=conversation,
                      about=[topic], detail={"magnet": MAGNET, "perspective": topic,
                                             "event": event, **extra})
    definition = S.take(corpus.root, MAGNET)
    st = SimpleNamespace(cv=cv, corpus=corpus)
    key = brain_key(corpus)
    post_ref = {"kind": "post", "ref": asked, "version": asked,
                "digest": M.digest(asked_parts)}
    perspective = {"id": topic, "question_ref": held["admission"],
                   "question_digest": held["digest"]}

    def selector(**over):
        return {"version": M.VERSION, "mode": "ordinary",
                "configuration_digest": definition.digest, "perspective": None,
                "references": [post_ref], **over}

    send_back_parts = [{"type": "turn", "ref": asked},
                       {"type": "text", "text": "My own words \U0001F600"}]

    def request(**over):
        body = {"from": {"conversation": conversation}, "author": owner,
                "parts": send_back_parts, "text": flow_text(send_back_parts),
                "replies_to": asked, "action": "ask-participant",
                "dispatch": [{"participant": agent}], "op": "send-back-1",
                "magnet_context": selector()}
        body.update(over)
        return body

    handover = {"set": "ent-responseset01", "post": asked, "answers": ["ent-answer0001"],
                "words": [], "proposals": [], "handover": "Sent back to you to act on now"}
    plain_parts = [text("Just a question")]
    cases = [
        ("send-back", request(), key, handover),
        ("perspective", request(magnet_context=selector(perspective=perspective, references=[])),
         key, None),
        ("omitted", {"from": {"conversation": conversation}, "author": owner,
                     "parts": plain_parts, "text": flow_text(plain_parts),
                     "action": "ask-participant", "op": "plain-1"}, key, None),
        ("explicit-null", request(magnet_context=None), key, None),
        ("no-parts", {"author": owner, "text": "words only", "action": "ask-participant",
                      "op": "words-1"}, key, None),
        ("stale-configuration", request(magnet_context=selector(configuration_digest="0" * 64)),
         key, handover),
        ("invalid-selector", request(magnet_context={**selector(), "extra": 1}), key, None),
        ("float-selector", request(magnet_context={**selector(), "version": 1.5}), key, None),
        ("invalid-reference", request(magnet_context=selector(
            references=[{**post_ref, "version": "nope"}])), key, None),
        ("twice", request(magnet_context=selector(references=[post_ref, post_ref])), key, None),
        ("stale-post", request(magnet_context=selector(
            references=[{**post_ref, "digest": "1" * 64}])), key, None),
        ("unconfirmed", request(), None, handover),
        ("changed-brain", request(), "brn-other@0000000000000000", handover),
        ("not-owner", request(author=agent), key, handover),
        ("disagree", request(text="something else"), key, handover),
        ("empty", {"author": owner, "parts": [text("  ")], "text": "  ",
                   "action": "ask-participant", "magnet_context": None}, key, None),
        ("retained", request(mode="retained"), key, handover),
    ]
    out = []
    for name, body, said_brain, given in cases:
        case = {"name": name, "body": body, "brain": said_brain, "handover": given,
                "destination": conversation}
        try:
            context = M.prepare(st, MAGNET, body, definition, said_brain,
                                destination_conversation=conversation, input_handover=given)
            parts = body.get("parts") or [{"type": "text", "text": body.get("text", "")}]
            case["context"] = context
            case["bound"] = M.bind(context, turn="ent-boundturn01", conversation=conversation,
                                   writer=owner, op=body.get("op") or "op-none",
                                   origin=("conversation", conversation), destination=None,
                                   fence="opr-fence000001", authored_parts=parts)
            case["submitted"] = M.digest(body if given is None
                                         else {"body": body, "input_handover": given})
        except Refused as exc:
            case["refused"] = exc.refusal
        out.append(case)
    return {"owner": owner, "agent": agent, "conversation": conversation, "magnet": MAGNET,
            "cases": out}


if __name__ == "__main__":
    sys.stdout.buffer.write(json.dumps(seed(sys.argv[1]), ensure_ascii=True).encode("ascii"))

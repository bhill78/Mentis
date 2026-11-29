"""Seed one minimal, real Python-accepted managed request for the Rust transaction oracle."""

from __future__ import annotations

import json
import sys

from mentis.api import brain, create_corpus
from mentis.conversation import text
from mentis.fluid import message_context as M
from mentis.fluid.inspect import brain_key


def seed(root: str) -> None:
    corpus = create_corpus(root)
    cv = brain(corpus).conversations
    owner = cv.create_participant("@Owner", about="the owner")
    agent = cv.create_participant("@Agent")
    conversation = cv.open_conversation("Native managed admission", attributed_to=owner)
    cv.join(owner, conversation, attributed_to=owner)
    cv.join(agent, conversation, attributed_to=owner)
    words = "Use this exact managed request."
    parts = [text(words)]
    turn = cv.say(conversation, owner, parts, addressed_to=[agent], written_by=owner)
    request = cv.expect(turn, of=agent, kind="result", by=owner)
    configuration = {"sources": [], "collection": {"mode": "one-time"}}
    configuration_digest = M.digest(configuration)
    mode = sys.argv[2] if len(sys.argv) > 2 else None
    perspective = None
    question = None
    if mode in {"perspective", "retired-perspective"}:
        from mentis import artifacts

        magnet = "ent-magnet-native"
        topic = cv.open_topic(conversation, "Saved native question", attributed_to=owner)
        held = artifacts.hold(
            corpus,
            cv,
            json.dumps({"text": "What did this Magnet retain?"}, separators=(",", ":")).encode(),
            act=artifacts.SUBMITTED,
            actor=owner,
            source=f"magnet-perspective:{magnet}",
            door="magnet-perspective",
            claimed_name="question.json",
            claimed_media_type="application/json",
        )
        perspective = {
            "id": topic,
            "question_ref": held["admission"],
            "question_digest": held["digest"],
        }
        cv.record_act(
            actor=owner,
            act="magnet-perspective-event",
            conversation=conversation,
            about=[topic],
            detail={"magnet": magnet, "perspective": topic, "event": "created", "data": {"name": "Saved native question"}},
        )
        cv.record_act(
            actor=owner,
            act="magnet-perspective-event",
            conversation=conversation,
            about=[topic],
            detail={
                "magnet": magnet,
                "perspective": topic,
                "event": "question",
                "snapshot": {"ref": held["admission"], "digest": held["digest"]},
                "data": {"text": "What did this Magnet retain?"},
            },
        )
        question = {**perspective, "question": "What did this Magnet retain?"}
    base = {
        "managed_context_version": M.VERSION,
        "policy": M.POLICY,
        "policy_version": M.POLICY,
        "brain": brain_key(corpus),
        "corpus": corpus.corpus_id,
        "magnet": "ent-magnet-native",
        "brain_instance": brain_key(corpus),
        "configuration_digest": configuration_digest,
        "configuration": configuration,
        "definition_digest": configuration_digest,
        "definition_revision": "ent-definition-native",
        "definition_file_sha256": "a" * 64,
        "conversation": conversation,
        "selector": {
            "version": 1,
            "mode": "ordinary",
            "configuration_digest": configuration_digest,
            "perspective": perspective,
            "references": [],
        },
        "question": question,
        "references": [],
        "submitted_form": "omitted",
        "selections": {
            "version": 1,
            "mode": "ordinary",
            "configuration_digest": configuration_digest,
            "perspective": perspective,
            "references": [],
        },
        "author": owner,
        "action": "ask-participant",
        "authored_parts_digest": M.digest(parts),
        "submitted_parts_digest": M.digest(parts),
        "text_digest": M.text_digest(words),
    }
    context = M.bind(
        base,
        turn=turn,
        conversation=conversation,
        writer=owner,
        op="native-managed",
        origin=("magnet", "ent-magnet-native"),
        destination=None,
        fence="opr-native-managed-fence",
        authored_parts=parts,
    )
    # The record's JSON boundary turns tuple-shaped route identities into JSON arrays.
    context = json.loads(json.dumps(context, ensure_ascii=False))
    route = cv.record_act(
        actor=owner,
        act=M.ROUTED,
        conversation=conversation,
        turn=turn,
        detail={
            "managed_context_version": M.VERSION,
            "own": ["magnet", "ent-magnet-native"],
            "managed_context": context,
        },
    )
    accepted = M.accepted(cv, request)
    assert accepted == context
    if mode == "retired-perspective":
        cv.record_act(
            actor=owner,
            act="magnet-perspective-event",
            conversation=conversation,
            about=[perspective["id"]],
            detail={"magnet": "ent-magnet-native", "perspective": perspective["id"], "event": "retired", "data": {"reason": "test"}},
        )
    if mode == "edited":
        from mentis.conversation import versions

        versions.edit(cv, turn, text="changed after the managed snapshot", by=owner)
    print(
        json.dumps(
            {
                "brain": brain_key(corpus),
                "owner": owner,
                "agent": agent,
                "conversation": conversation,
                "turn": turn,
                "request": request,
                "route": route,
                "context": context,
            },
            ensure_ascii=False,
        )
    )
    corpus.close()


seed(sys.argv[1])

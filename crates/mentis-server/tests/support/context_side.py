"""Oracle side for `tests/context_reads.rs`: seeds edge cases for `GET /api/context`
(Brain scope and Conversation scope, Persona, behavioural, material, topic, work,
conflicts, superseded named material, erased conversation) and runs Python's `web._routes`."""
from __future__ import annotations

import json
import sys
import types
import urllib.parse

from mentis import api, web
from mentis.conversation import erasure, versions


def seed_more(root: str) -> dict:
    corpus = api.open_corpus(root, access="write")
    cv = api.conversations(corpus)

    convs = cv.all_conversations()
    parts = cv.all_participants()
    owner = parts[0]["id"]
    other_part = parts[1]["id"] if len(parts) > 1 else owner
    conv = convs[0]["id"]
    other_conv = convs[1]["id"] if len(convs) > 1 else cv.open_conversation(
        "Second room", about="second", attributed_to=owner
    )

    # Persona carrying a standing rule + a candidate rule.
    persona = corpus.create_and_establish(
        kind="persona",
        body={"name": "Careful Reviewer", "behaviour": "Check every claim against the record.", "about": "review"},
        attributed_to=owner, written_by="human",
    )
    carried_rule = corpus.create_and_establish(
        kind="rule",
        body={"text": "Always verify edge cases.", "about": "testing"},
        attributed_to=owner, written_by="human",
    )
    corpus.write(body={}, attributed_to=owner,
                 link={"from": carried_rule, "to": persona, "relation": "scoped-to"})

    # Named rule with a conflicting `about: testing` + a superseded named rule + a candidate rule.
    conflict_rule = corpus.create_and_establish(
        kind="rule",
        body={"text": "Ship quickly without checking edge cases.", "about": "testing"},
        attributed_to=owner, written_by="human",
    )
    sup_v1 = corpus.create_and_establish(
        kind="rule",
        body={"text": "Old naming rule v1", "about": "naming"},
        attributed_to=owner, written_by="human",
    )
    sup_v2 = corpus.create_and_establish(
        kind="rule",
        body={"text": "New naming rule v2", "about": "naming"},
        attributed_to=owner, written_by="human",
    )
    corpus.write(body={"reason": "replacement"}, attributed_to=owner,
                 link={"from": sup_v2, "to": sup_v1,
                       "relation": corpus.superseding_relation()})
    candidate_rule = corpus.write(
        kind="rule",
        body={"text": "Unestablished candidate rule", "about": "draft"},
        attributed_to=owner,
    )

    # Knowledge material (adopted lesson + recorded finding) for the `work` knowledge channel.
    corpus.create_and_establish(
        kind="lesson",
        body={"text": "Electrolyte conductivity depends strongly on lithium garnet sintering temperature."},
        attributed_to=owner, written_by="human",
    )
    corpus.write(
        kind="finding",
        body={"text": "Measured garnet sintering at 1150C yielded higher conductivity in solid electrolyte pellets."},
        attributed_to=owner,
    )

    # Topic with filed posts and a cross-topic reply context.
    top = cv.open_topic(
        conv, "Garnet focus", about="sintering discussion", attributed_to=owner
    )
    other_top = cv.open_topic(
        other_conv, "Wrong room topic", about="other", attributed_to=owner
    )
    t_outside = cv.say(
        conv, owner, [{"type": "text", "text": "Outside question before topic"}]
    )
    t_inside = cv.say(
        conv,
        owner,
        [{"type": "text", "text": "Inside topic reply"}],
        replies_to=t_outside,
    )
    cv.assign_topic(t_inside, top, attributed_to=owner)
    another = cv.say(
        conv, owner, [{"type": "text", "text": "Another post in topic"}]
    )
    cv.assign_topic(another, top, attributed_to=owner)
    cv.say(
        conv,
        owner,
        [{"type": "text", "text": "Unresolved post for participant"}],
        addressed_to=[other_part],
    )

    # Addressees as they now read, in a second room with its own participants: one ask
    # answered, one edited, one deleted, one outstanding, and an edited post to nobody.
    cv.join(owner, other_conv, attributed_to=owner)
    cv.join(other_part, other_conv, attributed_to=owner)
    said = [{"type": "text", "text": "Please look at this"}]
    answered = cv.say(other_conv, owner, said, addressed_to=[other_part])
    cv.say(other_conv, other_part, [{"type": "text", "text": "Looked"}],
           replies_to=answered)
    edited = cv.say(other_conv, owner, said, addressed_to=[other_part])
    versions.edit(cv, edited, by=owner, text="Please look at this again")
    removed = cv.say(other_conv, owner, said, addressed_to=[other_part])
    versions.delete(cv, removed, by=owner)
    cv.say(other_conv, owner, said, addressed_to=[other_part])
    unaddressed = cv.say(other_conv, owner, [{"type": "text", "text": "A note"}])
    versions.edit(cv, unaddressed, by=owner, text="A corrected note")

    # Permanently erased Conversation (must not appear in Brain orientation).
    erased_c = cv.open_conversation("Secret erased room", about="erased", attributed_to=owner)
    cv.say(
        erased_c, owner, [{"type": "text", "text": "ERASED SECRET CONTEXT TEXT"}]
    )
    cv.change_conversation_state(erased_c, "trash", by=owner)
    erasure.delete(
        cv, erased_c, by=owner, token=erasure.impact(cv, erased_c)["token"]
    )

    return {
        "conv": conv,
        "other_conv": other_conv,
        "owner": owner,
        "other_part": other_part,
        "persona": persona,
        "carried_rule": carried_rule,
        "conflict_rule": conflict_rule,
        "sup_v1": sup_v1,
        "sup_v2": sup_v2,
        "candidate_rule": candidate_rule,
        "top": top,
        "other_top": other_top,
        "erased_conv": erased_c,
    }


def query_routes(root: str, queries: list[str]) -> list[dict]:
    corpus = api.open_corpus(root, access="read")
    cv = api.conversations(corpus)
    brain = api.brain(corpus)
    st = types.SimpleNamespace(cv=cv, corpus=corpus, brain=brain)
    out = []
    for raw_qs in queries:
        q = urllib.parse.parse_qs(raw_qs)
        try:
            ans = web._routes(st, "/api/context", q, None, "GET")
            out.append({"status": 200, "body": json.dumps(ans, default=str)})
        except Exception as exc:
            out.append({
                "status": 500,
                "body": json.dumps({"error": str(exc), "kind": type(exc).__name__}, default=str),
            })
    return out


def grow(root: str, count: int) -> None:
    corpus = api.open_corpus(root, access="write")
    cv = api.conversations(corpus)
    owner = cv.all_participants()[0]["id"]
    for n in range(count):
        cv.open_conversation(f"Scale room {n:03}", about="", attributed_to=owner)


def main() -> None:
    cmd = sys.argv[1]
    root = sys.argv[2]
    if cmd == "seed":
        sys.stdout.write(json.dumps(seed_more(root)))
    elif cmd == "ask":
        queries = json.loads(sys.argv[3])
        sys.stdout.write(json.dumps(query_routes(root, queries)))
    elif cmd == "grow":
        grow(root, int(sys.argv[3]))
    else:
        raise SystemExit(f"unknown cmd: {cmd}")


if __name__ == "__main__":
    main()

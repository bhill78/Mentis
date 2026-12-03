"""Oracle side for `tests/space_reads.rs`: seeds edge cases for `/api/space` and
`/api/space/said`, and runs Python's real `web._routes` / `_api` error shapes."""
from __future__ import annotations

import json
import sys
import types
import urllib.parse

from mentis import api, web
from mentis.conversation import anchors, erasure, versions


def seed_more(root: str) -> dict:
    corpus = api.open_corpus(root, access="write")
    cv = api.conversations(corpus)

    convs = cv.all_conversations()
    parts = cv.all_participants()
    owner = parts[0]["id"]
    conv = convs[0]["id"]

    # 1. A Turn with long text (>600 chars) testing sentence cut, word cut, and hard cut.
    sentence_long = ("A" * 450) + " First sentence ends here. " + ("B" * 260)
    t_sent = cv.say(conv, owner, [{"type": "text", "text": sentence_long}])
    word_long = ("W" * 420) + ", " + ("Z" * 300)
    t_word = cv.say(conv, owner, [{"type": "text", "text": word_long}])
    unbroken_long = "X" * 700
    t_hard = cv.say(conv, owner, [{"type": "text", "text": unbroken_long}])

    # 2. Edited Turn and deleted Turn (ROOT_IDENTITY).
    t_edit = cv.say(
        conv, owner, [{"type": "text", "text": "original words before edit"}]
    )
    t_edit_version = versions.edit(
        cv, t_edit, by=owner, text="edited words now"
    )["version"]
    t_del = cv.say(
        conv, owner, [{"type": "text", "text": "words about to be deleted"}]
    )
    versions.delete(cv, t_del, by=owner, because="cleanup")

    # 3. Anchor + reaction (nested region resolution).
    anc = anchors.create_anchor(
        cv,
        {
            "version": t_edit_version,
            "type": "text-range",
            "part": 0,
            "start": 0,
            "end": 6,
            "unit": "codepoint",
            "expected_excerpt": "edited",
        },
        by=owner,
    )["anchor"]
    react = anchors.react(cv, anc, {"token": "agree"}, by=owner)["reaction"]

    # 4. Undeclared `other` Kind (knowing: None), plus replaced and deleted non-ROOT_IDENTITY entries.
    corpus.define_kind(
        "custom-tag", fields=["label"], properties={"meaning": "test other layer"},
        attributed_to=owner,
    )
    other_id = corpus.write(
        kind="custom-tag", body={"label": "my custom tag"}, attributed_to=owner
    )
    rule_v1 = corpus.create_and_establish(
        kind="rule", body={"text": "rule version one"}, attributed_to=owner, written_by="human"
    )
    rule_v2 = corpus.create_and_establish(
        kind="rule", body={"text": "rule version two"}, attributed_to=owner, written_by="human"
    )
    corpus.write(body={"reason": "replacement"}, attributed_to=owner,
                 link={"from": rule_v2, "to": rule_v1,
                       "relation": corpus.superseding_relation()})
    corpus.write(body={}, attributed_to=owner,
                 link={"from": rule_v2, "to": conv, "relation": "scoped-to"})

    rule_del = corpus.create_and_establish(
        kind="rule", body={"text": "rule to delete"}, attributed_to=owner, written_by="human"
    )
    versions.delete(cv, rule_del, by=owner, because="obsolete")

    # 5. Finding produced by an operational act in `conv`.
    finding_id = corpus.write(
        kind="finding", body={"text": "produced finding"}, attributed_to=owner
    )
    act = cv.record_act(
        act="material-recorded", actor=owner, conversation=conv,
        about=[finding_id], detail={},
    )
    corpus.write(body={}, attributed_to=owner,
                 link={"from": act, "to": finding_id, "relation": "produced"})

    # 6. An Admission so `material=1` exercises admissions.
    adm_id = corpus.admit(
        source="submission:test", locator="sha256:" + "ab" * 32,
        observed_at=1.0, payload=None,
        envelope={"size": 12, "media_type": "text/plain"}, content="absent",
        attributed_to=owner,
    )

    # 7. A second Conversation that is trashed and permanently erased (erasure attestation).
    c2 = cv.open_conversation("Ephemeral secret room", about="secret topic", attributed_to=owner)
    t_erased = cv.say(
        c2, owner, [{"type": "text", "text": "TOP SECRET NEVER RE-MATERIALISE"}]
    )
    cv.change_conversation_state(c2, "trash", by=owner)
    erasure.delete(cv, c2, by=owner, token=erasure.impact(cv, c2)["token"])

    # 8. Superseded link (ended filing): topic + link superseded by another link.
    top = cv.open_topic(
        conv, "Initial Topic", about="topic about", attributed_to=owner
    )
    cv.assign_topic(t_sent, top, attributed_to=owner)
    cv.end_filing(t_sent, top, by=owner, because="test ended filing")

    return {
        "conv": conv,
        "erased_conv": c2,
        "erased_turn": t_erased,
        "t_sent": t_sent,
        "t_word": t_word,
        "t_hard": t_hard,
        "t_edit": t_edit,
        "t_del": t_del,
        "anc": anc,
        "react": react,
        "other": other_id,
        "rule_v1": rule_v1,
        "rule_v2": rule_v2,
        "rule_del": rule_del,
        "finding": finding_id,
        "adm": adm_id,
        "top": top,
    }


def query_routes(root: str, cases: list[tuple[str, str]]) -> list[dict]:
    corpus = api.open_corpus(root, access="read")
    cv = api.conversations(corpus)
    brain = api.brain(corpus)
    st = types.SimpleNamespace(cv=cv, corpus=corpus, brain=brain)
    out = []
    for path, raw_qs in cases:
        q = urllib.parse.parse_qs(raw_qs)
        try:
            ans = web._routes(st, path, q, None, "GET")
            out.append({"status": 200, "body": json.dumps(ans, default=str)})
        except Exception as exc:
            out.append({
                "status": 500,
                "body": json.dumps({"error": str(exc), "kind": type(exc).__name__}, default=str),
            })
    return out


def main() -> None:
    cmd = sys.argv[1]
    root = sys.argv[2]
    if cmd == "seed":
        sys.stdout.write(json.dumps(seed_more(root)))
    elif cmd == "ask":
        cases = json.loads(sys.argv[3])
        sys.stdout.write(json.dumps(query_routes(root, cases)))
    else:
        raise SystemExit(f"unknown cmd: {cmd}")


if __name__ == "__main__":
    main()

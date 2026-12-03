"""Python's side of `tests/api_anchors.rs`: `POST /api/anchors` (`web._routes` -> `anchors.create_anchor`).

    python api_anchors_side.py seed <brain dir>
    python api_anchors_side.py run <brain dir> <steps.json>
"""

from __future__ import annotations

import json
import sys
from types import SimpleNamespace

from mentis import worker
from mentis.api import open_corpus
from mentis.conversation import erasure, versions
from mentis.conversation.erasure import ConversationNotWritable
from mentis.spine import seam
import mentis.web as web


def _pin(ids, at):
    ids = list(ids)
    seam._new_id = lambda prefix: f"{prefix}-{ids.pop(0)}"  # noqa: E731
    seam._now = lambda: at  # noqa: E731


def seed(root):
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    cv = surface.cv
    owner = cv.create_participant("@brian", about="the owner")
    coach = cv.create_participant("@coach")

    c1 = cv.open_conversation("Work", attributed_to=owner)
    c_trash = cv.open_conversation("Binned", attributed_to=owner)
    c_erased = cv.open_conversation("Erased", attributed_to=owner)
    for c in (c1, c_trash, c_erased):
        cv.join(owner, c, attributed_to=owner)
        cv.join(coach, c, attributed_to=owner)

    t1 = cv.open_topic(c1, "Caching", attributed_to=owner)

    # Multi-part post with emoji/ZWJ/flag (UTF-16 surrogate pairs & grapheme clusters).
    p1 = cv.say(
        c1,
        owner,
        [
            {"type": "text", "text": "Hello "},
            {"type": "topic", "ref": t1, "text": "#Caching"},
            {"type": "text", "text": " world 👍🏽 flag 🇺🇸!"},
        ],
        addressed_to=[coach],
    )

    # An edited post so anchoring v1 reports version_is_current=false + likeness_in_current.
    p_edited = cv.say(c1, owner, [{"type": "text", "text": "alpha beta alpha"}])
    p_edited_v2 = versions.edit(
        cv, p_edited, text="alpha gamma alpha delta alpha", by=owner
    )["version"]

    # A soft-deleted post.
    p_del = cv.say(c1, coach, [{"type": "text", "text": "Gone soon"}])
    versions.delete(cv, p_del, by=coach, because="mistake")

    # A post we will anchor first, then soft-delete mid-script to test replayed anchor view.
    p_del_after = cv.say(c1, owner, [{"type": "text", "text": "Secret passage to delete later"}])

    # A post in a Trashed Conversation.
    p_trash = cv.say(c_trash, owner, [{"type": "text", "text": "In the bin"}])
    cv.change_conversation_state(c_trash, "trash", by=owner)

    # A post in a Permanently Deleted (erased) Conversation.
    p_erased = cv.say(c_erased, owner, [{"type": "text", "text": "Permanently erased words"}])
    cv.change_conversation_state(c_erased, "trash", by=owner)
    token = erasure.impact(cv, c_erased)["token"]
    erasure.delete(cv, c_erased, by=owner, token=token)

    corpus.close()
    print(
        json.dumps(
            {
                "owner": owner,
                "coach": coach,
                "c1": c1,
                "c_trash": c_trash,
                "c_erased": c_erased,
                "t1": t1,
                "p1": p1,
                "p_edited": p_edited,
                "p_edited_v2": p_edited_v2,
                "p_del": p_del,
                "p_del_after": p_del_after,
                "p_trash": p_trash,
                "p_erased": p_erased,
            }
        )
    )


def run(root, steps_file):
    with open(steps_file, encoding="utf-8") as fh:
        steps = json.load(fh)
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    out = []
    for s in steps:
        _pin(s["ids"], s["at"])
        if s.get("action") == "soft_delete":
            versions.delete(
                surface.cv,
                s["target"],
                by=s["by"],
                because=s.get("because"),
                written_by="unattributed-local-request",
            )
            out.append({"status": 200, "body": {"deleted_step": True}})
            continue
        st = SimpleNamespace(
            cv=surface.cv,
            corpus=corpus,
            brain=surface.brain,
            path=root,
        )
        try:
            res = web._routes(st, "/api/anchors", {}, s["body"], "POST", None)
        except ConversationNotWritable as exc:
            out.append(
                {
                    "status": 409,
                    "body": {**exc.refusal, "refused": True, "kind": "ConversationNotWritable"},
                }
            )
            continue
        if isinstance(res, dict) and erasure.status_of(res, 0) == 409:
            out.append({"status": 409, "body": {**res, "refused": True}})
        else:
            out.append({"status": 200, "body": res})
    print(json.dumps(out))
    corpus.close()


if __name__ == "__main__":
    {
        "seed": lambda: seed(*sys.argv[2:]),
        "run": lambda: run(sys.argv[2], sys.argv[3]),
    }[sys.argv[1]]()

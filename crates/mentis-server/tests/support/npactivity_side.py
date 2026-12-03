"""Python oracle side for `tests/npactivity_reads.rs`.

Commands:
    seed-decisions <brain>           seed posts, decision forms, erased post; print ids JSON
    add-restore <brain>              record a `brain-restored` act to test Brain binding fingerprint
    fluid-get <brain> <target>       run `mentis.fluid.handle_get` on `<path>?<query>`; print {status, body}
"""

from __future__ import annotations

import json
import sys
import types
import urllib.parse

from mentis.api import open_corpus
from mentis.conversation import Conversations, text
from mentis.conversation import erasure as _erasure
from mentis.fluid import handle_get
from mentis.spine.backup import RESTORED_ACT


class _Agents:
    """Minimal read-only agents stub with no live runs held."""

    def agents_runs(self):
        return {}

    def agents_run_feed(self, run, after=0):
        return None

    def live_now(self):
        return []

    def run_marks(self):
        return []

    def running(self):
        return []


def _state(root: str):
    corpus = open_corpus(root, access="read")
    cv = Conversations(corpus)
    return types.SimpleNamespace(corpus=corpus, cv=cv, agents=_Agents(), path=root)


def fluid_get(root: str, target: str) -> dict:
    st = _state(root)
    parsed = urllib.parse.urlsplit(target)
    captured = {}

    class _Handler:
        state = st
        headers = {}

        def _send(self, status, payload):
            captured["status"] = status
            captured["body"] = json.dumps(payload, default=str)

        _artifact_send = _send

    handle_get(_Handler(), parsed)
    return captured


def seed_decisions(root: str) -> dict:
    corpus = open_corpus(root)
    cv = Conversations(corpus)
    owner = cv.create_participant("@brian", about="the owner")
    coach = cv.create_participant("@Coach")
    c1 = cv.open_conversation("Work", attributed_to=owner)
    for p in (owner, coach):
        cv.join(p, c1, attributed_to=owner)

    p_plain = cv.say(c1, owner, [text("Plain status note with no decisions.")])
    p_ask = cv.say(c1, owner, [text("@Coach please plan the rollout")])
    req = cv.expect(p_ask, of=coach, kind="result", by=owner)

    # Multi-question decision form attached to a post (one answered, one still open).
    p_form = cv.say(c1, coach, [text("Two rollout choices need your call.")])
    form = cv.record_act(
        actor=coach,
        act="decision-form",
        conversation=c1,
        turn=p_form,
        caused_by=req,
        because="rollout choices",
    )
    q1 = cv.expect(
        p_form,
        of=owner,
        kind="decision",
        by=coach,
        caused_by=req,
        because="pick target",
        detail={
            "form": form,
            "index": 0,
            "question": "Which target first?",
            "options": [
                {"key": "a", "label": "Staging", "consequence": "verify on staging"},
                {"key": "b", "label": "Direct", "consequence": "ship straight"},
            ],
        },
    )
    q2 = cv.expect(
        p_form,
        of=owner,
        kind="decision",
        by=coach,
        caused_by=req,
        because="pick window",
        detail={
            "form": form,
            "index": 1,
            "question": "Which window?",
            "options": [
                {"key": "now", "label": "Now"},
                {"key": "later", "label": "Later"},
            ],
        },
    )
    cv.record_act(
        actor=owner,
        act="expectation-met",
        conversation=c1,
        turn=p_form,
        caused_by=q1,
        because="Staging first",
        detail={"chose": "a", "label": "Staging"},
    )

    # Standalone decision on its own post.
    p_single = cv.say(c1, coach, [text("Should we keep the legacy flag?")])
    exp_single = cv.expect(
        p_single,
        of=owner,
        kind="decision",
        by=coach,
        caused_by=req,
        because="legacy flag",
        detail={
            "question": "Keep the legacy flag?",
            "options": [
                {"key": "yes", "label": "Keep"},
                {"key": "no", "label": "Drop"},
            ],
        },
    )

    # Turnless decision (form not yet on a post).
    form_turnless = cv.record_act(
        actor=coach,
        act="decision-form",
        conversation=c1,
        caused_by=req,
        because="turnless decision",
    )
    exp_turnless = cv.expect(
        None,
        of=owner,
        kind="decision",
        by=coach,
        caused_by=req,
        because="confirm path",
        detail={
            "form": form_turnless,
            "index": 0,
            "question": "Confirm path?",
            "options": [{"key": "ok", "label": "Proceed"}],
        },
    )

    # Erased conversation with a post + decision: erased content must never re-materialise.
    c_erased = cv.open_conversation("Secret Trash", attributed_to=owner)
    cv.join(owner, c_erased, attributed_to=owner)
    cv.join(coach, c_erased, attributed_to=owner)
    p_erased = cv.say(c_erased, coach, [text("SECRET-ERASED-BODY should never appear")])
    exp_erased = cv.expect(
        p_erased,
        of=owner,
        kind="decision",
        by=coach,
        because="SECRET-ERASED-BECAUSE",
        detail={"question": "SECRET-ERASED-QUESTION"},
    )
    cv.trash_conversation(c_erased, actor=owner, because="clean up")
    _erasure.delete(cv, c_erased, actor=owner, because="remove secret")

    return {
        "owner": owner,
        "coach": coach,
        "c1": c1,
        "p_plain": p_plain,
        "p_form": p_form,
        "form": form,
        "q1": q1,
        "q2": q2,
        "p_single": p_single,
        "exp_single": exp_single,
        "form_turnless": form_turnless,
        "exp_turnless": exp_turnless,
        "c_erased": c_erased,
        "p_erased": p_erased,
        "exp_erased": exp_erased,
    }


def add_restore(root: str) -> dict:
    corpus = open_corpus(root)
    cv = Conversations(corpus)
    owner = cv.all_participants()[0]["id"]
    act = cv.record_act(actor=owner, act=RESTORED_ACT, because="restored from backup")
    return {"restore_act": act}


def main() -> None:
    cmd = sys.argv[1]
    if cmd == "seed-decisions":
        out = seed_decisions(sys.argv[2])
    elif cmd == "add-restore":
        out = add_restore(sys.argv[2])
    elif cmd == "fluid-get":
        out = fluid_get(sys.argv[2], sys.argv[3])
    else:
        raise SystemExit(f"unknown command: {cmd}")
    sys.stdout.write(json.dumps(out))


if __name__ == "__main__":
    main()

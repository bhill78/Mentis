"""Python oracle side for `tests/npactivity_reads.rs`.

Commands:
    seed-decisions <brain>              seed posts, decision forms, erased post; print ids JSON
    add-restore <brain>                 record a `brain-restored` act to test Brain binding fingerprint
    fluid-get <brain> <target>          run `mentis.fluid.handle_get` on `<path>?<query>`; print {status, body}
    seed-runs <brain>                   seed ended/failed/recovered/open/erased runs; print ids JSON
    seed-work <brain>                   seed trunk/child/decision/completed/ended/erased work; print ids JSON
    add-unobject <brain>                append a request whose detail is not an object
    seed-about <brain>                  seed form/adoption/findings/permission/input/clarification/erased; print ids JSON
    add-unrelated <brain> <count>       append unrelated Turns for the history-independence guard
    api-get <brain> <target> [live_json] run `mentis.web._routes` on `<path>?<query>`; print {status, body}
"""

from __future__ import annotations

import json
import sys
import types
import urllib.parse

from mentis.api import create_corpus, open_corpus
from mentis.conversation import Conversations, text
from mentis.conversation import erasure as _erasure
from mentis.core.run_feed import RunFeed
from mentis.fluid import handle_get
from mentis.spine.backup import RESTORED_ACT
from mentis import web as _web


class _Agents:
    """Minimal read-only agents stub, optionally holding seeded live runs and feeds."""

    def __init__(self, live: dict | None = None):
        self._live = live or {}

    def agents_runs(self):
        out = {}
        for run, spec in self._live.items():
            if "obs" in spec:
                out[run] = spec["obs"]
        return out

    def agents_list(self, *, include_finished=False):
        return []

    def agents_run_feed(self, run, after=0):
        spec = self._live.get(run)
        if spec is None:
            return None
        feed = RunFeed()
        for ev in spec.get("events") or ():
            feed.add(ev["kind"], ev.get("data"), float(ev["at"]))
        events, seq, activity, activity_at = feed.read(after)
        waiting = list(spec.get("permissions") or ())
        return {
            "run": run,
            "held_here": True,
            "running": bool(spec.get("running", False)),
            "performing_since": spec.get("performing_since"),
            "ended_at": spec.get("ended_at"),
            "activity": activity,
            "activity_at": activity_at,
            "stop": spec.get("stop"),
            "outcome": spec.get("outcome"),
            "permission": waiting[0] if waiting else None,
            "permissions": waiting,
            "events": events,
            "next": seq,
        }

    def live_now(self):
        return []

    def run_marks(self):
        return []

    def running(self):
        return []


def _state(root: str, live: dict | None = None):
    corpus = open_corpus(root, access="read")
    cv = Conversations(corpus)
    return types.SimpleNamespace(
        brain=None, corpus=corpus, cv=cv, agents=_Agents(live), path=root
    )


def api_get(root: str, target: str, live_json: str | None = None) -> dict:
    live = json.loads(live_json) if live_json else None
    st = _state(root, live)
    parsed = urllib.parse.urlsplit(target)
    query = urllib.parse.parse_qs(parsed.query)
    try:
        out = _web._routes(st, parsed.path, query, None, "GET")
        return {"status": 200, "body": json.dumps(out, default=str)}
    except _web._BadRequest as exc:
        return {"status": 400, "body": json.dumps({"error": str(exc), "kind": "_BadRequest"})}


def fluid_get(root: str, target: str, live_json: str | None = None) -> dict:
    live = json.loads(live_json) if live_json else None
    st = _state(root, live)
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
    corpus = create_corpus(root)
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
    cv.record_act(
        actor=owner,
        act="expectation-met",
        conversation=c_erased,
        turn=p_erased,
        caused_by=exp_erased,
        because="close before deletion",
    )
    cv.change_conversation_state(c_erased, "trash", by=owner, because="clean up")
    impact = _erasure.impact(cv, c_erased)
    _erasure.delete(cv, c_erased, by=owner, token=impact["token"])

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


def add_unrelated(root: str, count: int) -> dict:
    corpus = open_corpus(root)
    cv = Conversations(corpus)
    owner = cv.all_participants()[0]["id"]
    conversation = cv.open_conversation("Unrelated history", attributed_to=owner)
    cv.join(owner, conversation, attributed_to=owner)
    for n in range(count):
        cv.say(conversation, owner, [text(f"Unrelated history row {n}")])
    return {"conversation": conversation, "count": count}


def seed_runs(root: str) -> dict:
    corpus = create_corpus(root)
    cv = Conversations(corpus)
    owner = cv.create_participant("@brian", about="the owner")
    coach = cv.create_participant("@Coach")
    c1 = cv.open_conversation("Work", attributed_to=owner)
    for p in (owner, coach):
        cv.join(p, c1, attributed_to=owner)

    p1 = cv.say(c1, owner, [text("@Coach check the build")])
    req1 = cv.expect(p1, of=coach, kind="result", by=owner)

    # 1. Ended run with rich recorded facts.
    run_ended = cv.record_act(
        actor=coach,
        act="execution-started",
        conversation=c1,
        turn=p1,
        execution="inst-ended",
        runtime="claude",
        caused_by=req1,
        detail={"requested_model": "claude-sonnet-5-5"},
    )
    reply1 = cv.say(c1, coach, [text("Build is green.")], replies_to=p1)
    cv.record_act(
        actor=coach,
        act="result-returned",
        conversation=c1,
        turn=reply1,
        execution="inst-ended",
        runtime="claude",
        caused_by=run_ended,
        because="done cleanly",
        detail={
            "tool_calls": [{"id": "t1", "title": "Read Cargo.toml", "status": "completed"}],
            "tokens": {"input": 100, "output": 40},
            "cost": {"amount": 0.01, "currency": "USD"},
            "context_used": 140,
            "context_size": 200000,
            "collected_text": "Build is green.",
            "collected_text_chars": 15,
            "reply_turn": reply1,
            "request": req1,
            "request_turn": p1,
            "terminal": "end_turn",
            "exit_code": 0,
            "timed_out": False,
        },
    )

    # 2. Failed/stopped run.
    run_failed = cv.record_act(
        actor=coach,
        act="execution-started",
        conversation=c1,
        turn=p1,
        execution="inst-failed",
        runtime="codex",
        caused_by=req1,
    )
    cv.record_act(
        actor=coach,
        act="delivery-failed",
        conversation=c1,
        turn=p1,
        execution="inst-failed",
        runtime="codex",
        caused_by=run_failed,
        because="session ended with terminal 'cancelled'",
        detail={"terminal": "cancelled", "error": "cancelled by owner", "error_kind": "cancelled"},
    )

    # 3. Recovered run.
    run_recovered = cv.record_act(
        actor=coach,
        act="execution-started",
        conversation=c1,
        turn=p1,
        execution="inst-rec",
        runtime="claude",
        caused_by=req1,
    )
    cv.record_act(
        actor=coach,
        act="result-recovered",
        conversation=c1,
        turn=p1,
        execution="inst-rec",
        runtime="claude",
        caused_by=run_recovered,
        because="recovered after restart",
        detail={"response_owner": "respond", "terminal": "end_turn"},
    )

    # 4. Open run (no recorded end).
    run_open = cv.record_act(
        actor=coach,
        act="execution-started",
        conversation=c1,
        turn=p1,
        execution="inst-open",
        runtime="claude",
        caused_by=req1,
    )

    # 4b. Superseded run: earlier start on inst-sup with no direct end, closed by a later run ending.
    run_superseded = cv.record_act(
        actor=coach,
        act="execution-started",
        conversation=c1,
        turn=p1,
        execution="inst-sup",
        runtime="claude",
        caused_by=req1,
    )
    run_sup_later = cv.record_act(
        actor=coach,
        act="execution-started",
        conversation=c1,
        turn=p1,
        execution="inst-sup",
        runtime="claude",
        caused_by=req1,
    )
    cv.record_act(
        actor=coach,
        act="result-returned",
        conversation=c1,
        turn=p1,
        execution="inst-sup",
        runtime="claude",
        caused_by=run_sup_later,
        because="later run ended",
    )

    # 5. Erased run in a permanently deleted Conversation.
    c_erased = cv.open_conversation("Deleted Run Conv", attributed_to=owner)
    cv.join(owner, c_erased, attributed_to=owner)
    cv.join(coach, c_erased, attributed_to=owner)
    p_erased = cv.say(c_erased, owner, [text("SECRET-RUN-ASK")])
    req_erased = cv.expect(p_erased, of=coach, kind="result", by=owner)
    run_erased = cv.record_act(
        actor=coach,
        act="execution-started",
        conversation=c_erased,
        turn=p_erased,
        execution="inst-erased",
        runtime="claude",
        caused_by=req_erased,
    )
    cv.record_act(
        actor=coach,
        act="result-returned",
        conversation=c_erased,
        turn=p_erased,
        execution="inst-erased",
        runtime="claude",
        caused_by=run_erased,
        because="SECRET-RUN-END-BECAUSE",
        detail={"collected_text": "SECRET-RUN-COLLECTED", "terminal": "end_turn"},
    )
    cv.change_conversation_state(c_erased, "trash", by=owner, because="trash it")
    impact = _erasure.impact(cv, c_erased)
    _erasure.delete(cv, c_erased, by=owner, token=impact["token"])

    return {
        "owner": owner,
        "coach": coach,
        "c1": c1,
        "req1": req1,
        "run_ended": run_ended,
        "run_failed": run_failed,
        "run_recovered": run_recovered,
        "run_open": run_open,
        "run_superseded": run_superseded,
        "run_sup_later": run_sup_later,
        "run_erased": run_erased,
    }


def seed_work(root: str) -> dict:
    corpus = create_corpus(root)
    cv = Conversations(corpus)
    owner = cv.create_participant("@brian", about="the owner")
    coach = cv.create_participant("@Coach")
    builder = cv.create_participant("@Builder")
    c1 = cv.open_conversation("Work Board", attributed_to=owner)
    for p in (owner, coach, builder):
        cv.join(p, c1, attributed_to=owner)

    # 1. Not-started trunk.
    p_not_started = cv.say(c1, owner, [text("@Coach audit the indexes")])
    exp_not_started = cv.expect(p_not_started, of=coach, kind="result", by=owner)

    # 2. Completed trunk (reassigned to @Builder, run returned, outcome claimed met).
    p_done = cv.say(c1, owner, [text("@Coach ship the patch")])
    exp_done = cv.expect(p_done, of=coach, kind="result", by=owner)
    cv.record_act(
        actor=owner,
        act="expectation-assigned",
        conversation=c1,
        turn=p_done,
        caused_by=exp_done,
        about=[builder],
        because="hand to builder",
    )
    run_done = cv.record_act(
        actor=builder,
        act="execution-started",
        conversation=c1,
        turn=p_done,
        execution="inst-done",
        runtime="codex",
        caused_by=exp_done,
    )
    reply_done = cv.say(c1, builder, [text("Patch shipped.")], replies_to=p_done)
    cv.record_act(
        actor=builder,
        act="result-returned",
        conversation=c1,
        turn=reply_done,
        execution="inst-done",
        runtime="codex",
        caused_by=run_done,
        because="done",
    )
    cv.record_act(
        actor=builder,
        act="outcome-claimed",
        conversation=c1,
        turn=reply_done,
        caused_by=exp_done,
        because="objective met",
        detail={"met": True, "summary": "Shipped cleanly"},
    )

    # 3. Trunk waiting on owner decision + the decision itself (trunk=False).
    p_needs = cv.say(c1, owner, [text("@Coach propose deployment order")])
    exp_needs = cv.expect(p_needs, of=coach, kind="result", by=owner)
    p_dec = cv.say(c1, coach, [text("Which region first?")], replies_to=p_needs)
    exp_dec = cv.expect(
        p_dec,
        of=owner,
        kind="decision",
        by=coach,
        caused_by=exp_needs,
        because="region choice",
        detail={"question": "Which region?", "options": [{"key": "us", "label": "US"}]},
    )

    # 4. Delegated child (trunk=False) and a delegated child that delegates further (trunk=True).
    p_parent = cv.say(c1, owner, [text("@Coach coordinate release")])
    exp_parent = cv.expect(p_parent, of=coach, kind="result", by=owner)
    p_child = cv.say(c1, coach, [text("@Builder run checks")], replies_to=p_parent)
    exp_child = cv.expect(p_child, of=builder, kind="result", by=coach, caused_by=exp_parent)
    cv.record_act(
        actor=coach,
        act="work-delegated",
        conversation=c1,
        turn=p_child,
        caused_by=exp_parent,
        about=[exp_child],
        because="delegate checks",
    )
    p_grand = cv.say(c1, builder, [text("@Coach verify docs")], replies_to=p_child)
    exp_grand = cv.expect(p_grand, of=coach, kind="result", by=builder, caused_by=exp_child)
    cv.record_act(
        actor=builder,
        act="work-delegated",
        conversation=c1,
        turn=p_grand,
        caused_by=exp_child,
        about=[exp_grand],
        because="delegate docs",
    )

    # 5. A malformed legacy request: Python contains the projector's AttributeError in this row
    # and conservatively calls it a trunk instead of failing the whole batch.
    p_bad = cv.say(c1, owner, [text("@Coach inspect this legacy request")])
    exp_bad = cv.record_act(
        actor=owner,
        act="expectation-recorded",
        conversation=c1,
        turn=p_bad,
        about=[coach],
        detail={"proposed_work": True, "addressed_to": ["legacy-participant"]},
    )

    # 5b. The other malformed addressees Python raises on, each in its own words.
    bad_addressees = {}
    for key, value in (("exp_bad_object", {"legacy": 1}), ("exp_bad_number", 5),
                       ("exp_bad_fraction", 5.5), ("exp_bad_truth", True)):
        p_more = cv.say(c1, owner, [text("@Coach inspect another legacy request")])
        bad_addressees[key] = cv.record_act(
            actor=owner,
            act="expectation-recorded",
            conversation=c1,
            turn=p_more,
            about=[coach],
            detail={"proposed_work": True, "addressed_to": value},
        )

    # 6. Erased conversation + expectation.
    c_erased = cv.open_conversation("Secret Work", attributed_to=owner)
    cv.join(owner, c_erased, attributed_to=owner)
    cv.join(coach, c_erased, attributed_to=owner)
    p_erased = cv.say(c_erased, owner, [text("SECRET-WORK-TEXT never shown")])
    exp_erased = cv.expect(p_erased, of=coach, kind="result", by=owner, because="SECRET-WORK-WHY")
    cv.record_act(
        actor=owner,
        act="expectation-met",
        conversation=c_erased,
        turn=p_erased,
        caused_by=exp_erased,
        because="close before deletion",
    )
    cv.change_conversation_state(c_erased, "trash", by=owner, because="trash")
    impact = _erasure.impact(cv, c_erased)
    _erasure.delete(cv, c_erased, by=owner, token=impact["token"])

    return {
        "owner": owner,
        "coach": coach,
        "builder": builder,
        "c1": c1,
        "exp_not_started": exp_not_started,
        "exp_done": exp_done,
        "run_done": run_done,
        "exp_needs": exp_needs,
        "exp_dec": exp_dec,
        "exp_parent": exp_parent,
        "exp_child": exp_child,
        "exp_grand": exp_grand,
        "exp_bad": exp_bad,
        **bad_addressees,
        "exp_erased": exp_erased,
    }


def add_unobject(root: str) -> dict:
    """A request whose detail is not an object: Python reads `expects` from it outside the row's
    containment, so the whole `work?ids` answer fails there."""
    corpus = open_corpus(root, access="write")
    cv = Conversations(corpus)
    owner = cv.create_participant("@legacy", about="a legacy writer")
    c = cv.open_conversation("Legacy", attributed_to=owner)
    cv.join(owner, c, attributed_to=owner)
    post = cv.say(c, owner, [text("a legacy request")])
    exp = cv.record_act(actor=owner, act="expectation-recorded", conversation=c, turn=post,
                        about=[owner], detail=["legacy"])
    return {"exp_unobject": exp}


def seed_about(root: str, *, include_bad: bool = False) -> dict:
    corpus = create_corpus(root)
    cv = Conversations(corpus)
    owner = cv.create_participant("@brian", about="the owner")
    coach = cv.create_participant("@Coach")
    c1 = cv.open_conversation("Needs You Inspect", attributed_to=owner)
    for p in (owner, coach):
        cv.join(p, c1, attributed_to=owner)

    p_ref = cv.say(c1, owner, [text("Reference post describing the rollout plan.")])
    p_ask = cv.say(c1, owner, [text("@Coach prepare the deployment")])
    req = cv.expect(p_ask, of=coach, kind="result", by=owner)
    run = cv.record_act(
        actor=coach,
        act="execution-started",
        conversation=c1,
        turn=p_ask,
        execution="inst-about",
        runtime="claude",
        caused_by=req,
    )

    # 1. Multi-question decision form mentioning p_ref and a missing id in its words.
    p_form = cv.say(c1, coach, [text(f"Please check {p_ref} and ent-deadbeef00 before choosing.")], replies_to=p_ask)
    form = cv.record_act(
        actor=coach,
        act="decision-form",
        conversation=c1,
        turn=p_form,
        caused_by=req,
        because="rollout questions",
    )
    q1 = cv.expect(
        p_form,
        of=owner,
        kind="decision",
        by=coach,
        caused_by=req,
        because="pick region",
        detail={
            "form": form,
            "index": 0,
            "question": "Which region first?",
            "options": [{"key": "us", "label": "US", "consequence": "starts with US"}],
            "evidence": [p_ref],
        },
    )
    q2 = cv.expect(
        p_form,
        of=owner,
        kind="decision",
        by=coach,
        caused_by=req,
        because="pick time",
        detail={
            "form": form,
            "index": 1,
            "question": "When to start?",
            "options": [{"key": "now", "label": "Now"}],
        },
    )

    # 2. Adoption request on a proposed rule with basis + replaces.
    from mentis.conversation import ladder_writes
    old_rule = corpus.create_and_establish(
        kind="rule",
        body={"about": "caching", "text": "Always cache responses forever."},
        attributed_to=owner,
    )
    new_rule = corpus.write(
        kind="rule",
        body={"about": "caching", "text": "Bound cache TTL to 60 seconds."},
        attributed_to=coach,
    )
    adoption = ladder_writes.request(
        cv,
        by=coach,
        because="adopt bounded rule",
        entry=new_rule,
        replaces=[old_rule],
        context={"conversation": c1, "caused_by": req},
    )
    exp_adopt = adoption["ask"]

    # 3. Reconsideration of findings.
    p_find = cv.say(c1, coach, [text("Found a flaky timeout in CI.")])
    exp_finding = cv.expect(p_find, of=None, kind="result", by=coach, caused_by=req)
    cv.record_act(
        actor=coach,
        act="work-discovered",
        conversation=c1,
        turn=p_find,
        caused_by=req,
        about=[exp_finding],
        because="discovered flaky timeout",
    )
    p_recon = cv.say(c1, coach, [text("One finding needs your call.")])
    exp_findings = cv.expect(
        p_recon,
        of=owner,
        kind="decision",
        by=coach,
        because="reconsider findings",
        detail={
            "reconsideration": {
                "findings": [exp_finding],
                "originating_turn": p_ask,
            }
        },
    )

    # 4. Permission form.
    perm_form = cv.record_act(
        actor=coach,
        act="decision-form",
        conversation=c1,
        caused_by=req,
        because="run shell command",
        detail={
            "permission": True,
            "run": run,
            "operation": {
                "summary": "Run cargo test",
                "command": "cargo test",
                "tool": "bash",
                "why": "verify build",
            },
        },
    )
    exp_perm = cv.expect(
        None,
        of=owner,
        kind="decision",
        by=coach,
        caused_by=req,
        because="permission needed",
        detail={"form": perm_form, "index": 0, "question": "Allow cargo test?"},
    )

    # 5. Input request waiting on a response set.
    p_input = cv.say(c1, coach, [text("Please fill in the checklist form.")])
    rset = corpus.write(
        kind="response-set",
        body={"post": p_input, "block": "checklist", "part": 0,
              "mode": "shared", "holder": None},
        attributed_to=coach,
    )
    exp_input = cv.expect(
        p_input,
        of=owner,
        kind="input",
        by=coach,
        because="fill checklist",
        detail={"response_set": rset},
    )

    # 6. A discovered request mentioned only in another request's words.  The resolver must ask
    # the index for this id when it encounters it, not classify only ids known before rendering.
    p_named_finding = cv.say(c1, coach, [text("Found a packaging edge case.")])
    exp_named_finding = cv.expect(
        p_named_finding, of=None, kind="result", by=coach, caused_by=req
    )
    cv.record_act(
        actor=coach,
        act="work-discovered",
        conversation=c1,
        turn=p_named_finding,
        caused_by=req,
        about=[exp_named_finding],
        because="discovered packaging edge case",
    )
    p_clar = cv.say(
        c1,
        coach,
        [text(f"Should {exp_named_finding} include macOS in this release?")],
    )
    exp_clar = cv.expect(p_clar, of=owner, kind="clarification", by=coach, because="clarify target")

    exp_bad = None
    if include_bad:
        # A malformed truthy detail is one row-level AttributeError in Python's `_about`,
        # not a failed answer.
        # It has its own seed because Needs You itself cannot project this legacy shape.
        p_bad = cv.say(c1, coach, [text("Legacy malformed decision")])
        exp_bad = cv.record_act(
            actor=coach,
            act="expectation-recorded",
            conversation=c1,
            turn=p_bad,
            about=[owner],
            detail=["not-an-object"],
        )

    # 7. Erased conversation + expectation.
    c_erased = cv.open_conversation("Secret About", attributed_to=owner)
    cv.join(owner, c_erased, attributed_to=owner)
    cv.join(coach, c_erased, attributed_to=owner)
    p_erased = cv.say(c_erased, coach, [text("SECRET-ABOUT-POST never shown")])
    exp_erased = cv.expect(
        p_erased,
        of=owner,
        kind="decision",
        by=coach,
        because="SECRET-ABOUT-BECAUSE",
        detail={"question": "SECRET-ABOUT-QUESTION"},
    )
    cv.record_act(
        actor=owner,
        act="expectation-met",
        conversation=c_erased,
        turn=p_erased,
        caused_by=exp_erased,
        because="close before deletion",
    )
    cv.change_conversation_state(c_erased, "trash", by=owner, because="trash")
    impact = _erasure.impact(cv, c_erased)
    _erasure.delete(cv, c_erased, by=owner, token=impact["token"])

    out = {
        "owner": owner,
        "coach": coach,
        "c1": c1,
        "p_form": p_form,
        "req": req,
        "run": run,
        "q1": q1,
        "q2": q2,
        "exp_adopt": exp_adopt,
        "exp_findings": exp_findings,
        "exp_perm": exp_perm,
        "exp_input": exp_input,
        "exp_clar": exp_clar,
        "exp_named_finding": exp_named_finding,
        "exp_erased": exp_erased,
    }
    if exp_bad is not None:
        out["exp_bad"] = exp_bad
    return out


def main() -> None:
    cmd = sys.argv[1]
    if cmd == "seed-decisions":
        out = seed_decisions(sys.argv[2])
    elif cmd == "add-restore":
        out = add_restore(sys.argv[2])
    elif cmd == "add-unrelated":
        out = add_unrelated(sys.argv[2], int(sys.argv[3]))
    elif cmd == "fluid-get":
        out = fluid_get(sys.argv[2], sys.argv[3], sys.argv[4] if len(sys.argv) > 4 else None)
    elif cmd == "seed-runs":
        out = seed_runs(sys.argv[2])
    elif cmd == "seed-work":
        out = seed_work(sys.argv[2])
    elif cmd == "add-unobject":
        out = add_unobject(sys.argv[2])
    elif cmd == "seed-about":
        out = seed_about(sys.argv[2])
    elif cmd == "seed-about-bad":
        out = seed_about(sys.argv[2], include_bad=True)
    elif cmd == "api-get":
        out = api_get(sys.argv[2], sys.argv[3], sys.argv[4] if len(sys.argv) > 4 else None)
    else:
        raise SystemExit(f"unknown command: {cmd}")
    sys.stdout.write(json.dumps(out))


if __name__ == "__main__":
    main()

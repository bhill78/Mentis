"""Python's side of `tests/resumption.rs`: `Conversations.claim_resumption` and
`dispatch.resume_if_ready`, the oracle of the native resumption.

    python resumption_side.py seed <brain dir>               the waiting work; prints its ids
    python resumption_side.py run <brain dir> <steps.json>   one answer per step

`seed` records, through Mentis's own writers and at a pinned clock, each shape of waiting work
the rule reads: children returned, running, failed, recovered, interrupted, reassigned, acted on
alone; questions open and answered, alone and on a decision form, a child's form; awaited work
met, handed back, stopped, still moving; an input marked ready; a detached report; the owner's
follow-ups; a continuation; work stopped by the owner, and work already met.

`run` takes steps of three kinds, with the ids and clock each write takes:
  claim      `cv.claim_resumption(parent, event=event)`
  after_run  `dispatch.resume_if_ready(st, expectation)` with the dispatch itself left out
  act        one operational act, recorded as given (what happens between two claims)
"""

from __future__ import annotations

import hashlib
import json
import sys
import time
from types import SimpleNamespace

from mentis import worker
from mentis.api import open_corpus
from mentis.conversation import text
from mentis.spine import seam


def _pin(ids, at):
    ids = list(ids)
    seam._new_id = lambda prefix: ids.pop(0)        # noqa: E731
    seam._now = lambda: at                          # noqa: E731


def seed(root, raising=False):
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    cv = surface.cv
    # A pinned clock a second apart, so "ended after it last ran" is the record's own order and
    # every step (a later clock) is after all of it.
    clock = [1_700_000_000.0]

    def tick():
        clock[0] += 1.0
        return clock[0]

    seam._now = tick
    owner = cv.create_participant("@brian", about="the owner")
    coach = cv.create_participant("@Coach")
    builder = cv.create_participant("@Builder")
    c1 = cv.open_conversation("Work", attributed_to=owner)
    for p in (owner, coach, builder):
        cv.join(p, c1, attributed_to=owner)
    out = {"owner": owner, "coach": coach, "builder": builder, "c1": c1}

    def start(exp, who, exe, turn=None):
        return cv.record_act(actor=who, act="execution-started", conversation=c1, turn=turn,
                             execution=exe, runtime="claude", caused_by=exp)

    def end(run, who, exe, act="result-returned", detail=None, because=None):
        return cv.record_act(actor=who, act=act, conversation=c1, execution=exe,
                             runtime="claude", caused_by=run, because=because,
                             detail=detail or {"terminal": "reported_done"})

    def work(key, *, ran=True, ended=True, ops=None):
        """A request of the owner's that @Coach carries, its first run ended (or not)."""
        t = cv.say(c1, owner, [text(f"@Coach do {key}")], addressed_to=[coach])
        exp = cv.expect(t, of=coach, kind="result", by=owner)
        if ops is not None:
            cv.grant_authority(exp, ops, by=owner, source="explicit", because="asked")
        out[key] = exp
        out[key + "_turn"] = t
        if ran:
            run = start(exp, coach, f"E-{key}", t)
            out[key + "_run"] = run
            if ended:
                end(run, coach, f"E-{key}")
        return exp

    def child(parent, key, *, how="returned", alone=False, detail=None, answer=True):
        """Work @Coach handed to @Builder to be handed back, and how its run went."""
        t = cv.say(c1, coach, [text(f"@Builder a piece: {key}")], addressed_to=[builder])
        d = {"returns_to": coach, **(detail or {})}
        if alone:
            d["resume_on_return"] = True
        exp = cv.expect(t, of=builder, kind="result", by=coach, caused_by=parent, detail=d)
        cv.record_act(actor=coach, act="work-delegated", conversation=c1, turn=t,
                      caused_by=parent, about=[exp], detail={"participant": builder})
        out[key] = exp
        out[key + "_turn"] = t
        if how == "unstarted":
            return exp
        run = start(exp, builder, f"E-{key}", t)
        out[key + "_run"] = run
        if how == "running":
            return exp
        if answer and how == "returned":
            cv.say(c1, builder, [text(f"done: {key}")], replies_to=t)
        if how == "returned":
            out[key + "_end"] = end(run, builder, f"E-{key}")
        elif how == "failed":
            out[key + "_end"] = end(run, builder, f"E-{key}", act="delivery-failed",
                                    detail={}, because="the runtime gave up")
        elif how == "refused":
            out[key + "_end"] = end(run, builder, f"E-{key}", act="delivery-failed",
                                    detail={"before_execution_started": True})
        elif how == "interrupted":
            out[key + "_end"] = end(run, builder, f"E-{key}", act="delivery-failed",
                                    detail={"terminal": "interrupted"})
        elif how == "recovered":
            out[key + "_end"] = end(run, builder, f"E-{key}", act="result-recovered")
        return exp

    # One child handed back after the work's run ended; and one never asked about (`after_run`).
    child(work("one"), "one_c")
    child(work("ran"), "ran_c")
    # Two children, one still running; one never started; one acted on alone beside a runner.
    child(work("two"), "two_a")
    child(out["two"], "two_b", how="running")
    child(work("unstarted"), "unstarted_c", how="unstarted")
    child(work("alone"), "alone_a", alone=True)
    child(out["alone"], "alone_b", how="running")
    # Already met; its own run still going; stopped by the owner; nothing declared at all.
    child(work("met"), "met_c")
    cv.record_act(actor=coach, act="expectation-met", conversation=c1, turn=out["met_turn"],
                  caused_by=out["met"])
    child(work("live", ended=False), "live_c")
    child(work("parked"), "parked_c")
    cv.record_act(actor=owner, act="work-parked", conversation=c1, caused_by=out["parked"],
                  because="not now")
    work("bare")
    # How a child's run ended: failed, refused before it started, recovered, interrupted, sent
    # to another runtime since, and one that also handed back a file.
    child(work("failed"), "failed_c", how="failed")
    child(work("refused"), "refused_c", how="refused")
    child(work("recovered"), "recovered_c", how="recovered")
    child(work("interrupted"), "interrupted_c", how="interrupted")
    child(work("moved"), "moved_c")
    cv.record_act(actor="mentis", act="work-reassigned", conversation=c1,
                  caused_by=out["moved_c"], detail={"to": "codex"})
    child(work("file"), "file_c")
    cv.record_act(actor=builder, act="artifact-returned", conversation=c1,
                  caused_by=out["file_c"], about=["art-1", out["file_c"]],
                  detail={"name": "report.txt"})
    # The work's own run interrupted, a child returned after it.
    work("cut", ended=False)
    end(out["cut_run"], coach, "E-cut", act="delivery-failed", detail={"terminal": "interrupted"})
    child(out["cut"], "cut_c")
    # Halted for a consent change and not restarted: read as interrupted.
    child(work("halted"), "halted_c", how="failed")
    cv.record_act(actor="mentis", act="execution-restart-asked", conversation=c1,
                  caused_by=out["halted_c_run"])

    # A question asked as its own Turn, open beside a returned child; one answered; one the
    # owner withdrew.
    def ask(parent, key, words="which one?"):
        t = cv.say(c1, coach, [text(words)], addressed_to=[owner])
        q = cv.expect(t, of=owner, kind="decision", by=coach, caused_by=parent,
                      detail={"options": ["a", "b"]})
        out[key] = q
        out[key + "_turn"] = t
        return q

    child(work("asked"), "asked_c")
    ask(out["asked"], "asked_q")
    child(work("answered"), "answered_c")
    ask(out["answered"], "answered_q")
    cv.say(c1, owner, [text("a")], replies_to=out["answered_q_turn"])
    child(work("withdrew"), "withdrew_c")
    ask(out["withdrew"], "withdrew_q")
    cv.record_act(actor=owner, act="expectation-met", conversation=c1,
                  turn=out["withdrew_q_turn"], caused_by=out["withdrew_q"], because="never mind",
                  detail={"withdrawn": True, "reply": None})

    # A decision form: two questions on one post, closed (answered and withdrawn), and one
    # still open; a permission form, which the work never waits on; a child's own form.
    def form(parent, key, *, by=coach, permission=False, answers=("answer", "answer")):
        post = cv.say(c1, by, [text(f"decide: {key}")], addressed_to=[owner])
        detail = {"questions": []}
        if permission:
            detail["permission"] = True
        f = cv.record_act(actor=by, act="decision-form", conversation=c1, turn=post,
                          caused_by=parent, detail=detail)
        out[key] = f
        for i, how in enumerate(answers):
            q = cv.expect(post, of=owner, kind="decision", by=by, caused_by=parent,
                          detail={"form": f, "index": i, "question": f"{key} q{i}?",
                                  "options": ["yes", "no"]})
            out[f"{key}_q{i}"] = q
            if how == "answer":
                reply = cv.say(c1, owner, [text("yes")], replies_to=post)
                cv.record_act(actor=owner, act="decision-answered", conversation=c1, turn=reply,
                              caused_by=q, detail={"reply": reply, "option": 0, "label": "yes"})
            elif how == "withdraw":
                cv.record_act(actor=owner, act="expectation-met", conversation=c1, turn=post,
                              caused_by=q, because="no longer needed",
                              detail={"withdrawn": True, "reply": None})
        return f

    form(work("formed"), "formed_f", answers=("answer", "withdraw"))
    form(work("forming"), "forming_f", answers=("answer", None))
    child(work("permitted"), "permitted_c")
    form(out["permitted"], "permitted_f", permission=True, answers=(None,))
    child(work("kidform"), "kidform_c")
    form(out["kidform_c"], "kidform_f", by=builder, answers=("answer",))
    # A one-question form the owner answered in words, so nothing times its closing.
    child(work("worded"), "worded_c")
    form(out["worded"], "worded_f", answers=(None,))
    worded_post = cv.corpus.operational(caused_by=out["worded"], act="decision-form")[0]["turn"]
    cv.say(c1, owner, [text("neither, wait")], replies_to=worded_post)

    # Other work it waits on (`await_work`): claimed met, handed back by its own run, stopped,
    # still moving, recovered, and withdrawn.
    def awaiting(key, other):
        cv.record_act(actor=coach, act="work-awaited", conversation=c1, turn=out[key + "_turn"],
                      caused_by=out[key], about=[other],
                      detail={"until": "expectation-met"})

    work("aw_met")
    work("aw_met_o")
    cv.record_act(actor=coach, act="expectation-met", conversation=c1,
                  turn=out["aw_met_o_turn"], caused_by=out["aw_met_o"], because="done")
    awaiting("aw_met", out["aw_met_o"])
    work("aw_child")
    child(work("aw_child_p", ended=False), "aw_child_o")
    awaiting("aw_child", out["aw_child_o"])
    work("aw_stop")
    work("aw_stop_o")
    awaiting("aw_stop", out["aw_stop_o"])
    work("aw_run")
    work("aw_run_o", ended=False)
    awaiting("aw_run", out["aw_run_o"])
    work("aw_rec")
    child(work("aw_rec_p", ended=False), "aw_rec_o", how="recovered")
    awaiting("aw_rec", out["aw_rec_o"])
    work("aw_gone")
    work("aw_gone_o")
    cv.record_act(actor=owner, act="expectation-met", conversation=c1,
                  turn=out["aw_gone_o_turn"], caused_by=out["aw_gone_o"],
                  detail={"withdrawn": True})
    awaiting("aw_gone", out["aw_gone_o"])
    # A chain: `ch_a` waits on `ch_b`, which waits on `ch_c`, whose run is still going.
    work("ch_a")
    work("ch_b")
    work("ch_c", ended=False)
    awaiting("ch_b", out["ch_c"])
    awaiting("ch_a", out["ch_b"])
    # Awaited work that is one question of another request's decision form, answered and open.
    form(work("aw_formed"), "aw_form_f", answers=("answer", None))
    work("aw_form")
    awaiting("aw_form", out["aw_form_f_q0"])
    work("aw_form_open")
    awaiting("aw_form_open", out["aw_form_f_q1"])
    # A chain longer than a short walk: each waits on the next, the last still running.
    links = [work(f"long_{n}", ended=n < 209) for n in range(210)]
    for n in range(209):
        awaiting(f"long_{n}", links[n + 1])
    # Awaited work that paused on a child of its own.
    work("aw_pause")
    child(work("aw_pause_p", ended=False), "aw_pause_o")
    child(out["aw_pause_o"], "aw_pause_oc", how="running")
    awaiting("aw_pause", out["aw_pause_o"])
    # Awaited work with a question of its own open, so it never reads as ended; the native test
    # has the owner stop it (`after_change(OwnerStopped)`). No script step touches it.
    work("aw_park")
    work("aw_park_o")
    ask(out["aw_park_o"], "aw_park_q")
    awaiting("aw_park", out["aw_park_o"])
    # The owner stops the PARENT of awaited work (rev2 F1): aw_pk2 waits on a child of it;
    # aw_pk2_w waits on the same child but is itself under the stopped work.
    child(work("aw_pk2_p"), "aw_pk2_c", how="unstarted")
    ask(out["aw_pk2_c"], "aw_pk2_q")
    work("aw_pk2")
    awaiting("aw_pk2", out["aw_pk2_c"])
    child(out["aw_pk2_p"], "aw_pk2_w", how="unstarted")
    awaiting("aw_pk2_w", out["aw_pk2_c"])

    # The owner's follow-up handed to work with a child out; and to work whose first run has
    # not started.
    def follow_up(key):
        t = cv.say(c1, owner, [text(f"@Coach and also, about {key}")], addressed_to=[coach])
        req = cv.expect(t, of=coach, kind="result", by=owner)
        got = cv.attach_follow_up(req, out[key], by=coach)
        out[key + "_fu"] = got["attached"]
        out[key + "_fu_turn"] = t

    child(work("told"), "told_c", how="running")
    follow_up("told")
    work("early", ran=False)
    follow_up("early")

    # A continuation of the owner's (authority whose origin is the work): live, and ended.
    def continuation(key, *, ended):
        t = cv.say(c1, owner, [text(f"@Coach go on with {key}")], addressed_to=[coach])
        cont = cv.expect(t, of=coach, kind="result", by=owner, caused_by=out[key])
        cv.grant_authority(cont, ["coordinate"], by=owner, source="continued",
                           because="continues it", origin=out[key])
        out[key + "_cont"] = cont
        run = start(cont, coach, f"E-{key}-cont", t)
        out[key + "_cont_run"] = run
        if ended:
            end(run, coach, f"E-{key}-cont")

    child(work("going", ops=["coordinate"]), "going_c")
    continuation("going", ended=False)
    child(work("gone", ops=["coordinate"]), "gone_c")
    continuation("gone", ended=True)
    child(work("cont_new", ops=["coordinate"]), "cont_new_a")
    continuation("cont_new", ended=True)
    child(out["cont_new"], "cont_new_b")

    # Input it waits for (`request_input`), marked ready since the wait; and one not ready.
    from mentis.conversation import responses
    post = cv.say(c1, coach, [text(
        "Fill in the window.\n\n```form version=1 name=cutover\n"
        "when: text \"When may it start?\" required\n```\n\n"
        "```form version=1 name=rollback\n"
        "how: text \"How is it rolled back?\" required\n```")], addressed_to=[owner])
    ready_set = responses.open_set(cv, post, block="cutover", by=coach)["set"]
    open_set = responses.open_set(cv, post, block="rollback", by=coach)["set"]
    work("input")
    out["input_q"] = cv.expect(post, of=owner, kind="input", by=coach, caused_by=out["input"],
                               detail={"response_set": ready_set, "block": "cutover", "part": 0,
                                       "ready_before": []})
    responses.answer(cv, ready_set, field="when", value="tonight", by=owner)
    responses.mark_ready(cv, ready_set, by=owner)
    child(work("input_open"), "input_open_c")
    out["input_open_q"] = cv.expect(post, of=owner, kind="input", by=coach,
                                    caused_by=out["input_open"],
                                    detail={"response_set": open_set, "block": "rollback",
                                            "part": 0, "ready_before": []})
    # An input with the owner's own words in its set: Python reads the accounting.
    words_set = responses.open_set(cv, post, block="rollback", mode="each", by=owner)["set"]
    work("input_words")
    out["input_words_q"] = cv.expect(post, of=owner, kind="input", by=coach,
                                     caused_by=out["input_words"],
                                     detail={"response_set": words_set, "block": "rollback",
                                             "part": 0, "ready_before": []})
    responses.write_words(cv, words_set, text="roll it back by hand", by=owner)
    responses.answer(cv, words_set, field="how", value="by hand", by=owner)
    responses.mark_ready(cv, words_set, by=owner)

    # Own words and what was read into them: a replaced version, a proposal confirmed and one
    # declined, a proposed row still pending. And one whose pending proposal is about a field,
    # which Rust leaves to Python.
    forms = cv.say(c1, coach, [text(
        "Say it.\n\n```form version=1 name=read\nwhen: text \"When?\" required\n```\n\n"
        "```form version=1 name=pending\nwhen: text \"When?\" required\n```")],
        addressed_to=[owner])
    for key, block in (("input_read", "read"), ("input_pending", "pending")):
        sid = responses.open_set(cv, forms, block=block, mode="each", by=owner)["set"]
        work(key)
        out[key + "_q"] = cv.expect(forms, of=owner, kind="input", by=coach,
                                    caused_by=out[key],
                                    detail={"response_set": sid, "block": block, "part": 0,
                                            "ready_before": []})
        first = responses.write_words(cv, sid, text="tonight, maybe", by=owner)["words"]
        said = responses.write_words(cv, sid, text="tonight at nine", replaces=[first],
                                     by=owner)["words"]

        def read(proposes, start, end):
            return responses.interpret(cv, sid, words=said, by=coach, proposes=proposes,
                                       passage={"start": start, "end": end,
                                                "expected_excerpt": "tonight at nine"[start:end]}
                                       )["interpretation"]

        if key == "input_read":
            yes = read({"type": "set-field", "field": "when", "value": "21:00"}, 8, 15)
            responses.reply(cv, yes, outcome="confirmed", by=owner)
            no = read({"type": "set-field", "field": "when", "value": "20:00"}, 0, 7)
            responses.reply(cv, no, outcome="declined", by=owner, reason="not eight")
            read({"type": "add-row", "row": {"when": "21:00"}}, 0, 15)
        else:
            read({"type": "set-field", "field": "when", "value": "21:00"}, 8, 15)
        responses.mark_ready(cv, sid, by=owner)

    # A detached helper that reported; one armed by a run the owner stopped.
    def detached(key, *, stopped=False):
        promise = cv.say(c1, coach, [text(f"I will report on {key}")],
                         replies_to=out[key + "_turn"])
        arm = cv.record_act(
            actor=coach, act="detached-armed", conversation=c1, turn=promise,
            execution=f"E-{key}", runtime="claude", caused_by=out[key], about=[out[key]],
            detail={"operation": None, "what": "the deploy", "result_location": "deploy.log",
                    "pid": 4242, "arming_run": out[key + "_run"], "token_hash": "0" * 64,
                    "report_to": "http://127.0.0.1:8780/api/detached/x/report",
                    "expires_at": clock[0] + 600})
        if stopped:
            cv.record_act(actor=owner, act="execution-stop-asked", conversation=c1,
                          caused_by=out[key + "_run"])
        result = cv.say(c1, coach, [text(f"Detached operation {arm}: succeeded")],
                        replies_to=promise, written_by="detached-report")
        out[key + "_report"] = cv.record_act(
            actor=coach, act="detached-reported", conversation=c1, turn=result,
            caused_by=out[key], about=[arm, out[key], promise], because="deployed",
            detail={"operation": arm, "result": "succeeded", "summary": "deployed",
                    "evidence": ["deploy.log"], "arming_post": promise,
                    "expectation": out[key], "reported_by": "operation-token"})
        out[key + "_arm"] = arm

    work("helper")
    detached("helper")
    work("helper_stopped")
    detached("helper_stopped", stopped=True)

    # Helpers armed and not yet reported, their token known (`report` steps): one whose arming
    # run ended, one the owner stopped, one whose run is still going, one that waited past its
    # deadline.
    def armed(key, *, stopped=False, ended=True, expires=600):
        work(key, ended=ended)
        promise = cv.say(c1, coach, [text(f"I will report on {key}")],
                         replies_to=out[key + "_turn"])
        out[key + "_arm"] = cv.record_act(
            actor=coach, act="detached-armed", conversation=c1, turn=promise,
            execution=f"E-{key}", runtime="claude", caused_by=out[key],
            about=[out[key], promise], because="the deploy",
            detail={"what": "the deploy", "result_location": "deploy.log", "pid": None,
                    "arming_run": out[key + "_run"],
                    "expires_at": clock[0] + expires,
                    "token_hash": hashlib.sha256(f"tok-{key}".encode()).hexdigest()})
        out[key + "_post"] = promise
        if stopped:
            cv.record_act(actor=owner, act="execution-stop-asked", conversation=c1,
                          caused_by=out[key + "_run"])

    # Claims a run made while it was going (`respond`), for `at_end` steps.
    def claimed(key, *, by=None, result="met", ended=True, results=None, because="done",
                held=False):
        exe = f"E-{key}"
        reply = cv.say(c1, coach, [text(f"claimed: {key}")], replies_to=out[key + "_turn"])
        detail = {"result": result, "summary": f"  did {key}\n now ", "evidence": [],
                  "claimed_by": by or exe, "runtime": "claude", "participant": coach,
                  "via": "respond", "reply_turn": reply, "because": because,
                  "result_kind": "done"}
        if results is not None:
            detail["results"] = results
        claim = cv.record_act(actor=coach, act="outcome-claimed", conversation=c1, turn=reply,
                              execution=by or exe, runtime="claude", caused_by=out[key],
                              about=[out[key]], because=because, detail=detail)
        if held:
            cv.record_act(actor="mentis", act="outcome-pending", conversation=c1, turn=reply,
                          caused_by=out[key], about=[out[key], claim],
                          because="claimed met; pending: pieces are out",
                          detail={"claim": claim, "reasons": ["pieces are out"]})

    work("end_met")
    claimed("end_met", results=[])
    work("end_because", ended=True)
    claimed("end_because", because=None)
    work("end_failed", ended=False)
    claimed("end_failed")
    end(out["end_failed_run"], coach, "E-end_failed", act="delivery-failed", detail={},
        because="the runtime gave up")
    child(work("end_pieces"), "end_pieces_c", how="running")
    claimed("end_pieces")
    work("end_other")
    claimed("end_other", by="E-somebody-else")
    work("end_partly")
    claimed("end_partly", result="partly")
    work("end_none")
    # Claims held pending when what held them ends (`held_by` steps): a piece handed back; one
    # still out; other work it waits on; work resumed since the claim.
    child(work("held"), "held_c")
    claimed("held", held=True)
    child(work("held_out"), "held_out_a")
    child(out["held_out"], "held_out_b", how="running")
    claimed("held_out", held=True)
    work("held_aw")
    work("held_aw_o")
    cv.record_act(actor=coach, act="expectation-met", conversation=c1,
                  turn=out["held_aw_o_turn"], caused_by=out["held_aw_o"], because="done")
    awaiting("held_aw", out["held_aw_o"])
    claimed("held_aw", held=True)
    child(work("held_since"), "held_since_c")
    claimed("held_since", held=True)
    cv.record_act(actor="mentis", act="work-resumed", conversation=c1,
                  caused_by=out["held_since"], detail={})

    armed("report")
    armed("report_stopped", stopped=True)
    armed("report_live", ended=False)
    armed("report_late", expires=-1)

    if raising:
        # Work a Magnet routed whose frozen context changed, its child handed back: the child's
        # end resumes it, and `resume_dispatch` raises reading its words (`request_words`).
        from mentis.fluid import message_context as MC
        child(work("raising"), "raising_c")
        cv.record_act(actor=owner, act=MC.ROUTED, conversation=c1, turn=out["raising_turn"],
                      detail={"own": ["magnet", "magnet-x"], "managed_context_version": 1,
                              "managed_context": {"changed": True}})
        # A helper armed by a run that was still going when the owner's follow-up came, so the
        # follow-up waits for it; that run then ended, and the follow-up's request is managed
        # work whose frozen context changed. The report's claim resumes the work telling the
        # follow-up, and `resume_dispatch` raises reading its words.
        armed("report_raising", ended=False)
        follow_up("report_raising")
        end(out["report_raising_run"], coach, "E-report_raising")
        cv.record_act(actor=owner, act=MC.ROUTED, conversation=c1,
                      turn=out["report_raising_fu_turn"],
                      detail={"own": ["magnet", "magnet-x"], "managed_context_version": 1,
                              "managed_context": {"changed": True}})

    # A newest, otherwise untouched request for the supervision credential-failure boundary.
    # Keeping it unstarted makes it inert in every other resumption fixture case.
    work("credential", ran=False)

    corpus.close()
    print(json.dumps(out, default=str))


def wiring(root, unstartable=False, armed=False, answerable=False):
    """A Brain for the native dispatcher's own end of a run (`tests/native_resumption.rs`): work
    whose first run ended having handed a piece to another Participant, not yet started.
    `unstartable`: the work records a model that is not text, so its next run cannot be
    composed (`tests/native_resumption_unstarted.rs`). `armed`: nothing is handed out; the
    run armed a detached helper whose report token is `tok-wiring`
    (`tests/native_detached_report.rs`). `answerable`: both requests grant `respond`
    (`tests/native_respond_end.rs`)."""
    from mentis.api import brain, create_corpus
    from mentis.fluid.inspect import brain_key
    corpus = create_corpus(root)
    cv = brain(corpus).conversations
    owner = cv.create_participant("@Owner", about="the owner")
    agent = cv.create_participant("@Agent")
    helper = cv.create_participant("@Helper")
    c = cv.open_conversation("Native resumption", attributed_to=owner)
    for p in (owner, agent, helper):
        cv.join(p, c, attributed_to=owner)
    pt = cv.say(c, owner, [text("Do the work, handing out what you need.")],
                addressed_to=[agent], written_by=owner)
    parent = cv.expect(pt, of=agent, kind="result", by=owner,
                       detail={"constraints": {"model": 5}} if unstartable else None)
    run = cv.record_act(actor=agent, act="execution-started", conversation=c, turn=pt,
                        execution="exe-parent-first", runtime="native-stand-in",
                        caused_by=parent, detail={"persona": None})
    if armed:
        promise = cv.say(c, agent, [text("I will report on the deploy.")], replies_to=pt)
        arm = cv.record_act(
            actor=agent, act="detached-armed", conversation=c, turn=promise,
            execution="exe-parent-first", runtime="native-stand-in", caused_by=parent,
            about=[parent, promise], because="the deploy",
            detail={"what": "the deploy", "result_location": "deploy.log", "pid": None,
                    "arming_run": run, "expires_at": time.time() + 600,
                    "token_hash": hashlib.sha256(b"tok-wiring").hexdigest()})
        cv.record_act(actor=agent, act="result-returned", conversation=c, turn=pt,
                      execution="exe-parent-first", runtime="native-stand-in", caused_by=run,
                      detail={"terminal": "reported_done"})
        print(json.dumps({"brain": brain_key(corpus), "parent": parent, "arm": arm,
                          "agent": agent}))
        corpus.close()
        return
    ct = cv.say(c, agent, [text("Do this piece and hand it back.")], addressed_to=[helper],
                replies_to=pt)
    child = cv.expect(ct, of=helper, kind="result", by=agent, caused_by=parent,
                      detail={"returns_to": agent})
    cv.record_act(actor=agent, act="work-delegated", conversation=c, turn=ct, caused_by=parent,
                  about=[child], detail={"participant": helper})
    if answerable:
        for request, by in ((parent, owner), (child, agent)):
            cv.grant_authority(request, ["respond"], by=by, source="explicit", because="asked")
    cv.record_act(actor=agent, act="result-returned", conversation=c, turn=pt,
                  execution="exe-parent-first", runtime="native-stand-in", caused_by=run,
                  detail={"terminal": "reported_done"})
    print(json.dumps({"brain": brain_key(corpus), "parent": parent, "child": child,
                      "agent": agent, "helper": helper}))
    corpus.close()


def run(root, steps_file):
    with open(steps_file, encoding="utf-8") as fh:
        steps = json.load(fh)
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    cv = surface.cv
    from mentis.web import dispatch
    # The dispatch a resumption starts is the native dispatcher's; only the claim is compared.
    dispatch._resume = lambda *a, **k: None                    # noqa: E731
    st = SimpleNamespace(cv=cv, brain=None)
    out = []
    for s in steps:
        _pin(s["ids"], s["at"])
        if s["op"] == "claim":
            try:
                out.append({"act": cv.claim_resumption(s["parent"], event=s["event"])})
            except Exception as exc:                              # noqa: BLE001
                out.append({"raised": type(exc).__name__})
        elif s["op"] == "after_run":
            made = dispatch.resume_if_ready(st, s["expectation"], start=lambda *a, **k: None)
            out.append({"resumed": made})
        elif s["op"] == "after_run_raising":
            # `_resume` as it is, but for the start: `resume_dispatch` read, and what it raises
            # leaves `resume_if_ready` (the resumptions it made are not returned).
            stub, real = dispatch._resume, dispatch.resume_dispatch
            dispatch._resume = lambda st_, parent, act, start=None: real(st_.cv, parent, act)
            try:
                made = dispatch.resume_if_ready(st, s["expectation"],
                                                start=lambda *a, **k: None)
                out.append({"resumed": made})
            except Exception as exc:                              # noqa: BLE001
                out.append({"raised": str(exc), "kind": type(exc).__name__})
            finally:
                dispatch._resume = stub
        elif s["op"] == "act":
            out.append({"act": cv.record_act(**s["record"])})
        elif s["op"] == "at_end":
            dispatch._reconcile_at_end(cv, s["expectation"], s["execution"])
            out.append({"asked": True})
        elif s["op"] == "held_by":
            from mentis.operational import completion
            completion.reconcile_held_by(cv, s["expectation"])
            out.append({"asked": True})
        elif s["op"] == "report_raising":
            # `report` as the route runs it, but for the start: `_resume` reads
            # `resume_dispatch`, and what it raises leaves the route after the report's commit,
            # answered by `_api`'s POST branch (400 `{error, kind}`).
            from mentis.operational import detached
            stub, real = dispatch._resume, dispatch.resume_dispatch
            dispatch._resume = lambda st_, parent, act, start=None: real(st_.cv, parent, act)
            try:
                out.append({"status": 200, "body": detached.report(st, s["operation"], s["body"])})
            except PermissionError as exc:
                out.append({"status": 403,
                            "body": {"error": str(exc), "kind": "PermissionError"}})
            except Exception as exc:                              # noqa: BLE001
                out.append({"status": 400, "body": {"error": str(exc), "kind": type(exc).__name__}})
            finally:
                dispatch._resume = stub
        elif s["op"] == "report":
            from mentis.operational import detached
            try:
                out.append({"status": 200, "body": detached.report(st, s["operation"], s["body"])})
            except PermissionError as exc:
                out.append({"status": 403,
                            "body": {"error": str(exc), "kind": "PermissionError"}})
            except ValueError as exc:
                out.append({"status": 400, "body": {"error": str(exc), "kind": "ValueError"}})
        else:
            raise ValueError(s["op"])
    print(json.dumps(out, default=str))
    corpus.close()


def wording(root):
    """Hand-built `work-resumed` acts over real records, for every branch of the words."""
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    cv = surface.cv
    owner = cv.create_participant("@Owner", about="the owner")
    agent = cv.create_participant("@Agent")
    helper = cv.create_participant("@Helper")
    c = cv.open_conversation("Wording", attributed_to=owner)
    for p in (owner, agent, helper):
        cv.join(p, c, attributed_to=owner)

    def request(words, by=owner, of=agent, caused_by=None, detail=None, replies_to=None):
        turn = cv.say(c, by, [text(words)], addressed_to=[of], written_by=by,
                      replies_to=replies_to)
        extra = {} if caused_by is None else {"caused_by": caused_by}
        return cv.expect(turn, of=of, kind="result", by=by, detail=detail, **extra), turn

    def act(name, by, caused_by, turn=None, execution=None, about=(), detail=None,
            because=None):
        return cv.record_act(actor=by, act=name, conversation=c, turn=turn,
                             execution=execution, caused_by=caused_by, about=list(about),
                             detail=detail or {}, because=because)

    parent, parent_turn = request("Do the whole thing.")
    # A delivered result: delegated, answered, claimed, one artifact returned.
    child, child_turn = request("Build the part.\nSecond line of it.", by=agent, of=helper,
                                caused_by=parent, detail={"returns_to": agent})
    act("work-delegated", agent, parent, turn=child_turn, about=[child],
        detail={"participant": helper})
    run = act("execution-started", helper, child, turn=child_turn, execution="exe-child")
    result = cv.say(c, helper, [text("The part is built. " + "long words " * 40)],
                    replies_to=child_turn, written_by="claude/x")
    act("turn-said", helper, child, turn=result, execution="exe-child",
        detail={"answers_request": child})
    act("outcome-claimed", helper, child, turn=result, execution="exe-child",
        detail={"result": "met", "summary": "built", "evidence": ["a", 2, "c", "d", "e", "f", "g"]})
    act("artifact-returned", helper, child, execution="exe-child", about=["adm-0123456789ab"])
    act("result-returned", helper, run, turn=result, execution="exe-child",
        detail={"terminal": "reported_done", "returned_incomplete": True, "incomplete": {
            "uncommitted": [{"root": "/w/one", "dirty": ["M a", "M b"]},
                            {"root": "/w/two", "dirty": ["M c"], "truncated": True}],
            "unverified": [{"root": "/w/three", "why": "timed out"}, {"why": "limit"}],
            "background": [{"title": "watcher"}, {"backgroundTaskId": "b2"}]}})
    # A child that failed and could not be sent elsewhere.
    failed, failed_turn = request("Build the other part.", by=agent, of=helper,
                                  caused_by=parent, detail={"returns_to": agent})
    run2 = act("execution-started", helper, failed, turn=failed_turn, execution="exe-failed")
    end2 = act("delivery-failed", helper, run2, execution="exe-failed",
               detail={"terminal": "failed"}, because="it broke")
    act("work-not-reassigned", agent, failed,
        detail={"ended_by": end2, "line": "blocked: nothing else could take it"})
    # The owner's follow-ups: one replying to the delivered result, one to a post that holds
    # no request, one replying to nothing.
    chat = cv.say(c, helper, [text("A remark.")], written_by="claude/x")
    handed = []
    for words, target in (("Approve that.\r\nAnd ship it.", result), ("About this:", chat),
                          ("Also tidy up.\u2028Next.", None), ("Answer to the ask.", parent_turn)):
        fid, fturn = request(words, replies_to=target)
        handed.append(act("follow-up-attached", agent, parent, turn=fturn,
                          detail={"request": fid}))
    question = cv.expect(None, of=owner, kind="decision", by=agent, caused_by=parent,
                         conversation=c, detail={"question": "Ship it 'now' or \"later\"?"})
    bare = cv.expect(None, of=owner, kind="decision", by=agent, caused_by=parent,
                     conversation=c, detail={})
    # Response set entries as the handover reads them.
    corpus.define_kind("wording-entry", attributed_to=owner, fields=[
        "field", "value", "text", "words", "passage", "proposes", "changed_to"])

    def entry(body, by=owner):
        return corpus.write(kind="wording-entry", body=body, attributed_to=by)

    answers = [entry({"field": "colour", "value": "red"}),
               entry({"field": "count", "value": 3}),
               entry({"field": "long", "value": "x" * 2100}),
               entry({"field": "list", "value": ["a", {"b": None, "a": True}]})]
    own = entry({"text": "Please make it red.\nAnd bigger, if you can.  "})
    older = entry({"text": "Earlier wording."})
    readings = [
        entry({"words": own, "passage": {"start": 7, "end": 18},
               "proposes": {"type": "set-field", "field": "colour", "value": "red"}}, agent),
        entry({"words": own, "passage": {"start": 20, "end": 30},
               "proposes": {"type": "add-row", "row": {"n": 1}}}, agent),
        entry({"words": older, "passage": {"start": 0, "end": 7},
               "proposes": {"type": "add-field", "field": {"name": "size"}}}, helper),
    ]
    reply = entry({"changed_to": "blue"})
    required = [
        {"expectation": child, "carrier": helper, "state": "returned", "because": "ignored",
         "replies": [result], "returned_artifacts": ["adm-0123456789ab"]},
        {"expectation": failed, "carrier": helper, "state": "failed", "because": "it broke",
         "replies": [], "returned_artifacts": []},
        {"expectation": parent, "carrier": None, "state": "running", "because": None,
         "replies": [], "returned_artifacts": []},
    ]
    child_decisions = [
        {"expectation": "opr-d1", "carrier": helper, "asked_by": child, "question": "A?",
         "answer": {"label": "Yes 'quite'", "reply": "ent-r1"}, "withdrawn": None},
        {"expectation": "opr-d2", "carrier": None, "asked_by": child, "question": "B?",
         "answer": {"label": None, "reply": "ent-r2"}, "withdrawn": None},
        {"expectation": "opr-d3", "carrier": helper, "asked_by": child, "question": "C?",
         "answer": None, "withdrawn": {"because": "no longer needed"}},
        {"expectation": "opr-d4", "carrier": helper, "asked_by": child, "question": "D?",
         "answer": None, "withdrawn": {"because": ""}},
        {"expectation": "opr-d5", "carrier": helper, "asked_by": child, "question": "E?",
         "answer": None, "withdrawn": None},
    ]
    inputs = [
        {"expectation": "opr-i1", "set": "ent-set1", "withdrawn": {"act": "opr-w"}},
        {"expectation": "opr-i2", "set": "ent-set2", "marked_ready": "opr-ready",
         "answers": answers, "words": [own], "withdrawn": None,
         "proposals": [
             {"interpretation": readings[0], "state": "changed", "reply": reply,
              "answer": answers[0]},
             {"interpretation": readings[1], "state": "pending", "reply": None, "answer": None},
             {"interpretation": readings[2], "state": "declined", "reply": reply,
              "answer": None}]},
        {"expectation": "opr-i3", "set": "ent-set3", "marked_ready": None, "answers": [],
         "handover_not_read": "not read here", "withdrawn": None},
    ]
    awaited = []
    for n, (met, withdrawn, ended, stopped, paused) in enumerate((
            (True, False, True, False, []), (False, True, True, False, []),
            (False, False, True, True, []), (False, False, True, False, ["opr-p1", "opr-p2"]),
            (False, False, True, False, []), (False, False, False, False, []),
            (False, True, False, False, []))):
        awaited.append({"expectation": f"opr-awaited{n}", "claimed_by": [helper] if n % 2 else [],
                        "met": met, "met_by": ["opr-m"] if met else [], "withdrawn": withdrawn,
                        "ended": ended, "stopped": stopped, "paused": paused,
                        "returned": "failed" if n else "returned",
                        "replies": ["ent-reply"] if n % 3 == 0 else [],
                        "returned_artifacts": ["adm-aaaaaaaaaaaa"] * (n % 3)})
    restate = [{"question": question, "why": "withdrawn", "owner_said": "I can't \"do\" it"},
               {"question": bare, "why": "asked", "owner_said": "what's this?\nreally"}]
    base = {"carrier": agent, "required": required, "decisions": [
        {"expectation": "opr-q1", "answered": True, "answers": ["ent-a", "ent-b"]},
        {"expectation": "opr-q2", "answered": False, "answers": []}]}
    for told in (False, True):
        for still in (False, True):
            for alone in (False, True):
                for asked in ((), ("opr-q2",), ("opr-q3",)):
                    decisions = [*base["decisions"], {"expectation": "opr-q3", "answered": False,
                                                      "answers": [], "form": "opr-noform"}]
                    act("work-resumed", agent, parent, detail={
                        **base, "decisions": decisions,
                        "follow_ups": handed if told else [],
                        "outstanding": [child] if still else [], "alone": alone,
                        "open_questions": list(asked)})
    act("work-resumed", agent, parent, detail={
        **base, "child_decisions": child_decisions, "inputs": inputs, "awaited": awaited,
        "event": {"restate": restate}, "forms": ["opr-noform"]})
    # DELEGATED WORK AND WHAT IT REFERENCES: another Conversation's post, an edited one, a
    # deleted one, one the record does not hold, a long one, and a finding under the way.
    other = cv.open_conversation("Elsewhere", attributed_to=owner)
    cv.join(owner, other, attributed_to=owner)
    far = cv.say(other, owner, [text("A post held elsewhere, " + "long " * 60)],
                 written_by=owner)
    edited = cv.say(c, owner, [text("First wording.")], written_by=owner)
    from mentis.conversation import versions
    versions.edit(cv, edited, text="Second wording.", by=owner)
    gone = cv.say(c, owner, [text("To be deleted.")], written_by=owner)
    versions.delete(cv, gone, by=owner)
    middle, middle_turn = request(
        "A part.", by=agent, of=helper, caused_by=parent,
        detail={"returns_to": agent, "references": [far, edited, gone, "ent-000000000000"]})
    act("work-delegated", agent, parent, turn=middle_turn, about=[middle],
        detail={"participant": helper})
    leaf, leaf_turn = request("A part of the part.", by=helper, of=agent, caused_by=middle,
                              detail={"references": [parent_turn, chat]})
    act("work-delegated", helper, middle, turn=leaf_turn, about=[leaf],
        detail={"participant": agent})
    found_turn = cv.say(c, agent, [text("Something found.")])
    found = cv.expect(found_turn, of=None, kind="result", by=agent, caused_by=leaf)
    act("work-discovered", agent, leaf, turn=found_turn, about=[found])
    act("expectation-assigned", agent, found, turn=found_turn, about=[helper],
        detail={"picked_up_under": leaf, "references": [result]})
    # HELD ARTIFACTS: one posted with a request, one whose bytes are gone, one referenced.
    from mentis import artifacts
    from mentis.spine import held as held_bytes

    def keep(body, name):
        return artifacts.hold(
            corpus, cv, body, act=artifacts.SUBMITTED, actor=owner, source="wording",
            door="wording", claimed_name=name, claimed_media_type="text/markdown")["admission"]

    notes, lost, unnamed = keep(b"# notes", "notes.md"), keep(b"# gone", "gone.md"), keep(
        b"# bare", None)
    carrying = cv.say(c, owner, [text("Read these."),
                                 *[{"type": "file", "ref": r, "media_type": "text/markdown"}
                                   for r in (notes, lost, unnamed)]],
                      addressed_to=[agent], written_by=owner)
    cv.expect(carrying, of=agent, kind="result", by=owner)
    held_bytes.path(corpus.root, held_bytes.digest_of(
        corpus.read([lost])[0]["body"]["locator"])).unlink()
    corpus.close()
    print("{}")


def posts(root):
    """What every request's run is told of the post it replies to and of the posts it answers
    to."""
    from mentis.conversation import threads
    from mentis.web import dispatch
    corpus = open_corpus(root)
    cv = worker.Surface(root, corpus=corpus).cv
    out = []
    for act in cv.history(act="expectation-recorded"):
        from mentis import artifacts
        offered = [w["ref"] for w in artifacts.available(
            corpus, cv, {"expectation": act["id"], "delivered": []})]
        out.append({"request": act["id"],
                    "offer": dispatch._offer(corpus, offered) if offered else "",
                    "replying": threads.reply_target_block(cv, act["id"]),
                    "posts": dispatch.posts_lines(dispatch.referenced_posts(cv, act["id"]))})
    print(json.dumps(out))
    corpus.close()


def words(root):
    """`resume_dispatch`'s words for every resumption recorded in the Brain."""
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    cv = surface.cv
    from mentis.web import dispatch
    out = []
    for act in cv.history(act="work-resumed"):
        if "resumes" in (act["detail"] or {}):
            continue
        try:
            made = dispatch.resume_dispatch(cv, act["caused_by"], act["id"])
            got = made["work"]
        except Exception as exc:                                  # noqa: BLE001
            got, why = None, f"{type(exc).__name__}: {exc}"
            out.append({"act": act["id"], "parent": act["caused_by"], "work": got, "why": why})
            continue
        out.append({"act": act["id"], "parent": act["caused_by"], "work": got,
                    "because": made["because"]})
    print(json.dumps(out))
    corpus.close()


if __name__ == "__main__":
    {"words": lambda: words(sys.argv[2]),
     "posts": lambda: posts(sys.argv[2]),
     "wording": lambda: wording(sys.argv[2]),
     "seed": lambda: seed(sys.argv[2]),
     "seed-raising": lambda: seed(sys.argv[2], raising=True),
     "wiring": lambda: wiring(sys.argv[2]),
     "wiring-unstartable": lambda: wiring(sys.argv[2], unstartable=True),
     "wiring-armed": lambda: wiring(sys.argv[2], armed=True),
     "wiring-answerable": lambda: wiring(sys.argv[2], answerable=True),
     "run": lambda: run(sys.argv[2], sys.argv[3])}[sys.argv[1]]()

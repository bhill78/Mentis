"""Python's side of `tests/turns.rs`: the agent door's Turn writers (`record_discovered_work`).

    python turns_side.py seed <brain dir> [disputed]  a Conversation of work; prints its ids
    python turns_side.py seed-managed <brain dir>     Fluid-routed requests; prints their ids
    python turns_side.py run <brain dir> <steps.json> one answer per step

`seed` builds, through Mentis's own writers, what the Turn writers read: an owner's request filed
under two Topics (one filing since ended), a request asked under follow-up permission, work
delegated under it and a finding picked up, the owner's later words on that line (a continuation
widening it, a follow-up attached that narrows another), a renamed Conversation and one in Trash.

`run` is `web._routes`' `/api/worker` write path: `opkeys.keyed` around `worker._operate`, a
refusal answered by `refusal.body`, an answer as `json.dumps(value, default=str)` reads back. Ids
and `seam._now` come from the step, so the Rust side writes the same rows.
"""

from __future__ import annotations

import json
import sys

from mentis import opkeys, refusal, worker
from mentis.api import open_corpus
from mentis.conversation import text
from mentis.spine import seam


def _pin(ids, at):
    from types import SimpleNamespace
    from mentis.conversation import timers
    timers.time = SimpleNamespace(time=lambda: at)
    ids = list(ids)
    seam._new_id = lambda prefix: ids.pop(0)        # noqa: E731
    seam._now = lambda: at                          # noqa: E731


def _pin_detached(surface, step):
    """`arm_detached`'s token, clock and server address, as the step gives them."""
    from types import SimpleNamespace
    from mentis.operational import detached
    detached.secrets = SimpleNamespace(token_urlsafe=lambda n: step.get("token"))
    detached.time = SimpleNamespace(time=lambda: step["at"])
    surface.answers_at = step.get("answers_at")


def _id(written):
    return written if isinstance(written, str) else written["entry"]


def seed(root, disputed=False, closing=False, fresh=False):
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    cv = surface.cv
    owner = cv.create_participant("@brian", about="the owner")
    coach = cv.create_participant("@Coach")
    builder = cv.create_participant("@Builder")
    c1 = cv.open_conversation("Work", attributed_to=owner)
    c2 = cv.open_conversation("Binned", attributed_to=owner)
    c3 = cv.open_conversation("Old name", attributed_to=owner)
    for p in (owner, coach, builder):
        cv.join(p, c1, attributed_to=owner)
        cv.join(p, c2, attributed_to=owner)
        cv.join(p, c3, attributed_to=owner)
    t_a = cv.open_topic(c1, "Caching", attributed_to=owner)
    t_b = cv.open_topic(c1, "Releases", attributed_to=owner)
    t_c = cv.open_topic(c1, "Unfiled later", attributed_to=owner)

    # The owner's plain request (asks before pursuing), filed under two Topics; a third ended.
    t1 = cv.say(c1, owner, [text("@Coach tidy the cache")])
    for t in (t_a, t_b, t_c):
        cv.assign_topic(t1, t, attributed_to=owner)
    cv.end_filing(t1, t_c, by=owner, because="not this")
    plain = cv.expect(t1, of=coach, kind="result", by=owner)

    # A request with permission one generation deep, a finding under it picked up by @Builder.
    t2 = cv.say(c1, owner, [text("@Coach release it")])
    deep = cv.expect(t2, of=coach, kind="result", by=owner, detail={"follow_up": {"depth": 1}})
    ft = cv.say(c1, coach, [text("found: the build is slow")])
    finding = cv.expect(ft, of=None, kind="result", by=coach, caused_by=deep)
    cv.record_act(actor=coach, act="work-discovered", conversation=c1, turn=ft,
                  caused_by=deep, about=[finding])
    cv.assign(finding, builder, by=coach, detail={"picked_up_under": deep})

    # Unrestricted from the start.
    t3 = cv.say(c1, owner, [text("@Coach anything goes")])
    free = cv.expect(t3, of=coach, kind="result", by=owner, detail={"follow_up": "unrestricted"})

    # Asked, then widened by the owner's continuation, then narrowed again by an attached
    # follow-up whose request says ask.
    t4 = cv.say(c1, owner, [text("@Coach a long job")])
    widened = cv.expect(t4, of=coach, kind="result", by=owner)
    t5 = cv.say(c1, owner, [text("@Coach go as far as you need")])
    cv.expect(t5, of=coach, kind="result", by=owner, caused_by=widened,
              detail={"follow_up": "unrestricted"})
    t6 = cv.say(c1, owner, [text("@Coach a second long job")])
    narrowed = cv.expect(t6, of=coach, kind="result", by=owner, detail={"follow_up": "unrestricted"})
    t7 = cv.say(c1, owner, [text("@Coach actually ask me first")])
    req = cv.expect(t7, of=coach, kind="result", by=owner, detail={"follow_up": "ask"})
    cv.record_act(actor=owner, act="follow-up-attached", conversation=c1, turn=t7,
                  caused_by=narrowed, detail={"request": req})
    # An agent's own words on its work are never read.
    t8 = cv.say(c1, coach, [text("I'll take it all")])
    selfish = cv.expect(t8, of=coach, kind="result", by=coach, caused_by=plain,
                        detail={"follow_up": "unrestricted"})

    # Work to answer (`respond`): each request with its run's `execution-started`, one run per
    # answer. Organising work granted `respond`; ordinary work the owner later widened, and
    # organising work the owner later narrowed, both on a continuation of theirs.
    runs = {}

    def answerable(key, words, ops=None, exe=None):
        t = cv.say(c1, owner, [text(words)])
        exp = cv.expect(t, of=coach, kind="result", by=owner)
        if ops is not None:
            cv.grant_authority(exp, ops, by=owner, source="explicit", because="asked")
        exe = exe or f"E-{key}"
        run = cv.record_act(actor=coach, act="execution-started", conversation=c1, turn=t,
                            execution=exe, runtime="claude", caused_by=exp)
        runs[key] = {"exp": exp, "run": run, "exe": exe, "turn": t}
        return exp

    for key in ("r1", "r2", "r3", "r4", "r5", "r6", "f1", "f2", "f3", "f4", "f5", "f6", "f7",
                "f8"):
        answerable(key, f"@Coach answer {key}", ops=["respond"])
    wide = answerable("wide", "@Coach ordinary work")
    tw = cv.say(c1, owner, [text("@Coach and you may answer it")])
    cont = cv.expect(tw, of=coach, kind="result", by=owner, caused_by=wide)
    cv.grant_authority(cont, ["respond"], by=owner, source="explicit", because="widened")
    narrow = answerable("narrow", "@Coach organised work", ops=["respond"])
    tn = cv.say(c1, owner, [text("@Coach no more organising")])
    cont = cv.expect(tn, of=coach, kind="result", by=owner, caused_by=narrow)
    cv.grant_authority(cont, [], by=owner, source="explicit", because="narrowed")
    # A decision form f7's run asked with no post yet: its answer post would carry it.
    cv.record_act(actor=coach, act="decision-form", conversation=c1,
                  execution=runs["f7"]["exe"], caused_by=runs["f7"]["exp"],
                  detail={"questions": []})

    # Elsewhere: a Conversation in Trash, and a renamed one (its version is no Conversation).
    tb = cv.say(c2, owner, [text("@Coach binned work")])
    binned = cv.expect(tb, of=coach, kind="result", by=owner)
    cv.change_conversation_state(c2, "trash", by=owner)
    tr = cv.say(c3, owner, [text("@Coach renamed work")])
    renamed_req = cv.expect(tr, of=coach, kind="result", by=owner)
    renamed = cv.rename_conversation(c3, "New name", by=owner)["version"]

    # The Brain's Contributions Conversation, opened once; a hand-started session's Participant.
    from mentis.operational.contribution import contributions_conversation
    contributions = (None if fresh else
                     contributions_conversation(cv, actor=owner, written_by=None))
    session = cv.create_participant("@cli-claude")

    # A hand-started session's own requests (`record_request` under `parent`): one asked with
    # permission two deep, one by another session's Participant, one the owner parked, one
    # parked and then retried by the owner, and one the owner recorded (no session's).
    other_session = cv.create_participant("@cli-codex")
    cv.record_act(actor=other_session, act="manual-session-started", execution="S-other")
    cv.record_act(actor=session, act="manual-session-started", execution="S-self")

    def session_request(by, words, detail=None):
        t = cv.say(c1, by, [text(words)])
        return cv.expect(t, of=by, kind="result", by=by,
                         detail={"manual_session": True, **(detail or {})})

    s_req = session_request(session, "tidy the logs", {"follow_up": {"depth": 2}})
    s_other = session_request(other_session, "and the other logs")
    s_parked = session_request(session, "parked work")
    cv.record_act(actor=owner, act="work-parked", conversation=c1, caused_by=s_parked,
                  because="  not now  ")
    s_retried = session_request(session, "retried work")
    cv.record_act(actor=owner, act="work-parked", conversation=c1, caused_by=s_retried)
    cv.record_act(actor=owner, act="work-retried", conversation=c1, caused_by=s_retried)
    s_under_parked = cv.expect(cv.say(c1, session, [text("under parked")]), of=session,
                               kind="result", by=session, caused_by=s_parked,
                               detail={"manual_session": True})
    persona = corpus.create_and_establish(
        kind="persona", body={"name": "Recorder", "about": "", "behaviour": "Record."},
        attributed_to=owner)
    draft = corpus.write(kind="persona", body={"name": "Draft", "about": "", "behaviour": "x"},
                         attributed_to=owner)
    draft = draft if isinstance(draft, str) else draft["entry"]
    workflow = corpus.create_and_establish(
        kind="workflow", body={"name": "Review", "about": "", "text": "Review it."}, attributed_to=owner)

    # A met claim held only for independent review.  `record_verdict pass` on `review_request`
    # must append the verdict and reconcile `reviewed_work` in the same keyed transaction.
    from mentis.operational import completion
    reviewer = cv.create_participant("@Reviewer", about="an independent reviewer")
    cv.join(reviewer, c1, attributed_to=owner)
    review_persona = cv.define_persona("Independent Reviewer", "Review the change.")
    review_workflow = corpus.create_and_establish(
        kind="workflow",
        body={"name": "Reviewed change", "about": "x", "text": "build, review",
              "activities": [
                  {"key": "implement", "what": "make the change",
                   "who": {"role": "a worker"}, "done_when": "committed"},
                  {"key": "review", "what": "review the change",
                   "who": {"persona": review_persona}, "done_when": "passed"}],
              "decisions": [], "done_when": "reviewed", "requires": []},
        attributed_to=owner)
    reviewed_turn = cv.say(c1, owner, [text("@Coach build the reviewed change")])
    reviewed_work = cv.expect(reviewed_turn, of=coach, kind="result", by=owner,
                              detail={"governed": [review_workflow]})
    reviewed_start = cv.record_act(actor=coach, act="execution-started", conversation=c1,
                                   execution="E-reviewed", runtime="claude",
                                   caused_by=reviewed_work)
    cv.record_act(actor=coach, act="result-returned", conversation=c1,
                  execution="E-reviewed", runtime="claude", caused_by=reviewed_start,
                  detail={"terminal": "reported_done"})
    reviewed_claim = completion.claim(
        cv, reviewed_work,
        {"result": "met", "summary": "implemented and tested", "evidence": ["commit abc"]},
        actor=coach, execution="E-reviewed", runtime="claude", via="reply",
        conversation=c1)
    assert completion.reconcile(cv, reviewed_work, reviewed_claim)["recorded"] == "pending"
    review_turn = cv.say(c1, coach, [text("Review the change")], addressed_to=[reviewer])
    review_request = cv.expect(
        review_turn, of=reviewer, kind="result", by=coach, caused_by=reviewed_work,
        detail={"returns_to": None, "repository": {"review_of": reviewed_work}})
    cv.record_act(actor=coach, act="work-delegated", conversation=c1, turn=review_turn,
                  caused_by=reviewed_work, about=[review_request],
                  detail={"participant": reviewer})
    review_start = cv.record_act(actor=reviewer, act="execution-started", conversation=c1,
                                 turn=review_turn, execution="E-review", runtime="claude",
                                 caused_by=review_request)
    cv.record_act(actor=reviewer, act="result-returned", conversation=c1,
                  execution="E-review", runtime="claude", caused_by=review_start,
                  detail={"terminal": "reported_done"})

    # Discovered work for `take_up`: findings under the session's requests and others', what the
    # owner said of them (dismissed, selected, offered and awaiting, kept deferred), one carried
    # already, one governed by the Workflow, and the owner's grant of a request to the session.
    def found(by, under, words, detail=None):
        t = cv.say(c1, by, [text(words)])
        f = cv.expect(t, of=None, kind="result", by=by, caused_by=under, detail=detail)
        cv.record_act(actor=by, act="work-discovered", conversation=c1, turn=t, caused_by=under,
                      about=[f])
        return f

    def resolved(finding, choice, *, withdraw=False):
        t = cv.say(c1, coach, [text(f"what of {finding}?")])
        decision = cv.expect(t, of=owner, kind="decision", by=coach,
                             detail={"reconsideration": {"findings": [finding]}})
        cv.record_act(actor=coach, act="reconsideration-offered", conversation=c1, turn=t,
                      caused_by=decision, about=[decision, finding],
                      detail={"decision_expectation": decision, "findings": [finding]})
        if withdraw:
            cv.record_act(actor=owner, act="expectation-met", conversation=c1, turn=t,
                          caused_by=decision, detail={"withdrawn": True})
        elif choice:
            cv.record_act(actor=owner, act="expectation-met", conversation=c1, turn=t,
                          caused_by=decision, detail={"selections": {finding: choice}})
        return decision

    t_free = found(session, s_req, "a finding it may pursue")
    t_ask = found(other_session, s_other, "a finding nobody may pursue")
    t_chosen = found(coach, plain, "a finding the owner chose")
    chose = resolved(t_chosen, "pursue")
    cv.record_act(actor=owner, act="work-pursued", conversation=c1, caused_by=t_chosen,
                  detail={"decision": chose})
    t_dismissed = found(session, s_req, "a finding the owner dismissed")
    cv.record_act(actor=owner, act="work-dismissed", conversation=c1, caused_by=t_dismissed)
    t_awaiting = found(session, s_req, "a finding put to the owner")
    resolved(t_awaiting, None)
    t_deferred = found(session, s_req, "a finding kept deferred")
    resolved(t_deferred, "defer")
    t_withdrawn = found(session, s_req, "a finding in a withdrawn decision")
    resolved(t_withdrawn, None, withdraw=True)
    t_pursued = found(session, s_req, "a finding chosen after a deferral")
    resolved(t_pursued, "defer")
    resolved(t_pursued, "pursue")
    t_carried = found(session, s_req, "a finding somebody carries")
    cv.assign(t_carried, builder, by=coach)
    t_parked = found(session, s_parked, "a finding under stopped work")
    t_elsewhere = found(coach, deep, "a finding of another line")
    t_governed = found(session, s_req, "a governed finding",
                       detail={"governed": [workflow, persona, "ent-ffffffffffff"]})
    t_deeper = found(session, t_free, "a finding under the first")
    # Blocks awaiting input (`request_input`): a shared set answered and marked ready, one each
    # set held by @Coach, a block with no set yet, and a wait the selfish request already holds.
    from mentis.conversation import responses
    block_post = cv.say(c1, coach, [text(
        "Fill in the cut-over window.\n\n```form version=1 name=cutover\n"
        "when: text \"When may it start?\" required\n```\n\n"
        "```form version=1 name=rollback\n"
        "how: text \"How is it rolled back?\" required\n```\n\n"
        "```form version=1 name=later\n"
        "why: text \"Why?\" required\n```")], addressed_to=[owner])
    cutover = responses.open_set(cv, block_post, block="cutover", by=coach)["set"]
    _block_post[:] = [block_post]
    each = responses.open_set(cv, block_post, block="rollback", mode="each", by=coach)["set"]
    responses.answer(cv, cutover, field="when", value="tonight", by=owner)
    responses.mark_ready(cv, cutover, by=owner)
    cv.expect(block_post, of=owner, kind="input", by=coach, caused_by=selfish,
              detail={"response_set": cutover, "block": "cutover", "part": 0, "ready_before": []})
    cv.record_act(actor=owner, act="session-coordination-granted", conversation=c1,
                  caused_by=plain, about=[plain, session], because="carry it",
                  detail={"participant": session, "request": plain,
                          "scope": "carry-and-coordinate"})
    job_turn = cv.say(c1, owner, [text("Run the commit-pinned mechanical check")])
    job_request = cv.expect(job_turn, of=coach, kind="result", by=owner,
                            because="mechanical verification")
    cv.grant_authority(job_request, ["submit_job"], by=owner, source="explicit",
                       because="the owner authorized remote mechanical execution")
    cv.record_act(actor=owner, act="session-coordination-granted", conversation=c1,
                  caused_by=job_request, about=[job_request, session],
                  because="carry the authorized mechanical work",
                  detail={"participant": session, "request": job_request,
                          "scope": "carry-and-coordinate"})
    # Work a hand-started session closes (`record_outcome`): a request of its own with nothing
    # under it, a child of one (its trunk unfinished), one claimed not-met before, one whose
    # Workflow its carrier changed, one handed more work after a met claim, one to be closed
    # naming the standing Workflow, and a challenge to that Workflow, withdrawn (an open one to
    # the Persona only in the `disputed` seed).
    s_close = session_request(session, "close me")
    s_child = cv.expect(cv.say(c1, session, [text("a child of the logs")]), of=session,
                        kind="result", by=session, caused_by=s_req,
                        detail={"manual_session": True})
    s_corrected = session_request(session, "tried before")
    cv.record_act(actor=session, act="outcome-claimed", conversation=c1, caused_by=s_corrected,
                  about=[s_corrected], because="first try failed",
                  detail={"result": "not-met", "summary": "first try failed", "evidence": []})
    s_changed = session_request(session, "its workflow changed")
    cv.assign(s_changed, session, by=session, because="  the work turned out\nbigger ",
              detail={"workflow_change": {"to": workflow}})
    s_after = session_request(session, "met, then more")
    cv.record_act(actor=session, act="outcome-claimed", conversation=c1, caused_by=s_after,
                  about=[s_after], detail={"result": "met", "summary": "met once",
                                           "evidence": []})
    more = cv.expect(cv.say(c1, coach, [text("and more")]), of=coach, kind="result", by=coach,
                     caused_by=s_after)
    cv.assign(more, coach, by=coach)
    s_named = session_request(session, "names the workflow")
    t_owned = found(session, s_named, "a finding the owner chose for it")
    cv.record_act(actor=owner, act="work-pursued", conversation=c1, caused_by=t_owned,
                  detail={"decision": resolved(t_owned, "pursue")})
    cv.assign(t_owned, session, by=session)
    t_cw = cv.say(c1, owner, [text("@Coach coordinated work")])
    coord_req = cv.expect(t_cw, of=coach, kind="result", by=owner)
    cv.grant_authority(coord_req, ["coordinate"], by=owner, source="explicit", because="asked")
    cv.record_act(actor=coach, act="execution-started", conversation=c1, turn=t_cw,
                  execution="E-coord", runtime="claude", caused_by=coord_req)
    t_co = cv.say(c1, owner, [text("@Coach other coordinated work")])
    coord_other = cv.expect(t_co, of=coach, kind="result", by=owner)
    cv.grant_authority(coord_other, ["coordinate"], by=owner, source="explicit", because="asked")
    note = corpus.create_and_establish(kind="note", body={"text": "doubt"}, attributed_to=owner)
    doubt = _id(corpus.write(body={"reason": "doubt"}, attributed_to=owner,
                             link={"from": note, "to": workflow, "relation": "disputes"}))
    corpus.write(body={"reason": "taken back", "dispute": doubt}, attributed_to=owner,
                 link={"from": note, "to": workflow, "relation": "withdraws"})
    if disputed:
        corpus.write(body={"reason": "still in doubt"}, attributed_to=owner,
                     link={"from": note, "to": persona, "relation": "disputes"})
    # `arm_detached`: promise posts by @Coach, within and outside the work each request carries.
    def post(words, replies_to=None, conversation=c1):
        return cv.say(conversation, coach, [text(words)], replies_to=replies_to)

    promise = post("I will report when the deploy ends", runs["r1"]["turn"])
    answered = post("I have answered, and a watcher goes on")
    cv.record_act(actor=coach, act="turn-said", conversation=c1, turn=answered,
                  execution="E-r3", caused_by=runs["r3"]["exp"],
                  detail={"answers_request": runs["r3"]["exp"]})
    ct = cv.say(c1, coach, [text("@Builder a piece of r2")])
    child = cv.expect(ct, of=builder, kind="result", by=coach, caused_by=runs["r2"]["exp"])
    cv.record_act(actor=coach, act="work-delegated", conversation=c1, turn=ct,
                  caused_by=runs["r2"]["exp"], about=[child],
                  detail={"participant": builder})
    delegated = post("watching the piece I handed out", ct)
    nt = cv.say(c1, owner, [text("@Coach continue the cache work")])
    named_req = cv.expect(nt, of=coach, kind="result", by=owner, detail={"routing": {
        "requirements": {"relation": {"value": "continues", "ref": [plain, "opr-x", 3],
                                      "detected": {"ref": [promise]}}}}})
    named_post = post("a watcher from the work this continues", t1)
    stray = post("a post of no particular work")
    follow_reply = post("about what you asked me", t7)
    mt = cv.say(c1, owner, [text("@Coach already done")])
    met_req = cv.expect(mt, of=coach, kind="result", by=owner)
    cv.record_act(actor=coach, act="expectation-met", conversation=c1, turn=mt,
                  caused_by=met_req)
    met_post = post("a watcher too late", mt)
    elsewhere = post("a promise in another room", conversation=c3)
    placed = answerable("p1", "@Coach answer where asked", ops=["respond"])
    placed_inside = post("a note in the thread", runs["p1"]["turn"])
    answerable("p2", "@Coach record how it went", ops=["propose_material"])
    answerable("p3", "@Coach ask and then answer", ops=["respond"])
    answerable("p4", "@Coach ask more than once", ops=["respond"])
    for key in ("w1", "w2", "w3", "w4"):
        answerable(key, f"@Coach waiting work {key}")
    rt = cv.say(c1, coach, [text("a piece of the fourth")])
    raised = cv.expect(rt, of=builder, kind="result", by=coach, caused_by=runs["w4"]["exp"])
    dt = cv.say(c1, coach, [text("which one?")])
    asked_decision = cv.expect(dt, of=owner, kind="decision", by=coach)
    p2_inside = post("what was tried", runs["p2"]["turn"])
    # `delegate`: a Workflow whose step gives the child a Persona and a Discipline, delivered to
    # the run that hands work on; a second step that names neither.
    care = corpus.create_and_establish(
        kind="discipline", body={"name": "Commit small", "about": "building",
                                 "text": "Commit in small steps."}, attributed_to=owner)
    maker = cv.define_persona("Builder", "Build the change.")
    build_workflow = corpus.create_and_establish(
        kind="workflow",
        body={"name": "Built change", "about": "x", "text": "build it, check it",
              "activities": [
                  {"key": "build", "what": "make the change", "who": {"persona": maker},
                   "disciplines": [care], "done_when": "committed", "default_tier": "economy"},
                  {"key": "check", "what": "check it", "who": {"role": "a worker"},
                   "done_when": "checked"}],
              "decisions": [], "done_when": "built", "requires": []},
        attributed_to=owner)
    answerable("dg", "@Coach build the change with help",
               ops=["submit_job", "initiate_release"])
    # Work that may coordinate, open Conversations and release: what it delegates inherits only
    # the release.
    answerable("dgm", "@Coach organise and release it",
               ops=["coordinate", "open_conversation", "initiate_release"])
    # A request that declares the directory its work is done in, with its run.
    drt = cv.say(c1, owner, [text("@Coach build it in the repository")])
    declares = cv.expect(drt, of=coach, kind="result", by=owner,
                         detail={"repository": {"path": "/srv/work/declared"}})
    cv.record_act(actor=coach, act="execution-started", conversation=c1, turn=drt,
                  execution="E-declares", runtime="claude", caused_by=declares)
    # Work to be reviewed: two pieces handed back, one of them returned incomplete (uncommitted
    # changes, an unverified checkout and a background task), in a declared directory.
    answerable("rv", "@Coach build it and have it reviewed")
    def piece(words, detail, end_detail):
        t = cv.say(c1, coach, [text(words)])
        e = cv.expect(t, of=builder, kind="result", by=coach, caused_by=runs["rv"]["exp"],
                      detail={"returns_to": coach, **detail})
        r = cv.record_act(actor=builder, act="execution-started", conversation=c1, turn=t,
                          execution=f"E-{e}", runtime="claude", caused_by=e)
        cv.record_act(actor=builder, act="result-returned", conversation=c1,
                      execution=f"E-{e}", runtime="claude", caused_by=r, detail=end_detail)
        return e
    rv_done = piece("@Builder the clean piece", {"repository": {"path": "/srv/work/piece"}},
                    {"terminal": "reported_done"})
    rv_dirty = piece("@Builder the unfinished piece", {"activity": "ent-ffffffffffff#build"},
                     {"terminal": "reported_done", "returned_incomplete": True,
                      "incomplete": {
                          "uncommitted": [{"root": "/srv/work/a", "dirty": ["x.rs"]},
                                          {"root": "/srv/work/b", "dirty": ["y", "z"],
                                           "truncated": True}],
                          "unverified": [{"root": "/srv/work/c", "why": "git timed out"},
                                         {"why": "no checkout"}],
                          "background": [{"title": "the long test"},
                                         {"backgroundTaskId": "bg-7"}]}})
    # Work whose first attempt at a step the owner rejected: handing that step on again is a
    # revision of failed work, reassessed from its evidence.
    answerable("ra", "@Coach get the check right")
    rat = cv.say(c1, coach, [text("@Builder check it")])
    ra_first = cv.expect(rat, of=builder, kind="result", by=coach, caused_by=runs["ra"]["exp"],
                         detail={"returns_to": coach, "activity": f"{build_workflow}#check",
                                 "routing": {"difficulty": "routine", "required_tier": "coding",
                                             "tier_sources": ["difficulty"]}})
    cv.record_act(actor=coach, act="work-delegated", conversation=c1, turn=rat,
                  caused_by=runs["ra"]["exp"], about=[ra_first],
                  detail={"participant": builder, "activity": f"{build_workflow}#check"})
    ra_run = cv.record_act(actor=builder, act="execution-started", conversation=c1, turn=rat,
                           execution="E-ra-first", runtime="claude", caused_by=ra_first,
                           detail={"effective_model": "opus", "effective_effort": "high"})
    cv.record_act(actor=builder, act="result-returned", conversation=c1,
                  execution="E-ra-first", runtime="claude", caused_by=ra_run,
                  detail={"terminal": "reported_done"})
    cv.record_act(actor=owner, act="result-verdict", conversation=c1, caused_by=ra_first,
                  about=[ra_first], detail={"verdict": "rejected"})
    # A request asked with files: an image, a document, and one whose bytes have since gone.
    import os
    from mentis import artifacts as _artifacts
    from mentis.spine import held as _held
    made = []
    with corpus.atomic():
        parts = [text("@Coach build it from these")]
        for data, name, media in ((b"\x89PNG\r\n\x1a\nshot", "shot.png", "image/png"),
                                  (b"# notes\n", "notes.md", "text/markdown"),
                                  (b"lost bytes", "lost.txt", "text/plain")):
            digest, _ = _held.put(root, data)
            adm = _artifacts.admit_generated(
                corpus, digest, len(data), source=f"submission:{owner}", door="human-ingress",
                name=name, media_type=media, actor=owner)
            view = _artifacts.treatment(data, media)["view"]
            parts.append({"type": "image" if view == "image" else "file", "ref": adm,
                          "alt": name})
            made.append((adm, digest, len(data), name))
        dat = cv.say(c1, owner, parts)
        for adm, digest, size, name in made:
            _artifacts.record_generated(
                corpus, cv, adm, act=_artifacts.SUBMITTED, actor=owner, conversation=c1,
                turn=dat, because="attached by its author to this Turn",
                detail={"digest": digest, "size": size, "claimed_name": name})
    with_files = cv.expect(dat, of=coach, kind="result", by=owner)
    cv.record_act(actor=coach, act="execution-started", conversation=c1, turn=dat,
                  execution="E-files", runtime="claude", caused_by=with_files)
    os.remove(_held.path(root, made[2][1]))
    # Requests intake could not assign when they were asked (nobody was designated then), and
    # the designation made since: one to resume, one somebody replied to meanwhile, one already
    # carried, one claimed met, one whose owner declined coordination.
    def unassigned(words, detail=None):
        t = cv.say(c1, owner, [text(words)])
        e = cv.expect(t, of=None, kind="result", by=owner,
                      detail={"requires": ["call_mentis_tools"], **(detail or {})})
        u = cv.record_act(actor=owner, act="assignment-unresolved", conversation=c1, turn=t,
                          caused_by=e, because="no Participant is designated to carry requests "
                                               "addressed to nobody in this Brain",
                          detail={"reason": "none in force", "candidates": []})
        return e, t, u
    in_open, in_open_turn, in_open_act = unassigned("please look at the logs")
    in_replied, in_replied_turn, _ = unassigned("and the metrics")
    cv.say(c1, coach, [text("on it")], replies_to=in_replied_turn)
    in_carried, _, _ = unassigned("and the alerts")
    cv.assign(in_carried, builder, by=owner)
    in_met, in_met_turn, _ = unassigned("and the dashboards")
    cv.record_act(actor=owner, act="expectation-met", conversation=c1, turn=in_met_turn,
                  caused_by=in_met)
    in_plain, _, _ = unassigned("no coordinating, please", {"coordinate": False})
    # One a hand-started session resumes, under a request it recorded.
    in_session, _, _ = unassigned("a session picks this one up")
    # Left for `"all"`, which no step names alone.
    unassigned("sweep this one up")
    unassigned("and this one", {"coordinate": False})
    intake_persona = cv.define_persona("Intake", "Carry what is addressed to nobody.")
    designation = cv.designate_intake_carrier(coach, intake_persona, attributed_to=owner)
    # Work whose run began before the owner handed it a follow-up: the run is shown it, once,
    # when it goes to hand work on.
    answerable("sf", "@Coach a long build with a late word")
    sf_req = cv.expect(cv.say(c1, owner, [text("@Coach actually stop after the first step")]),
                       of=coach, kind="result", by=owner)
    sf_attached = cv.attach_follow_up(sf_req, runs["sf"]["exp"], by=coach)["attached"]
    # Runs that claim an outcome with their answer (`completion`): plain work, work with a late
    # follow-up of the owner's, and work a review step governs.
    for key in ("cm1", "cm2", "cm3", "cm4", "cm5", "cm6", "cm7", "cm8", "cm9", "cm10", "cm11",
                "cm12", "cm13", "cm14", "cm14b", "cmd", "cmi"):
        answerable(key, f"@Coach claim {key}", ops=["respond"])
    answerable("cmf", "@Coach claim it, with a late word", ops=["respond"])
    cmf_req = cv.expect(cv.say(c1, owner, [text("@Coach and keep the old flag")]),
                        of=coach, kind="result", by=owner)
    cv.attach_follow_up(cmf_req, runs["cmf"]["exp"], by=coach)
    # Work with pieces out, claimed by its run: one piece it waits on still running, one back
    # that resumes it, and one handed on with no return that is still running.
    def pieces_out(key):
        work = answerable(key, f"@Coach claim {key} with pieces out", ops=["respond"])
        pieces_under(work, key)
        return work

    def pieces_under(work, key):
        for n, (detail, ended, handed) in enumerate((
                ({"returns_to": coach}, False, {"return_expected": True}),
                ({"returns_to": coach, "resume_on_return": True}, True, {"return_expected": True}),
                ({"returns_to": None}, False, {}))):
            t = cv.say(c1, coach, [text(f"@Builder piece {n} of {key}")], addressed_to=[builder])
            child = cv.expect(t, of=builder, kind="result", by=coach, caused_by=work,
                              detail=detail)
            cv.record_act(actor=coach, act="work-delegated", conversation=c1, turn=t,
                          caused_by=work, about=[child],
                          detail={"participant": builder, **handed})
            run = cv.record_act(actor=builder, act="execution-started", conversation=c1, turn=t,
                                execution=f"E-{key}-{n}", runtime="claude", caused_by=child)
            if ended:
                cv.record_act(actor=builder, act="result-returned", conversation=c1,
                              execution=f"E-{key}-{n}", runtime="claude", caused_by=run,
                              detail={"terminal": "reported_done"})
    pieces_out("cmw")
    pieces_out("cmp")
    # CLAIMS OF MET WHOSE RUNS HAVE ENDED, as the run's end reconciles them (`completion._rules`):
    # each is read by Python and by the native run end, and the two must say the same, in order.
    rule_claims = {}
    denied = {"terminal": "reported_done", "runtime_evidence": {"denied": [
        {"action": "shell", "command": "rm  -rf\n/tmp/x"}, {"action": "write"},
        {"action": "shell", "command": "rm  -rf\n/tmp/x"}, {"command": "nameless"}, "odd"]}}

    def ended_claim(key, end="result-returned", detail=None, because=None, before=None,
                    after=None, exp=None):
        exp = exp or answerable(key, f"@Coach finish {key}", ops=["respond"])
        if before:
            before(exp)
        claim = completion.claim(cv, exp, {"result": "met", "summary": f"did {key}"},
                                 actor=coach, execution=f"E-{key}", runtime="claude",
                                 via="respond", conversation=c1)
        cv.record_act(actor=coach, act=end, conversation=c1, execution=f"E-{key}",
                      runtime="claude", caused_by=runs[key]["run"], because=because,
                      detail=detail or {"terminal": "reported_done"})
        if after:
            after(exp)
        rule_claims[key] = {"exp": exp, "claim": claim}

    def late_review(exp):
        t = cv.say(c1, coach, [text("@Reviewer review what was claimed")], addressed_to=[reviewer])
        child = cv.expect(t, of=reviewer, kind="result", by=coach, caused_by=exp,
                          detail={"returns_to": coach, "repository": {"review_of": exp}})
        cv.record_act(actor=coach, act="work-delegated", conversation=c1, turn=t, caused_by=exp,
                      about=[child], detail={"participant": reviewer, "return_expected": True})
        run = cv.record_act(actor=reviewer, act="execution-started", conversation=c1, turn=t,
                            execution="E-late-review", runtime="claude", caused_by=child)
        cv.record_act(actor=reviewer, act="result-returned", conversation=c1,
                      execution="E-late-review", runtime="claude", caused_by=run,
                      detail={"terminal": "reported_done"})

    def late_word(exp):
        req = cv.expect(cv.say(c1, owner, [text("@Coach one more thing")]),
                        of=coach, kind="result", by=owner)
        cv.attach_follow_up(req, exp, by=coach)

    def asks(exp):
        cv.expect(cv.say(c1, coach, [text("Which way?")], addressed_to=[owner]),
                  of=owner, kind="decision", by=coach, caused_by=exp)

    ended_claim("rc_plain")
    ended_claim("rc_failed", end="delivery-failed", because="the runtime crashed")
    ended_claim("rc_cancel", end="delivery-failed", because="terminal 'cancelled' by the owner")
    ended_claim("rc_denied_failed", end="delivery-failed", detail=denied, because="refused")
    ended_claim("rc_denied", detail=denied)
    ended_claim("rc_later", after=lambda exp: cv.record_act(
        actor=coach, act="execution-started", conversation=c1, turn=runs["rc_later"]["turn"],
        execution="E-rc_later-again", runtime="claude", caused_by=exp))
    ended_claim("rc_pieces", before=lambda exp: pieces_under(exp, "rc_pieces"), after=late_review)
    ended_claim("rc_word", after=late_word)
    ended_claim("rc_asks", before=asks)
    rcg_turn = cv.say(c1, owner, [text("@Coach finish the governed change")])
    rcg = cv.expect(rcg_turn, of=coach, kind="result", by=owner,
                    detail={"governed": [review_workflow]})
    runs["rc_gov"] = {"exp": rcg, "exe": "E-rc_gov", "turn": rcg_turn,
                      "run": cv.record_act(actor=coach, act="execution-started", conversation=c1,
                                           turn=rcg_turn, execution="E-rc_gov", runtime="claude",
                                           caused_by=rcg)}
    ended_claim("rc_gov", detail=denied, exp=rcg)
    cmg_turn = cv.say(c1, owner, [text("@Coach build the governed change")])
    cmg = cv.expect(cmg_turn, of=coach, kind="result", by=owner,
                    detail={"governed": [review_workflow]})
    cv.grant_authority(cmg, ["respond"], by=owner, source="explicit", because="asked")
    runs["cmg"] = {"exp": cmg, "exe": "E-cmg", "turn": cmg_turn,
                   "run": cv.record_act(actor=coach, act="execution-started", conversation=c1,
                                        turn=cmg_turn, execution="E-cmg", runtime="claude",
                                        caused_by=cmg)}
    from mentis import session_identity
    cli_agent = _id(corpus.write(
        kind="participant", body={"alias": "@cli-real",
                                  "about": session_identity.ABOUT + " (claude on this host)"},
        attributed_to=owner, written_by=session_identity.WRITTEN_BY))
    manual = cv.create_participant("@ManualSession")
    # `attach_follow_up` to work whose run ended with a piece still out (the owner's word resumes
    # it), and to work whose run is still going (handed over when it ends).
    fu_work = answerable("fuw", "@Coach long work with a piece out")
    cv.record_act(actor=coach, act="result-returned", conversation=c1, execution="E-fuw",
                  runtime="claude", caused_by=runs["fuw"]["run"],
                  detail={"terminal": "reported_done"})
    fut = cv.say(c1, coach, [text("@Builder a piece of the long work")])
    fu_child = cv.expect(fut, of=builder, kind="result", by=coach, caused_by=fu_work,
                         detail={"returns_to": coach})
    cv.record_act(actor=builder, act="execution-started", conversation=c1, turn=fut,
                  execution="E-fuw-child", runtime="claude", caused_by=fu_child)
    # A piece of it handed back already, and a request the owner withdrew: what `await_work`
    # refuses a wait on, with work that stopped (`reviewed_work`).
    fdt = cv.say(c1, coach, [text("@Builder a finished piece")])
    fu_done = cv.expect(fdt, of=builder, kind="result", by=coach, caused_by=fu_work,
                        detail={"returns_to": coach})
    fd_run = cv.record_act(actor=builder, act="execution-started", conversation=c1, turn=fdt,
                           execution="E-fuw-done", runtime="claude", caused_by=fu_done)
    cv.record_act(actor=builder, act="result-returned", conversation=c1,
                  execution="E-fuw-done", runtime="claude", caused_by=fd_run,
                  detail={"terminal": "reported_done"})
    # Work whose one run ended with nothing out and nobody claiming it met: stopped.
    answerable("stw", "@Coach work that just stopped")
    cv.record_act(actor=coach, act="result-returned", conversation=c1, execution="E-stw",
                  runtime="claude", caused_by=runs["stw"]["run"],
                  detail={"terminal": "reported_done"})
    gt = cv.say(c1, owner, [text("@Coach never mind this one")])
    gone_req = cv.expect(gt, of=coach, kind="result", by=owner)
    cv.record_act(actor=owner, act="expectation-met", conversation=c1, turn=gt,
                  caused_by=gone_req, detail={"withdrawn": True})
    fu_req = cv.expect(cv.say(c1, owner, [text("@Coach and stop at the first failure")]),
                       of=coach, kind="result", by=owner)
    answerable("ful", "@Coach long work still running")
    fu_req2 = cv.expect(cv.say(c1, owner, [text("@Coach and also log it")]),
                        of=coach, kind="result", by=owner)
    arm = {"raised": raised, "asked_decision": asked_decision,
           "placed_inside": placed_inside, "p2_inside": p2_inside,
           "promise": promise, "answered": answered, "delegated": delegated,
           "named_req": named_req, "named_post": named_post, "stray": stray,
           "follow_reply": follow_reply, "met_req": met_req, "met_post": met_post,
           "elsewhere": elsewhere}
    # Replies that write a choice instead of asking it: the owner's own work, and (`pca`) work
    # another agent asked for, whose choice is not the owner's to make.
    for key in ("pc1", "pc2", "pc3", "pc4", "pc5", "pc6"):
        answerable(key, f"@Coach choose {key}", ops=["respond"])
    # Replies of several text parts and non-text part kinds (topic, conversation, acquired, file).
    for key in ("mp1", "mp2", "mp3", "mp4", "mp5", "mp6", "mp7", "mp8", "mp9", "mp10"):
        answerable(key, f"@Coach answer in parts {key}", ops=["respond"])
    # Anchored answers: an anchor on each request's own Turn; one request's Turn then deleted.
    from mentis.conversation import anchors as A, versions as V
    anchors = {}
    for key in ("an1", "an2", "an3", "an4", "an5", "an6", "an7", "an8", "an9"):
        answerable(key, f"@Coach answer a passage {key}", ops=["respond"])
        vid = V.lineage(corpus, runs[key]["turn"])["current"]["id"]
        anchors[key] = A.create_anchor(cv, {"version": vid, "type": "version",
                                            "op": f"anchor-{key}"}, by=owner)["anchor"]
    V.delete(cv, runs["an9"]["turn"], by=owner, because="withdrawn")
    # Replies carrying an object reference the record or its own shape refuses.
    for key in ("ob1", "ob2", "ob3", "ob4"):
        answerable(key, f"@Coach answer with an object {key}", ops=["respond"])
    # Replies carrying a held artifact, or citing a Turn.
    for key in ("ar1", "ar2", "ar3", "ar4", "ar5"):
        answerable(key, f"@Coach answer with what you made {key}", ops=["respond"])
    # Claims carrying keys Mentis does not read (kept apart under `extra`).
    for key in ("ex1", "ex2", "ex3", "ex4"):
        answerable(key, f"@Coach claim with more {key}", ops=["respond"])
    asker = cv.create_participant("@Asker")
    at = cv.say(c1, asker, [text("@Coach another agent asks")])
    agent_asked = cv.expect(at, of=coach, kind="result", by=asker)
    cv.grant_authority(agent_asked, ["respond"], by=asker, source="explicit", because="asked")
    agent_run = cv.record_act(actor=coach, act="execution-started", conversation=c1, turn=at,
                              execution="E-pca", runtime="claude", caused_by=agent_asked)
    runs["pca"] = {"exp": agent_asked, "run": agent_run, "exe": "E-pca", "turn": at}
    fills = _fills(cv, c1, c3, owner, coach, builder)
    # Requests a session closes whose claim the record holds or continues (`closing`): one with a
    # decision and an input open, one with work handed out and still running, one its Workflow
    # makes wait on a review.
    held = {}
    if closing:
        asked = session_request(session, "waits on an answer")
        cv.expect(cv.say(c1, session, [text("which way?")]), of=owner, kind="decision",
                  by=session, caused_by=asked)
        cv.expect(cv.say(c1, session, [text("what time?")]), of=owner, kind="input",
                  by=session, caused_by=asked)
        handed = session_request(session, "handed on")
        ht = cv.say(c1, session, [text("@Builder a piece of it")])
        piece = cv.expect(ht, of=builder, kind="result", by=session, caused_by=handed,
                          detail={"returns_to": session})
        cv.record_act(actor=session, act="work-delegated", conversation=c1, turn=ht,
                      caused_by=handed, about=[piece],
                      detail={"participant": builder, "return_expected": True,
                              "resume_on_return": True})
        cv.record_act(actor=builder, act="execution-started", conversation=c1, turn=ht,
                      execution="E-piece", runtime="claude", caused_by=piece)
        held = {"asked": asked, "handed": handed, "piece": piece,
                "reviewed": session_request(session, "needs a review",
                                            {"governed": [review_workflow]}),
                "shown": session_request(session, "to be shown"),
                "other_shown": session_request(session, "another to be shown"),
                "plain_one": session_request(session, "nothing holds it"),
                "tried": session_request(session, "tried and tried")}
        # Governed by the reviewed Workflow, but each itself review work in a way only Python's
        # `is_review_work` reads (`rr_*`), or not (`rr_build`, `rr_last`): asked in parts that
        # read as a review once joined by spaces; a `review_of` that isn't an id; and a piece
        # whose delegations named a reviewing Persona first and a recording one last.
        gov = {"governed": [review_workflow]}
        held["rr_build"] = session_request(session, "build the change", gov)
        parts_turn = cv.say(c1, session, [text("please"), text("review the change")])
        held["rr_parts"] = cv.expect(parts_turn, of=session, kind="result", by=session,
                                     detail={"manual_session": True, **gov})
        held["rr_review_of"] = session_request(session, "build it again",
                                               {**gov, "repository": {"review_of": 7}})
        rr_parent = session_request(session, "the work the piece is of")
        rr_turn = cv.say(c1, session, [text("a piece of the work")])
        held["rr_last"] = cv.expect(rr_turn, of=session, kind="result", by=session,
                                    caused_by=rr_parent,
                                    detail={"manual_session": True, **gov})
        for named in (review_persona, persona):
            cv.record_act(actor=session, act="work-delegated", conversation=c1, turn=rr_turn,
                          caused_by=rr_parent, about=[held["rr_last"]],
                          detail={"participant": session, "persona": named})
    corpus.close()
    print(json.dumps({
        "fills": fills, "held": held,
        "arm": arm, "fu_req": fu_req, "fu_req2": fu_req2, "fu_child": fu_child,
        "fu_done": fu_done, "gone_req": gone_req, "care": care, "maker": maker,
        "build_workflow": build_workflow, "cli_agent": cli_agent, "manual": manual, "declares": declares, "rv_done": rv_done, "rv_dirty": rv_dirty, "ra_first": ra_first, "with_files": with_files, "in_open": in_open, "in_replied": in_replied,
        "in_carried": in_carried, "in_met": in_met, "in_plain": in_plain, "in_session": in_session,
        "in_open_act": in_open_act, "designation": designation, "sf_attached": sf_attached, "t_a": t_a, "t_b": t_b, "rule_claims": rule_claims,
        "files": [m[0] for m in made], "file_digests": [m[1] for m in made],
        "owner": owner, "coach": coach, "builder": builder, "c1": c1, "c2": c2, "c3": c3,
        "plain": plain, "deep": deep, "finding": finding, "free": free, "widened": widened,
        "narrowed": narrowed, "selfish": selfish, "binned": binned,
        "renamed_req": renamed_req, "renamed": renamed, "runs": runs, "anchors": anchors,
        "contributions": contributions, "session": session, "other_session": other_session,
        "s_req": s_req, "s_other": s_other, "s_parked": s_parked, "s_retried": s_retried,
        "job_request": job_request,
        "s_under_parked": s_under_parked, "persona": persona, "draft": draft,
        "workflow": workflow, "t_free": t_free, "t_ask": t_ask, "t_chosen": t_chosen,
        "t_dismissed": t_dismissed, "t_awaiting": t_awaiting, "t_deferred": t_deferred,
        "t_withdrawn": t_withdrawn, "t_pursued": t_pursued, "t_carried": t_carried,
        "t_parked": t_parked, "t_elsewhere": t_elsewhere, "t_governed": t_governed,
        "t_deeper": t_deeper, "block_post": block_post, "cutover": cutover, "each": each,
        "s_close": s_close, "s_child": s_child, "s_corrected": s_corrected,
        "s_changed": s_changed, "s_after": s_after, "s_named": s_named, "doubt": doubt,
        "reviewer": reviewer, "review_persona": review_persona,
        "reviewed_work": reviewed_work,
        "review_workflow": review_workflow, "coord_req": coord_req,
        "coord_other": coord_other,
        "review_request": review_request, "reviewed_claim": reviewed_claim},
        default=str))


#: The post of blocks addressed to the owner the seed makes, for the fills' own words.
_block_post: list = []

#: The fills' block: a text field that is required, a number with bounds, a checkbox; and a
#: block with errors, which nothing can be filled in.
PLAN = ("Plan it.\n\n```form version=1 name=plan\n"
        "when: text \"When?\" required\n"
        "count: number \"How many?\" min=1 max=5\n"
        "ok: checkbox \"OK?\"\n```\n\n"
        "```form version=1 name=broken\n"
        "kind: choice \"Which?\" options=a,b\n```")


def _fills(cv, c1, c2, owner, coach, builder):
    """What `answer` and `timer` read: a block not addressed to the owner with a shared set
    @Builder answered, @Builder's own set on it; the same block on a post since edited, on one
    since deleted, and in a Conversation the runs were not dispatched into; and the owner's timer
    on a post about c1, run twice (the second still going, seed-pinned clock)."""
    from mentis.conversation import responses, timers, versions
    T0 = 1_795_000_100.5
    plan = cv.say(c1, coach, [text(PLAN)])
    plan_set = responses.open_set(cv, plan, block="plan", by=coach)["set"]
    first = responses.answer(cv, plan_set, field="when", value="monday", by=builder)["answer"]
    builder_own = responses.open_set(cv, plan, block="plan", mode="each", by=builder)["set"]
    edited = cv.say(c1, coach, [text(PLAN)])
    versions.edit(cv, edited, by=coach, text=PLAN.replace("When?", "When, exactly?"))
    gone = cv.say(c1, coach, [text(PLAN)])
    gone_set = responses.open_set(cv, gone, block="plan", by=coach)["set"]
    versions.delete(cv, gone, by=coach, because="not needed")
    away = cv.say(c2, coach, [text(PLAN)])
    timer = cv.say(c1, owner, [text(
        f'```timer version=1 name=focus title="Deep work" box=25m break=5m about={c1}\n```')])
    first_start = timers.mark(cv, timer, "focus", action="start", by=owner,
                              now=T0 - 7200)["mark"]
    first_stop = timers.mark(cv, timer, "focus", action="stop", by=owner,
                             now=T0 - 3600)["mark"]
    timers.mark(cv, timer, "focus", action="start", by=owner, now=T0 - 1500)
    bare_timer = cv.say(c1, coach, [text('```timer version=1 name=idle\n```')])
    # The owner's direction (R1): a request of @Coach naming the timer exactly, its run started;
    # and one naming it only by a bare word.
    said = cv.say(c1, owner, [text(f"@Coach please run {timer}#focus while you work")])
    directed = cv.expect(said, of=coach, kind="result", by=owner)
    cv.record_act(actor=coach, act="execution-started", conversation=c1, turn=said,
                  execution="E-tm", runtime="claude", caused_by=directed)
    bare = cv.say(c1, owner, [text("@Coach please start the focus timer")])
    undirected = cv.expect(bare, of=coach, kind="result", by=owner)
    # Own words to quote (P2b): the owner's on the block in a post addressed to them, with a
    # skin-toned emoji whose modifier a passage may not split; @Builder's on the plan.
    cutover = next(x["id"] for x in responses.sets_on(cv, _block_post[0])
                   if x["body"].get("block") == "cutover" and x["body"].get("mode") == "shared")
    owner_words = responses.write_words(
        cv, cutover, text="after 22:00 tonight \U0001F44D\U0001F3FD fine", by=owner)["words"]
    builder_words = responses.write_words(
        cv, plan_set, text="three of us, on Friday", by=builder)["words"]
    return {"plan": plan, "plan_set": plan_set, "first": first, "builder_own": builder_own,
            "edited": edited, "gone": gone, "gone_set": gone_set, "away": away,
            "timer": timer, "bare_timer": bare_timer, "first_start": first_start,
            "first_stop": first_stop, "directed": directed, "undirected": undirected,
            "owner_words": owner_words, "builder_words": builder_words}


MAGNET = "mag-a1c7e2f09b3d4e68"


def route_managed(cv, corpus, owner, turn, parts, conversation, *, references=(),
                  perspective=None, change=None, after=None, context=True, writer=None,
                  magnet=MAGNET):
    """Fluid's routing of a request into a Magnet's Conversation, as `message_context.accepted`
    reads it: a frozen context that holds, unless `change` or `after` alters it."""
    from mentis.fluid import message_context as MC
    from mentis.fluid.inspect import brain_key
    writer = writer or owner
    digest = MC.digest({})
    words = "".join(p.get("text") or "" for p in parts)
    selected = {"version": 1, "mode": "ordinary", "configuration_digest": digest,
                "perspective": perspective, "references": list(references)}
    value = {"managed_context_version": 1, "policy": MC.POLICY,
             "policy_version": MC.POLICY, "brain": brain_key(corpus),
             "brain_instance": brain_key(corpus), "magnet": magnet,
             "configuration_digest": digest, "configuration": {},
             "definition_digest": digest, "definition_revision": digest,
             "conversation": conversation, "selector": selected,
             "selections": json.loads(json.dumps(selected)), "author": owner,
             "authored_parts_digest": MC.digest(parts),
             "text_digest": MC.text_digest(words), "turn": turn, "authored_version": turn,
             "writer": writer, "op": "op-1", "observed_writer": writer, "operation": "op-1"}
    if change:
        change(value)
    value["asking"] = {"turn": turn, "revision": turn,
                       "parts_digest": value["authored_parts_digest"],
                       "text_digest": value["text_digest"]}
    value["context_digest"] = MC.digest(value)
    if after:
        after(value)
    detail = {"own": ["magnet", magnet]}
    if context:
        detail.update({"managed_context_version": 1, "managed_context": value})
    cv.record_act(actor=owner, act=MC.ROUTED, conversation=conversation, turn=turn,
                  detail=detail)


def seed_managed(root, unedited=False, raising_intake=False):
    """Requests Fluid routed into a Magnet's Conversation, as `message_context.accepted` reads
    them: intake left each unassigned, and its frozen context holds, or fails one of the checks.
    The Brain's identity is of the folder served, so both sides answer on this one."""
    import os
    from mentis import artifacts
    from mentis.conversation import versions
    from mentis.fluid import message_context as MC
    from mentis.fluid.inspect import brain_key
    from mentis.spine import held
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    cv = surface.cv
    owner = cv.create_participant("@brian", about="the owner")
    coach = cv.create_participant("@Coach")
    builder = cv.create_participant("@Builder")
    c1, m1, m2 = (cv.open_conversation(name, attributed_to=owner)
                  for name in ("Work", "Magnet", "Magnet follow-up"))
    for conversation in (c1, m1, m2):
        for p in (owner, coach, builder):
            cv.join(p, conversation, attributed_to=owner)
    digest = MC.digest({})

    def hold(conversation, words, name="note.txt"):
        """Bytes the owner attached to a Turn of this Conversation: (admission, digest)."""
        data = words.encode()
        with corpus.atomic():
            digest_, _ = held.put(root, data)
            adm = artifacts.admit_generated(
                corpus, digest_, len(data), source=f"submission:{owner}", door="human-ingress",
                name=name, media_type="text/plain", actor=owner)
            turn = cv.say(conversation, owner,
                          [text(words), {"type": "file", "ref": adm, "alt": name}])
            artifacts.record_generated(
                corpus, cv, adm, act=artifacts.SUBMITTED, actor=owner,
                conversation=conversation, turn=turn,
                because="attached by its author to this Turn",
                detail={"digest": digest_, "size": len(data), "claimed_name": name})
        return adm, digest_

    def routed(turn, parts, conversation, **kw):
        route_managed(cv, corpus, owner, turn, parts, conversation, **kw)

    out = {"owner": owner, "coach": coach, "builder": builder, "c1": c1, "m1": m1, "m2": m2}

    def unassigned(key, words, *, parts=None, written_by=owner, **kw):
        parts = parts or [text(words)]
        turn = cv.say(m1, owner, parts, written_by=written_by)
        exp = cv.expect(turn, of=None, kind="result", by=owner,
                        detail={"requires": ["call_mentis_tools"]})
        cv.record_act(actor=owner, act="assignment-unresolved", conversation=m1, turn=turn,
                      caused_by=exp, because="no Participant is designated",
                      detail={"reason": "none in force", "candidates": []})
        routed(turn, parts, m1, **kw)
        out[key] = exp
        return turn

    # Routed before managed routing was switched on, with no context: historic.
    legacy = unassigned("legacy", "an old request", context=False)
    # Historic means strictly before the fence (`accepted`: routed and recorded `at <` it). A
    # coarse clock (Windows' time.time()) can give both the same instant, which reads, rightly,
    # as not positively pre-cutover: let the clock pass the routing before switching on.
    import time
    last = max(cv._c.operational(act=MC.ROUTED, turn=legacy, limit=1)[0]["at"],
               cv._c.read([legacy])[0]["recorded_at"])
    while time.time() <= last:
        time.sleep(0.001)
    cv.record_act(actor=owner, act=MC.ACTIVATED,
                  detail={"managed_context_version": 1, "policy": MC.POLICY})
    unassigned("missing", "routed with no context", context=False)
    unassigned("plain", "a managed request, plainly")
    unassigned("accented", "Répondez — “managed” \U0001F600")
    post = cv.say(m1, owner, [text("a post to quote")])
    quoted = {"kind": "post", "ref": post, "version": post,
              "digest": MC.digest([text("a post to quote")])}
    kept, kept_digest = hold(m1, "kept bytes")
    held_ref = {"kind": "artifact", "ref": kept, "version": None, "digest": kept_digest}
    unassigned("referring", "with a post and an artifact", references=[quoted, held_ref])
    unassigned("stale_post", "a changed post", references=[{**quoted, "digest": "0" * 64}])
    away = cv.say(c1, owner, [text("a post elsewhere")])
    unassigned("away_post", "quoting elsewhere", references=[
        {"kind": "post", "ref": away, "version": away,
         "digest": MC.digest([text("a post elsewhere")])}])
    other, other_digest = hold(c1, "bytes elsewhere")
    unassigned("away_artifact", "bytes of another Conversation", references=[
        {"kind": "artifact", "ref": other, "version": None, "digest": other_digest}])
    unassigned("wrong_digest", "bytes that changed",
               references=[{**held_ref, "digest": "0" * 64}])
    # Saved questions (`_selections`' Perspective): read in the Magnet's own Conversation, which
    # its definition names; each live, retired, resumed, changed, elsewhere, unasked or its
    # question's bytes gone; and a Magnet with no definition, and an id that is no Magnet's.
    if not unedited:
        from mentis.magnet import _path as definition_path
        where = definition_path(root, MAGNET)
        where.parent.mkdir(parents=True, exist_ok=True)
        # A definition outside activation's executable slice, its keys out of the order Python
        # writes them in: only the one native definition check (`magnet::schema`) reads it.
        where.write_text(json.dumps({
            "conversation": m1, "identity": {"name": "A seeded Magnet"},
            "id": MAGNET, "sources": [{"kind": "conversation", "conversation": m1},
                                      {"kind": "other", "ref": "r1", "type": "rss-feed"}],
            "selection": {"informationTypes": ["post"], "phrases": ["kept"],
                          "dates": {"after": "2026-01-01T00:00:00Z"}},
            "collection": {"mode": "scheduled", "schedule": "0 * * * 1-5"},
            "synthesis": {"mode": "manual"},
            "notifications": {"newItems": True, "changes": False, "failures": False},
            "presentation": {"theme": "glass", "renderer": "cards"},
            "ai": {"mode": "runtime", "runtime": "codex"}, "outputs": ["findings", "records"],
            "activation": {"mode": "manual"},
            "processing": {"operations": [{"op": "extract"}, {"op": "classify",
                                                              "options": {"k": 2}}]},
            "schema_version": 1}), encoding="utf-8")

        def saved(key, name, *, life=(), asked=True, home=m1, tweak=None, lose=False, **kw):
            t = cv.open_topic(home, name, attributed_to=owner)
            q, q_digest = hold(m1, f"question: {name}", "question.json")
            events = [("created", {"data": {"name": "q"}})]
            if asked:
                events.append(("question", {"snapshot": {"ref": q, "digest": q_digest},
                                            "data": {"text": "What was kept?"}}))
            events += [(event, {"data": {}}) for event in life]
            for event, more in events:
                cv.record_act(actor=owner, act="magnet-perspective-event", conversation=m1,
                              about=[t], detail={"magnet": MAGNET, "perspective": t,
                                                 "event": event, **more})
            chosen = {"id": t, "question_ref": q, "question_digest": q_digest}
            if tweak:
                tweak(chosen)
            unassigned(key, f"answer {name}", perspective=chosen, **kw)
            if lose:
                os.remove(held.path(root, q_digest))

        saved("asking", "A saved question")
        saved("retired", "A retired question", life=("retired",))
        saved("q_resumed", "A resumed question", life=("retired", "resumed"))
        saved("q_reretired", "A question retired again", life=("retired", "resumed", "retired"))
        saved("q_changed", "A changed question",
              tweak=lambda c: c.update(question_digest="0" * 64))
        saved("q_elsewhere", "A question of another Conversation", home=c1)
        saved("q_unasked", "A question never asked", asked=False)
        saved("q_lost", "A question whose bytes are gone", lose=True)
        saved("no_definition", "A question of a Magnet with no definition",
              change=lambda c: c.update(magnet="mag-nodefinition0"))
        saved("bad_magnet", "A question of no Magnet",
              change=lambda c: c.update(magnet="not a magnet"))

        # Collected records (`collection.member`): a row of this Magnet's recorded batch, as
        # selected, changed, of no batch, of an unrecorded batch, not in it, and of a batch
        # recorded under restricted work.
        import hashlib
        from pathlib import Path
        from types import SimpleNamespace
        from mentis.magnet import activation as X
        from mentis.magnet import collection as C
        fixture = (Path(__file__).parents[4] / "tests" / "fixtures" / "magnet-conformance"
                   / "activation" / "artifacts" / "complete.bin")

        def batch(caused_by=None, label="Retained collection"):
            envelope = json.loads(fixture.read_bytes())
            envelope["request"]["author"] = owner
            raw = json.dumps(envelope, ensure_ascii=False, separators=(",", ":")).encode()
            digest_ = hashlib.sha256(raw).hexdigest()
            verified = X._verified(SimpleNamespace(cv=cv, corpus=corpus), MAGNET, raw, digest_,
                                   X.MEDIA_TYPE)
            held.put(root, raw)
            summary = verified["summary"]
            with corpus.atomic():
                adm = artifacts.admit_generated(
                    corpus, digest_, len(raw), source=f"magnet:{MAGNET}", door="magnet-extract",
                    name=f"{MAGNET}-extract.json", media_type=X.MEDIA_TYPE, actor=owner)
                post = cv.say(m1, owner, [text(label),
                                          {"type": "file", "ref": adm, "media_type": X.MEDIA_TYPE}],
                              written_by=owner)
                aid = cv.record_act(
                    actor=owner, act=X.MAGNET_EXTRACTED, conversation=m1, turn=post,
                    about=[adm], because="a retained collection", caused_by=caused_by,
                    detail={"magnet": MAGNET, "mode": X.MODE,
                            "operation": {"index": verified["operation"]["index"],
                                          "name": verified["operation"]["name"]},
                            "definition_sha256": verified["definition_sha256"],
                            "page": {"cursor": summary["cursor"], "state": verified["state"],
                                     "results": summary["results"],
                                     "statuses": summary["statuses"]},
                            "artifact": {"ref": adm, "digest": digest_, "size": len(raw)}})
                corpus.write(body={"reason": "made here from what was read"},
                             attributed_to=owner,
                             link={"from": aid, "to": adm, "relation": artifacts.PRODUCED})
            row = envelope["page"]["sources"][0]["results"][0]
            return {"kind": "collected_item", "ref": row["id"], "version": adm,
                    "digest": C.row_digest(row)}

        chosen = batch()
        unassigned("collected", "about a collected record", references=[chosen])
        unassigned("collected_changed", "about a changed collected record",
                   references=[{**chosen, "digest": "0" * 64}])
        unassigned("collected_unbatched", "about a record of no batch",
                   references=[{**chosen, "version": "not-a-batch"}])
        unassigned("collected_unrecorded", "about a record of an unrecorded batch",
                   references=[{**chosen, "version": "adm-000000000000"}])
        unassigned("collected_absent", "about a record not in the batch",
                   references=[{**chosen, "ref": "no-such-row"}])
        hidden = cv.expect(cv.say(m1, owner, [text("private work")]), of=None, kind="result",
                           by=owner)
        artifacts.restrict(cv, hidden, by=owner, because="its returns are its own")
        unassigned("collected_restricted", "about a record of restricted work",
                   references=[batch(caused_by=hidden, label="Restricted collection")])
    unassigned("elsewhere_brain", "from another Brain", change=lambda c: c.update(
        brain="corpus-x@0000000000000000", brain_instance="corpus-x@0000000000000000"))
    unassigned("bad_digest", "a context that changed",
               after=lambda v: v.update(context_digest="0" * 64))
    unassigned("bad_alias", "aliases that disagree",
               change=lambda c: c.update(brain_instance="corpus-x@1111111111111111"))
    unassigned("wrong_words", "words that changed", change=lambda c: c.update(
        text_digest=MC.text_digest("other words")))
    unassigned("wrong_writer", "another writer", writer=coach)

    def intent(c):
        c["selector"]["grounded"] = True
        c["selections"]["grounded"] = True
    unassigned("intent", "generated intent", change=intent)
    lost, lost_digest = hold(c1, "bytes that go missing", "lost.txt")
    unassigned("lost_file", "an attachment gone",
               parts=[text("an attachment gone"),
                      {"type": "file", "ref": lost, "media_type": "text/plain"}])
    os.remove(held.path(root, lost_digest))
    # Requests edited or deleted after they were accepted: refused naming the version the line
    # reads as now (its current version, or its deletion). With `unedited`, none of these.
    if not unedited:
        edited = unassigned("edited", "as first asked")
        versions.edit(cv, edited, by=owner, text="asked otherwise")
        deleted = unassigned("deleted", "asked, then taken back")
        record = versions.delete(cv, deleted, by=owner, because="taken back")["deletion"]
        # A reference naming a deletion's own record (`inert_refusal`), and an input handed over
        # from a post since deleted and from one that stands.
        unassigned("quoting_deletion", "quoting a deletion", references=[
            {"kind": "post", "ref": record, "version": record, "digest": MC.digest([])}])
        gone = cv.say(m1, owner, [text("input that went away")])
        versions.delete(cv, gone, by=owner)
        unassigned("handover_gone", "with input that went away",
                   change=lambda c: c.update(input_handover={"post": gone}))
        kept_input = cv.say(m1, owner, [text("input that stands")])
        unassigned("handover_kept", "with input that stands",
                   change=lambda c: c.update(input_handover={"post": kept_input}))
        twice = unassigned("edited_deleted", "asked, edited, then taken back")
        versions.edit(cv, twice, by=owner, text="asked again otherwise")
        versions.delete(cv, twice, by=owner)
    intake = cv.define_persona("Intake", "Carry what is addressed to nobody.")
    out["designation"] = cv.designate_intake_carrier(coach, intake, attributed_to=owner)

    def run(key, conversation, words, ops):
        turn = cv.say(conversation, owner, [text(words)])
        exp = cv.expect(turn, of=coach, kind="result", by=owner)
        cv.grant_authority(exp, ops, by=owner, source="explicit", because="asked")
        started = cv.record_act(actor=coach, act="execution-started", conversation=conversation,
                                turn=turn, execution=f"E-{key}", runtime="claude",
                                caused_by=exp)
        out[key] = {"exp": exp, "run": started, "exe": f"E-{key}", "conversation": conversation}
        return exp

    run("coord", c1, "@Coach coordinated work", ["coordinate"])
    # A run handed a managed follow-up after it began: shown it, in the accepted words.
    long = run("late", m2, "@Coach a long build", ["respond"])
    parts = [text("and stop after the first step")]
    turn = cv.say(m2, owner, parts, written_by=owner)
    follow = cv.expect(turn, of=coach, kind="result", by=owner)
    routed(turn, parts, m2)
    out["late_follow"] = cv.attach_follow_up(follow, long, by=coach)["attached"]
    # A run handed a managed follow-up that may not be carried (its context changed after it was
    # frozen): `request_words` raises the refusal out of `_show_follow_ups`, nothing is written.
    long = run("late_bad", m2, "@Coach another long build", ["respond"])
    parts = [text("and stop before the second step")]
    turn = cv.say(m2, owner, parts, written_by=owner)
    follow = cv.expect(turn, of=coach, kind="result", by=owner)
    routed(turn, parts, m2, after=lambda v: v.update(context_digest="0" * 64))
    out["late_bad_follow"] = cv.attach_follow_up(follow, long, by=coach)["attached"]
    # Work whose run ended, and a run of a managed follow-up to it whose context changed:
    # attaching it resumes the work, and `resume_dispatch` raises reading the follow-up's words.
    run("ended", m2, "@Coach a build that stopped", ["respond"])
    cv.record_act(actor=coach, act="result-returned", conversation=m2, execution="E-ended",
                  runtime="claude", caused_by=out["ended"]["run"],
                  detail={"terminal": "reported_done"})
    parts = [text("and redo the last step")]
    turn = cv.say(m2, owner, parts, written_by=owner)
    bad = cv.expect(turn, of=coach, kind="result", by=owner)
    cv.grant_authority(bad, ["respond"], by=owner, source="explicit", because="asked")
    started = cv.record_act(actor=coach, act="execution-started", conversation=m2, turn=turn,
                            execution="E-bad_req", runtime="claude", caused_by=bad)
    out["bad_req"] = {"exp": bad, "run": started, "exe": "E-bad_req", "conversation": m2}
    routed(turn, parts, m2, after=lambda v: v.update(context_digest="0" * 64))
    if not unedited:
        # Managed follow-ups whose Magnet definition Python raises on past `accepted`: a saved
        # question of a Magnet whose definition names another id (`magnet.read` ->
        # `Unreadable`) and a collected record of no Magnet id (`fluid.BadRequest`); the op's
        # route answers each 400 `{error: str(exc), kind: <class>}`. Collected records of that
        # unreadable Magnet and of a Magnet with no definition are stale selections at
        # `collection.member` (`stale-reference`, answered 400 `Refused`).
        from mentis.magnet import _path as definition_path
        unreadable = "mag-unreadable0"
        where = definition_path(root, unreadable)
        where.parent.mkdir(parents=True, exist_ok=True)
        where.write_text(json.dumps({"id": MAGNET, "conversation": m1, "schema_version": 1}),
                         encoding="utf-8")
        any_row = {"kind": "collected_item", "ref": "row-1", "version": "adm-000000000000",
                   "digest": "0" * 64}
        raising = {
            "r_unreadable": dict(perspective={"id": "top-none", "question_ref": "adm-none",
                                              "question_digest": "0" * 64},
                                 change=lambda c: c.update(magnet=unreadable)),
            "r_uncollectable": dict(references=[any_row],
                                    change=lambda c: c.update(magnet=unreadable)),
            "r_nodefinition": dict(references=[any_row],
                                   change=lambda c: c.update(magnet="mag-nodefinition0")),
            "r_notamagnet": dict(references=[any_row],
                                 change=lambda c: c.update(magnet="not a magnet")),
        }
        for key, how in raising.items():
            long = run(key, m2, f"@Coach a build ({key})", ["respond"])
            parts = [text(f"and then ({key})")]
            turn = cv.say(m2, owner, parts, written_by=owner)
            follow = cv.expect(turn, of=coach, kind="result", by=owner)
            routed(turn, parts, m2, **how)
            out[f"{key}_follow"] = cv.attach_follow_up(follow, long, by=coach)["attached"]
        # Work whose run ended, and a run of a follow-up to it whose definition is unreadable:
        # attaching it resumes the work, and `resume_dispatch` raises `Unreadable`.
        run("ended_u", m2, "@Coach another build that stopped", ["respond"])
        cv.record_act(actor=coach, act="result-returned", conversation=m2, execution="E-ended_u",
                      runtime="claude", caused_by=out["ended_u"]["run"],
                      detail={"terminal": "reported_done"})
        parts = [text("and redo it (unreadable)")]
        turn = cv.say(m2, owner, parts, written_by=owner)
        bad = cv.expect(turn, of=coach, kind="result", by=owner)
        cv.grant_authority(bad, ["respond"], by=owner, source="explicit", because="asked")
        started = cv.record_act(actor=coach, act="execution-started", conversation=m2,
                                turn=turn, execution="E-bad_u", runtime="claude", caused_by=bad)
        out["bad_u"] = {"exp": bad, "run": started, "exe": "E-bad_u", "conversation": m2}
        routed(turn, parts, m2, **raising["r_unreadable"])
    if raising_intake:
        # Requests intake left unassigned whose Magnet definition Python raises on past
        # `accepted`: a saved question of a Magnet whose definition names another id
        # (`Unreadable`) and a collected record of no Magnet id (`fluid.BadRequest`). Alone,
        # `resume_intake` raises inside the request's transaction; `"all"` raises out of
        # `resumable_intake`, before any request is resumed.
        from mentis.magnet import _path as definition_path
        unreadable = "mag-unreadable0"
        where = definition_path(root, unreadable)
        where.parent.mkdir(parents=True, exist_ok=True)
        where.write_text(json.dumps({"id": MAGNET, "conversation": m1, "schema_version": 1}),
                         encoding="utf-8")
        unassigned("u_unreadable", "a saved question (unreadable)",
                   perspective={"id": "top-none", "question_ref": "adm-none",
                                "question_digest": "0" * 64},
                   change=lambda c: c.update(magnet=unreadable))
        unassigned("u_notamagnet", "a collected record (no Magnet)",
                   references=[{"kind": "collected_item", "ref": "row-1",
                                "version": "adm-000000000000", "digest": "0" * 64}],
                   change=lambda c: c.update(magnet="not a magnet"))
    print(json.dumps(out))
    corpus.close()


def door(surface, corpus, op, args, grant):
    # The route's admission: the grant as the owner's word stands now (`_authority_now`), then
    # `permitted`. What it refuses here the Rust side forwards (its words are the route's).
    from types import SimpleNamespace
    from mentis.web import _authority_now
    grant = _authority_now(SimpleNamespace(cv=surface.cv), grant)
    if op not in worker.permitted(grant.get("scope"), grant.get("operations")):
        return {"status": "not admitted"}
    try:
        # The route's `_session_annotations` around `keyed`: a session's key act carries them too.
        with worker._session_annotations(grant, args):
            out = opkeys.keyed(corpus, surface.cv,
                               participant=grant.get("participant") or grant["instance"], op=op,
                               args=args,
                               run=lambda call: worker._operate(surface, op, call, grant),
                               execution=grant.get("instance"), runtime=grant.get("runtime"))
        if isinstance(out, dict) and out.get("dispatch"):
            # A delegation's child, started by the route once it is durable (`dispatch_soon`
            # with its expectation): what the native owner is handed, in `dispatches`' place.
            handed = [{"expectation": out["expectation"], "resumed_from": None,
                       "child_of": out.get("parent_expectation")}]
            out = {("dispatches" if k == "dispatch" else k): (handed if k == "dispatch" else v)
                   for k, v in out.items()}
        elif isinstance(out, dict) and out.get("dispatches"):
            # What the route takes out of the answer and hands the native dispatcher
            # (`dispatch_soon`): the request and its `work-resumed` hand-off, and of a first
            # run why and in what words. A resumption's words are read from the record.
            out = {**out, "dispatches": [
                {"expectation": kw.get("expectation"), "resumed_from": kw.get("resumed_from"),
                 **({} if kw.get("resumed_from") else
                    {"because": kw.get("because"), "work": kw.get("work")})}
                for kw in out["dispatches"]]}
        return {"status": 200, "body": json.loads(json.dumps(out, default=str))}
    except worker.NotPermitted as exc:
        if exc.structured and exc.op is None:
            exc.op = op
        return {"status": 403, "body": refusal.body(exc)}
    except Exception as exc:                                   # noqa: BLE001
        # The route's own last answer (`web.Handler`): a Conversation in Trash or deleted is 409
        # with its refusal; anything else a POST raises is 400 with its words and kind.
        from mentis.conversation.erasure import status_of
        said = getattr(exc, "refusal", None)
        if status_of(said, 0) == 409:
            return {"status": 409, "body": json.loads(json.dumps(
                {**said, "refused": True, "kind": "ConversationNotWritable"}, default=str))}
        return {"status": 400, "body": {"error": str(exc), "kind": type(exc).__name__}}


def run(root, steps_file):
    with open(steps_file, encoding="utf-8") as fh:
        steps = json.load(fh)
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    out = []
    for s in steps:
        _pin(s["ids"], s["at"])
        _pin_detached(surface, s)
        grant = {**s["grant"], "corpus": root}
        out.append(door(surface, corpus, s["op"], s["args"], grant))
    print(json.dumps(out))
    corpus.close()


def rules(root, claims_file):
    """`completion._rules` of each claim named: `{key: [reasons, notes]}`."""
    from mentis.operational import completion
    with open(claims_file, encoding="utf-8") as fh:
        claims = json.load(fh)
    corpus = open_corpus(root)
    cv = worker.Surface(root, corpus=corpus).cv
    out = {key: list(completion._rules(cv, c["exp"], cv._act(c["claim"])))
           for key, c in claims.items()}
    print(json.dumps(out))
    corpus.close()


def seed_context(root, missing_rel=None):
    """A Brain for testing `outcome_refs` on any Kind, including inert references and
    optional missing ladder relation vocabulary (`in-context` or `outcome-of`)."""
    from mentis.api import create_corpus
    from mentis.conversation import anchors, versions
    from mentis.spine import seed as _seed

    saved = None
    if missing_rel:
        saved = _seed.RELATIONS
        _seed.RELATIONS = [r for r in _seed.RELATIONS if r["relation"] != missing_rel]
    try:
        corpus = create_corpus(root)
    finally:
        if saved is not None:
            _seed.RELATIONS = saved
    surface = worker.Surface(root, corpus=corpus)
    cv = surface.cv
    owner = cv.create_participant("@brian", about="the owner")
    coach = cv.create_participant("@Coach")
    session = cv.create_participant("@cli-claude")
    c1 = cv.open_conversation("Estuary", attributed_to=owner)
    for p in (owner, coach, session):
        cv.join(p, c1, attributed_to=owner)
    turn = cv.say(c1, owner, [text("count waders at low water")])
    exp = cv.expect(turn, of=coach, kind="result", by=owner)
    cv.grant_authority(exp, ["propose_material", "record_material"], by=owner,
                       source="explicit", because="record findings")
    cv.record_act(actor=coach, act="execution-started", conversation=c1, turn=turn,
                  execution="E-ctx", runtime="claude", caused_by=exp)
    cv.record_act(actor=session, act="manual-session-started", execution="S-ctx")

    lesson = corpus.write(kind="lesson", body={"text": "tides vary"}, attributed_to=owner)
    # A deleted Turn and a deleted two-version note + an anchor into the deleted Turn.
    del_turn = cv.say(c1, owner, [text("retracted sighting")])
    dead_anchor = anchors.create_anchor(
        cv, {"type": "version", "version": del_turn}, by=owner)["anchor"]
    live_anchor = anchors.create_anchor(
        cv, {"type": "version", "version": turn}, by=owner)["anchor"]
    del_turn_res = versions.delete(cv, del_turn, by=owner, because="withdrawn")

    v1 = corpus.write(kind="note", body={"text": "first draft"}, attributed_to=owner)
    v2 = corpus.write(kind="note", body={"text": "second draft"}, attributed_to=owner)
    corpus.write(body={"reason": "edit"}, attributed_to=owner,
                 link={"from": v2, "to": v1, "relation": "supersedes"})
    del_note_res = versions.delete(cv, v2, by=owner, because="obsolete")

    corpus.close()
    print(json.dumps({
        "owner": owner, "coach": coach, "session": session,
        "c1": c1, "turn": turn, "exp": exp, "lesson": lesson,
        "deleted_turn": del_turn,
        "deleted_note": v2,
        "earlier_version": v1,
        "deletion_record": del_note_res["deletion"],
        "deletion_link": del_turn_res["link"],
        "dead_anchor": dead_anchor,
        "live_anchor": live_anchor,
    }))


if __name__ == "__main__":
    {"seed": lambda: seed(sys.argv[2], disputed=sys.argv[3:] == ["disputed"],
                          closing=sys.argv[3:] == ["closing"],
                          fresh=sys.argv[3:] == ["fresh"]),
     "seed-managed": lambda: seed_managed(sys.argv[2], sys.argv[3:] in (["unedited"], ["raising"]),
                                          sys.argv[3:] == ["raising"]),
     "seed-context": lambda: seed_context(sys.argv[2], sys.argv[3] if len(sys.argv) > 3 else None),
     "run": lambda: run(sys.argv[2], sys.argv[3]),
     "rules": lambda: rules(sys.argv[2], sys.argv[3])}[sys.argv[1]]()

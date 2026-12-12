"""The Brain `tests/succession.rs` reads: the shapes of TEST's S3 and S4 chains of 2026-12-10
(findings U2 and U3), and beside them what must stay as it was.

    python succession_side.py <brain dir>        prints the ids

Each `line(key)` is the owner's trunk to @Coach, @Planner's part under it and @Builder's under
that, @Builder's run interrupted. What follows the interruption is the case's own.
"""

from __future__ import annotations

import json
import sys

from mentis.api import brain, create_corpus
from mentis.conversation import text
from mentis.spine import seam


def seed(root):
    corpus = create_corpus(root)
    clock = [1_700_000_000.0]

    def tick():
        clock[0] += 1.0
        return clock[0]

    seam._now = tick
    cv = brain(corpus).conversations
    owner = cv.create_participant("@Owner", about="the owner")
    coach, planner, builder, other = (cv.create_participant(n) for n in
                                      ("@Coach", "@Planner", "@Builder", "@Other"))
    c = cv.open_conversation("Work", attributed_to=owner)
    for p in (owner, coach, planner, builder, other):
        cv.join(p, c, attributed_to=owner)
    out = {"owner": owner, "builder": builder, "conversation": c}

    def act(by, name, cause, **kw):
        return cv.record_act(actor=by, act=name, conversation=c, caused_by=cause, **kw)

    def ask(key, words, of, by=owner, caused_by=None, detail=None, replies_to=None):
        turn = cv.say(c, by, [text(words)], addressed_to=[of], replies_to=replies_to)
        extra = {} if caused_by is None else {"caused_by": caused_by}
        out[key] = cv.expect(turn, of=of, kind="result", by=by, detail=detail or {}, **extra)
        out[key + "_turn"] = turn
        return out[key]

    def hand(key, parent, by, to):
        exp = ask(key, f"piece {key}", to, by=by, caused_by=parent,
                  detail={"returns_to": by, "resume_on_return": True})
        act(by, "work-delegated", parent, turn=out[key + "_turn"], about=[exp],
            detail={"participant": to, "resume_on_return": True})
        return exp

    def run(key, who, how="returned", met=False):
        start = act(who, "execution-started", out[key], execution=f"E-{key}-{clock[0]}",
                    runtime="claude")
        exe = cv._act(start)["execution"]
        out[key + "_start"] = start
        if how == "returned":
            out[key + "_end"] = act(who, "result-returned", start, execution=exe,
                                    runtime="claude", detail={"terminal": "reported_done"})
        elif how == "interrupted":
            out[key + "_end"] = act("mentis", "delivery-failed", start, execution=exe,
                                    runtime="claude", detail={"terminal": "interrupted"})
        if met:
            act(who, "expectation-met", out[key])

    def line(key):
        ask(key, f"build {key}; never touch legacy/", coach)
        hand(key + "_plan", out[key], coach, planner)
        hand(key + "_part", out[key + "_plan"], planner, builder)
        run(key, coach)
        run(key + "_plan", planner)
        run(key + "_part", builder, "interrupted")

    def again(key, words, of=coach):
        """The owner's reply continuing the trunk, with the authority a continuation carries."""
        new = ask(key + "_again", words, of, caused_by=out[key], replies_to=out[key + "_turn"])
        cv.grant_authority(new, ["coordinate"], by=owner, source="continuation",
                           because="continues", origin=out[key])
        return new

    def name(parent, source="stated"):
        return {"routing": {"requirements": {"relation": {"value": "continues",
                                                          "ref": [parent], "source": source}}}}

    # S4: the trunk continued, and @Builder met a piece there: nothing says which.
    line("s4")
    hand("s4_redo", again("s4", "pick this up"), coach, builder)
    run("s4_again", coach)
    run("s4_redo", builder, met=True)
    # The same, the piece naming the part it continues.
    line("named")
    ask("named_redo", "the part again", builder, by=coach, caused_by=again("named", "pick this up"),
        detail={"returns_to": coach, **name(out["named_part"])})
    act(coach, "work-delegated", out["named_again"], turn=out["named_redo_turn"],
        about=[out["named_redo"]], detail={"participant": builder})
    run("named_again", coach)
    run("named_redo", builder, met=True)
    # Another piece of the same step, handed to the same Participant: Mentis fills in a relation
    # nobody stated, and it is not this part.
    line("filled")
    ask("filled_next", "a different piece", builder, by=planner, caused_by=out["filled_plan"],
        detail={"returns_to": planner, **name(out["filled_part"], "inherited")})
    act(planner, "work-delegated", out["filled_plan"], turn=out["filled_next_turn"],
        about=[out["filled_next"]], detail={"participant": builder})
    run("filled_next", builder, met=True)
    # The same, the continuation still going.
    line("going")
    hand("going_redo", again("going", "pick this up"), coach, builder)
    run("going_again", coach)
    run("going_redo", builder, "running")
    # The trunk continued for something else: it ended, and nothing says this part was done.
    line("aside")
    again("aside", "also write a README")
    run("aside_again", coach)
    # Nobody went on with it; and somebody else only remarked on it.
    line("alone")
    line("remark")
    ask("remark_again", "what happened here?", builder, by=other,
        detail={"continues_request": out["remark_part"], "continues_as": "handed-over"})
    run("remark_again", builder, met=True)

    # S3: the trunk itself interrupted, then continued to the same carrier.
    ask("s3", "build s3", coach)
    run("s3", coach, "interrupted")
    again("s3", "go on")
    run("s3_again", coach)
    # Put to somebody else (U1's edge): the work, or a question about it -- the record can't say.
    for key, met in (("moved", True), ("asked_other", False)):
        ask(key, f"build {key}", coach)
        run(key, coach, "interrupted")
        ask(key + "_again", "take this over", builder,
            detail={"continues_request": out[key], "continues_as": "handed-over",
                    **name(out[key], "inherited")})
        run(key + "_again", builder, met=met)

    # The server died during these runs: nothing ended them. One was continued before this server
    # began (`process_started` below), while it ran; one after.
    for key in ("died", "died_followed"):
        ask(key, f"build {key}", coach)
        run(key, coach, "running")
    ask("followed_up", "also do this", coach, detail={"continues_request": out["died_followed"]})
    run("followed_up", coach)
    clock[0] += 100.0
    out["process_started"] = clock[0]
    ask("died_again", "go on with it", coach, detail={"continues_request": out["died"]})
    run("died_again", coach)
    # Continued to its own carrier, and that continuation never ran.
    ask("lost", "build lost", coach)
    run("lost", coach, "interrupted")
    ask("lost_again", "go on", coach, detail={"continues_request": out["lost"]})

    # Questions about stopped work (`dependency::ask_about`), by what became of the work.
    def question(key, of=owner):
        turn = cv.say(c, coach, [text(f"{key} has stopped moving")], addressed_to=[of])
        out[key + "_q"] = cv.expect(
            turn, of=of, kind="result", by=coach, caused_by=out[key],
            detail={"stalled": out[key], "basis": out[key + "_end"]})
        act("mentis", "work-supervised", out[key], about=[out[key + "_end"]],
            detail={"action": "asked", "basis": out[key + "_end"], "supervisor": True})

    def stopped(key):
        ask(key, f"build {key}", coach)
        run(key, coach, "interrupted")
        question(key)

    stopped("q_met")
    act(coach, "expectation-met", out["q_met"])
    stopped("q_continued")
    again("q_continued", "go on")
    run("q_continued_again", coach)
    stopped("q_ran")
    run("q_ran", coach, "running")
    stopped("q_still")
    stopped("q_answered")
    cv.say(c, owner, [text("leave it")], replies_to=cv._act(out["q_answered_q"])["turn"])
    act(coach, "expectation-met", out["q_answered"])
    # An agent's own question under work that was met is nobody's to close here.
    ask("own", "build own", coach)
    run("own", coach)
    turn = cv.say(c, coach, [text("which colour?")], addressed_to=[owner])
    out["own_q"] = cv.expect(turn, of=owner, kind="decision", by=coach, caused_by=out["own"])
    act(coach, "expectation-met", out["own"])
    return out


if __name__ == "__main__":
    print(json.dumps(seed(sys.argv[1])))

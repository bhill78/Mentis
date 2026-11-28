"""Python's side of `tests/turns.rs`: the agent door's Turn writers (`record_discovered_work`).

    python turns_side.py seed <brain dir>             a Conversation of work; prints its ids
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
    ids = list(ids)
    seam._new_id = lambda prefix: ids.pop(0)        # noqa: E731
    seam._now = lambda: at                          # noqa: E731


def seed(root):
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

    # Elsewhere: a Conversation in Trash, and a renamed one (its version is no Conversation).
    tb = cv.say(c2, owner, [text("@Coach binned work")])
    binned = cv.expect(tb, of=coach, kind="result", by=owner)
    cv.change_conversation_state(c2, "trash", by=owner)
    tr = cv.say(c3, owner, [text("@Coach renamed work")])
    renamed_req = cv.expect(tr, of=coach, kind="result", by=owner)
    renamed = cv.rename_conversation(c3, "New name", by=owner)["version"]
    corpus.close()
    print(json.dumps({
        "owner": owner, "coach": coach, "builder": builder, "c1": c1, "c2": c2, "c3": c3,
        "plain": plain, "deep": deep, "finding": finding, "free": free, "widened": widened,
        "narrowed": narrowed, "selfish": selfish, "binned": binned,
        "renamed_req": renamed_req, "renamed": renamed}, default=str))


def door(surface, corpus, op, args, grant):
    try:
        out = opkeys.keyed(corpus, surface.cv,
                           participant=grant.get("participant") or grant["instance"], op=op,
                           args=args, run=lambda call: worker._operate(surface, op, call, grant),
                           execution=grant.get("instance"), runtime=grant.get("runtime"))
        return {"status": 200, "body": json.loads(json.dumps(out, default=str))}
    except worker.NotPermitted as exc:
        if exc.structured and exc.op is None:
            exc.op = op
        return {"status": 403, "body": refusal.body(exc)}


def run(root, steps_file):
    with open(steps_file, encoding="utf-8") as fh:
        steps = json.load(fh)
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    out = []
    for s in steps:
        _pin(s["ids"], s["at"])
        grant = {**s["grant"], "corpus": root}
        out.append(door(surface, corpus, s["op"], s["args"], grant))
    print(json.dumps(out))
    corpus.close()


if __name__ == "__main__":
    {"seed": lambda: seed(sys.argv[2]),
     "run": lambda: run(sys.argv[2], sys.argv[3])}[sys.argv[1]]()

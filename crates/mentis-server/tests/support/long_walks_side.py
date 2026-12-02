"""Python's side of `tests/long_walks.rs`: the walks Rust once capped, seeded longer than any cap.

    python long_walks_side.py seed <brain dir> <shape> <n>    seed one shape; prints its ids
    python long_walks_side.py posts <brain dir> <request>...  `posts_lines(referenced_posts(...))`

Shapes, each recorded through Mentis's own writers at a pinned clock a second apart:
  stop-chain   `sw_0` .. `sw_n`: each request's run ended, each waits on the next (`_stop_walk`)
  cont-line    `cl` with a line of `n` continuations, each continuing the one before, every one
               ended and claimed met; `clw` (its run ended first) waits on `cl` (`_continuation_line`)
  lineage      `ln_0` the owner's request, `ln_1` .. `ln_n` each delegated by the one above it,
               every tenth with a referenced post (`referenced_posts`' walk up)
  versions     the owner's post `vp` edited `n` times; `run` a run of @Coach's (`line_deletion`)
  wait-chain   `wc_0` .. `wc_n`: each request's run still going, each waits on the next; `wx` a
               request beside the chain (`await_work`'s cycle walk)

The claims and the ops are run by `resumption_side.py run` and `turns_side.py run`.
"""

from __future__ import annotations

import json
import sys

from mentis import worker
from mentis.api import open_corpus
from mentis.conversation import text
from mentis.spine import seam


def seed(root, shape, n):
    corpus = open_corpus(root)
    cv = worker.Surface(root, corpus=corpus).cv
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

    def started(exp, who, exe, turn):
        return cv.record_act(actor=who, act="execution-started", conversation=c1, turn=turn,
                             execution=exe, runtime="claude", caused_by=exp)

    def ended(run, who, exe):
        cv.record_act(actor=who, act="result-returned", conversation=c1, execution=exe,
                      runtime="claude", caused_by=run, detail={"terminal": "reported_done"})

    def work(key, *, end=True, ops=("coordinate",)):
        """A request of the owner's that @Coach carries, its run ended or still going."""
        t = cv.say(c1, owner, [text(f"@Coach do {key}")], addressed_to=[coach])
        exp = cv.expect(t, of=coach, kind="result", by=owner)
        cv.grant_authority(exp, list(ops), by=owner, source="explicit", because="asked")
        out[key], out[key + "_turn"] = exp, t
        run = started(exp, coach, f"E-{key}", t)
        out[key + "_run"] = run
        if end:
            ended(run, coach, f"E-{key}")
        return exp

    def awaiting(key, other):
        cv.record_act(actor=coach, act="work-awaited", conversation=c1, turn=out[key + "_turn"],
                      caused_by=out[key], about=[other], detail={"until": "expectation-met"})

    with cv._c.atomic():
        if shape == "stop-chain":
            for i in range(n + 1):
                work(f"sw_{i}")
            for i in range(n):
                awaiting(f"sw_{i}", out[f"sw_{i + 1}"])
        elif shape == "cont-line":
            above = work("cl")
            # The waiter's run ends first: a wait resumes for what ended after it last ran.
            work("clw")
            awaiting("clw", above)
            for i in range(n):
                t = cv.say(c1, owner, [text(f"@Coach go on, {i}")], addressed_to=[coach])
                cont = cv.expect(t, of=coach, kind="result", by=owner, caused_by=above)
                cv.grant_authority(cont, ["coordinate"], by=owner, source="continued",
                                   because="continues it", origin=above)
                run = started(cont, coach, f"E-cl-{i}", t)
                ended(run, coach, f"E-cl-{i}")
                cv.record_act(actor=coach, act="expectation-met", conversation=c1, turn=t,
                              caused_by=cont, because="done")
                out[f"cl_{i}"] = above = cont
        elif shape == "lineage":
            above = work("ln_0", end=False)
            for i in range(1, n + 1):
                said = cv.say(c1, coach, [text(f"context {i}")]) if i % 10 == 0 else None
                t = cv.say(c1, coach, [text(f"@Builder a piece: {i}")], addressed_to=[builder])
                detail = {"returns_to": coach}
                if said:
                    detail["references"] = [said]
                exp = cv.expect(t, of=builder, kind="result", by=coach, caused_by=above,
                                detail=detail)
                cv.record_act(actor=coach, act="work-delegated", conversation=c1, turn=t,
                              caused_by=above, about=[exp], detail={"participant": builder})
                out[f"ln_{i}"] = above = exp
        elif shape == "versions":
            from mentis.conversation import versions
            post = cv.say(c1, owner, [text("version 0")])
            out["vp"] = post
            for i in range(1, n + 1):
                versions.edit(cv, post, by=owner, text=f"version {i}")
            work("run", end=False)
        elif shape == "wait-chain":
            for i in range(n + 1):
                work(f"wc_{i}", end=False)
            for i in range(n):
                awaiting(f"wc_{i}", out[f"wc_{i + 1}"])
            work("wx", end=False)
        else:
            raise ValueError(shape)
    print(json.dumps(out))
    corpus.close()


class _nothing:
    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False


def posts(root, requests):
    from mentis.web import dispatch
    corpus = open_corpus(root)
    cv = worker.Surface(root, corpus=corpus).cv
    print(json.dumps([{"request": r,
                       "posts": dispatch.posts_lines(dispatch.referenced_posts(cv, r))}
                      for r in requests]))
    corpus.close()


if __name__ == "__main__":
    if sys.argv[1] == "seed":
        seed(sys.argv[2], sys.argv[3], int(sys.argv[4]))
    elif sys.argv[1] == "posts":
        posts(sys.argv[2], sys.argv[3:])
    else:
        raise ValueError(sys.argv[1])

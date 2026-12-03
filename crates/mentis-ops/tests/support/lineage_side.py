"""Python's side of `tests/lineage.rs`: a lineage written to a Brain, Python's answers on it, and
unrelated history grown beside it.

    seed <brain>          the lineage; prints its ids
    answer <brain> <ids>  `lineage.lineage(cv, id)` for every id, as `json.dumps` words it
    grow <brain> <n>      n unrelated pieces of work, each with a run, a delegated child, a
                          revision and a `regards` link among themselves

The lineage holds every shape the totals read: runs ended, failed, open and failed before they
started; tokens as ints and floats, Claude's main-loop cover, tokens by model, costs in two
currencies and two bases (an int amount among them); a claim, a resumption, review and owner
verdicts; a delegated child, a delegated review, a decision and discovered work under it; a
revision of the child that also regards the original (two paths, one member); a continuation and
a verification of that; a request in another Conversation regarding a claim's reply Turn; and a
Turn regarding the work, which is not a request.
"""
from __future__ import annotations

import json
import sys

from mentis import api
from mentis.conversation import text
from mentis.operational import completion as C
from mentis.operational.lineage import lineage
from mentis.spine import seam

CLOCK = [1_800_000_000.0]


def _tick():
    CLOCK[0] += 1.25
    return CLOCK[0]


def _cv(brain):
    return api.brain(api.open_corpus(brain)).conversations


def _relation(value, ref):
    return {"routing": {"requirements": {"relation": {"value": value, "ref": ref,
                                                       "source": "stated"}}}}


class World:
    def __init__(self, cv, tag=""):
        self.cv = cv
        self.owner = cv.create_participant(f"@Asker{tag}", about="asks for work")
        self.coach = cv.create_participant(f"@Coach{tag}")
        self.builder = cv.create_participant(f"@Builder{tag}")
        self.reviewer = cv.create_participant(f"@Reviewer{tag}")
        self.c1 = cv.open_conversation(f"Work{tag}", attributed_to=self.owner)
        self.c2 = cv.open_conversation(f"Elsewhere{tag}", attributed_to=self.owner)
        for p in (self.coach, self.builder, self.reviewer):
            for c in (self.c1, self.c2):
                cv.join(p, c, attributed_to=self.owner)
        self.n = 0

    def ask(self, cid, *, by=None, of=None, caused_by=None, detail=None, kind="result"):
        self.n += 1
        by = by or self.owner
        turn = self.cv.say(cid, by, [text(f"please do {self.n}")])
        return self.cv.expect(turn, of=of or self.coach, kind=kind, by=by,
                              caused_by=caused_by, detail=detail or {}), turn

    def delegate(self, parent, cid, who, **kw):
        child, turn = self.ask(cid, by=self.coach, of=who, caused_by=parent, **kw)
        self.cv.record_act(actor=self.coach, act="work-delegated", conversation=cid, turn=turn,
                           caused_by=parent, about=[child], detail={"participant": who})
        return child, turn

    def run(self, exp, cid, who, *, end="result-returned", detail=None):
        self.n += 1
        execution = f"inst-{self.n}"
        start = self.cv.record_act(actor=who, act="execution-started", conversation=cid,
                                   execution=execution, runtime="claude", caused_by=exp)
        if end:
            self.cv.record_act(actor=who, act=end, conversation=cid, execution=execution,
                               runtime="claude", caused_by=start,
                               detail={"terminal": "reported_done", **(detail or {})})
        return start


def seed(brain):
    seam._now = _tick
    cv = _cv(brain)
    w = World(cv)
    c1, c2 = w.c1, w.c2
    ids = {}
    work, work_turn = w.ask(c1)
    ids["work"] = work
    w.run(work, c1, w.coach, detail={
        "tokens": {"input": 100, "output": 10, "cached_read": 80, "reasoning": 5},
        "tokens_cover": "main-loop",
        "tokens_by_model": [{"model": "claude-sonnet-5", "tokens": {"input": 90, "output": 9}},
                            {"model": "claude-haiku-5-5", "tokens": {"input": 10}},
                            {"model": "", "tokens": {"input": 1}}, "junk"],
        "cost": {"amount": 1.5, "currency": "USD"}})
    w.run(work, c1, w.coach, end="delivery-failed")
    w.run(work, c1, w.coach, end=None)
    cv.record_act(actor=w.coach, act="delivery-failed", conversation=c1, caused_by=work,
                  detail={"terminal": "failed"})
    reply = cv.say(c1, w.coach, [text("done, partly")])
    ids["claim"] = cv.record_act(actor=w.coach, act="outcome-claimed", conversation=c1,
                                 caused_by=work,
                                 detail={"result": "partly", "reply_turn": reply})
    ids["reply"] = reply
    cv.record_act(actor=w.owner, act="work-resumed", conversation=c1, caused_by=work)
    child, _ = w.delegate(work, c1, w.builder)
    ids["child"] = child
    cs = w.run(child, c1, w.builder, detail={
        "tokens": {"input": 2.5, "output": 3, "total": True},
        "tokens_by_model": [{"model": "claude-sonnet-5", "tokens": {"input": 2.5, "output": 3}}],
        "cost": {"amount": 2, "currency": "USD"}})
    cv.record_act(actor=w.reviewer, act="review-verdict", conversation=c1, caused_by=cs,
                  detail={"verdict": "pass"})
    review, _ = w.delegate(work, c1, w.reviewer, detail={"repository": {"review_of": work}})
    ids["review"] = review
    rs = w.run(review, c1, w.reviewer, detail={"tokens": {"output": 7}})
    cv.record_act(actor=w.reviewer, act="review-verdict", conversation=c1, caused_by=rs,
                  detail={"verdict": "block"})
    cv.record_act(actor=w.reviewer, act="review-verdict", conversation=c1, caused_by=rs,
                  detail={"verdict": 3})
    dq = cv.say(c1, w.coach, [text("which way?")])
    ids["decision"] = cv.expect(dq, of=w.owner, kind="decision", by=w.coach, caused_by=work,
                                detail={"expects": "decision"})
    ft = cv.say(c1, w.coach, [text("found: the index is cold")])
    ids["discovered"] = cv.expect(ft, of=None, kind="result", by=w.coach, caused_by=work)
    cv.record_act(actor=w.coach, act="work-discovered", conversation=c1, turn=ft,
                  caused_by=work, about=[ids["discovered"]])
    fix, _ = w.ask(c1, detail=_relation("revises", [child]))
    ids["fix"] = fix
    C.link_regarding(cv, fix, [work], w.owner)
    w.run(fix, c1, w.coach, detail={"tokens": {"input": 7, "cached_write": 4}})
    cont, _ = w.ask(c1, detail=_relation("continues", [work, "opr-000000000000"]))
    ids["continuation"] = cont
    w.run(cont, c1, w.coach, detail={"cost": {"amount": 0.25, "currency": "EUR",
                                              "basis": "list"}})
    w.run(cont, c1, w.coach, detail={"cost": {"amount": 0.5}})
    ver, _ = w.ask(c1, detail=_relation("verifies", [cont]))
    ids["verification"] = ver
    stated_new, _ = w.ask(c1, detail={"routing": {"requirements": {"relation": {
        "value": "new", "detected": {"value": "continues", "ref": [work],
                                     "overridden": True}}}}})
    ids["stated_new"] = stated_new
    elsewhere, _ = w.ask(c2)
    ids["elsewhere"] = elsewhere
    C.link_regarding(cv, elsewhere, [reply], w.owner)
    note = cv.say(c1, w.coach, [text("noticed later")])
    C.link_regarding(cv, note, [work], w.coach)
    cv.record_act(actor=w.owner, act="result-verdict", conversation=c1, about=[work],
                  detail={"verdict": "accepted", "why": "good"})
    cv.record_act(actor=w.owner, act="result-verdict", conversation=c1, about=[child],
                  detail={"verdict": "rejected", "why": "no"})
    cv.record_act(actor=w.owner, act="result-verdict", conversation=c1, about=[child],
                  detail={"verdict": "maybe"})
    alone, _ = w.ask(c2)
    ids["alone"] = alone
    ids["not_a_request"] = ids["claim"]
    print(json.dumps(ids))


def answer(brain, ids_file):
    with open(ids_file, encoding="utf-8") as fh:
        ids = json.load(fh)
    cv = _cv(brain)
    print(json.dumps({k: json.dumps(lineage(cv, v)) for k, v in ids.items()}))


def grow(brain, n):
    seam._now = _tick
    CLOCK[0] = 1_900_000_000.0
    cv = _cv(brain)
    w = World(cv, "Grown")
    prev = None
    for _ in range(int(n)):
        exp, _ = w.ask(w.c2)
        w.run(exp, w.c2, w.coach, detail={"tokens": {"input": 1}})
        child, _ = w.delegate(exp, w.c2, w.builder)
        w.run(child, w.c2, w.builder)
        fix, _ = w.ask(w.c2, detail=_relation("revises", [exp]))
        if prev:
            C.link_regarding(cv, fix, [prev], w.owner)
        prev = exp
    print(json.dumps({"grown": int(n)}))


if __name__ == "__main__":
    {"seed": lambda: seed(sys.argv[2]),
     "answer": lambda: answer(sys.argv[2], sys.argv[3]),
     "grow": lambda: grow(sys.argv[2], sys.argv[3])}[sys.argv[1]]()

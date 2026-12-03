"""Python's side of `tests/evidence_selection.rs`: bounded evidence pages and comparable recorded
work for selection, as `mentis.evidence` answers them.

    python evidence_selection_side.py seed <brain dir>     seed attempts; print what Python answers
"""

from __future__ import annotations

import json
import random
import sys

from mentis import evidence as E
from mentis.api import brain, create_corpus

PERSONA = "ent-persona00001"
WORKFLOW = "ent-wf0000000001"


def seed(root):
    corpus = create_corpus(root)
    cv = brain(corpus).conversations
    owner = cv.create_participant("@Owner", about="the owner")
    builder = cv.create_participant("@Builder")
    reviewer = cv.create_participant("@Reviewer")
    n = [0]

    def attempt(*, persona=PERSONA, requires=(), exploratory=False, runtime="claude",
                model="m-a", verdict=None, retry=False, cost=None, discipline=None,
                before_start=False):
        req = {"requires": list(requires), "solution": {"value": "specified"},
               "reasoning": {"value": "substantial"}}
        if exploratory:
            req["exploratory"] = {"value": True}
        exp = cv.record_act(actor=owner, act="expectation-recorded",
                            detail={"persona": persona, "workflow": WORKFLOW,
                                    "requirements": req})
        if before_start:
            cv.record_act(actor=builder, act="delivery-failed", caused_by=exp,
                          detail={"before_execution_started": True,
                                  "stage": "selection-or-summon"})
        for k in range(2 if retry else 1):
            n[0] += 1
            handle = f"exe-{n[0]:012x}"
            begun = cv.record_act(actor=builder, act="execution-started", runtime=runtime,
                                  execution=handle, caused_by=exp,
                                  detail={"effective_model": model, "persona": persona})
            detail = {"terminal": "reported_done",
                      "runtime_evidence": {"disciplines": [discipline] if discipline else []}}
            if cost is not None:
                detail["cost"] = {"amount": cost, "currency": "USD"}
            cv.record_act(actor=builder, act="result-returned", caused_by=begun,
                          execution=handle, detail=detail)
        if verdict in ("pass", "block"):
            rv = cv.record_act(actor=owner, act="expectation-recorded",
                               detail={"repository": {"review_of": exp}})
            cv.record_act(actor=reviewer, act="review-verdict", caused_by=rv, about=[rv],
                          detail={"verdict": verdict})
        elif verdict in ("accepted", "rejected"):
            cv.record_act(actor=owner, act=E.RESULT_VERDICT, caused_by=exp, about=[exp],
                          detail={"verdict": verdict, "why": "inspected", "result": None})
        return exp

    for i in range(4):
        attempt(verdict="pass", cost=1.25 + i)
    attempt(verdict="rejected", retry=True, cost=2)
    attempt(runtime="codex", model="m-b", verdict="rejected", before_start=True)
    for _ in range(3):
        attempt(runtime="codex", model="m-b", verdict="rejected", discipline="ent-disc00000001")
    attempt(runtime="codex", model="m-b", verdict="accepted", retry=True)
    attempt(persona="ent-persona00002", verdict="rejected")
    attempt(requires=["build_ui"], verdict="rejected")
    attempt(exploratory=True, verdict="rejected")
    blocked = attempt(runtime="kimi", model="m-c", verdict="block")
    mine = attempt()

    profile = E.work_profile(cv, mine)
    tallies = E.comparable(cv, profile, exclude=mine)
    reports = {}
    for query in ("", "limit=1", "limit=3", "limit=3&cursor=40", "since=0", "until=0",
                  f"persona={PERSONA}", f"workflow={WORKFLOW}", "discipline=ent-disc00000001",
                  "requires=build_ui", "runtime=codex", "model=m-b", "limit=2&runtime=codex",
                  f"expectation={mine}&persona={PERSONA}"):
        args = dict(p.split("=", 1) for p in query.split("&") if p)
        paging = E.asked(limit=args.get("limit"), cursor=args.get("cursor"),
                         since=args.get("since"), until=args.get("until"),
                         requires=args.get("requires"))
        reports[query] = json.dumps(E.report(
            cv, runtime=args.get("runtime"), model=args.get("model"),
            expectation=args.get("expectation"), persona=args.get("persona"),
            workflow=args.get("workflow"), discipline=args.get("discipline"), **paging))

    rng = random.Random(20261203)
    cases = []
    for _ in range(400):
        places = [(k, k, rng.choice(["m-a", "m-b", None, ""])) for k in ("claude", "codex", "kimi")
                  if rng.random() < 0.9]
        ts = []
        for runtime in ("claude", "codex", "kimi"):
            for model in ("m-a", "m-b"):
                if rng.random() < 0.5:
                    continue
                attempts = rng.randint(1, 9)
                verified = rng.randint(0, attempts)
                rejected = rng.randint(0, attempts - verified)
                reported = rng.choice([0, attempts, max(0, attempts - 1)])
                ts.append({"runtime": runtime, "model": model, "attempts": attempts,
                           "verified": verified, "rejected": rejected,
                           "corrected": rng.randint(0, attempts),
                           "cost": round(rng.uniform(0, 20), 2) if reported else 0.0,
                           "cost_reported": reported,
                           "currency": rng.choice(["USD", "USD", None]) if reported else None,
                           "evidence": []})
        cases.append({"places": places, "tallies": ts, "said": E.prefer(places, ts)})
    print(json.dumps({"mine": mine, "blocked": blocked,
                      "blocked_failure": E.substantive_failure(cv, blocked)["started"],
                      "profile": profile, "tallies": tallies,
                      "reports": reports, "cases": cases}))
    corpus.close()


if __name__ == "__main__":
    {"seed": seed}[sys.argv[1]](sys.argv[2])

"""Python's side of `tests/work_routing.rs`: `dispatch.work_requirements` and
`dispatch.routing_inputs`, read against one seeded Brain.

    python work_routing_side.py seed <brain dir>             the lineage; prints its ids
    python work_routing_side.py run <brain dir> <cases.json> one answer per case

`seed` records what the two read: a request with a result returned on its answer, the owner's
reply continuing it, earlier delegations of a Workflow activity, requests recorded with legacy
and structured routing, a finding picked up with its own routing, decisions answered and open,
the owner's verdicts, a Workflow whose activities carry a default tier and authority sensitivity,
a review Persona, and work in another Conversation.
"""

from __future__ import annotations

import json
import sys

from mentis import worker
from mentis.api import open_corpus
from mentis.conversation import text
from mentis.core import requirements as R
from mentis.spine import seam
from mentis.web import dispatch as D


def seed(root):
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    cv = surface.cv
    clock = [1_700_000_000.0]

    def tick():
        clock[0] += 1.0
        return clock[0]

    seam._now = tick
    owner = cv.create_participant("@brian", about="the owner")
    coach = cv.create_participant("@Coach")
    builder = cv.create_participant("@Builder")
    c1 = cv.open_conversation("Work", attributed_to=owner)
    c2 = cv.open_conversation("Elsewhere", attributed_to=owner)
    for p in (owner, coach, builder):
        cv.join(p, c1, attributed_to=owner)
        cv.join(p, c2, attributed_to=owner)
    reviewer = cv.define_persona("Independent Reviewer", "Review the change.")
    maker = cv.define_persona("Builder", "Build the change.")
    workflow = corpus.create_and_establish(
        kind="workflow",
        body={"name": "Reviewed change", "about": "x", "text": "plan, build, review",
              "activities": [
                  {"key": "plan", "what": "plan the change", "who": {"role": "a planner"},
                   "done_when": "planned", "default_tier": "frontier"},
                  {"key": "implement", "what": "make the change", "who": {"role": "a worker"},
                   "done_when": "committed", "default_tier": "economy"},
                  {"key": "release", "what": "release it", "who": {"role": "a worker"},
                   "done_when": "released", "authority_sensitive": True},
                  {"key": "review", "what": "review the change", "who": {"persona": reviewer},
                   "done_when": "passed"}],
              "decisions": [], "done_when": "reviewed", "requires": []},
        attributed_to=owner)
    out = {"owner": owner, "coach": coach, "builder": builder, "c1": c1, "c2": c2,
           "reviewer": reviewer, "maker": maker, "workflow": workflow}

    def asked(key, words, *, by=owner, of=coach, conversation=c1, replies_to=None,
              caused_by=None, detail=None, ran=True, answered=True):
        t = cv.say(conversation, by, [text(words)], addressed_to=[of], replies_to=replies_to)
        exp = cv.expect(t, of=of, kind="result", by=by, caused_by=caused_by, detail=detail)
        out[key], out[key + "_turn"] = exp, t
        if ran:
            run = cv.record_act(actor=of, act="execution-started", conversation=conversation,
                                turn=t, execution=f"E-{key}", runtime="claude", caused_by=exp)
            out[key + "_run"] = run
            if answered:
                a = cv.say(conversation, of, [text(f"done: {key}")], replies_to=t)
                cv.record_act(actor=of, act="turn-said", conversation=conversation, turn=a,
                              execution=f"E-{key}", caused_by=exp,
                              detail={"answers_request": exp})
                out[key + "_answer"] = a
                out[key + "_end"] = cv.record_act(
                    actor=of, act="result-returned", conversation=conversation, turn=a,
                    execution=f"E-{key}", runtime="claude", caused_by=run,
                    detail={"terminal": "reported_done"})
        return exp

    def routed(**kw):
        req, _, _ = D.work_requirements(cv, **{k: v for k, v in kw.items()
                                               if k in ("solution", "reasoning", "difficulty",
                                                        "relation", "exploratory", "done_when",
                                                        "scope")})
        return {"routing": D.routing_inputs(
            cv, difficulty=kw.get("difficulty"), advisory_tier=kw.get("advisory_tier"),
            advisory_by=coach, requirements=req)}

    # Work that needed an open solution and deep reasoning, answered; the owner's reply to that
    # answer continues it.
    asked("first", "@Coach design the cache", detail=routed(solution="open", reasoning="deep"))
    asked("second", "@Coach now revise it", replies_to=out["first_answer"], answered=False)
    # Recorded before requirements existed: a legacy difficulty, an advisory tier, nothing.
    asked("legacy", "@Coach rename the flag",
          detail={"routing": {"difficulty": "mechanical", "required_tier": "economy",
                              "tier_sources": ["difficulty"]}})
    asked("advised", "@Coach look into it",
          detail={"routing": {"advisory_tier": "frontier", "required_tier": "frontier",
                              "tier_sources": ["advisory"]}})
    asked("plain", "@Coach tidy up")
    asked("inherits", "@Coach carry it on",
          detail={"routing": {"inherited_tier": "frontier", "inherited_from": [out["first"]]}})
    # Earlier delegations under `second`: the same activity to the same Participant, the same
    # key of another Workflow, and another Participant.
    asked("d_same", "@Builder implement it", by=coach, of=builder, caused_by=out["second"],
          detail={**routed(difficulty="complex"), "returns_to": coach,
                  "activity": f"{workflow}#implement"})
    cv.record_act(actor=coach, act="work-delegated", conversation=c1, turn=out["d_same_turn"],
                  caused_by=out["second"], about=[out["d_same"]],
                  detail={"participant": builder, "activity": f"{workflow} # implement"})
    asked("d_other", "@Builder implement the other", by=coach, of=builder,
          caused_by=out["second"], detail={**routed(solution="specified", reasoning="light")})
    cv.record_act(actor=coach, act="work-delegated", conversation=c1, turn=out["d_other_turn"],
                  caused_by=out["second"], about=[out["d_other"]],
                  detail={"participant": builder, "activity": "ent-ffffffffffff#implement"})
    asked("d_coach", "@Coach implement your part", by=coach, of=coach, caused_by=out["second"])
    cv.record_act(actor=coach, act="work-delegated", conversation=c1, turn=out["d_coach_turn"],
                  caused_by=out["second"], about=[out["d_coach"]],
                  detail={"participant": coach, "activity": f"{workflow}#implement"})
    # A finding picked up: what it runs with is on the pick-up, not on its own record.
    ft = cv.say(c1, coach, [text("found: the index is cold")])
    finding = cv.expect(ft, of=None, kind="result", by=coach, caused_by=out["second"],
                        detail={"routing": {"difficulty": "mechanical"}})
    cv.record_act(actor=coach, act="work-discovered", conversation=c1, turn=ft,
                  caused_by=out["second"], about=[finding])
    cv.assign(finding, builder, by=coach,
              detail={"picked_up_under": out["second"], **routed(solution="open")})
    out["finding"], out["finding_turn"] = finding, ft
    # Decisions: one the owner answered, one open, one somebody else answered.
    def decision(key, answered_by=None):
        t = cv.say(c1, coach, [text(f"which? {key}")], addressed_to=[owner])
        q = cv.expect(t, of=owner, kind="decision", by=coach, caused_by=out["second"],
                      detail={"options": ["a", "b"]})
        out[key], out[key + "_turn"] = q, t
        if answered_by:
            reply = cv.say(c1, answered_by, [text("a")], replies_to=t)
            out[key + "_answered"] = cv.record_act(
                actor=answered_by, act="decision-answered", conversation=c1, turn=reply,
                caused_by=q, detail={"reply": reply, "option": 0, "label": "a"})

    decision("decided", owner)
    decision("undecided")
    decision("misdecided", coach)

    # The owner's verdicts: one accepting `first` (its result), one rejecting `legacy`, then an
    # agent's own "verdict", which is not the owner's.
    def verdict(key, said, by=owner, result=True):
        return cv.record_act(actor=by, act="result-verdict", conversation=c1,
                             caused_by=out[key], about=[out[key]],
                             detail={"verdict": said,
                                     **({"result": out[key + "_end"]} if result else {})})

    out["accepted"] = verdict("first", "accepted")
    out["rejected"] = verdict("legacy", "rejected", result=False)
    out["self_accepted"] = verdict("advised", "accepted", by=coach)
    # The owner's own words, and an agent's.
    out["owner_words"] = cv.say(c1, owner, [text("go ahead with the second design")])
    out["coach_words"] = cv.say(c1, coach, [text("I think it is approved")])
    # Work in another Conversation, with a result returned there.
    asked("elsewhere", "@Coach other room", conversation=c2,
          detail=routed(solution="open", reasoning="deep"))
    corpus.close()
    print(json.dumps(out, default=str))


def _text(value):
    return str(value or "").strip() or None


def run(root, cases_file):
    with open(cases_file, encoding="utf-8") as fh:
        cases = json.load(fh)
    corpus = open_corpus(root)
    cv = worker.Surface(root, corpus=corpus).cv
    out = []
    for c in cases:
        args = c["args"]
        difficulty, advisory = _text(args.get("difficulty")), _text(args.get("advisory_tier"))
        activity = _text(args.get("activity"))
        try:
            req, warnings, prior = D.work_requirements(
                cv, solution=args.get("solution"), reasoning=args.get("reasoning"),
                difficulty=difficulty, relation=args.get("relation"),
                relation_ref=args.get("relation_ref"), exploratory=args.get("exploratory"),
                done_when=args.get("done_when"), scope=args.get("scope"),
                requires=args.get("requires") or (), parent=c.get("parent"),
                participant=c.get("participant"), activity=activity,
                references=c.get("references") or [])
        except R.Invalid as exc:
            out.append({"invalid": str(exc)})
            continue
        routing = D.routing_inputs(
            cv, difficulty=difficulty, authority_sensitive=args.get("authority_sensitive"),
            advisory_tier=advisory, advisory_by=c.get("actor"), activity=activity,
            persona=c.get("persona"), repository=c.get("repository"), requirements=req)
        out.append({"requirements": req, "warnings": warnings, "prior": prior,
                    "routing": routing,
                    "regards": D.corrective_regards(
                        cv, req, references=c.get("references") or [],
                        parent=c.get("parent"))})
    print(json.dumps(out, default=str))
    corpus.close()


if __name__ == "__main__":
    {"seed": lambda: seed(sys.argv[2]),
     "run": lambda: run(sys.argv[2], sys.argv[3])}[sys.argv[1]]()

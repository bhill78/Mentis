"""Awareness derived from a trusted current run, separately from operation authority.

Call inside the evidence read's transaction, after the worker door authenticates
the live token and binds its corpus. Never accept a tool argument as ``grant``.
The designation is the existing standing intake designation, not another role list.
"""

from __future__ import annotations


def caretaker(corpus, cv, grant: dict) -> dict:
    from mentis.conversation.owner import _owner

    def ordinary(reason):
        return {"caretaker": False, "reason": reason}

    if grant.get("scope") == "manual-session":
        return ordinary("a hand-started session is not a Caretaker run")
    keys = ("participant", "instance", "runtime", "expectation", "conversation", "run")
    if any(not isinstance(grant.get(k), str) or not grant[k] for k in keys):
        return ordinary("missing authenticated run identity")
    # Python grants normally name the path; native handovers omit it because
    # the receiving server binds its own corpus at the authenticated door.
    if grant.get("corpus") is not None and grant["corpus"] not in (
            corpus.root, corpus.corpus_id):
        return ordinary("grant belongs to another corpus")
    start = cv._act(grant["run"])
    asked = cv._act(grant["expectation"])
    if not start or not asked or asked["act"] != "expectation-recorded":
        return ordinary("run or request is absent from this corpus")
    if (start["act"] != "execution-started"
            or start.get("actor") != grant["participant"]
            or start.get("execution") != grant["instance"]
            or start.get("runtime") != grant["runtime"]
            or start.get("caused_by") != grant["expectation"]
            or start.get("conversation") != grant["conversation"]
            or asked.get("conversation") != grant["conversation"]
            or not asked.get("turn") or start.get("turn") != asked["turn"]):
        return ordinary("run identity does not match this corpus's committed start")
    ends = {"execution-stop-asked", "result-returned", "delivery-failed", "result-recovered"}
    if any(a["act"] in ends for a in corpus.operational(caused_by=start["id"])):
        return ordinary("run has ended, was stopped, or its execution was reused")
    starts = [a for a in corpus.operational(execution=grant["instance"])
              if a["act"] == "execution-started"]
    # operational() is in append order, never wall-clock order.
    if starts and starts[-1]["id"] != start["id"]:
        return ordinary("run has ended, was stopped, or its execution was reused")
    owner = _owner(cv)
    if not owner:
        return {"caretaker": False, "reason": "owner is unresolved",
                "detail": "this Brain has no recorded owner", "candidates": []}
    designated = cv.intake_carrier()
    if not designated["resolved"]:
        return {"caretaker": False, **{k: designated[k]
                for k in ("reason", "detail", "candidates")}}
    if designated["participant"] != grant["participant"]:
        return ordinary("run Participant is not the designated Caretaker")
    return {"caretaker": True, "owner": owner,
            "designation": designated["designation"],
            "participant": designated["participant"]}

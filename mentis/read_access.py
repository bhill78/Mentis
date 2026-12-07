"""Awareness derived from a trusted current run, separately from operation authority.

Call inside the evidence read's transaction, after the worker door authenticates
the live token and binds its corpus. Never accept a tool argument as ``grant``.
The designation is the existing standing intake designation, not another role list.

WHO READS AS THE CARETAKER (the authority model; the Rust twin is
``crates/mentis-server/src/read_access.rs``, whose module comment says it in
full). All three, each read from the record, never from a name, a Persona or a
claim:

1. EXECUTION IDENTITY: the live grant of a dispatched run (never a hand-started
   session) matching its committed, unended, unreused ``execution-started``.
2. DESIGNATION: that Participant is the one the single standing intake
   designation names, in a Brain with a recorded owner. The Persona the run
   wears is not consulted: whoever asks chooses it, so it confers nothing.
3. STEWARDSHIP SCOPE (``stewardship``): up the request lineage every request is
   the Caretaker's own until one the OWNER asked for (or a finding the owner
   chose to pursue). A request another Participant asked for ends the walk out
   of scope, so delegating to the Caretaker, with any Persona, never lends its
   reach: that run reads as an ordinary agent.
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
    origin, why_not = stewardship(corpus, cv, grant["expectation"], owner,
                                  designated["participant"])
    if origin is None:
        return ordinary(why_not)
    return {"caretaker": True, "owner": owner,
            "designation": designated["designation"],
            "participant": designated["participant"],
            "origin": origin}


#: How far up a request lineage the stewardship walk reads.
MOST_LEVELS = 64


def stewardship(corpus, cv, request, owner, caretaker) -> tuple[str | None, str]:
    """``(origin, "")`` when ``request`` lies in the designated Caretaker's
    stewardship, else ``(None, why_not)``. Bounded and fail-closed.

    Each request is judged by WHO ASKED FOR IT, as ``delegate`` reads it: its
    actor, except a finding the owner explicitly chose to pursue, which the
    owner asked for. Acts between requests are walked through by
    ``caused_by``. A request the Caretaker recorded with no request above it
    is followed to the run it was recorded in, so work the Caretaker
    originates is in scope exactly when the run that originated it was."""
    from mentis.operational import owner_selected
    seen = []
    cur = request
    while cur:
        if cur in seen or len(seen) >= MOST_LEVELS:
            return None, "the request lineage loops or is too deep to read as stewardship"
        seen.append(cur)
        act = cv._act(cur)
        if not act:
            return None, "the request lineage leaves the record"
        if act["act"] != "expectation-recorded":
            cur = act.get("caused_by")
            continue
        if cv.is_finding(act["id"]):
            chosen = owner_selected(cv, act["id"])
            if chosen and chosen.get("actor") == owner:
                return act["id"], ""
        who = act.get("actor")
        if who and who == owner:
            return act["id"], ""
        if not who or who != caretaker:
            return None, ("the request was asked of the Caretaker by another "
                          "Participant, not by the owner or a Caretaker line: "
                          "it reads as an ordinary agent's")
        if act.get("caused_by"):
            cur = act["caused_by"]
            continue
        execution = act.get("execution")
        if not execution:
            return None, "a request the Caretaker recorded outside any run of its own"
        started = None
        for a in corpus.operational(execution=execution):    # append order
            if a["id"] == act["id"]:
                break
            if a["act"] == "execution-started":
                started = a
        if not started or started.get("actor") != caretaker:
            return None, ("a request the Caretaker recorded in no run of its "
                          "own the record holds")
        cur = started.get("caused_by")
        if not cur:
            return None, "the Caretaker run that recorded it carried no request"
    return None, "the request lineage names no request"

"""Request-bound detached verdicts. Nothing here starts or monitors a process."""
from __future__ import annotations

import hashlib
import hmac
import re
import secrets
import time

ARMED = "detached-armed"
REPORTED = "detached-reported"
RESULTS = ("succeeded", "failed", "rolled_back", "unknown")

#: THE LONGEST A DETACHED HELPER IS WAITED FOR, and the deadline of one armed
#: without asking for a shorter one. A helper that has not reported by its
#: deadline no longer counts as something that will continue the request: that
#: is decided when the record is read (`expired`), never by a timer, and a
#: late report is still taken and still resumes the work. Arms recorded before
#: deadlines existed are read with this one, counted from when they were armed.
DEADLINE_MOST_S = 6 * 3600


def deadline_of(arm_act) -> float:
    """When this arm's helper stops counting as live, from its own record."""
    detail = arm_act.get("detail") or {}
    at = detail.get("expires_at")
    most = (arm_act.get("at") or 0) + DEADLINE_MOST_S
    return min(at, most) if isinstance(at, (int, float)) else most


def live(operation, now=None) -> bool:
    """An armed operation that may still report: unreported and in time."""
    return not operation.get("report") and not expired(operation, now)


def expired(operation, now=None) -> bool:
    """Unreported past its deadline: nothing will continue the work from it."""
    if operation.get("report"):
        return False
    return (now if now is not None else time.time()) > operation["deadline"]


def report_path(path):
    match = re.fullmatch(r"/api/detached/(opr-[A-Za-z0-9-]+)/report", path)
    return match.group(1) if match else None


def operations(cv, expectation):
    """Public, read-only projection; the report secret is never projected."""
    own = cv._own_acts(expectation)
    reports = {a["detail"]["operation"]: a for a in own if a["act"] == REPORTED}
    now = time.time()
    out = []
    for a in own:
        if a["act"] != ARMED:
            continue
        deadline = deadline_of(a)
        op = {"operation": a["id"], "what": a["detail"]["what"],
              "result_location": a["detail"]["result_location"],
              "pid": a["detail"].get("pid"), "arming_post": a["turn"],
              "armed_at": a["at"], "deadline": deadline,
              "report_to": a["detail"].get("report_to"),
              "report": reports.get(a["id"])}
        op["expired"] = expired(op, now)
        op["status"] = (
            "reported: " + reports[a["id"]]["detail"]["result"]
            if a["id"] in reports else
            f"expired: armed {a['at']}, no report by its deadline {deadline}"
            if op["expired"] else
            f"armed {a['at']}, no report yet (deadline {deadline})")
        out.append(op)
    return out


def arm(cv, expectation, *, actor, execution, runtime, what,
        result_location, arming_post, pid=None, expires_in=None,
        report_at=None):
    """Record an armed helper, with its deadline and where it reports.

    `expires_in` (seconds) may only shorten the deadline: at most, and by
    default, `DEADLINE_MOST_S`. `report_at` is the address this server answers
    at, which the caller takes from the server and never from the agent, so
    the helper is handed the one place its token is good for."""
    exp = cv._act(expectation)
    if not exp or exp["act"] != "expectation-recorded":
        raise ValueError("arm_detached needs the request this run carries")
    if not isinstance(what, str) or not what.strip() or not isinstance(
            result_location, str) or not result_location.strip():
        raise ValueError("say what is detached and where its result will appear")
    if pid is not None and (type(pid) is not int or pid <= 0):
        raise ValueError("pid is a positive integer if known")
    if expires_in is None:
        expires_in = DEADLINE_MOST_S
    if (isinstance(expires_in, bool) or not isinstance(expires_in, (int, float))
            or not 0 < expires_in <= DEADLINE_MOST_S):
        raise ValueError("expires_in is a number of seconds, more than 0 and "
                         f"at most {DEADLINE_MOST_S} (6 hours)")
    report_url = None
    if isinstance(report_at, str) and report_at.strip():
        report_url = report_at.strip().rstrip("/") + "/api/detached/{op}/report"
    posts = cv.corpus.read([arming_post]) if isinstance(arming_post, str) else []
    if (not posts or not cv._is(posts[0], "contribution")
            or cv.conversation_of(arming_post) != exp["conversation"]
            or posts[0].get("attributed_to") != actor):
        raise ValueError("arming_post must be your promise post in this request's conversation")
    # AND WITHIN THE THREAD OF THE REQUEST BEING ARMED (review R2): a promise
    # post of other work would put this operation's report under that work.
    from mentis.conversation import threads
    misplaced = threads.placement_refusal(
        cv, expectation, arming_post, participant=None,
        what="arm a detached operation of this request from it")
    if misplaced:
        raise ValueError(misplaced)
    token = secrets.token_urlsafe(32)
    with cv.corpus.atomic():
        if cv.expectation_state(expectation)["satisfied_by"]:
            raise ValueError("cannot arm detached work on a met or withdrawn request")
        starts = [a for a in cv._own_acts(expectation)
                  if a["act"] == "execution-started" and a.get("execution") == execution]
        order = cv._write_order([a["id"] for a in starts])
        arming_run = max(starts, key=lambda a: order[a["id"]])["id"] if starts else None
        operation = cv.record_act(
            actor=actor, act=ARMED, conversation=exp["conversation"],
            turn=arming_post, execution=execution, runtime=runtime,
            caused_by=expectation, about=[expectation, arming_post],
            because=what.strip(), detail={"what": what.strip(),
                "result_location": result_location.strip(), "pid": pid,
                "arming_run": arming_run,
                "expires_at": time.time() + expires_in,
                **({"report_to": report_at.strip().rstrip("/")}
                   if report_url else {}),
                "token_hash": hashlib.sha256(token.encode()).hexdigest()})
    deadline = deadline_of(cv._act(operation))
    return {"ok": True, "operation": operation, "expectation": expectation,
            "report_token": token, "report_path": f"/api/detached/{operation}/report",
            **({"report_url": report_url.format(op=operation)}
               if report_url else {}),
            "expires_at": deadline,
            "note": "Give report_token and report_url only to this helper: "
                    "report_url is this server's own address, so it reports "
                    "nowhere else. It can report once. If it has not reported "
                    "by expires_at, it no longer counts as continuing this "
                    "request. Mentis does not start, monitor or check it."}


def stopped_by_owner(cv, operation):
    """A token never overrides Stop on the run that armed its helper."""
    arm = cv._act(operation)
    run = ((arm or {}).get("detail") or {}).get("arming_run")
    return bool(run and cv._c.operational(
        act="execution-stop-asked", caused_by=run))


def report(st, operation, body):
    """One token, one verdict, one reply. Resume only via claim_resumption."""
    cv = st.cv
    with cv.corpus.atomic():
        arm = cv._act(operation)
        token = body.get("token")
        if (not arm or arm["act"] != ARMED or not isinstance(token, str)
                or not hmac.compare_digest(
                    arm["detail"]["token_hash"], hashlib.sha256(token.encode()).hexdigest())):
            raise PermissionError("no armed operation with this report token")
        parent = arm["caused_by"]
        if any(a["act"] == REPORTED and a["detail"].get("operation") == operation
               for a in cv._own_acts(parent)):
            raise PermissionError("this operation has already reported; the token is spent")
        result, summary = body.get("result"), body.get("summary")
        evidence = body.get("evidence", [])
        if result not in RESULTS or not isinstance(summary, str) or not summary.strip():
            raise ValueError("report result is succeeded|failed|rolled_back|unknown, with a summary")
        if not isinstance(evidence, list) or not all(isinstance(e, str) for e in evidence):
            raise ValueError("evidence is a list of paths, commits or record ids")
        from mentis.conversation import text
        turn = cv.say(arm["conversation"], arm["actor"], [text(
            f"Detached operation {operation} on request {parent}: {result}\n\n"
            + summary.strip() + "\n\n" + "\n".join(evidence))],
            replies_to=arm["turn"], written_by="detached-report")
        act = cv.record_act(
            actor=arm["actor"], act=REPORTED, conversation=arm["conversation"],
            turn=turn, caused_by=parent, about=[operation, parent, arm["turn"]],
            because=summary.strip(), detail={"operation": operation, "result": result,
                "summary": summary.strip(), "evidence": evidence,
                "arming_post": arm["turn"], "expectation": parent,
                "reported_by": "operation-token"})
        # Spend the token and claim the handoff together: a restart cannot
        # leave a consumed report token without its resumption decision.
        resumed = cv.claim_resumption(parent, event={"kind": REPORTED,
            "operation": operation, "report": act, "arming_post": arm["turn"],
            "expectation": parent})
    # Dispatch only after both records are durable, as for returning children.
    if resumed:
        from mentis.web.dispatch import _resume
        _resume(st, parent, resumed)
    return {"ok": True, "operation": operation, "report": act, "turn": turn,
            "expectation": parent, "resumed": resumed}

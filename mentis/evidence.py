"""Recorded outcome facts per attempt; no scores or suitability promotion.

An execution handle can be reused. Attribution therefore follows the start
act and write order, including an explicit result reference on owner verdicts.
An exit, or an agent's claim of success, never becomes recorded success here.
"""
from __future__ import annotations

from collections import defaultdict
import json

RESULT_VERDICT = "result-verdict"
LEVELS = ("claimed", "recorded", "verified", "owner_accepted", "owner_rejected",
          "no_claim")
FAILURE_CLASSES = ("substantive", "infrastructure", "quota", "permission",
                   "cancelled", "interrupted", "capability_missing", "no_claim",
                   "unclassified")
CAUSE_KINDS = ("model_suitability", "runtime", "tooling", "context", "workflow",
               "coordination", "environment", "requirements", "verification",
               "unknown")
CAUSE_CERTAINTIES = ("finding", "hypothesis")
_ACTS = ("expectation-recorded", "execution-started", "delivery-failed",
         "result-returned", "result-recovered", "outcome-claimed", "expectation-met",
         "review-verdict", RESULT_VERDICT, "execution-stop-asked")


def requirement_profile(request=None, start=None) -> dict:
    """Group by requirement values, never by provenance or unique lineage ids."""
    rd, sd = (request or {}).get("detail") or {}, (start or {}).get("detail") or {}
    routing = {**(rd.get("routing") or {}), **(sd.get("routing") or {})}
    req = sd.get("requirements") or routing.get("requirements") or rd.get("requirements") or {}

    def value(key, default):
        got = req.get(key, default)
        return got.get("value", default) if isinstance(got, dict) else got

    # THE SAME READING AS `requirements.COMPAT` (`bounded` is scope, so its
    # solution is unstated), with "unstated" where a word says nothing.
    from mentis.core.requirements import COMPAT
    solution, reasoning = (x or "unstated" for x in COMPAT.get(
        routing.get("difficulty") or rd.get("difficulty"), (None, None)))
    return {"solution": value("solution", solution),
            "reasoning": value("reasoning", reasoning),
            "relation": value("relation", "new"),
            "exploratory": value("exploratory", False),
            "requires": sorted(set(req.get("requires") or routing.get("requires")
                                   or rd.get("requires") or ()))}


def failure_class(failure) -> str:
    """Classify actual dispatch end/pre-start fields, keeping unknowns unknown."""
    d = (failure or {}).get("detail") or {}
    ev = d.get("runtime_evidence") or {}
    kind = str(ev.get("error_kind") or "").lower()
    terminal = str(d.get("terminal") or "").lower()
    stop = str(ev.get("stop_reason") or "").lower()
    text = " ".join(str(x or "") for x in (
        (failure or {}).get("because"), d.get("error"), ev.get("error"))).lower()
    explicit = d.get("failure_classification")
    if (kind in ("rate_limited", "quota", "quota_exhausted") or explicit == "quota"
            or (d.get("before_execution_started") and any(s in text for s in (
                "every eligible runtime is exhausted", "held after a quota failure",
                "quota hold", "hit its quota")))):
        return "quota"
    if terminal == "cancelled" or stop == "cancelled":
        return "cancelled"
    if terminal == "interrupted" or kind == "server_restart":
        return "interrupted"
    if (kind in ("permission_denied", "consent_denied", "permission_refused", "consent_refused")
            or ev.get("denied") or explicit == "permission"
            or any(s in text for s in ("permission denied", "permission refused",
                                       "consent refused", "consent denied"))):
        return "permission"
    requested = d.get("requested") or {}
    if (kind == "capability_missing" or explicit == "capability_missing"
            or (d.get("before_execution_started") and requested.get("requires")
                and any(s in text for s in ("no available runtime can be given this work",
                                            "no runtime left to choose from is known to have",
                                            "unsupported", "unknown capability",
                                            "unconfirmed_capabilities", "capability")))):
        return "capability_missing"
    if (d.get("terminated_by") or kind in ("backend_exited", "backend_unavailable")
            or "timeout" in kind or terminal == "stopped_at_deadline"
            or d.get("before_execution_started") or explicit == "infrastructure"):
        return "infrastructure"
    if explicit in FAILURE_CLASSES:
        return explicit
    return "unclassified"


def validate_causes(causes, *, recorded_by: str) -> list[dict]:
    """Validate cause facts for a write, without closing the vocabulary.

    The owner-established vocabulary is offered by ``CAUSE_KINDS``.  ``kind``
    deliberately remains an open string: a later analytical term is data, not
    a Brain migration or a new authority mechanism.
    """
    if causes is None:
        return []
    if not isinstance(causes, list):
        raise ValueError("causes must be a list")
    out = []
    for i, cause in enumerate(causes):
        if not isinstance(cause, dict):
            raise ValueError(f"causes[{i}] must be an object")
        kind = cause.get("kind")
        certainty = cause.get("certainty")
        evidence = cause.get("evidence")
        if not isinstance(kind, str) or not kind.strip():
            raise ValueError(f"causes[{i}].kind must be a non-empty string")
        if certainty not in CAUSE_CERTAINTIES:
            raise ValueError(f"causes[{i}].certainty is finding or hypothesis")
        if not isinstance(evidence, str) or not evidence.strip():
            raise ValueError(f"causes[{i}].evidence must name a record")
        out.append({"kind": kind.strip(), "certainty": certainty,
                    "recorded_by": recorded_by, "evidence": evidence.strip()})
    return out


def terminal_causes(failure, *, evidence: str) -> list[dict]:
    """Causes Mentis can establish from a recorded failed terminal.

    This is intentionally narrow.  It never guesses that a model, context, or
    workflow caused a failure.  Runtime-originated failures and host/process
    failures are the two observations the terminal itself can establish.
    """
    d = (failure or {}).get("detail") or {}
    ev = d.get("runtime_evidence") or {}
    kind = str(ev.get("error_kind") or "").lower()
    terminal = str(d.get("terminal") or "").lower()
    classified = failure_class(failure)
    cause = None
    if (d.get("terminated_by") or kind == "server_restart"
            or terminal == "interrupted"):
        cause = "environment"
    elif classified in ("quota", "permission", "capability_missing"):
        cause = "runtime"
    elif classified == "infrastructure":
        cause = ("runtime" if (kind in ("backend_exited", "backend_unavailable")
                               or "timeout" in kind
                               or terminal == "stopped_at_deadline")
                 else "environment")
    return ([{"kind": cause, "certainty": "finding", "recorded_by": "mentis",
              "evidence": evidence}] if cause else [])


def causes_on(act) -> list[dict]:
    """Cause records carried by an act, plus narrow legacy terminal inference."""
    d = (act or {}).get("detail") or {}
    found = []
    for cause in d.get("causes") or ():
        if (isinstance(cause, dict) and isinstance(cause.get("kind"), str)
                and cause.get("certainty") in CAUSE_CERTAINTIES
                and isinstance(cause.get("recorded_by"), str)
                and isinstance(cause.get("evidence"), str)):
            found.append({k: cause[k] for k in
                          ("kind", "certainty", "recorded_by", "evidence")})
    if (act or {}).get("act") == "delivery-failed":
        for derived in terminal_causes(act, evidence=act["id"]):
            if not any(all(cause.get(k) == derived[k] for k in
                           ("kind", "certainty", "recorded_by")) for cause in found):
                found.append(derived)
    unique = []
    for cause in found:
        if cause not in unique:
            unique.append(cause)
    return unique


def per_execution(cv, *, expectation=None) -> list[dict]:
    """Evidence for each recorded start (and separately failures before start).

    Review targets/independence follow the existing completion projection.
    Later facts with an explicit result/claim reference stay with that attempt.
    Unscoped request verdicts attach to its latest attempt at the time stated.

    SCOPED WHEN ASKED ABOUT ONE EXPECTATION (incident 2026-11-28: under four
    or five agents this was 40% of the server's GIL, read once per prior
    request on every delegate). Asked about `expectation`, it reads only what
    that expectation's answer depends on (`_scoped_reads`), by indexed reads,
    never the whole record; the answer is the whole-record answer filtered to
    it (`tests/test_evidence_scoped.py` holds the two equal). Unscoped, it
    reads the whole record as it always did.
    """
    if expectation is not None and hasattr(cv, "_write_order"):
        acts, positions, requests, verdicts = _scoped_reads(cv, expectation)
    else:
        acts, positions, requests, verdicts = _whole_reads(cv)
    rows = _attempts(acts, positions, requests, verdicts)
    return [r for r in rows if expectation is None or r["expectation"] == expectation]


def _whole_reads(cv):
    """The whole record's acts, in write order: what the unscoped answer reads."""
    from mentis.operational.completion import verdict_index
    acts = cv.history(act=_ACTS)
    positions = {a["id"]: i for i, a in enumerate(acts)}
    requests = {a["id"]: a for a in acts if a["act"] == "expectation-recorded"}
    return acts, positions, requests, verdict_index(cv)


_STARTED = "execution-started"
_FACTS = ("outcome-claimed", "expectation-met", "delivery-failed",
          "result-returned", "result-recovered", "execution-stop-asked")


class _Requests:
    """`{id: expectation-recorded act}` over the whole record, answered one id
    at a time by its (indexed) id: what the whole-record dict says of every
    id, without reading every request."""

    def __init__(self, cv):
        self._cv, self._known = cv, {}

    def _get(self, rid):
        if not isinstance(rid, str) or not rid:
            return None
        if rid not in self._known:
            a = self._cv._act(rid)
            self._known[rid] = (a if a and a.get("act") == "expectation-recorded"
                                else None)
        return self._known[rid]

    def __contains__(self, rid):
        return self._get(rid) is not None

    def get(self, rid, default=None):
        got = self._get(rid)
        return default if got is None else got


def _naming(cv, target, kinds, otherwise):
    """The acts naming `target` by these reference kinds, from the reference
    index (`Store.operational_naming`: indexed reads only); `otherwise()`
    where this Brain's index cannot answer."""
    ask = getattr(getattr(cv, "_c", None), "operational_naming", None)
    got = ask(target, kinds=kinds) if ask is not None else None
    return otherwise() if got is None else got


def _about(cv, target, acts):
    """`cv.history(about=target, act=acts)`, from the reference index."""
    return _naming(cv, target, [f"act:{a}" for a in acts],
                   lambda: cv.history(about=target, act=tuple(acts)))


def _scoped_reads(cv, expectation):
    """What `per_execution(cv, expectation=X)` depends on, and nothing else.

    CLOSED UNDER ATTRIBUTION. X's rows are its starts. A fact reaches one by
    its `reconciled_from`, by its `caused_by` (a start), by its run handle
    (`execution`, else `detail.claimed_by`) or -- a met naming only the
    request -- by the request's latest start. So the set holds X's starts,
    what X's lineage holds (`_own_acts`: under X and under its starts), what
    names X in `about`, every start and fact on its starts' handles, and
    then, until nothing is added, what decides whether each act in the set is
    X's: the start that caused it, and the act it reconciles from -- which is
    attributed EXACTLY (every start on its handle, and for a met every start
    of its request), since the fact follows it. Each act in the set is
    therefore X's exactly when the whole record says it is. Review verdicts
    are `_scoped_verdicts`. The write order is the record's own (`seq`).

    Two shapes are not found, and no writer makes either: a fact with no
    `execution` naming one of X's handles only in `detail.claimed_by`
    (`claimed_by` is written beside the same `execution`), and a fact that
    reconciles from one of X's acts while lying outside X's lineage, off X's
    handles and not naming X in `about` (`completion.reconcile` writes the
    met under the claim's request, on the claim's handle). Either would be
    found only by scanning every act's detail."""
    requests = _Requests(cv)
    got, pending, asked, exact = {}, [], set(), set()

    def take(a, *, must=False):
        if not a or a.get("act") not in _ACTS:
            return
        if must and a["id"] not in exact:
            exact.add(a["id"])
            if a["id"] in got:
                pending.append(a)        # look at it again, exactly
        if a["id"] not in got:
            got[a["id"]] = a
            pending.append(a)

    def starts_of(request, *, about=True):
        if isinstance(request, str) and ("request", request) not in asked:
            asked.add(("request", request))
            for a in cv.history(caused_by=request, act=_STARTED):
                take(a)
            if about:
                for a in _about(cv, request, (_STARTED,)):
                    take(a)

    def starts_on(handle):
        if isinstance(handle, str) and handle and ("handle", handle) not in asked:
            asked.add(("handle", handle))
            for a in cv.history(execution=handle, act=_STARTED):
                take(a)

    take(cv._act(expectation))
    starts_of(expectation, about=False)
    # ONE read of what names X in `about`: older starts, verdicts, facts.
    for a in _about(cv, expectation, (_STARTED, RESULT_VERDICT, *_FACTS)):
        take(a)
    for a in cv._own_acts(expectation):
        take(a)
    mine = [a for a in got.values() if a["act"] == _STARTED]
    for s in mine:
        # A start found by `about` (older records) keeps its facts under
        # it, outside X's own lineage.
        for b in cv._children(s["id"]):
            take(b)
    handles = {s["execution"] for s in mine if s.get("execution")}
    for h in sorted(handles):
        starts_on(h)
        for a in cv.history(execution=h, act=(*_FACTS, RESULT_VERDICT)):
            take(a)
    # WHERE EACH ACT IS ATTRIBUTED. Every fact needs the start that caused it
    # (else the whole record's `by_start` would differ) and the act it
    # reconciles from, which must be attributed EXACTLY -- to its own row or
    # to none -- because the fact follows it. Such an act, and any fact that
    # could reach X by its handle (caused by X, or by no request), has every
    # start on its handle; an exact met, every start of its request.
    while pending:
        a = pending.pop()
        name, d = a["act"], a.get("detail") or {}
        if name not in _FACTS:
            if name == RESULT_VERDICT and isinstance(d.get("result"), str):
                take(cv._act(d["result"]))
            continue
        if d.get("reconciled_from"):
            take(cv._act(d["reconciled_from"]), must=True)
        cause = a.get("caused_by")
        cause_act = cv._act(cause) if isinstance(cause, str) and cause else None
        if cause_act and cause_act["act"] == _STARTED:
            take(cause_act)
        must = a["id"] in exact
        if must or cause == expectation or cause not in requests:
            starts_on(a.get("execution") or d.get("claimed_by"))
        if must and name == "expectation-met":
            starts_of(cause)
    verdicts = _scoped_verdicts(cv, expectation)
    ids = set(got) | {v["id"] for v in verdicts}
    for v in verdicts:
        r = next((r for r in v.get("about") or () if r in requests), v.get("caused_by"))
        if r in requests:
            ids.add(r)
    positions = cv._write_order(sorted(ids))
    acts = sorted((a for a in got.values() if a["id"] in positions),
                  key=lambda a: positions[a["id"]])
    return acts, positions, requests, {expectation: verdicts}


def _scoped_verdicts(cv, expectation) -> list[dict]:
    """`completion.verdict_index(cv).get(expectation)`, read from only the
    requests that may review it: those its own lineage holds (it is their
    enclosing work) and those declaring it `review_of`."""
    from mentis.operational.completion import (REVIEW_VERDICT, _enclosing_work,
                                               is_review_work)
    candidates = {a["id"]: a for a in cv._own_acts(expectation)
                  if a["act"] == "expectation-recorded"}
    for a in _naming(cv, expectation, ["detail:expectation-recorded"], lambda: cv.history(
            act="expectation-recorded", detail_names=expectation)):
        repo = (a.get("detail") or {}).get("repository")
        if isinstance(repo, dict) and repo.get("review_of") == expectation:
            candidates[a["id"]] = a
    found = {}
    for rid, ra in candidates.items():
        if rid == expectation:
            continue
        repo = (ra.get("detail") or {}).get("repository")
        if not (isinstance(repo, dict) and repo.get("review_of") == expectation) \
                and _enclosing_work(cv, rid) != expectation:
            continue
        if not is_review_work(cv, rid):
            continue
        for v in (*cv.history(caused_by=rid, act=REVIEW_VERDICT),
                  *_about(cv, rid, (REVIEW_VERDICT,))):
            if ((v.get("about") or [None])[0] or v.get("caused_by")) == rid:
                found[v["id"]] = v
    if not found:
        return []
    seq = cv._write_order(list(found))
    return sorted(found.values(), key=lambda v: seq.get(v["id"], -1))


def _attempts(acts, positions, requests, verdicts) -> list[dict]:
    """Every attempt these acts record, with its evidence, in write order."""
    attempts, by_start = [], {}
    for a in acts:
        if a["act"] != "execution-started":
            continue
        request = a.get("caused_by")
        if request not in requests:
            request = next((r for r in a.get("about") or () if r in requests), request)
        d = a.get("detail") or {}
        row = {"started": a["id"], "execution": a.get("execution"),
               "expectation": request, "participant": a.get("actor"),
               "runtime": a.get("runtime"), "model": d.get("effective_model"),
               "effort": d.get("selected_effort") or d.get("requested_effort"),
               "requirements": requirement_profile(requests.get(request), a),
               "level": None, "failure_class": None, "evidence": [], "causes": [],
               "outcome_unclaimed": None,
               "reconciled_by": [], "before_start": False}
        attempts.append(row)
        by_start[a["id"]] = row
    by_request, by_execution = defaultdict(list), defaultdict(list)
    for row in attempts:
        by_request[row["expectation"]].append(row)
        if row["execution"]:
            by_execution[row["execution"]].append(row)
    attributed = dict(by_start)

    def preceding(rows, act):
        return next((r for r in reversed(rows)
                     if positions[r["started"]] <= positions[act["id"]]), None)

    def target(a):
        d = a.get("detail") or {}
        if d.get("reconciled_from") in attributed:
            return attributed[d["reconciled_from"]]
        if a.get("caused_by") in by_start:
            return by_start[a["caused_by"]]
        execution = a.get("execution") or d.get("claimed_by")
        rows = by_execution.get(execution, ()) if execution else ()
        request = a.get("caused_by")
        if request in requests:
            rows = [r for r in rows if r["expectation"] == request]
        return preceding(rows, a)

    facts = defaultdict(list)
    for a in acts:
        name, d = a["act"], a.get("detail") or {}
        if name not in ("outcome-claimed", "expectation-met", "delivery-failed",
                        "result-returned", "result-recovered", "execution-stop-asked"):
            continue
        row = target(a)
        if row is None and name == "delivery-failed" and d.get("before_execution_started"):
            request = a.get("caused_by")
            row = {"started": None, "execution": None, "expectation": request,
                   "participant": a.get("actor"),
                   "runtime": a.get("runtime") or (d.get("requested") or {}).get("runtime"),
                   "model": None, "effort": None,
                   "requirements": requirement_profile(requests.get(request)),
                   "level": None, "failure_class": None, "evidence": [], "causes": [],
                   "outcome_unclaimed": None,
                   "reconciled_by": [], "before_start": True}
            attempts.append(row)
        # Older met acts sometimes name only the request. They can describe
        # its current attempt, but are kept distinct from an agent claim.
        if row is None and name == "expectation-met":
            row = preceding(by_request.get(a.get("caused_by"), ()), a)
        if row is not None:
            attributed[a["id"]] = row
            facts[id(row)].append(a)

    for a in acts:
        if a["act"] != RESULT_VERDICT:
            continue
        d = a.get("detail") or {}
        request = next((r for r in a.get("about") or () if r in requests), a.get("caused_by"))
        row = (attributed.get(d["result"]) if d.get("result") else
               preceding(by_request.get(request, ()), a))
        if row is not None and row["expectation"] == request:
            facts[id(row)].append(a)

    for request, reviews in verdicts.items():
        for a in reviews:
            if a["id"] not in positions:
                continue
            # A review begun before a retry judges the earlier attempt even
            # when the reviewer returns after that retry has started.
            review_request = next((r for r in a.get("about") or () if r in requests),
                                  a.get("caused_by"))
            row = preceding(by_request.get(request, ()), requests.get(review_request, a))
            if (row is not None and a.get("actor")
                    and a["actor"] != row["participant"]
                    and (not a.get("execution") or a["execution"] != row["execution"])):
                facts[id(row)].append(a)

    for row in attempts:
        own = sorted(facts[id(row)], key=lambda a: positions[a["id"]])
        row["evidence"] = [a["id"] for a in own]
        levels = set()
        latest_review, latest_owner = None, None
        failures, ended, stopped = [], [], False
        for a in own:
            name, d = a["act"], a.get("detail") or {}
            for cause in causes_on(a):
                if cause not in row["causes"]:
                    row["causes"].append(cause)
            if name == "outcome-claimed":
                levels.add("claimed")
            elif name == "expectation-met":
                levels.add("recorded")
                if d.get("reconciled_by"):
                    row["reconciled_by"].append(d["reconciled_by"])
            elif name == "review-verdict":
                latest_review = d.get("verdict")
            elif name == RESULT_VERDICT:
                latest_owner = d.get("verdict")
            elif name == "delivery-failed":
                failures.append(a)
                ended.append(a)
            elif name in ("result-returned", "result-recovered"):
                ended.append(a)
            elif name == "execution-stop-asked":
                stopped = True
        if latest_review == "pass":
            levels.add("verified")
        row["level"] = next((x for x in reversed(LEVELS[:3]) if x in levels), None)
        if latest_owner in ("accepted", "rejected"):
            row["level"] = "owner_" + latest_owner
        row["review_verdict"] = latest_review
        row["owner_verdict"] = latest_owner
        row["facts"] = sorted(levels, key=LEVELS.index)
        no_claim = (not row["before_start"] and bool(ended)
                    and not levels.intersection(("claimed", "recorded", "verified")))
        if no_claim:
            unclaimed = (ended[-1].get("detail") or {}).get("outcome_unclaimed")
            row["outcome_unclaimed"] = (unclaimed if isinstance(unclaimed, dict)
                                         else {"kind": "missing"})
            if row["level"] is None:
                row["level"] = "no_claim"
        if latest_owner == "rejected" or (latest_owner is None and latest_review == "block"):
            row["failure_class"] = "substantive"
        elif stopped:
            row["failure_class"] = "cancelled"
        elif failures:
            row["failure_class"] = failure_class(failures[-1])
        elif no_claim and row["level"] == "no_claim":
            row["failure_class"] = "no_claim"
    attempts.sort(key=lambda r: positions[r["started"] or r["evidence"][0]])
    return attempts


def classify(cv, execution) -> dict | None:
    """Most recent attempt for a handle, or the exact execution-started id."""
    rows = [r for r in per_execution(cv)
            if r["started"] == execution or r["execution"] == execution]
    return rows[-1] if rows else None


#: A page of the unscoped report: how many dispatch acts it reads, newest
#: first (`report`). Its cost follows the page, never the record's history.
PAGE_DEFAULT = 25
PAGE_MOST = 100
#: What a page reads, each by the act index (`idx_operational_act`, act then
#: seq) newest first: every attempt starts with one of these.
_PAGED = (_STARTED, "delivery-failed")


class EvidenceAsk(ValueError):
    """A question the evidence report cannot take, in the words it answers."""


def _digits(text, *, point=False) -> bool:
    head, dot, tail = text.partition(".") if point else (text, "", "")
    return (head.isascii() and head.isdigit()
            and (not dot or (tail.isascii() and tail.isdigit())))


def asked(*, limit=None, cursor=None, since=None, until=None, requires=None) -> dict:
    """The report's paging and scope words, read alike by every door: a
    `limit` of 1..PAGE_MOST, a `cursor` this report gave, `since`/`until` in
    seconds since the epoch (digits, one optional point), `requires` as
    comma-separated capability names."""
    got = {}
    if limit is not None:
        if not _digits(limit) or not 1 <= int(limit) <= PAGE_MOST:
            raise EvidenceAsk(f"limit is a whole number from 1 to {PAGE_MOST}")
        got["limit"] = int(limit)
    if cursor is not None:
        if not _digits(cursor) or int(cursor) > 2**63 - 1:
            raise EvidenceAsk("cursor is not one this report gave")
        got["cursor"] = int(cursor)
    for name, value in (("since", since), ("until", until)):
        if value is not None:
            if not _digits(value, point=True):
                raise EvidenceAsk(f"{name} is seconds since the epoch")
            got[name] = float(value)
    if requires is not None:
        got["requires"] = sorted({r.strip() for r in requires.split(",") if r.strip()})
    return got


def _page(cv, *, limit=None, cursor=None, since=None, until=None):
    """One page of attempts, newest dispatch acts first, and its account.

    A page is at most `limit` acts of `_PAGED`, read newest first below
    `cursor` (a `seq`) by the act index, each kind with its own LIMIT, so it
    reads the same few rows however long the record is. `since` ends the
    page at the first act older than it (acts are appended in time); `until`
    passes over newer ones, which the page still counts as read. Each act's
    request is answered by `per_execution(expectation=...)`, the scoped read
    that equals the whole record's answer, and only the attempts whose own
    start (or before-start failure) is on this page are kept, so paging the
    record through counts every attempt exactly once."""
    n = limit or PAGE_DEFAULT
    cursor = None if cursor is None else int(cursor)     # the opaque text it gave
    found = []
    for name in _PAGED:
        found += cv.history(act=name, before_seq=cursor, newest_first=True, limit=n + 1)
    seq = cv._write_order([a["id"] for a in found])
    found.sort(key=lambda a: seq[a["id"]], reverse=True)
    more = len(found) > n
    found, read = found[:n], []
    for a in found:
        if since is not None and a["at"] < since:
            more = False
            break
        read.append(a)
    requests, mine, order = _Requests(cv), {}, []
    for a in read:
        if until is not None and a["at"] > until:
            continue
        d = a.get("detail") or {}
        if a["act"] != _STARTED and not d.get("before_execution_started"):
            continue
        # THE REQUEST `_attempts` NAMES: its cause, else the request it is
        # about, else its cause whatever that is.
        request = a.get("caused_by")
        if a["act"] == _STARTED and request not in requests:
            request = next((r for r in a.get("about") or () if r in requests), request)
        if not isinstance(request, str) or not request:
            continue
        if request not in mine:
            mine[request] = set()
            order.append(request)
        mine[request].add(a["id"])
    rows = []
    for request in order:
        for r in per_execution(cv, expectation=request):
            if (r["started"] in mine[request] if r["started"] else
                    any(e in mine[request] for e in r["evidence"])):
                key = r["started"] or next(e for e in r["evidence"] if e in mine[request])
                rows.append((seq[key], r))
    rows.sort(key=lambda kr: kr[0])
    account = {"limit": n, "read": len(read),
               "more": str(seq[found[-1]["id"]]) if more else None}
    return [r for _, r in rows], account


def _in_scope(cv, row, *, persona=None, workflow=None, discipline=None, requires=None) -> bool:
    """Whether an attempt is of the work asked about: the Persona its run
    acted as (else its request's), the Workflow its request is governed by,
    a Discipline its run reported, and every capability `requires` names."""
    if requires and not set(requires) <= set(row["requirements"]["requires"]):
        return False
    if persona is None and workflow is None and discipline is None:
        return True
    request = cv._act(row["expectation"]) if row["expectation"] else None
    rd = (request or {}).get("detail") or {}
    if persona is not None:
        start = cv._act(row["started"]) if row["started"] else None
        if (((start or {}).get("detail") or {}).get("persona") or rd.get("persona")) != persona:
            return False
    if workflow is not None and rd.get("workflow") != workflow:
        return False
    if discipline is not None:
        said = set()
        for e in row["evidence"]:
            ev = ((cv._act(e) or {}).get("detail") or {}).get("runtime_evidence") or {}
            said.update(x for x in ev.get("disciplines") or () if isinstance(x, str))
        if discipline not in said:
            return False
    return True


def report(cv, *, runtime=None, model=None, expectation=None, persona=None,
           workflow=None, discipline=None, requires=None, since=None, until=None,
           limit=None, cursor=None) -> dict:
    """Counts of recorded facts by runtime, effective model and requirements.

    Facts overlap (a verified result may also be claimed and recorded).
    Exclusive ladder counts and failure counts are supplied separately.
    No facts are synthesised for a higher rung's missing lower rung.

    BOUNDED (LEARNING-FROM-WORK G6: the whole record answered 503 after 6.4 s
    on both servers). About one `expectation` it is that request's attempts,
    as it always was. Otherwise it is one page (`_page`): the attempts of the
    newest `limit` dispatch acts, with `page.more` the cursor for the next.
    The scopes narrow either: `runtime`, `model`, `persona`, `workflow`,
    `discipline`, `requires` (a list, each of which the work required).
    Nothing records a work type or a Workflow step: Persona, Workflow and
    requirements are what the record says of the kind of work.
    """
    if expectation is not None:
        rows, page = per_execution(cv, expectation=expectation), None
    else:
        rows, page = _page(cv, limit=limit, cursor=cursor, since=since, until=until)
    groups = {}
    for row in rows:
        if runtime is not None and row["runtime"] != runtime:
            continue
        if model is not None and row["model"] != model:
            continue
        if not _in_scope(cv, row, persona=persona, workflow=workflow,
                         discipline=discipline, requires=requires):
            continue
        key = (row["runtime"], row["model"], json.dumps(row["requirements"], sort_keys=True))
        if key not in groups:
            groups[key] = {"runtime": row["runtime"], "model": row["model"],
                           "requirements": row["requirements"], "attempts": 0,
                           "before_start": 0, "facts": {k: 0 for k in LEVELS[:3]},
                           "levels": {k: 0 for k in (*LEVELS, "none")},
                           "failures": {k: 0 for k in FAILURE_CLASSES}}
        g = groups[key]
        g["attempts"] += 1
        g["before_start"] += int(row["before_start"])
        g["levels"][row["level"] or "none"] += 1
        for fact in row["facts"]:
            g["facts"][fact] += 1
        if row["failure_class"]:
            g["failures"][row["failure_class"]] += 1
    models = list(groups.values())
    out = {"models": models, "attempts": sum(g["attempts"] for g in models)}
    if page is not None:
        out["page"] = page
    return out


#: COMPARABLE RECORDED WORK, read for selection (`comparable`): the newest
#: run starts looked at, and at most this many of their requests answered.
#: Fixed per dispatch, so its cost never follows the record's history.
COMPARABLE_SCAN = 120
COMPARABLE_MOST = 16
#: When comparable evidence prefers (`prefer`): a place needs this many
#: comparable attempts, this many of them judged (verified or rejected), and
#: another place's verified share must lead it by MARGIN with no more
#: corrective cycles -- or match it with cost per verified outcome at least
#: COST_RATIO lower. Anything short of that is no preference.
MIN_ATTEMPTS = 4
MIN_JUDGED = 3
MARGIN = 0.25
COST_RATIO = 1.5
_GOOD = ("verified", "owner_accepted")


def work_profile(cv, expectation) -> dict | None:
    """What makes recorded work comparable to this request: the Persona and
    Workflow its request records, and its requirement profile. None for
    exploratory work, which is tried on what is not yet established (D2) and
    is never steered by evidence."""
    request = cv._act(expectation) if expectation else None
    if not request or request.get("act") != "expectation-recorded":
        return None
    prof = requirement_profile(request)
    if prof["exploratory"]:
        return None
    d = request.get("detail") or {}
    return {"persona": d.get("persona") if isinstance(d.get("persona"), str) else None,
            "workflow": d.get("workflow") if isinstance(d.get("workflow"), str) else None,
            "requires": prof["requires"], "solution": prof["solution"],
            "reasoning": prof["reasoning"]}


def _cost_of(cv, row):
    """The cost a run reported at its end, as (amount, currency), or None."""
    for e in row["evidence"]:
        a = cv._act(e) or {}
        if a.get("act") not in ("result-returned", "delivery-failed", "result-recovered"):
            continue
        c = (a.get("detail") or {}).get("cost")
        if isinstance(c, dict) and type(c.get("amount")) in (int, float):
            return float(c["amount"]), c.get("currency") if isinstance(c.get("currency"), str) else None
    return None


def comparable(cv, profile, *, exclude=None) -> list[dict]:
    """Tallies of COMPARABLE recorded attempts per (runtime, model): work of
    the same Persona, Workflow, required capabilities, solution and reasoning
    as `profile`, not exploratory, from the newest COMPARABLE_SCAN run starts
    (by the act index) and at most COMPARABLE_MOST of their requests (each by
    the scoped read). Counts only -- no score: attempts, verified (an
    independent pass or owner acceptance), rejected (owner rejection or a
    substantive failure), corrected (another attempt followed on the same
    request), and the cost each reported. Non-substantive endings (quota,
    infrastructure, permission, cancellation) count as attempts and nothing
    else: they say nothing about the model."""
    if profile is None:
        return []
    starts = cv.history(act=_STARTED, newest_first=True, limit=COMPARABLE_SCAN)
    requests, picked, chosen = _Requests(cv), {}, []
    for a in starts:
        request = a.get("caused_by")
        if request not in requests:
            request = next((r for r in a.get("about") or () if r in requests), None)
        if request is None or request == exclude:
            continue
        ra = requests.get(request)
        rd = ra.get("detail") or {}
        prof = requirement_profile(ra, a)
        persona = (a.get("detail") or {}).get("persona") or rd.get("persona")
        if (prof["exploratory"] or persona != profile["persona"]
                or rd.get("workflow") != profile["workflow"]
                or prof["requires"] != profile["requires"]
                or prof["solution"] != profile["solution"]
                or prof["reasoning"] != profile["reasoning"]):
            continue
        if request not in picked:
            if len(chosen) >= COMPARABLE_MOST:
                continue
            picked[request] = set()
            chosen.append(request)
        picked[request].add(a["id"])
    tallies = {}
    for request in reversed(chosen):              # oldest first: a stable order
        rows = [r for r in per_execution(cv, expectation=request) if r["started"]]
        for i, r in enumerate(rows):
            if r["started"] not in picked[request]:
                continue
            key = (r["runtime"], r["model"])
            t = tallies.setdefault(key, {"runtime": r["runtime"], "model": r["model"],
                                         "attempts": 0, "verified": 0, "rejected": 0,
                                         "corrected": 0, "cost": 0.0, "cost_reported": 0,
                                         "currency": None, "evidence": []})
            t["attempts"] += 1
            t["evidence"].append(r["started"])
            if r["level"] in _GOOD:
                t["verified"] += 1
            elif r["level"] == "owner_rejected" or r["failure_class"] == "substantive":
                t["rejected"] += 1
            if i < len(rows) - 1:
                t["corrected"] += 1
            cost = _cost_of(cv, r)
            if cost is not None and t["currency"] in (None, cost[1]):
                t["cost"] += cost[0]
                t["cost_reported"] += 1
                t["currency"] = cost[1]
    return list(tallies.values())


def _tally_words(t) -> str:
    return (f"{t['verified']} verified and {t['rejected']} rejected of "
            f"{t['attempts']} comparable attempts, {t['corrected']} corrected")


def prefer(places, tallies) -> dict:
    """Which of these places comparable recorded work shows to be evidently
    worse for this work, and why. `places` is [(key, runtime, model)]: only
    places selection already found eligible, within the owner's standing,
    holds and policy. Evidence never adds a place, never passes over one
    with too little comparable evidence, never defers every place, and never
    writes or changes suitability. Conflicting evidence (a better verified
    share with more corrective cycles) is no preference."""
    by = {(t["runtime"], t["model"]): t for t in tallies}
    seen, enough = {}, []
    for key, runtime, model in places:
        t = by.get((runtime, model)) if model else None
        seen[key] = ({k: t[k] for k in ("model", "attempts", "verified", "rejected",
                                        "corrected", "cost_reported")}
                     if t else None)
        judged = (t["verified"] + t["rejected"]) if t else 0
        if t and t["attempts"] >= MIN_ATTEMPTS and judged >= MIN_JUDGED:
            enough.append((key, t))
    deferred, conflicts = {}, []

    def share(t):
        return t["verified"] / (t["verified"] + t["rejected"])

    def corrected(t):
        return t["corrected"] / t["attempts"]

    def per_verified(t):
        if t["verified"] and t["cost_reported"] == t["attempts"]:
            return t["cost"] / t["verified"]
        return None

    for key, t in enough:
        for other, b in enough:
            if other == key or other in deferred:
                continue
            lead = share(b) - share(t)
            if lead >= MARGIN and corrected(b) <= corrected(t):
                deferred[key] = (f"comparable recorded work favours {other}: "
                                 f"{_tally_words(b)}; here {_tally_words(t)}")
                break
            if lead >= MARGIN:
                conflicts.append(f"{other} over {key}: more verified, more corrected")
                continue
            cb, ct = per_verified(b), per_verified(t)
            if (lead >= 0 and corrected(b) <= corrected(t) and cb is not None
                    and ct is not None and b["currency"] == t["currency"]
                    and cb * COST_RATIO <= ct):
                deferred[key] = (f"comparable recorded work favours {other} at less "
                                 f"cost per verified outcome: {_tally_words(b)}; "
                                 f"here {_tally_words(t)}")
                break
    if len(enough) < 2:
        said = ("comparable recorded work: too little to prefer any eligible "
                "runtime over another")
    elif deferred:
        said = "comparable recorded work: " + "; ".join(
            f"{k} deferred" for k in deferred)
    else:
        said = ("comparable recorded work: no eligible runtime is evidently "
                "better for this work" + (f" ({'; '.join(conflicts)})" if conflicts else ""))
    return {"basis": "comparable recorded work", "places": seen,
            "deferred": deferred, "said": said}


def substantive_failure(cv, expectation) -> dict | None:
    """D4: the latest attempt's substantive negative, never a quota escalation."""
    rows = per_execution(cv, expectation=expectation)
    latest = rows[-1] if rows else None
    return latest if latest and latest["failure_class"] == "substantive" else None

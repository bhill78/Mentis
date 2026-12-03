"""Lineage totals for one piece of work: what it took, read from the record.

A Work's LINEAGE is the request and everything the record attributes to it:
the requests delegated under it (reviews among them), the later requests that
CONTINUE, REVISE or VERIFY it (`routing.requirements.relation` naming it, or a
review naming it in `repository.review_of`), and the later requests that
REGARD it (a `regards` link to it, its Turn, a claim about it or a claim's
reply Turn). The walk follows those links forward from each member in turn,
so a correction of a delegated child, and a correction of that correction,
belong to the original's lineage. Nothing is inferred from words or
similarity: only what the record links.

READ-ONLY AND NOT A SCORE. It totals what the runs recorded at their end
(`tokens`, `tokens_by_model`, `cost`, their times) and counts what happened
(requests by role, runs, retries, resumptions, verdicts, corrections). It
compares nothing with anything else and judges no model.

NEVER DOUBLE-COUNTED: every request is a member once, however many paths
reach it, and every run is counted under the one request that started it.

UNKNOWN IS NEVER ZERO. A measure no run reported is `None`. `coverage` says,
for each measure, how many runs reported it and how many did not; a run
still open has reported nothing yet. Claude's `tokens_cover: "main-loop"`
(its native sub-agents left out) is counted in `main_loop_only`. Costs are
totalled per currency and never across them; `basis` is what the run
recorded (`cost.basis`), else `reported` -- the runtime's own figure, whose
basis (billed, list-price equivalent) it did not say.

BOUNDED: at most `MOST_REQUESTS` members (then `truncated`). Every read is a
point read by an index -- an act by id, the acts a node caused
(`caused_by`), the requests the reference index says name a member
(`detail:expectation-recorded`), the `regards` links to a member's targets
-- so its cost follows the size of the lineage, never of the record.

The native twin is `crates/mentis-ops/src/lineage.rs`; both answer byte for
byte alike.
"""

from __future__ import annotations

EXPECTATION = "expectation-recorded"
RUN_START = "execution-started"
RUN_ENDS = ("result-returned", "delivery-failed", "result-recovered")
DELEGATED = "work-delegated"
RESUMED = "work-resumed"
CLAIMED = "outcome-claimed"
REVIEW_VERDICT = "review-verdict"
RESULT_VERDICT = "result-verdict"
REGARDS = "regards"

#: The most requests one lineage reads.
MOST_REQUESTS = 200
#: The token counts MARS passes on (`mars/usage.tokens`), in this order.
TOKEN_KEYS = ("input", "output", "cached_read", "cached_write", "reasoning",
              "total")
#: A recorded relation that makes the later request part of what it names,
#: and the role it plays there.
RELATION_ROLES = {"continues": "continuation", "revises": "correction",
                  "verifies": "review"}
ROLES = ("original", "delegated", "review", "correction", "continuation")
#: The measures `coverage` counts, in this order.
MEASURES = ("elapsed", "tokens", *TOKEN_KEYS, "tokens_by_model", "cost")
UNKNOWN_IS = ("a measure no run reported is null, never zero; coverage says "
              "how many runs reported each and how many did not")


def _number(v) -> bool:
    return isinstance(v, (int, float)) and not isinstance(v, bool)


def _detail(a) -> dict:
    d = a.get("detail") if a else None
    return d if isinstance(d, dict) else {}


def _relation(a):
    """(value, refs) of the relation a request recorded, or (None, ())."""
    d = _detail(a)
    routing = d.get("routing")
    req = routing.get("requirements") if isinstance(routing, dict) else None
    if not isinstance(req, dict):
        req = d.get("requirements")
    rel = req.get("relation") if isinstance(req, dict) else None
    if not isinstance(rel, dict):
        return None, ()
    value, ref = rel.get("value"), rel.get("ref")
    refs = tuple(r for r in ref if isinstance(r, str)) if isinstance(ref, list) else ()
    return (value if isinstance(value, str) else None), refs


def _review_of(a):
    repo = _detail(a).get("repository")
    got = repo.get("review_of") if isinstance(repo, dict) else None
    return got if isinstance(got, str) else None


def _is_work_request(a) -> bool:
    return (bool(a) and a.get("act") == EXPECTATION
            and _detail(a).get("expects") != "decision")


def _own(cv, request) -> list[dict]:
    """The request's own acts, level by level in write order, stopping at each
    expectation under it (which is listed, not entered)."""
    out, seen, frontier = [], {request}, [request]
    while frontier:
        nxt = []
        for parent in frontier:
            for a in cv._children(parent):
                if a["id"] in seen:
                    continue
                seen.add(a["id"])
                out.append(a)
                if a.get("act") != EXPECTATION:
                    nxt.append(a["id"])
        frontier = nxt
    return out


def _naming(cv, target):
    """The requests whose detail names `target`, by the reference index."""
    from mentis.evidence import _naming as naming
    return naming(cv, target, [f"detail:{EXPECTATION}"],
                  lambda: [a for a in cv.history(act=EXPECTATION)
                           if target in repr(a.get("detail"))])


def _regarding(cv, targets) -> list[str]:
    """What `regards` any of `targets`: the link's `from`, in append order."""
    if not targets:
        return []
    out = []
    for link in cv.corpus.links(relation=REGARDS, to_any=sorted(targets)):
        frm = (link.get("link") or {}).get("from")
        if isinstance(frm, str) and frm and frm not in out:
            out.append(frm)
    return out


class _Sum:
    """A total as Python's `sum` keeps it: an int until a float joins."""

    __slots__ = ("value", "runs")

    def __init__(self):
        self.value, self.runs = 0, 0

    def add(self, v):
        self.value = self.value + v
        self.runs += 1

    def get(self):
        return self.value if self.runs else None


def lineage(cv, work) -> dict | None:
    """The lineage totals of `work` (an expectation id), or None when the
    record holds no such request."""
    root = cv._act(work)
    if not root or root.get("act") != EXPECTATION:
        return None
    members: dict[str, dict] = {}
    queue = [(work, "original", None, None)]
    truncated = False
    starts: list[tuple[dict, dict | None]] = []
    resumptions = retries = 0
    not_started = 0
    verdicts = {"review_pass": 0, "review_block": 0, "review_other": 0,
                "owner_accepted": 0, "owner_rejected": 0}
    last_at = root.get("at")
    while queue:
        rid, role, via, of = queue.pop(0)
        if rid in members:
            continue
        if len(members) >= MOST_REQUESTS:
            truncated = True
            break
        members[rid] = {"request": rid, "role": role, "via": via, "of": of}
        a = root if rid == work else cv._act(rid)
        own = _own(cv, rid)
        for x in own:
            if _number(x.get("at")) and (last_at is None or x["at"] > last_at):
                last_at = x["at"]
        delegated = []
        for x in own:
            if x.get("act") == DELEGATED and x.get("caused_by") == rid:
                about = x.get("about") or []
                if about and isinstance(about[0], str):
                    delegated.append(about[0])
        ends: dict[str, dict] = {}
        runs = []
        claims = []
        for x in own:
            act = x.get("act")
            if act == RUN_START and x.get("caused_by") == rid:
                runs.append(x)
            elif act in RUN_ENDS:
                cause = x.get("caused_by")
                if cause == rid:
                    not_started += 1
                elif isinstance(cause, str):
                    held = ends.get(cause)
                    if held is None or not (_number(held.get("at"))
                                            and _number(x.get("at"))
                                            and held["at"] > x["at"]):
                        ends[cause] = x
            elif act == RESUMED:
                resumptions += 1
            elif act == CLAIMED and x.get("caused_by") == rid:
                claims.append(x)
            elif act == REVIEW_VERDICT:
                said = _detail(x).get("verdict")
                verdicts[{"pass": "review_pass", "block": "review_block"}.get(
                    said, "review_other") if isinstance(said, str)
                    else "review_other"] += 1
        retries += max(0, len(runs) - 1)
        starts += [(s, ends.get(s["id"])) for s in runs]
        # THE OWNER'S VERDICTS NAMING IT (`about`), by the reference index
        for v in _from_index(cv, rid, RESULT_VERDICT):
            said = _detail(v).get("verdict")
            if said in ("accepted", "rejected"):
                verdicts["owner_" + said] += 1
        # DELEGATED UNDER IT, a review when it reviews a member
        for x in own:
            if x.get("act") != EXPECTATION or x["id"] not in delegated:
                continue
            if not _is_work_request(x):
                continue
            kind = "review" if _review_of(x) in members else "delegated"
            queue.append((x["id"], kind, DELEGATED, rid))
        # LATER REQUESTS THAT NAME IT: a relation, or a review of it
        for x in _naming(cv, rid):
            if x["id"] == rid or not _is_work_request(x):
                continue
            value, refs = _relation(x)
            if value in RELATION_ROLES and rid in refs:
                queue.append((x["id"], RELATION_ROLES[value], value, rid))
            elif _review_of(x) == rid:
                queue.append((x["id"], "review", "review_of", rid))
        # LATER RECORDS THAT REGARD IT, where they are requests
        targets = {rid}
        if a and isinstance(a.get("turn"), str) and a["turn"]:
            targets.add(a["turn"])
        for c in claims:
            targets.add(c["id"])
            reply = _detail(c).get("reply_turn")
            if isinstance(reply, str) and reply:
                targets.add(reply)
        for frm in _regarding(cv, targets):
            if frm == rid or not frm.startswith("opr-"):
                continue
            if _is_work_request(cv._act(frm)):
                queue.append((frm, "correction", REGARDS, rid))
    return _totals(cv, root, members, starts, truncated=truncated,
                   resumptions=resumptions, retries=retries,
                   not_started=not_started, verdicts=verdicts,
                   last_at=last_at)


def _from_index(cv, target, act):
    from mentis.evidence import _naming as naming
    return naming(cv, target, [f"act:{act}"],
                  lambda: cv.history(about=target, act=(act,)))


def _follows(cv, root) -> list[dict]:
    """What the work itself was recorded as following: the requests its
    relation names, and what it regards."""
    out, seen = [], set()
    value, refs = _relation(root)
    if value in RELATION_ROLES:
        for r in refs:
            if r not in seen:
                seen.add(r)
                out.append({"request": r, "via": value})
    for link in cv.corpus.links(relation=REGARDS, frm=root["id"]):
        to = (link.get("link") or {}).get("to")
        if isinstance(to, str) and to and to not in seen:
            seen.add(to)
            out.append({"request": to, "via": REGARDS})
    return out


def _totals(cv, root, members, starts, *, truncated, resumptions, retries,
            not_started, verdicts, last_at) -> dict:
    by_role = {r: 0 for r in ROLES}
    for m in members.values():
        by_role[m["role"]] += 1
    n = len(starts)
    ended = [(s, e) for s, e in starts if e is not None]
    reported = {k: 0 for k in MEASURES}
    tokens = {k: _Sum() for k in TOKEN_KEYS}
    by_model: dict[str, dict] = {}
    costs: dict[tuple, _Sum] = {}
    main_loop = 0
    execution = _Sum()
    spans = []
    for s, e in starts:
        s_at = s.get("at")
        e_at = e.get("at") if e else None
        if _number(s_at):
            if e is None:
                if _number(last_at):
                    spans.append((s_at, last_at))
            elif _number(e_at):
                spans.append((s_at, e_at))
                execution.add(e_at - s_at)
                reported["elapsed"] += 1
        if e is None:
            continue
        d = _detail(e)
        t = d.get("tokens")
        if isinstance(t, dict) and any(_number(t.get(k)) for k in TOKEN_KEYS):
            reported["tokens"] += 1
            for k in TOKEN_KEYS:
                if _number(t.get(k)):
                    tokens[k].add(t[k])
                    reported[k] += 1
            if d.get("tokens_cover") == "main-loop":
                main_loop += 1
        rows = d.get("tokens_by_model")
        rows = [r for r in rows if isinstance(r, dict)
                and isinstance(r.get("model"), str) and r["model"]
                and isinstance(r.get("tokens"), dict)] if isinstance(rows, list) else []
        if rows:
            reported["tokens_by_model"] += 1
            for r in rows:
                m = by_model.setdefault(r["model"], {"runs": set(), "tokens": {
                    k: _Sum() for k in TOKEN_KEYS}})
                m["runs"].add(s["id"])
                for k in TOKEN_KEYS:
                    if _number(r["tokens"].get(k)):
                        m["tokens"][k].add(r["tokens"][k])
        cost = d.get("cost")
        if isinstance(cost, dict) and _number(cost.get("amount")):
            reported["cost"] += 1
            currency = cost.get("currency")
            currency = currency if isinstance(currency, str) and currency else None
            basis = cost.get("basis")
            basis = basis if isinstance(basis, str) and basis else "reported"
            costs.setdefault((currency, basis), _Sum()).add(cost["amount"])
    covered = 0
    end_of = None
    for a, b in sorted(spans):
        if end_of is None or a > end_of:
            covered += b - a
            end_of = b
        elif b > end_of:
            covered += b - end_of
            end_of = b
    started_at = root.get("at")
    elapsed = (last_at - started_at
               if _number(started_at) and _number(last_at) else None)
    waiting = None
    if elapsed is not None and spans:
        waiting = elapsed - covered
        if waiting < 0:
            waiting = 0.0
    return {
        "requests": {"total": len(members), **by_role},
        "members": list(members.values()),
        "truncated": truncated,
        "follows": _follows(cv, root),
        "runs": {"total": n, "ended": len(ended), "open": n - len(ended),
                 "retries": retries, "resumptions": resumptions,
                 "failed_before_start": not_started},
        "corrective_cycles": by_role["correction"],
        "verdicts": verdicts,
        "time": {"started_at": started_at, "last_at": last_at,
                 "elapsed_s": elapsed, "execution_s": execution.get(),
                 "waiting_s": waiting},
        "tokens": {k: tokens[k].get() for k in TOKEN_KEYS},
        "tokens_by_model": [
            {"model": model, "runs": len(m["runs"]),
             "tokens": {k: m["tokens"][k].get() for k in TOKEN_KEYS}}
            for model, m in by_model.items()],
        "cost": [{"currency": currency, "basis": basis, "amount": s.value,
                  "runs": s.runs}
                 for (currency, basis), s in costs.items()],
        "coverage": {"runs": n, "ended": len(ended),
                     "reported": dict(reported),
                     "missing": {k: n - v for k, v in reported.items()},
                     "main_loop_only": main_loop},
        "unknown_is": UNKNOWN_IS,
    }

"""The retained Python dispatcher as the telemetry oracle, end to end, and the comparison.

`dispatch <root> <case>` (seed JSON on stdin) runs ONE real dispatch of the seeded request through
`mentis.web.dispatch.dispatch` and the real `MarsExecution`, against the scripted MARS stand-in
`tests/fakes/mars_telemetry_stand_in.py`. Nothing of the dispatcher is copied here.

`prior <root>` (seed JSON on stdin) makes the seeded request one that is RESUMED: a first Python
run that leaves the work open, then the owner's reply to it, handed to that work as production
hands it (`posting.post`), which claims the resumption. Prints the seed with `resumed_from`.

`compare <native root> <python root>` (both seeds' JSON on stdin) reads the run's start and end acts
out of each Brain, and what `mentis.evidence` (`per_execution`, `report`, `failure_class`) and
`operational.runs.recorded_end` return for the run over each Brain (paths under `read.`), and reports
every difference between them after naming what cannot be equal:
record ids (by their role), wall-clock instants and the stand-in's process id. Key order is not
compared: the record stores every detail with sorted keys, whichever language wrote it. `ACCEPTED`
lists the differences that are by design and `OPEN` the parity defects not yet fixed, each with its
reason, by EXACT path; anything else fails the test that calls this, and so does an entry no case
shows any more. Ids are named by their role in each Brain (act name and ordinal, entry definition
and ordinal), so a reference to the wrong record differs; the ORDER of every two instants both
sides record is compared; every act after the start is compared column by column, and so is the
reply Turn.
"""

from __future__ import annotations

import json
import os
import pathlib
import re
import sqlite3
import sys
import time

REPO = pathlib.Path(__file__).resolve().parents[4]
STAND_IN = REPO / "tests" / "fakes" / "mars_telemetry_stand_in.py"

END_ACTS = ("result-returned", "delivery-failed")

#: BY DESIGN: differences somebody decided. EXACT paths (no prefix covers another) -> reason.
#: An entry no case shows any more fails the test: the list says exactly what differs.
ACCEPTED = {
    # Python's event-loop instant: when the run entered MarsExecution's asyncio loop (how long it
    # queued for that loop). The native dispatcher has no such loop; `perform_called`,
    # `connected` and `session_opened`, which mean the same on both, are compared.
    "end.detail.timing.loop_entered": "Python event-loop queueing instant; no native loop",
    # Python counts no reasoning under MARS (always null); native counts the agent_thought_chunk
    # updates MARS relayed (each streamed thought chunk is one), since M4's first native end act.
    # Not api/types.py's "reasoning items" (a runtime's reasoning blocks): a count of chunks.
    "end.detail.reasoning_items": "native counts agent_thought_chunk updates; Python records null",
    "start.detail.dispatch_admission": "native admission projection, checked again in the start transaction",
    "start.detail.selection_because": "native node-then-runtime selection words (M4 contract)",
    # Distributed execution (2026-12-06): native records the placed node (identity, declarations,
    # machine measurement with its standing) and what the invocation asked the runtime to exclude;
    # the run's end keeps MARS's runtime configuration report. Python's retired dispatcher records
    # none of these.
    "start.detail.selection_inputs.node": "native records the placed node and its measurement",
    "start.detail.selection_inputs.exclude_config": "native records the invocation's requested exclusions",
    "end.detail.runtime_evidence.runtime_config": "native keeps MARS's mars/runtime_config report",
    "read.recorded_end.runtime_evidence.runtime_config": "native keeps MARS's mars/runtime_config report",
    # DELIVERY OBSERVABILITY (delivery-fix lane O, 2026-12-09): the native run records what it was
    # planned to be given (start `delivery_plan`), the digest of the prompt it handed to MARS
    # (end `sent_digest`, beside its `prompt-sent` receipt, compared separately below) and what it
    # retrieved through the worker door (end `retrieval`). The retired Python dispatcher records
    # none of these; nothing of the prompt changes (the prompts are compared below, as before).
    "start.detail.delivery_plan": "native delivery plan (observability, no prompt change)",
    "end.detail.sent_digest": "native digest of the prompt handed to MARS (observability)",
    "end.detail.retrieval": "native worker-door retrieval aggregate (observability)",
    # EXECUTION SIMPLIFICATION (2026-12-10): Mentis no longer routes a runtime's escalations to
    # itself (Codex's own reviewer decides them) and the continuity basis no longer includes the
    # run's consent. The retired Python dispatcher still records both.
    "end.detail.runtime_evidence.tooling.escalations_to": "no escalations are routed to Mentis",
    "read.recorded_end.runtime_evidence.tooling.escalations_to": "no escalations are routed to Mentis",
    "end.detail.runtime_session.consent": "consent is not part of the native continuity basis",
    # RUN CONSENT RETIRED (2026-12-10, finished 2026-12-11): a run's tooling record no longer
    # presents a consent, and its continuity basis names no additional directories (a run's reach
    # is its working directory and Execution Mode). The retired Python dispatcher records both.
    "end.detail.runtime_evidence.tooling.consent": "run consent is retired: not presented",
    "read.recorded_end.runtime_evidence.tooling.consent": "run consent is retired: not presented",
    "end.detail.runtime_session.directories": "no additional directories: not in the native basis",
}

#: The native run's sent receipt: one per prompt handed to MARS, which the Python dispatcher never
#: wrote. Set aside from the acts compared pairwise and checked on its own (`_receipt`).
RECEIPT = "prompt-sent"

# `timing.steps` NAMES: each dispatcher's own steps, so a slow segment can be attributed. Python
# times each read it makes before selection separately; native reads them in one admission
# transaction (`admission_read`) after the execution nodes' offers (`offers_read`). Between the
# start and the prompt both time `composition_began`, `composed` and `payload_built`.
_PY_READ_STEPS = ("address_made", "continuity_decided", "requirements_read", "runtime_bound",
                  "scope_read", "summoned", "withdrawal_checked", "workflow_checked",
                  "workspace_read")
for _act in ("start", "end"):
    for _step in _PY_READ_STEPS:
        ACCEPTED[f"{_act}.detail.timing.steps.{_step}"] = (
            "Python times this read on its own; native reads it inside `admission_read`")
    for _step in ("admission_read", "offers_read"):
        ACCEPTED[f"{_act}.detail.timing.steps.{_step}"] = "native's own pre-selection step"
ACCEPTED["end.detail.timing.steps.condensed"] = (
    "native composition renders governing material in the same pass as `composed`; nothing to time apart")
ACCEPTED["end.detail.timing.steps.start_committed"] = (
    "native commits the start at the first-send gate (durable.rs), the instant `prompt_sent` records")
# A REFUSAL BEFORE A START is worded by the selector that made it: native names each node's each
# runtime and why it was not eligible (owner, 2026-11-29); `refusal.failure_class` is compared.
ACCEPTED["refusal.delivery-failed.because"] = (
    "native node-then-runtime refusal words (owner requirement: why, per runtime)")
ACCEPTED["refusal.delivery-failed.detail.reason"] = (
    "the same refusal words as `because` (B3b copies them into detail.reason)")
ACCEPTED["refusal.delivery-failed.detail.traceback"] = "a Python traceback; native has none to give"

#: OPEN: native does not yet record what the Python dispatcher records. Each is a parity defect M4
#: still owes; listed so the test pins everything else and a new difference cannot hide among
#: them. Remove an entry when its fix lands (the test says when one no longer differs).
# THE DELIVERY RECORD'S EXECUTION. Python's names a boundary reference (`exe-...`) that no act of
# the run carries, and `ladder._run_began` joins it back by time; native names the run's own
# execution, the id every act of the run carries, which the same reader takes first.
ACCEPTED["delivery[0].execution"] = (
    "native names the run's own execution; Python a boundary reference no act carries")
# The same of a resumed run's delivery, the second record in that Brain.
ACCEPTED["delivery[1].execution"] = ACCEPTED["delivery[0].execution"]
# WHERE THE RUN REACHES MENTIS (delivery correction A1, "# What this run may do"): native says
# the address its run's `mentis` tools are given (`--via`, the native server's own port); the
# Python oracle dispatches with no server address and says "through your `mentis` tools". ONLY
# that generated line is read alike -- the capability line inside the span the native receipt's
# manifest labels `authority`, nowhere else (`_read_alike`) -- and the digests of the prepared
# payloads a Magnet run's acts keep are recomputed from the normalised bytes and compared
# (`_prepared_alike`), not exempted.
CAPABILITY_NATIVE = re.compile(
    r"Capability \(where this run executes\): Runs on: this machine, the one that serves "
    r"Mentis; Mentis: http://127\.0\.0\.1:\d+, which your `mentis` tools reach\.")
CAPABILITY_ORACLE = ("Capability (where this run executes): Runs on: this machine, the one that "
                     "serves Mentis; Mentis: through your `mentis` tools.")
#: CR2-1: the native start records what was judged of the payload actually sent against the
#: model's window; the retired Python dispatcher judges and marks the same bytes but records
#: nothing (its start is written before the payload is chosen).
ACCEPTED["start.detail.context_fit"] = "native records the sent payload's context fit; Python none"

OPEN = {}
# THE SELECTION RECORD. Python's account is recorded under Python's names (`selection.need`,
# `selection.candidates`, `selection_inputs.*`; `tests/native_selection_parity.rs` compares the
# selectors over generated scenarios); native keeps its node placement beside it.
for _field in ("because", "considered", "model", "placement", "preferred_runtime", "preferred_used"):
    ACCEPTED[f"start.detail.selection.{_field}"] = "native node-then-runtime selection record, kept beside Python's"
for _field in ("because", "placement", "placements", "preferred_runtime", "preferred_used"):
    ACCEPTED[f"start.detail.selection_inputs.{_field}"] = "native node-then-runtime selection input, kept beside Python's"
# How long selection itself took, a measurement: native asks MARS for the catalogue and capacity
# before it (`timing.steps.offers_read`), so it spends nothing on either inside selection.
for _field in ("backends_ms", "total_ms"):
    ACCEPTED[f"start.detail.selection_inputs.timing.{_field}"] = "selection's own duration; native asks MARS before it"


def _dispatch(root: str, case: str, seeded: dict | None = None, *, quiet=False) -> None:
    seeded = seeded or json.loads(sys.stdin.read())
    import mentis.web as web
    from mentis.execution.mars import MarsExecution
    from mentis.web import dispatch as D

    execution = MarsExecution([sys.executable, str(STAND_IN), "--case", case])
    st = web._State(root, workspace=root, execution=execution)
    # A SERVING SERVER HOLDS A CAPACITY ANSWER when it selects (`keep_current` primes it); without
    # one, whether the first background read has landed yet decides what the record says.
    st.agents._capacity_answer(30.0)
    if seeded.get("resumed_from"):
        # A SERVING SERVER STILL HOLDS THE EARLIER RUN'S HANDLE IN MEMORY, and prefers its runtime
        # (`agents_resolve`); native reads that placement from the record. This fresh process is
        # told what the server would hold.
        resolve = st.agents.agents_resolve

        def held(address, *, participant=None):
            got = resolve(address, participant=participant)
            return {**got, "would_reuse_runtime":
                    got.get("would_reuse_runtime") or "native-stand-in"}

        st.agents.agents_resolve = held
    # WHEN IT WAS ASKED FOR, as production's `dispatch_soon` gives it: before the dispatch began.
    triggered_at = time.time()
    try:
        if seeded.get("resumed_from"):
            # The resumption production hands on (`resume_dispatch`).
            kw = D.resume_dispatch(st.cv, seeded["request"], seeded["resumed_from"])
        else:
            kw = dict(conversation=seeded["conversation"], turn=seeded["turn"],
                      participant=seeded["agent"], work=seeded["words"],
                      expectation=seeded["request"])
        result = D.dispatch(st, triggered_at=triggered_at, **kw)
    finally:
        close = getattr(execution, "close", None)
        if callable(close):
            close()
        st.corpus.close()
    if not quiet:
        print(json.dumps({"result": {k: v for k, v in result.items()
                                     if isinstance(v, (str, bool, int, type(None)))}}))


def _prior(root: str) -> None:
    seeded = json.loads(sys.stdin.read())
    _dispatch(root, "open", seeded, quiet=True)
    import mentis.web as web
    from mentis.conversation import posting

    st = web._State(root, workspace=root, execution=None)
    try:
        ran = next(a for a in st.cv.history(conversation=seeded["conversation"])
                   if a["act"] == "result-returned")
        out, later = posting.post(
            st.cv, st.corpus, seeded["conversation"],
            {"author": seeded["owner"], "action": "ask-mentis", "replies_to": ran["turn"],
             "text": "Now finish the second half \u2014 \u201call\u201d of it.", "op": "follow-1"},
            agents=st.agents, written_by=lambda: seeded["owner"])
        resumed = out.get("resumed")
        if not resumed or out.get("attached_to") != seeded["request"]:
            raise SystemExit(f"the follow-up resumed nothing: {out}")
        seeded["resumed_from"] = resumed
    finally:
        st.corpus.close()
    print(json.dumps(seeded, ensure_ascii=False))


def _acts(root: str) -> list[dict]:
    db = sqlite3.connect(f"file:{pathlib.Path(root) / 'corpus.db'}?mode=ro", uri=True)
    db.row_factory = sqlite3.Row
    try:
        rows = db.execute("SELECT * FROM operational ORDER BY seq").fetchall()
    finally:
        db.close()
    acts = []
    for row in rows:
        act = dict(row)
        raw = act.get("detail")
        act["detail"] = json.loads(raw) if isinstance(raw, str) and raw else None
        acts.append(act)
    return acts


def _run(root: str, seeded: dict) -> dict:
    acts = _acts(root)
    # A resumed case compares the run the resumption started, not the one before it.
    after_seq = next((a["seq"] for a in acts if a["id"] == seeded.get("resumed_from")), 0)
    start = next(
        (a for a in acts if a["act"] == "execution-started" and a["caused_by"] == seeded["request"]
         and a["seq"] > after_seq),
        None,
    )
    if start is None:
        # REFUSED BEFORE ANYTHING STARTED: what was recorded under the request.
        under = [a for a in acts if a.get("caused_by") == seeded["request"]]
        return {"start": None, "end": None, "under": under,
                "acts": [a["act"] for a in under], "roles": _roles(root, seeded, acts)}
    end = next((a for a in acts if a["act"] in END_ACTS and a["caused_by"] == start["id"]), None)
    after = [a for a in acts if a["seq"] > start["seq"]]
    return {"start": start, "end": end, "after": after, "roles": _roles(root, seeded, acts)}


def _roles(root: str, seeded: dict, acts: list[dict]) -> dict:
    """Every record id the Brain holds, named by its ROLE: the seeded names first, then each act by
    its name and ordinal among acts of that name, each execution by its ordinal and each entry by
    its definition and ordinal. The record in the same role gets the same name on each side, so a
    reference to the wrong record shows as a difference instead of normalising away."""
    roles = {seeded[name]: f"<{name}>" for name in ("owner", "agent", "conversation", "turn", "request")
             if isinstance(seeded.get(name), str)}
    seen: dict[str, int] = {}

    def name(key: str, value) -> None:
        if not isinstance(value, str) or not value or value in roles:
            return
        seen[key] = seen.get(key, 0) + 1
        roles[value] = f"<{key}#{seen[key]}>"

    for act in acts:
        name(act["act"], act["id"])
        name("execution", act.get("execution"))
    db = sqlite3.connect(f"file:{pathlib.Path(root) / 'corpus.db'}?mode=ro", uri=True)
    try:
        for oid, def_name in db.execute("SELECT id, def_name FROM entry ORDER BY seq"):
            name(f"entry:{def_name}", oid)
    finally:
        db.close()
    return roles


def _entry(root: str, oid) -> dict | None:
    if not oid:
        return None
    db = sqlite3.connect(f"file:{pathlib.Path(root) / 'corpus.db'}?mode=ro", uri=True)
    try:
        row = db.execute("SELECT family, def_name, body, attributed_to, written_by FROM entry "
                         "WHERE id = ?", (oid,)).fetchone()
    finally:
        db.close()
    if row is None:
        return None
    family, def_name, body, attributed_to, written_by = row
    return {"family": family, "def_name": def_name, "body": json.loads(body),
            "attributed_to": attributed_to, "written_by": written_by}


def _deliveries(root: str) -> list[dict]:
    """The delivery records of this Brain, in the order they were written: what crossed to each
    run (`Conversations.record_delivery`). Their own ids and instants are not compared."""
    db = sqlite3.connect(f"file:{pathlib.Path(root) / 'corpus.db'}?mode=ro", uri=True)
    try:
        rows = db.execute(
            "SELECT execution, conversation, participant, runtime, mechanism, material, "
            "behavioural_sources, operation_ok FROM delivery ORDER BY seq").fetchall()
    finally:
        db.close()
    return [{"execution": r[0], "conversation": r[1], "participant": r[2], "runtime": r[3],
             "mechanism": r[4], "material": json.loads(r[5] or "[]"),
             "behavioural_sources": json.loads(r[6] or "[]"), "operation_ok": bool(r[7])}
            for r in rows]


def _reads(root: str, seeded: dict, run: dict) -> dict:
    """What the evidence and run readers return for this run, read from the Brain as recorded:
    `evidence.per_execution` / `report` / `failure_class` and `operational.runs.recorded_end`."""
    from mentis import evidence as E
    from mentis.api import brain, open_corpus
    from mentis.operational import runs as R

    corpus = open_corpus(root)
    try:
        cv = brain(corpus).conversations
        read = {
            "per_execution": E.per_execution(cv, expectation=seeded["request"]),
            "report": E.report(cv, expectation=seeded["request"]),
            "recorded_end": R.recorded_end(cv, run["start"]["id"]),
            "failure_class": (E.failure_class(run["end"])
                              if run["end"]["act"] == "delivery-failed" else None),
        }
    finally:
        corpus.close()
    return json.loads(json.dumps(read, default=str))


ID = re.compile(r"\b(opr|ent|lnk|exe|art|ins|grant|ses)-[0-9a-f]{6,}\b")
UUID = re.compile(r"\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b")
SHORT = re.compile(r"(?<![0-9a-f-])[0-9a-f]{8}(?![0-9a-f-])")
SESSION = re.compile(r"\btest-\d+-(\d+)\b")


class _Norm:
    """Names ids by role. An id the Brain does not hold as a record (a run handle, a MARS session)
    is named by its first appearance in a sorted-key walk, so equal shapes name it alike and a
    reference that points somewhere else still differs."""

    def __init__(self, roles: dict) -> None:
        self.roles = dict(roles)
        self.unknown = 0
        # An execution id's first eight characters name it too (`written_by`: runtime/xxxxxxxx).
        self.short = {k[:8]: f"{v}[:8]" for k, v in roles.items()
                      if isinstance(k, str) and UUID.fullmatch(k)}

    def _id(self, text: str, kind: str) -> str:
        if text not in self.roles:
            self.unknown += 1
            self.roles[text] = f"<{kind}?{self.unknown}>"
        return self.roles[text]

    def __call__(self, value):
        if isinstance(value, bool) or value is None or isinstance(value, int):
            return value
        if isinstance(value, float):
            return "<clock>" if value > 1_000_000_000 else value
        if isinstance(value, str):
            if value in self.roles:
                return self.roles[value]
            value = ID.sub(lambda m: self._id(m.group(0), m.group(1)), value)
            value = UUID.sub(lambda m: self._id(m.group(0), "uuid"), value)
            value = SHORT.sub(lambda m: self.short.get(m.group(0), m.group(0)), value)
            return SESSION.sub(r"test-<pid>-\1", value)
        if isinstance(value, list):
            return [self(v) for v in value]
        if isinstance(value, dict):
            return {k: self(value[k]) for k in sorted(value)}
        return value


def _diff(native, python, path, out) -> None:
    if isinstance(native, dict) and isinstance(python, dict):
        for key in list(dict.fromkeys([*python, *native])):
            if key not in native:
                out.append({"path": f"{path}.{key}", "what": "missing in native", "python": python[key]})
            elif key not in python:
                out.append({"path": f"{path}.{key}", "what": "only in native", "native": native[key]})
            else:
                _diff(native[key], python[key], f"{path}.{key}", out)
    elif isinstance(native, list) and isinstance(python, list) and len(native) == len(python):
        for n, (a, b) in enumerate(zip(native, python)):
            _diff(a, b, f"{path}[{n}]", out)
    elif native != python or type(native) is not type(python):
        out.append({"path": path, "what": "value", "native": native, "python": python})


def _instants(prefix: str, value, out: dict) -> None:
    if isinstance(value, float) and value > 1_000_000_000:
        out[prefix] = value
    elif isinstance(value, dict):
        for k, v in value.items():
            _instants(f"{prefix}.{k}", v, out)
    elif isinstance(value, list):
        for n, v in enumerate(value):
            _instants(f"{prefix}[{n}]", v, out)


def _order(native: dict, python: dict, out: list) -> None:
    """Instants are not compared by value, but their ORDER is: for every two instants both sides
    record, the one Python records first (or at the same moment) is so natively too."""
    shared = sorted(set(native) & set(python))
    rel = {-1: "<", 0: "=", 1: ">"}
    for i, a in enumerate(shared):
        for b in shared[i + 1:]:
            pa = (python[a] > python[b]) - (python[a] < python[b])
            na = (native[a] > native[b]) - (native[a] < native[b])
            if pa != na:
                out.append({"path": f"order:{a} ? {b}", "what": "instant order",
                            "native": rel[na], "python": rel[pa]})


AUDIT = "magnet-context-execution"
COLUMNS = ("act", "actor", "conversation", "turn", "execution", "runtime", "caused_by", "because",
           "about", "detail")


def _column(act: dict, column: str):
    value = act.get(column)
    if column == "about" and isinstance(value, str):
        return json.loads(value)
    if column == "detail":
        return _measured(value)
    return value


def _measured(detail):
    """`detail` with the one measurement that is not an instant named: how long the capacity answer
    selection decided on had been held, in tenths of a second (native asks MARS as it selects;
    Python's cache holds the answer it asked for just before)."""
    text = isinstance(detail, str)
    value = json.loads(detail) if text else detail
    try:
        age = value["selection_inputs"]["capacity_age"]
        # Under a minute: a loaded machine holds it for several seconds between the two asks.
        if not isinstance(age["held_s"], float) or age["held_s"] >= 60.0:
            return detail
        age["held_s"] = "<held under 60 s>"
    except (KeyError, TypeError):
        return detail
    return json.dumps(value, sort_keys=True) if text else value


def _enforce_consent(act: dict, out: list) -> None:
    """R1.1 is retired (execution simplification, 2026-12-10): native selection no longer requires
    a runtime that asks, so its start must record no `enforce_consent` requirement or eligibility
    entry at all. One that reappears is a regression and is reported; Python's reference records
    neither, so with none present nothing is set aside."""
    detail = act["detail"]
    value = json.loads(detail) if isinstance(detail, str) else detail
    inputs = value.get("selection_inputs") or {}
    requires = inputs.get("requires") or []
    judged = inputs.get("eligibility") or {}
    if "enforce_consent" in requires or any(
            isinstance(v, dict) and "enforce_consent" in v for v in judged.values()):
        out.append({"path": "start.enforce_consent",
                    "what": "native still records the retired consent requirement",
                    "native": {"requires": requires, "eligibility": judged}})


def _compare_acts(a: dict, b: dict, nn, pn, path: str, out: list) -> None:
    for column in COLUMNS:
        _diff(nn(_column(a, column)), pn(_column(b, column)), f"{path}.{column}", out)


def _compare(native_root: str, python_root: str) -> None:
    seeds = json.loads(sys.stdin.read())
    native = _run(native_root, seeds["native"])
    python = _run(python_root, seeds["python"])
    out: list[dict] = []
    if native["start"] is None and python["start"] is None:
        _compare_refusals(native, python, out)
        _report(out)
        return
    for side, run in (("native", native), ("python", python)):
        if run["start"] is None or run["end"] is None:
            print(json.dumps({"differences": [{"path": side, "what": "no start or no end act",
                                               "acts": [a["act"] for a in run.get("after") or []]
                                               or run.get("acts")}],
                              "accepted": [], "open": []}))
            return
    nn, pn = _Norm(native["roles"]), _Norm(python["roles"])
    # FOR WHOEVER INVESTIGATES A DIFFERENCE: both runs' start and end acts, written out whole.
    dump = os.environ.get("MENTIS_TELEMETRY_DUMP")
    if dump:
        case = pathlib.Path(native_root).name
        pathlib.Path(dump).mkdir(parents=True, exist_ok=True)
        (pathlib.Path(dump) / f"{case}.json").write_text(json.dumps(
            {side: {"start": run["start"], "end": run["end"],
                    "audit": [a for a in run["after"] if a["act"] == AUDIT]}
             for side, run in (("native", native), ("python", python))},
            indent=1, sort_keys=True, default=str), encoding="utf-8")
    _enforce_consent(native["start"], out)
    for name in ("start", "end"):
        _compare_acts(native[name], python[name], nn, pn, name, out)
    # Every act after the start, in order, every column. The managed delivery audit is paired
    # within its own kind.
    skip_n = {native["start"]["id"], native["end"]["id"]}
    skip_p = {python["start"]["id"], python["end"]["id"]}
    n_rest = [a for a in native["after"]
              if a["id"] not in skip_n and a["act"] not in (AUDIT, RECEIPT)]
    _receipt(native, out)
    p_rest = [a for a in python["after"] if a["id"] not in skip_p and a["act"] != AUDIT]
    n_names = [a["act"] for a in n_rest]
    p_names = [a["act"] for a in p_rest]
    if n_names != p_names:
        out.append({"path": "after", "what": "acts after the start differ",
                    "native": n_names, "python": p_names})
    else:
        for i, (a, b) in enumerate(zip(n_rest, p_rest)):
            label = a["act"] if n_names.count(a["act"]) == 1 else f"{a['act']}[{i}]"
            _compare_acts(a, b, nn, pn, f"after.{label}", out)
    n_audit = [a for a in native["after"] if a["act"] == AUDIT]
    p_audit = [a for a in python["after"] if a["act"] == AUDIT]
    told = os.environ.get("MENTIS_TELEMETRY_PROMPTS")
    n_sent = None
    if told:
        n_file = pathlib.Path(told.split(os.pathsep)[0])
        n_sent = n_file.read_bytes() if n_file.exists() else None
    _prepared_alike(native, n_sent, n_audit, out)
    if len(n_audit) != len(p_audit):
        out.append({"path": "after." + AUDIT, "what": "count",
                    "native": [nn(a["detail"]) for a in n_audit],
                    "python": [pn(a["detail"]) for a in p_audit]})
    else:
        for i, (a, b) in enumerate(zip(n_audit, p_audit)):
            _compare_acts(a, b, nn, pn, f"after.{AUDIT}[{i}]", out)
    # The reply Turn itself (what the run's end wrote into the Conversation), body and authorship.
    if native["end"].get("turn") or python["end"].get("turn"):
        _diff(nn(_entry(native_root, native["end"].get("turn"))),
              pn(_entry(python_root, python["end"].get("turn"))), "reply", out)
    # THE DELIVERY RECORD: what crossed to the run and how much of each, written once it ended.
    n_delivered, p_delivered = _deliveries(native_root), _deliveries(python_root)
    if len(n_delivered) != len(p_delivered):
        out.append({"path": "delivery", "what": "count", "native": nn(n_delivered),
                    "python": pn(p_delivered)})
    else:
        for i, (a, b) in enumerate(zip(n_delivered, p_delivered)):
            _diff(nn(a), pn(b), f"delivery[{i}]", out)
    # WHAT EACH RUN WAS TOLD: the prompt the stand-in received on each side, ids by role.
    if told:
        n_path, p_path = told.split(os.pathsep)
        n_text = None
        if n_sent is not None:
            # Only the generated capability line is read alike; everything else is as sent.
            alike = _read_alike(native, n_sent, prepared=False, out=out)
            # As `read_text` reads (universal newlines), the way the oracle's is read below.
            n_text = alike.decode("utf-8").replace("\r\n", "\n").replace("\r", "\n")
            # A phrase like the generated line inside the task text is the task's, never read alike.
            for line in (seeds["native"].get("words") or "").splitlines():
                if CAPABILITY_NATIVE.search(line) and line not in n_text:
                    out.append({"path": "prompt.task", "what": "the task text was normalised",
                                "line": line})
        p_text = pathlib.Path(p_path).read_text(encoding="utf-8") if pathlib.Path(p_path).exists() else None
        # Named afresh: an id no record holds is numbered by its place in the prompt itself.
        n_lines = _Norm(native["roles"])(n_text).splitlines() if n_text is not None else None
        p_lines = _Norm(python["roles"])(p_text).splitlines() if p_text is not None else None
        if dump and n_lines is not None and p_lines is not None:
            case = pathlib.Path(native_root).name
            for side, lines in (("native", n_lines), ("python", p_lines)):
                (pathlib.Path(dump) / f"{case}.prompt-{side}.txt").write_text(
                    "".join(f"{line}{chr(10)}" for line in lines), encoding="utf-8")
        if n_lines != p_lines:
            import difflib
            out.append({"path": "prompt", "what": "the prompts differ",
                        "diff": list(difflib.unified_diff(p_lines or [], n_lines or [],
                                                          "python", "native", lineterm="", n=1))[:120]})
    # Instant order across the start, the end and their act instants.
    n_at: dict = {}
    p_at: dict = {}
    for name in ("start", "end"):
        for run, into in ((native, n_at), (python, p_at)):
            _instants(f"{name}.at", run[name]["at"], into)
            _instants(f"{name}.detail", run[name]["detail"], into)
    _order(n_at, p_at, out)
    # THE READERS, over each Brain as it was recorded: a native run must read as a Python one does.
    native_read = _reads(native_root, seeds["native"], native)
    python_read = _reads(python_root, seeds["python"], python)
    _diff(nn(native_read), pn(python_read), "read", out)

    _report(out)


def _receipt(native: dict, out: list) -> None:
    """The native run's `prompt-sent`: exactly one, caused by its start, whose digest is the one
    its end act keeps, and whose spans tiled the prompt sent. The digest is compared with the
    bytes the stand-in received by the test that calls this."""
    receipts = [a for a in native["after"] if a["act"] == RECEIPT]
    if len(receipts) != 1:
        out.append({"path": "receipt", "what": "not exactly one prompt-sent",
                    "count": len(receipts)})
        return
    receipt = receipts[0]
    detail = receipt["detail"] if isinstance(receipt["detail"], dict) else json.loads(receipt["detail"])
    end = native["end"]["detail"]
    end = end if isinstance(end, dict) else json.loads(end)
    sent = end.get("sent_digest") or {}
    if receipt.get("caused_by") != native["start"]["id"]:
        out.append({"path": "receipt.caused_by", "what": "not the run's start"})
    if detail.get("sha256") != sent.get("sha256") or sent.get("receipt") != "written":
        out.append({"path": "receipt.sha256", "what": "the end act's digest differs",
                    "receipt": detail.get("sha256"), "end": sent})
    if detail.get("manifest_ok") is not True:
        out.append({"path": "receipt.manifest_ok", "what": "the spans do not tile the prompt",
                    "labels": [s.get("label") for s in detail.get("manifest") or []]})
    for field in ("text", "prompt", "words"):
        if field in detail:
            out.append({"path": f"receipt.{field}", "what": "a receipt keeps no text"})


def _manifest(native: dict) -> tuple[str | None, list | None]:
    """The native receipt's payload name and the spans of the prompt it sent."""
    receipts = [a for a in native.get("after") or [] if a["act"] == RECEIPT]
    if len(receipts) != 1:
        return None, None
    detail = receipts[0]["detail"]
    detail = detail if isinstance(detail, dict) else json.loads(detail)
    return detail.get("payload"), detail.get("manifest")


#: The spans added after a payload is prepared: the tooling block (with the split that sets it
#: off) and the fit marking (each with its split).
_ADDED = ("tooling", "fit_head", "fit_tail")


def _read_alike(native: dict, sent: bytes, *, prepared: bool, out: list,
                alike: bool = True) -> bytes:
    """The bytes native sent, rebuilt span by span from its receipt's manifest: with `alike`, the
    generated capability line read as the oracle says it -- inside the `authority` span only,
    exactly once there -- and with `prepared`, without what was added after the payload was
    prepared (`_ADDED`), so the result is the prepared payload whose digest the run's acts keep.
    Without a manifest that tiles, the bytes are returned as sent and the difference reported."""
    _, spans = _manifest(native)
    if not spans or spans[0].get("start") != 0 or spans[-1].get("end") != len(sent):
        out.append({"path": "prompt.manifest", "what": "no manifest tiling the sent bytes"})
        return sent
    labels = [s.get("label") for s in spans]
    drop: set[int] = set()
    if prepared:
        for i, label in enumerate(labels):
            if label == "fit_head":
                drop |= {i, i + 1}
            elif label == "fit_tail":
                drop |= {i - 1, i}
            elif label == "tooling":
                drop.add(i)
                drop.add(i + 1 if i + 1 < len(labels) and labels[i + 1] == "split" else i - 1)
    pieces = []
    head_at = None
    for i, span in enumerate(spans):
        if i in drop:
            continue
        piece = sent[span["start"]:span["end"]]
        if alike and span.get("label") == "authority":
            text, n = CAPABILITY_NATIVE.subn(CAPABILITY_ORACLE, piece.decode("utf-8"))
            if n != 1:
                out.append({"path": "prompt.capability", "what": "not one generated capability line",
                            "count": n})
            piece = text.encode("utf-8")
        if alike and span.get("label") == "fit_head":
            head_at = len(pieces)
        pieces.append(piece)
    if head_at is not None:
        # THE FIT MARKING'S ESTIMATE is of the bytes it marks, the address included: it must be
        # exactly that of native's judged bytes, and is then said as of the bytes read alike.
        judged = sent[spans[2]["start"]:spans[-3]["end"]] if len(spans) > 4 else b""
        judged_alike = b"".join(pieces[head_at + 2:-2])
        head = pieces[head_at].decode("utf-8")
        said = f"about {-(-len(judged) // 3)} tokens"
        if said not in head:
            out.append({"path": "prompt.fit_head", "what": "the estimate is not of the bytes marked",
                        "head": head[:200], "expected": said})
        pieces[head_at] = head.replace(
            said, f"about {-(-len(judged_alike) // 3)} tokens", 1).encode("utf-8")
    return b"".join(pieces)


def _prepared_alike(native: dict, sent: bytes | None, audit: list, out: list) -> None:
    """THE PREPARED-PAYLOAD DIGESTS a Magnet run's acts keep, compared, not exempted: native's
    digest of the payload it sent must be the digest of exactly the bytes it sent less what was
    added after preparing; it is then replaced by the digest of those bytes with only the generated
    capability line read alike, and compared with the oracle's like every other field."""
    import hashlib

    if not audit:
        return
    payload, _ = _manifest(native)
    if sent is None or payload is None:
        out.append({"path": "after." + AUDIT, "what": "no sent prompt to check the prepared digests"})
        return
    raw = hashlib.sha256(_read_alike(native, sent, prepared=True, out=out, alike=False)).hexdigest()
    alike = hashlib.sha256(_read_alike(native, sent, prepared=True, out=[])).hexdigest()
    for i, act in enumerate(audit):
        detail = act["detail"] if isinstance(act["detail"], dict) else json.loads(act["detail"])
        for holder in (detail.get("prepared_payloads"),
                       (detail.get("reservation") or {}).get("prepared_payloads")):
            if not isinstance(holder, dict) or payload not in holder:
                continue
            if holder[payload] != raw:
                out.append({"path": f"after.{AUDIT}[{i}].prepared_payloads.{payload}",
                            "what": "not the digest of the bytes sent, as prepared",
                            "native": holder[payload], "rebuilt": raw})
                continue
            holder[payload] = alike
        act["detail"] = detail


def _compare_refusals(native: dict, python: dict, out: list) -> None:
    """Both refused before a start: every act under the request, column by column."""
    nn, pn = _Norm(native["roles"]), _Norm(python["roles"])
    n_names = [a["act"] for a in native["under"]]
    p_names = [a["act"] for a in python["under"]]
    if n_names != p_names or not p_names:
        out.append({"path": "refusal", "what": "acts under the request differ",
                    "native": [nn(a["detail"]) for a in native["under"]] or n_names,
                    "python": [pn(a["detail"]) for a in python["under"]] or p_names})
        return
    from mentis.evidence import failure_class

    for a, b in zip(native["under"], python["under"]):
        _compare_acts(a, b, nn, pn, f"refusal.{a['act']}", out)
        # THE EVIDENCE READERS CLASSIFY BOTH ALIKE, whatever words say it.
        if a["act"] == "delivery-failed":
            _diff(failure_class(a), failure_class(b), "refusal.failure_class", out)


def _report(out: list) -> None:
    accepted, still_open, differences = [], [], []
    for d in out:
        if d["path"] in ACCEPTED:
            accepted.append(d["path"])
        elif d["path"] in OPEN:
            still_open.append(d["path"])
        else:
            differences.append(d)
    print(json.dumps({"differences": differences, "accepted": sorted(set(accepted)),
                      "open": sorted(set(still_open))}, ensure_ascii=False))


def _tables() -> None:
    print(json.dumps({"accepted": sorted(ACCEPTED), "open": sorted(OPEN)}))


def main() -> None:
    if sys.argv[1] == "dispatch":
        _dispatch(sys.argv[2], sys.argv[3])
    elif sys.argv[1] == "prior":
        _prior(sys.argv[2])
    elif sys.argv[1] == "compare":
        _compare(sys.argv[2], sys.argv[3])
    elif sys.argv[1] == "tables":
        _tables()
    else:
        raise SystemExit(f"unknown mode {sys.argv[1]!r}")


if __name__ == "__main__":
    main()

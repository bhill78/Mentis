"""The retained Python dispatcher as the telemetry oracle, end to end, and the comparison.

`dispatch <root> <case>` (seed JSON on stdin) runs ONE real dispatch of the seeded request through
`mentis.web.dispatch.dispatch` and the real `MarsExecution`, against the scripted MARS stand-in
`tests/fakes/mars_telemetry_stand_in.py`. Nothing of the dispatcher is copied here.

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
}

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

#: OPEN: native does not yet record what the Python dispatcher records. Each is a parity defect M4
#: still owes; listed so the test pins everything else and a new difference cannot hide among
#: them. Remove an entry when its fix lands (the test says when one no longer differs).
OPEN = {
    "end.detail.rendering": "the reply's render check (web.render_check) is not ported",
    # WHAT THE SESSION WAS OPENED UNDER (`web.continuity.basis`), kept beside its resume token.
    # Python signs the Workflow-change authority line (`workflow_change.authority_line`, "" when the
    # Workflow never changed); native signs the admitted `governed` list. Native has no counterpart
    # of the Workflow-change handling at all (authority_widened, authority_line, pending carrier
    # change): see m4select-STATUS "Found: Workflow change".
    "end.detail.runtime_session.workflow": "native signs another input than the Workflow-change line",
}
# WHAT THE RUN IS TOLD. The native prompt (`mars/prompt.rs`) is not Python's payload: it lacks the
# orientation block, frames the managed context differently, gives a one-line reply format instead
# of the block rules, omits the tooling section (with its process-safety rule) and most of the
# claim guidance. See m4select-STATUS "Found: native prompt".
OPEN["prompt"] = "native prompt composition is not Python's payload"
# THE MANAGED REQUEST'S DELIVERY AUDIT (`magnet-context-execution`, `mars/managed.rs`), compared act
# by act now that native records Python's four stages (prepared, reserved, sent/failed, supplied):
OPEN.update({
    "after.magnet-context-execution[0].detail.prepared_payloads.full": "the prompts differ (see the `prompt` entry): their digests do too",
    "after.magnet-context-execution[0].detail.requested_grant.persona": "native grant record lacks `persona`",
    "after.magnet-context-execution[0].detail.requested_grant.delivered": "native grant record carries `delivered`, Python's grant basis does not",
    "after.magnet-context-execution[0].detail.requested_grant.instance": "native grant record carries `instance`, Python's grant basis does not",
    "after.magnet-context-execution[1].detail.grant.corpus": "native grant record lacks `corpus`",
    "after.magnet-context-execution[1].detail.grant.persona": "native grant record lacks `persona`",
    "after.magnet-context-execution[1].detail.prepared_payloads.full": "the prompts differ (see the `prompt` entry): their digests do too",
    "after.magnet-context-execution[1].detail.phase": "native says phase `delivery` on the reservation; Python says none",
    "after.magnet-context-execution[2].detail.delivery_at": "native keeps no instant for the delivery report",
    "after.magnet-context-execution[2].detail.grant.corpus": "native grant record lacks `corpus`",
    "after.magnet-context-execution[2].detail.grant.persona": "native grant record lacks `persona`",
    "after.magnet-context-execution[2].detail.reservation.grant.corpus": "native grant record lacks `corpus`",
    "after.magnet-context-execution[2].detail.reservation.grant.persona": "native grant record lacks `persona`",
    "after.magnet-context-execution[2].detail.reservation.prepared_payloads.full": "the prompts differ (see the `prompt` entry): their digests do too",
    "after.magnet-context-execution[3].detail.acknowledged": "native says `native_prompt` where Python says what acknowledged it (`session_update`)",
    "after.magnet-context-execution[3].detail.delivery_at": "native keeps no instant for the delivery report",
    "after.magnet-context-execution[3].detail.grant.corpus": "native grant record lacks `corpus`",
    "after.magnet-context-execution[3].detail.grant.persona": "native grant record lacks `persona`",
    "after.magnet-context-execution[3].detail.reservation.grant.corpus": "native grant record lacks `corpus`",
    "after.magnet-context-execution[3].detail.reservation.grant.persona": "native grant record lacks `persona`",
    "after.magnet-context-execution[3].detail.reservation.prepared_payloads.full": "the prompts differ (see the `prompt` entry): their digests do too",
    "after.magnet-context-execution[3].detail.reported_state": "a turn that fails after its prompt was acknowledged is `failed` natively, `supplied` in Python",
    "after.magnet-context-execution[3].detail.state": "a turn that fails after its prompt was acknowledged is `failed` natively, `supplied` in Python",
    "after.magnet-context-execution[3].because": "native records no reason on a failed delivery report",
    "after.magnet-context-execution[3].detail.acknowledged_at": "native stamps acknowledged_at where Python's prompt was never acknowledged",
})
# Mentis's tooling record (`mentis/execution/tooling.py`), which Python keeps under
# `runtime_evidence.tooling`; native keeps MARS's raw `mars/tooling` there.
_TOOLING = ("additional_directories", "command_cwd", "consent", "cwd", "disciplines",
            "escalations_to", "execution_mode", "limitations", "mcp_not_given", "mcp_notes",
            "mcp_servers", "native_edit", "permission_enforcement", "reported_by_mars", "sandbox",
            "secrets_refused", "secrets_refused_all", "shell", "tools", "version")
for _where in ("end.detail.runtime_evidence.tooling", "read.recorded_end.runtime_evidence.tooling"):
    for _field in _TOOLING:
        OPEN[f"{_where}.{_field}"] = "Mentis's tooling record (execution.tooling) is not ported"
# THE SELECTION RECORD. Native keeps its node-then-runtime record (`because`, `considered`,
# `placement`, `model`, `preferred_*`); Python's candidate account (the need, every model candidate
# with its suitability verdict, the ranking and its inputs) is not yet recorded beside it.
for _field in ("candidates", "need"):
    OPEN[f"start.detail.selection.{_field}"] = "Python's model candidate account is not recorded natively"
for _field in ("because", "considered", "model", "placement", "preferred_runtime", "preferred_used"):
    ACCEPTED[f"start.detail.selection.{_field}"] = "native node-then-runtime selection record, kept beside Python's"
for _field in ("avoid", "backends", "candidates", "capacity", "capacity_age", "difficulty",
               "effective_model", "effort", "eligible", "evaluated_at", "excluded", "holds",
               "last_selected", "prefer", "ranking", "requires", "routing", "runtime",
               "selection", "timing"):
    OPEN[f"start.detail.selection_inputs.{_field}"] = "Python's selection inputs are not recorded natively"
for _field in ("because", "placement", "preferred_runtime", "preferred_used"):
    ACCEPTED[f"start.detail.selection_inputs.{_field}"] = "native node-then-runtime selection input, kept beside Python's"
for _field in ("considered", "model"):
    OPEN[f"start.detail.selection_inputs.{_field}"] = "native value where Python records its own candidate account"


def _dispatch(root: str, case: str) -> None:
    seeded = json.loads(sys.stdin.read())
    import mentis.web as web
    from mentis.execution.mars import MarsExecution
    from mentis.web import dispatch as D

    execution = MarsExecution([sys.executable, str(STAND_IN), "--case", case])
    st = web._State(root, workspace=root, execution=execution)
    # WHEN IT WAS ASKED FOR, as production's `dispatch_soon` gives it: before the dispatch began.
    triggered_at = time.time()
    try:
        result = D.dispatch(
            st,
            triggered_at=triggered_at,
            conversation=seeded["conversation"],
            turn=seeded["turn"],
            participant=seeded["agent"],
            work="Use this exact managed request.",
            expectation=seeded["request"],
        )
    finally:
        close = getattr(execution, "close", None)
        if callable(close):
            close()
        st.corpus.close()
    print(json.dumps({"result": {k: v for k, v in result.items() if isinstance(v, (str, bool, int, type(None)))}}))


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
    start = next(
        (a for a in acts if a["act"] == "execution-started" and a["caused_by"] == seeded["request"]),
        None,
    )
    if start is None:
        return {"start": None, "end": None,
                "acts": [a["act"] for a in acts if a.get("caused_by") == seeded["request"]]}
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
    return value


def _compare_acts(a: dict, b: dict, nn, pn, path: str, out: list) -> None:
    for column in COLUMNS:
        _diff(nn(_column(a, column)), pn(_column(b, column)), f"{path}.{column}", out)


def _compare(native_root: str, python_root: str) -> None:
    seeds = json.loads(sys.stdin.read())
    native = _run(native_root, seeds["native"])
    python = _run(python_root, seeds["python"])
    out: list[dict] = []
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
            {side: {name: run[name] for name in ("start", "end")}
             for side, run in (("native", native), ("python", python))},
            indent=1, sort_keys=True, default=str), encoding="utf-8")
    for name in ("start", "end"):
        _compare_acts(native[name], python[name], nn, pn, name, out)
    # Every act after the start, in order, every column. The managed delivery audit is paired
    # within its own kind.
    skip_n = {native["start"]["id"], native["end"]["id"]}
    skip_p = {python["start"]["id"], python["end"]["id"]}
    n_rest = [a for a in native["after"] if a["id"] not in skip_n and a["act"] != AUDIT]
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
    # WHAT EACH RUN WAS TOLD: the prompt the stand-in received on each side, ids by role.
    told = os.environ.get("MENTIS_TELEMETRY_PROMPTS")
    if told:
        n_path, p_path = told.split(os.pathsep)
        n_text = pathlib.Path(n_path).read_text(encoding="utf-8") if pathlib.Path(n_path).exists() else None
        p_text = pathlib.Path(p_path).read_text(encoding="utf-8") if pathlib.Path(p_path).exists() else None
        n_lines = nn(n_text).splitlines() if n_text is not None else None
        p_lines = pn(p_text).splitlines() if p_text is not None else None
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
    elif sys.argv[1] == "compare":
        _compare(sys.argv[2], sys.argv[3])
    elif sys.argv[1] == "tables":
        _tables()
    else:
        raise SystemExit(f"unknown mode {sys.argv[1]!r}")


if __name__ == "__main__":
    main()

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
reason; anything else fails the test that calls this.
"""

from __future__ import annotations

import json
import pathlib
import re
import sqlite3
import sys

REPO = pathlib.Path(__file__).resolve().parents[4]
STAND_IN = REPO / "tests" / "fakes" / "mars_telemetry_stand_in.py"

END_ACTS = ("result-returned", "delivery-failed")

#: BY DESIGN: differences somebody decided. Path prefix -> reason.
ACCEPTED = {
    # Python's event-loop instants: when the run entered MarsExecution's loop, when its connection
    # was ready and when `perform` was called. The native dispatcher has no such loop or queue.
    "end.detail.timing.loop_entered": "Python event-loop instant; no native counterpart",
    "end.detail.timing.connected": "Python event-loop instant; no native counterpart",
    "end.detail.timing.perform_called": "Python event-loop instant; no native counterpart",
    # Python counts no reasoning under MARS (always null); native has counted thought chunks since
    # M4's first native end act.
    "end.detail.reasoning_items": "native counts agent_thought_chunk updates; Python records null",
    # Native selection is node first, then runtime, and records that decision in its own shape
    # (docs/rust/contracts/m4-dispatch.json); Python's ranking record has no node.
    "start.detail.selection": "native node-then-runtime selection record (M4 contract)",
    "start.detail.selection_inputs": "native node-then-runtime selection record (M4 contract)",
    "start.detail.selection_because": "native node-then-runtime selection record (M4 contract)",
    "start.detail.dispatch_admission": "native admission projection, checked again in the start transaction",
    # `timing.steps` names each dispatcher's OWN steps so a slow segment can be attributed: Python's
    # are its (workflow_checked, summoned, condensed, ...), native's are its (offers_read,
    # admission_read). The named instants beside them (triggered_at, dispatch_began,
    # selection_started, selection_done, ended, prompt_sent, first_event, last_event) are compared.
    "start.detail.timing.steps": "each dispatcher's own steps",
    "end.detail.timing.steps": "each dispatcher's own steps",
}

#: OPEN: native does not yet record what the Python dispatcher records. Each is a parity defect that
#: M4 still owes; listed so the test pins everything else and a new difference cannot hide among
#: them. Remove an entry when its fix lands.
OPEN = {
    "start.because": "start wording differs",
    "start.detail.continuity": "Python says ['started fresh'] on a first run",
    "start.detail.field_binding": "field provenance (dispatch.field_provenance) is not ported",
    "start.detail.field_sources": "field provenance (dispatch.field_provenance) is not ported",
    "start.detail.routing": "Python records its tier routing; native only what the request carried",
    "start.detail.timing.started_recorded": "the native start is appended later than it is composed; no instant kept",
    "end.detail.field_sources": "from the start's field provenance; failure_classification depends on it",
    "end.detail.routing": "from the start's routing",
    "end.detail.timing.started_recorded": "from the start's clock spans",
    "end.detail.timing.session_opened": "NativeOutcome keeps no instant for the session's opening",
    "end.detail.runtime_evidence.tooling": "native keeps MARS's raw mars/tooling, not Mentis's tooling record",
    "read.recorded_end.runtime_evidence.tooling": "the same tooling record, as `runs.recorded_end` returns it",
    "end.detail.rendering": "the reply's render check (web.render_check) is not ported",
    # WHAT THE SESSION WAS OPENED UNDER (`web.continuity.basis`), kept beside its resume token. The
    # native basis is compared with native ones, so native runs continue each other; a session the
    # Python dispatcher opened is not continued natively (a fresh session, the safe direction).
    "end.detail.runtime_session.consent": "native consent signature differs from continuity.consent_signature",
    "end.detail.runtime_session.context": "native context lacks the managed-context digest segment",
    "end.detail.runtime_session.workflow": "native Workflow-line signature differs",
    # Not telemetry: the managed request's delivery audit. Python records prepared, reserved, sent
    # and supplied; native records three stages (`mars/managed.rs`).
    "after.magnet-context-execution": "managed delivery audit has one fewer stage natively",
}


def _dispatch(root: str, case: str) -> None:
    seeded = json.loads(sys.stdin.read())
    import mentis.web as web
    from mentis.execution.mars import MarsExecution
    from mentis.web import dispatch as D

    execution = MarsExecution([sys.executable, str(STAND_IN), "--case", case])
    st = web._State(root, workspace=root, execution=execution)
    try:
        result = D.dispatch(
            st,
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
    after = [a["act"] for a in acts if a["seq"] > start["seq"]]
    roles = {seeded[name]: f"<{name}>" for name in ("owner", "agent", "conversation", "turn", "request")
             if isinstance(seeded.get(name), str)}
    roles[start["id"]] = "<start>"
    if start.get("execution"):
        roles[start["execution"]] = "<execution>"
    if end is not None:
        roles[end["id"]] = "<end>"
        if end["act"] == "result-returned" and end.get("turn"):
            roles.setdefault(end["turn"], "<reply>")
    return {"start": start, "end": end, "after": after, "roles": roles}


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
SESSION = re.compile(r"\btest-\d+-(\d+)\b")


def _norm(value, roles):
    if isinstance(value, bool) or value is None or isinstance(value, int):
        return value
    if isinstance(value, float):
        return "<clock>" if value > 1_000_000_000 else value
    if isinstance(value, str):
        if value in roles:
            return roles[value]
        value = ID.sub(lambda m: roles.get(m.group(0), f"<{m.group(1)}>"), value)
        return SESSION.sub(r"test-<pid>-\1", value)
    if isinstance(value, list):
        return [_norm(v, roles) for v in value]
    if isinstance(value, dict):
        return {k: _norm(v, roles) for k, v in value.items()}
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


def _compare(native_root: str, python_root: str) -> None:
    seeds = json.loads(sys.stdin.read())
    native = _run(native_root, seeds["native"])
    python = _run(python_root, seeds["python"])
    out: list[dict] = []
    for side, run in (("native", native), ("python", python)):
        if run["start"] is None or run["end"] is None:
            print(json.dumps({"differences": [{"path": side, "what": "no start or no end act",
                                               "acts": run.get("after") or run.get("acts")}],
                              "accepted": [], "open": []}))
            return
    for name in ("start", "end"):
        a, b = native[name], python[name]
        for column in ("act", "actor", "conversation", "turn", "execution", "runtime", "caused_by",
                       "because", "detail"):
            _diff(_norm(a.get(column), native["roles"]), _norm(b.get(column), python["roles"]),
                  f"{name}.{column}", out)
    # THE READERS, over each Brain as it was recorded: a native run must read as a Python one does.
    native_read = _reads(native_root, seeds["native"], native)
    python_read = _reads(python_root, seeds["python"], python)
    _diff(_norm(native_read, native["roles"]), _norm(python_read, python["roles"]), "read", out)

    def listed(table, path):
        return next((prefix for prefix in table
                     if path == prefix or path.startswith(prefix + ".") or path.startswith(prefix + "[")),
                    None)

    accepted, still_open, differences = [], [], []
    for d in out:
        if listed(ACCEPTED, d["path"]):
            accepted.append(listed(ACCEPTED, d["path"]))
        elif listed(OPEN, d["path"]):
            still_open.append(listed(OPEN, d["path"]))
        else:
            differences.append(d)
    # The acts recorded after the start, in order. The managed delivery audit is counted apart.
    audit = "magnet-context-execution"
    if native["after"].count(audit) != python["after"].count(audit):
        still_open.append("after." + audit)
    print(json.dumps({"differences": differences, "accepted": sorted(set(accepted)),
                      "open": sorted(set(still_open)),
                      "native_after": [a for a in native["after"] if a != audit],
                      "python_after": [a for a in python["after"] if a != audit]},
                     ensure_ascii=False))


def main() -> None:
    if sys.argv[1] == "dispatch":
        _dispatch(sys.argv[2], sys.argv[3])
    elif sys.argv[1] == "compare":
        _compare(sys.argv[2], sys.argv[3])
    else:
        raise SystemExit(f"unknown mode {sys.argv[1]!r}")


if __name__ == "__main__":
    main()

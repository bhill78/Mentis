"""Python dispatcher & telemetry oracle for `mars::evidence` byte-for-byte parity tests."""

from __future__ import annotations

import json
import os
import sys
import tempfile
import types
from pathlib import Path

REPO = Path(__file__).resolve().parents[4]
if str(REPO) not in sys.path:
    sys.path.insert(0, str(REPO))

from dataclasses import replace
from acp import RequestError
from mentis import evidence as E
from mentis.api import create_corpus
from mentis.api.types import Address, Instance, Liveness, Observed, Provenance
from mentis.conversation import Conversations, text as text_part
from mentis.core import service as S
from mentis.execution import RunResult, RunSpec, interference as I, mcp_policy
from mentis.execution.mars import MarsExecution, _RunState, block_break, turn_usage
from mentis.operational import completion as C, runs as R
from mentis.web import dispatch as D


def _extract_meta(msg: dict | None) -> dict:
    if not isinstance(msg, dict):
        return {}
    inner = msg.get("result") if isinstance(msg.get("result"), dict) else msg
    meta = inner.get("_meta") or inner.get("field_meta") or msg.get("_meta") or msg.get("field_meta")
    return dict(meta) if isinstance(meta, dict) else {}


def _run_mars_collector(case: dict) -> RunResult:
    start = case["start"]
    boundary = case["boundary"]
    outcome = case["outcome"]
    continuity = case.get("continuity")
    runtime = outcome["runtime"]
    instance_id = outcome["instance"]
    opened = outcome.get("opened")
    answer = outcome.get("answer")
    session_id = outcome.get("session")
    delivery = outcome.get("delivery") or {}
    started = bool(
        opened is not None
        or (isinstance(session_id, str) and session_id)
        or delivery.get("state") == "supplied"
    )
    started_at = start.get("at") if (start.get("at") and start["at"] > 0) else None
    finished_at = boundary["at"] if started_at is not None else None

    spec = RunSpec(
        run_id=instance_id,
        backend=runtime,
        prompt="oracle",
        workspace="C:/Work",
    )
    res = RunResult(
        run_id=instance_id,
        backend=runtime,
        started=started,
        session_id=session_id,
        started_at=started_at,
        finished_at=finished_at,
    )
    state = _RunState(spec=spec, result=res, on_event=None)
    mars_exec = MarsExecution(["mars"])

    opened_meta = _extract_meta(opened)
    if isinstance(opened_meta.get("mars/consent"), dict):
        res.consent_applied = dict(opened_meta["mars/consent"])
    if isinstance(opened_meta.get("mars/timing"), dict):
        res.timing["mars"] = {
            k: v
            for k, v in opened_meta["mars/timing"].items()
            if isinstance(v, (int, float, str)) and not isinstance(v, bool)
        }
    res.runtime_session = MarsExecution._runtime_session(opened_meta, runtime)
    if isinstance(opened_meta.get("mars/mcp"), dict) and opened_meta["mars/mcp"]:
        res.mcp = (
            dict(opened_meta["mars/mcp"])
            if "reported" in opened_meta["mars/mcp"]
            else mcp_policy.summary(opened_meta["mars/mcp"], {})
        )
    asked_token = (
        "asked-token"
        if (continuity and continuity.get("asked")) or "mars/resumed" in opened_meta
        else None
    )
    res.resumed = MarsExecution._resumed(opened_meta, asked_token)
    if isinstance(opened_meta.get("mars/tooling"), dict) and opened_meta["mars/tooling"]:
        res.tooling = dict(opened_meta["mars/tooling"])

    reasoning_items = 0
    for u in outcome.get("updates") or ():
        at = u["at"]
        res.timing.setdefault("first_event", at)
        res.timing["last_event"] = at
        msg = u["message"]
        payload = ((msg.get("params") or {}).get("update")) if isinstance(msg.get("params"), dict) else None
        if not isinstance(payload, dict):
            payload = msg
        kind = payload.get("sessionUpdate") or payload.get("session_update")
        if kind == "agent_message_chunk":
            content = payload.get("content") if isinstance(payload.get("content"), dict) else {}
            if content.get("type", "text") == "text":
                chunk = content.get("text") or ""
                if chunk:
                    upd_ns = types.SimpleNamespace(
                        message_id=payload.get("messageId") or payload.get("message_id")
                    )
                    if block_break(state, upd_ns, chunk):
                        res.text += "\n\n"
                    res.text += chunk
                    state.said_text = True
                    state.said_message = upd_ns.message_id
                    state.tool_since_text = False
        elif kind == "agent_thought_chunk":
            reasoning_items += 1
        elif kind in ("tool_call", "tool_call_update"):
            if kind == "tool_call":
                state.tool_since_text = True
            tool_id = payload.get("toolCallId") or payload.get("tool_call_id") or ""
            if tool_id:
                upd_ns = types.SimpleNamespace(
                    tool_call_id=tool_id,
                    title=payload.get("title"),
                    kind=payload.get("kind"),
                    status=payload.get("status"),
                    locations=payload.get("locations"),
                    field_meta=payload.get("_meta") or payload.get("field_meta"),
                )
                mars_exec._record_tool(state, upd_ns)
        elif kind == "usage_update":
            res.usage = {
                k: v
                for k, v in payload.items()
                if k not in ("sessionUpdate", "session_update", "_meta", "field_meta")
            }

    for record in state.tools.values():
        if record.get("status") in (None, "pending", "in_progress"):
            record["open_at_end"] = True
    res.tool_calls = [dict(state.tools[tid]) for tid in state.tool_order]

    if delivery.get("sent_at") is not None:
        res.timing["prompt_sent"] = delivery["sent_at"]

    if isinstance(answer, dict):
        ans_inner = answer.get("result") if isinstance(answer.get("result"), dict) else answer
        sr = ans_inner.get("stopReason") or ans_inner.get("stop_reason")
        if isinstance(sr, str) and sr:
            res.stop_reason = sr
        if not res.usage and isinstance(answer.get("usage"), dict):
            res.usage = dict(answer["usage"])
        ans_meta = _extract_meta(answer)
        if isinstance(ans_meta.get("mars/timing"), dict):
            res.timing["mars"] = {
                k: v
                for k, v in ans_meta["mars/timing"].items()
                if isinstance(v, (int, float, str)) and not isinstance(v, bool)
            }
        tu = turn_usage(ans_meta)
        if tu is not None:
            res.turn_usage = tu
        for key, attr in (("mars/background", "background"), ("mars/workspace", "workspace")):
            if isinstance(ans_meta.get(key), list) and ans_meta[key]:
                setattr(res, attr, [dict(e) for e in ans_meta[key] if isinstance(e, dict)])
        later_rs = MarsExecution._runtime_session(ans_meta, runtime)
        if later_rs is not None:
            res.runtime_session = later_rs
        if isinstance(ans_meta.get("mars/tooling"), dict) and ans_meta["mars/tooling"]:
            res.tooling = dict(ans_meta["mars/tooling"])
        res.denied = MarsExecution._denied({"deniedActions": ans_meta.get("mars/denied")}) or res.denied

    err = outcome.get("error")
    if isinstance(err, dict):
        raw = err.get("raw") if isinstance(err.get("raw"), dict) else {}
        err_obj = raw.get("error") if isinstance(raw.get("error"), dict) else raw
        code = err_obj.get("code") if isinstance(err_obj.get("code"), int) else -32603
        data = err_obj.get("data") if isinstance(err_obj.get("data"), dict) else (
            raw.get("data") if isinstance(raw.get("data"), dict) else {}
        )
        if "mars" not in data and err.get("kind"):
            data = {"mars": {"kind": err["kind"], **data}}
        elif isinstance(data.get("mars"), dict) and "kind" not in data["mars"] and err.get("kind"):
            data = {**data, "mars": {"kind": err["kind"], **data["mars"]}}
        req_err = RequestError(code, err.get("message") or "", data)
        res.error_kind, res.error, mars_data = MarsExecution._error_from_exception(req_err)
        res.retry_after_s = MarsExecution._retry_after(mars_data) or MarsExecution._retry_after(data)
        res.option, res.offered = MarsExecution._rejected_option(mars_data)
        res.denied = MarsExecution._denied(mars_data) or res.denied
        res.mcp_conflict = MarsExecution._mcp_conflict(res.error_kind, mars_data)
        res.backend_exit_code, res.stderr_tail = MarsExecution._death(mars_data)

    res.reasoning_items = reasoning_items
    return res


def _build_detail_case(case: dict) -> dict:
    start = case["start"]
    start_detail = start.get("detail") or {}
    boundary = case["boundary"]
    outcome_raw = case["outcome"]
    continuity = case.get("continuity")
    reply_turn = case.get("reply_turn")
    response_owner = case.get("response_owner")
    returned_artifacts = list(case.get("returned_artifacts") or ())
    respond_unclaimed = case.get("respond_unclaimed")

    res = _run_mars_collector(case)
    # Match `_resets_at` clock when `res.finished_at` was None
    if res.retry_after_s is not None and res.finished_at is None:
        res_for_outcome = types.SimpleNamespace(**res.__dict__)
        res_for_outcome.finished_at = boundary["at"]
    else:
        res_for_outcome = res

    requested_model = start_detail.get("requested_model")
    selected_model = start_detail.get("selected_model", requested_model)
    effective_model = start_detail.get("effective_model") or selected_model
    requested_effort = start_detail.get("requested_effort")
    selected_effort = start_detail.get("selected_effort", requested_effort)
    provider = start_detail.get("provider")

    inst = Instance(
        instance_id=outcome_raw["instance"],
        address=Address(name="Builder"),
        runtime=outcome_raw["runtime"],
        machine_id="m1",
        session_ref=None,
        requested_model=selected_model,
        actual_model=Observed.unknown("not yet run"),
        requested_effort=selected_effort,
        actual_effort=Observed.unknown("not yet run"),
        liveness=Liveness.FINISHED,
        started_at=0.0,
    )
    work_outcome, updated_inst = S._outcome_of(inst, res_for_outcome)
    if res.finished_at is None and "finished_at" in work_outcome.evidence:
        work_outcome.evidence.pop("finished_at", None)
    work_outcome = replace(work_outcome, reasoning_items=res.reasoning_items)

    ans_meta = _extract_meta(outcome_raw.get("answer"))
    open_meta = _extract_meta(outcome_raw.get("opened"))
    audit = ans_meta.get("mars/audit") or ans_meta.get("audit") or open_meta.get("mars/audit") or open_meta.get("audit")
    if audit is not None:
        work_outcome.evidence["audit"] = audit

    class _FakeClock:
        def __init__(self, start_timing: dict | None, ended_at: float):
            self.spans = dict(start_timing) if isinstance(start_timing, dict) else {}
            self.spans["ended"] = ended_at

        def record(self) -> dict:
            return dict(self.spans)

    clock = _FakeClock(start_detail.get("timing"), boundary["at"])
    session_basis = continuity.get("basis") if isinstance(continuity, dict) else None
    resume_asked = "tok" if (isinstance(continuity, dict) and continuity.get("asked")) else None
    resume_why = continuity.get("decided") if isinstance(continuity, dict) else None
    resumed_from = "opr-prev" if (isinstance(continuity, dict) and continuity.get("continuation")) else None

    answered = reply_turn if response_owner == "respond" else None
    collected = work_outcome.reported
    retained = {
        "run": start["id"],
        "request": start["caused_by"],
        "request_turn": start["turn"],
        "reply_turn": answered or (reply_turn if response_owner == "dispatch-completion" else None),
        "response_owner": (
            "respond" if answered else "dispatch-completion" if reply_turn else None
        ),
        "collected_text": collected,
        "collected_text_format": "work-outcome-reported-v1",
        "collected_text_chars": len(collected) if collected is not None else None,
        "terminal": work_outcome.terminal,
        "exit_code": work_outcome.exit_code,
        "timed_out": bool(work_outcome.timed_out),
        "error": work_outcome.error,
        "notes": list(work_outcome.notes),
        "returned_artifacts": returned_artifacts,
    }

    said = (work_outcome.reported or "").strip()
    if answered is not None:
        claimed = None
        unclaimed = respond_unclaimed
        exit_claim = C.inspect(said)["claim"]
        if exit_claim is not None:
            retained["exit_outcome_unapplied"] = {
                "kind": "respond-owned",
                "reply_turn": answered,
                "result": exit_claim["result"],
                "summary": exit_claim["summary"],
                "why": (
                    "the exit outcome claim was not applied because an "
                    "accepted respond owns this run's answer and outcome; "
                    "the exit text is retained as evidence"
                ),
            }
    else:
        inspected = C.inspect(said)
        claimed, _ = inspected["claim"], inspected["text"]
        unclaimed = inspected["unclaimed"]

    field_sources = start_detail.get("field_sources")
    if not isinstance(field_sources, dict):
        prov = start_detail.get("field_provenance") or start_detail.get("field_binding") or {}
        field_sources = {
            k: v["source"]
            for k, v in prov.items()
            if isinstance(v, dict) and isinstance(v.get("source"), str)
        }
    routed_record = start_detail.get("routing")

    is_failure = (
        outcome_raw.get("delivery", {}).get("state") != "supplied"
        or outcome_raw.get("error") is not None
        or work_outcome.terminal != "reported_done"
        or (not said and answered is None and not reply_turn)
    )

    if is_failure:
        retained["reply_turn"] = answered
        retained["response_owner"] = "respond" if answered else None
        classified = D.option_failure(work_outcome.evidence, field_sources)
        why = (
            f"terminal {work_outcome.terminal!r}, exit {work_outcome.exit_code!r}"
            + (
                f": {work_outcome.error}"
                if work_outcome.error
                else ", nothing reported"
                if not said
                else ""
            )
        )
        terminated_by = None
        if (work_outcome.evidence or {}).get("error_kind") == "backend_exited":
            class _EmptyReader:
                def acts(self, where, args=()):
                    return []
            terminated_by = I.find(
                _EmptyReader(),
                execution=inst.instance_id,
                runtime=inst.runtime,
                ended_at=boundary["at"],
                own_calls=work_outcome.tool_calls or (),
            )
        if terminated_by is not None:
            why += "; " + I.words(terminated_by, alias=None)

        detail = {
            **retained,
            **({"outcome_unclaimed": unclaimed} if unclaimed else {}),
            **({"terminated_by": terminated_by} if terminated_by is not None else {}),
            "requested_effort": requested_effort,
            "reasoning_items": work_outcome.reasoning_items,
            "selected": {
                "runtime": inst.runtime,
                "model": inst.requested_model,
                "effort": inst.requested_effort,
            },
            "field_sources": field_sources,
            **({"routing": routed_record} if routed_record else {}),
            **({"failure_classification": classified} if classified else {}),
            **({"audit": work_outcome.evidence["audit"]} if "audit" in (work_outcome.evidence or {}) else {}),
            **({"runtime_evidence": D._evidence_kept(work_outcome.evidence)} if work_outcome.evidence else {}),
            **({"tool_calls": [D._redact_call(c) for c in work_outcome.tool_calls]} if work_outcome.tool_calls else {}),
            **D.usage_facts(work_outcome.usage, work_outcome.tool_calls),
            **D._end_facts(clock, work_outcome, session_basis, resume_asked, resume_why, resumed_from),
        }
        return {
            "act": "delivery-failed",
            "because": why,
            "detail": detail,
            "detail_dumps": json.dumps(detail),
        }

    obs_val = getattr(updated_inst.actual_model, "value", None)
    obs_prov = (
        provider
        if obs_val and obs_val in (effective_model, selected_model, requested_model)
        else None
    )
    observed = {
        "observed_model": obs_val,
        "observed_model_how": (
            None
            if not obs_val
            else "reported by the provider"
            if getattr(updated_inst.actual_model, "provenance", None) == Provenance.PROVIDER_REPORTED
            else getattr(updated_inst.actual_model, "note", None) or "declared by MARS"
        ),
        "observed_model_why_not": (
            None if obs_val else getattr(updated_inst.actual_model, "note", None)
        ),
        "observed_effort": getattr(updated_inst.actual_effort, "value", None),
        "observed_effort_why_not": (
            None
            if getattr(updated_inst.actual_effort, "value", None)
            else getattr(updated_inst.actual_effort, "note", None)
        ),
        "session_ref": updated_inst.session_ref,
        "observed_provider": obs_prov,
        "observed_provider_how": (
            "looked up in the local catalogue by the observed model slug; "
            "no runtime reports the provider that served a run"
        ),
    }
    stopped_notes = [
        n for n in work_outcome.notes if n.startswith("process stopped by Mentis")
    ]
    retained.update(
        reply_turn=reply_turn,
        response_owner="respond" if answered else "dispatch-completion",
    )
    incomplete = D.incomplete_of(work_outcome.evidence)
    because = (
        "the run reported and this is what it said"
        if answered is None
        else "the run reported; it had already answered, so this records how it ended and what it last said"
    )
    detail = {
        **({"outcome_unclaimed": unclaimed} if unclaimed and claimed is None else {}),
        **({"process_stopped": stopped_notes} if stopped_notes else {}),
        **({"incomplete": incomplete, "returned_incomplete": True} if incomplete else {}),
        **(
            {
                "final_text": retained["collected_text"],
                "final_text_why": (
                    "the run printed this at exit after it had "
                    "already answered through `respond`; it is "
                    "kept as evidence of how the run ended and "
                    "is NOT a second answer"
                ),
            }
            if answered and said
            else {}
        ),
        "requested_model": requested_model,
        "requested_effort": requested_effort,
        "reasoning_items": work_outcome.reasoning_items,
        "tool_calls": [D._redact_call(c) for c in work_outcome.tool_calls],
        "tool_calls_observable": work_outcome.tool_calls_observable,
        **({"audit": work_outcome.evidence["audit"]} if "audit" in (work_outcome.evidence or {}) else {}),
        **({"runtime_evidence": D._evidence_kept(work_outcome.evidence)} if work_outcome.evidence else {}),
        **D._end_facts(clock, work_outcome, session_basis, resume_asked, resume_why, resumed_from),
        **observed,
        **{
            k: v
            for k, v in (work_outcome.usage or {}).items()
            if isinstance(v, (int, float, str)) and not isinstance(v, bool)
        },
        **D.usage_facts(work_outcome.usage, work_outcome.tool_calls),
        **retained,
    }
    return {
        "act": "result-returned",
        "because": because,
        "detail": detail,
        "detail_dumps": json.dumps(detail),
    }


def _evaluate_brain(acts_to_record: list[dict]) -> dict:
    with tempfile.TemporaryDirectory() as tmp:
        brain_path = os.path.join(tmp, "brain")
        corpus = create_corpus(brain_path)
        try:
            cv = Conversations(corpus)
            owner = cv.create_participant("@Owner", about="owner")
            agent = cv.create_participant("@Builder", about="builder")
            cid = cv.create_conversation(name="Telemetry Parity")
            req_turn = cv.say(cid, owner, [text_part("run parity suite")])
            reply_turn = cv.say(cid, agent, [text_part("done")], replies_to=req_turn)

            # Map synthetic IDs in the acts to the real conversation/participant/turns
            id_map = {
                "ent-participant": agent,
                "ent-conversation": cid,
                "ent-request-turn": req_turn,
                "ent-reply-1": reply_turn,
                "ent-reply-2": reply_turn,
            }

            def remap(val):
                if isinstance(val, str):
                    return id_map.get(val, val)
                if isinstance(val, list):
                    return [remap(x) for x in val]
                if isinstance(val, dict):
                    return {k: remap(v) for k, v in val.items()}
                return val

            # Record one expectation-recorded per unique request ID in the acts
            seen_requests = []
            for a in acts_to_record:
                if a["act"] == "execution-started" and a.get("caused_by") not in seen_requests:
                    req_id = a["caused_by"]
                    seen_requests.append(req_id)
                    corpus.record_operational(
                        id=req_id,
                        at=1.0,
                        actor=owner,
                        act="expectation-recorded",
                        conversation=cid,
                        turn=req_turn,
                        because="parity test request",
                        detail={"expected_of": agent, "expects": "work"},
                    )

            for a in acts_to_record:
                corpus.record_operational(
                    id=a["id"],
                    at=a["at"],
                    actor=remap(a["actor"]),
                    act=a["act"],
                    conversation=remap(a.get("conversation")),
                    turn=remap(a.get("turn")),
                    execution=a.get("execution"),
                    runtime=a.get("runtime"),
                    caused_by=a.get("caused_by"),
                    because=a.get("because"),
                    detail=remap(a.get("detail")),
                )

            executions = []
            starts = []
            for a in acts_to_record:
                if a["act"] == "execution-started":
                    starts.append(a["id"])
                    if a["execution"] not in executions:
                        executions.append(a["execution"])

            per_exec = {exe: E.per_execution(corpus, exe) for exe in executions}
            rep = E.report(corpus)
            failure_classes = [
                {"id": f.get("id"), "class": E.failure_class(f)}
                for f in (rep.get("failures") or {}).get("recent") or ()
            ]
            recorded_ends = {s_id: R.recorded_end(cv, s_id) for s_id in starts}
            run_states = {}
            for s_id in starts:
                s_act = cv._act(s_id)
                e_act = cv.run_end(s_id)
                run_states[s_id] = R.run_state(cv, s_act, e_act, None, now=100.0)

            return {
                "per_execution": per_exec,
                "report": rep,
                "failure_classes": failure_classes,
                "recorded_ends": recorded_ends,
                "run_states": run_states,
            }
        finally:
            corpus.close()


def main() -> None:
    req = json.loads(sys.stdin.read())
    out = {}
    if "cases" in req:
        out["cases"] = {c["name"]: _build_detail_case(c) for c in req["cases"]}
    if "python_acts" in req and "rust_acts" in req:
        out["python_brain"] = _evaluate_brain(req["python_acts"])
        out["rust_brain"] = _evaluate_brain(req["rust_acts"])
    sys.stdout.write(json.dumps(out))


if __name__ == "__main__":
    main()

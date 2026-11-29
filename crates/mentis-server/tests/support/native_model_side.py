"""Python oracle for the native M4 model/effort decision primitives."""
from __future__ import annotations

import json
from pathlib import Path
import sys
import tempfile
import threading

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from mentis.core import selection
from mentis.core.service import MentisService
from mentis.execution import FakeExecution


def normalized(row):
    return {
        "runtime": row["runtime"],
        "model": row["model"],
        "aliases": row["aliases"],
        "efforts": row["efforts"],
        "effort_in_id": row["effort_in_id"],
        "status": row["status"],
        "group": row["group"],
        "order": row["order"],
        "source": row["source"],
        "tools": row["tools"],
        "effort": row.get("effort"),
        "send_effort": row.get("send_effort"),
        "effort_verified": row.get("effort_verified", False),
        "verdict": row.get("verdict"),
        "by": row.get("by"),
        "statement": row.get("statement"),
        "strength": list(row.get("strength", (-1, False))),
        "usable": row.get("usable"),
        "why": row.get("why"),
        "effort_floor_unverified": row.get("effort_floor_unverified", False),
    }


def one(case):
    backend = case["backend"]
    need = case["need"]
    statements = case["statements"]
    candidates = selection.candidates_of(backend)
    rows = [selection.judge(backend, candidate, need, statements,
                            effort=case.get("effort"))
            for candidate in candidates]
    rows = selection.order(backend, rows)
    verdicts = [selection.verdict(statements, backend["id"], name, aliases, need)
                for name, aliases in case["verdicts"]]
    return {"candidates": candidates,
            "judged": [normalized(row) for row in rows],
            "verdicts": verdicts}


def selected(case):
    backend = case["backend"]
    with tempfile.TemporaryDirectory() as root:
        svc = MentisService(root, execution=FakeExecution([backend]))
        svc._capacity_read(threading.Event())
        try:
            got = svc.execution_select(
                need=case["need"], requirements=case.get("requirements"),
                standing=case["statements"], model=case.get("model"),
                effort=case.get("effort"),
                **({"runtime": backend["id"]} if case.get("runtime_named") else {}))
        except Exception as error:  # the oracle's public refusal
            return {"error": type(error).__name__}
    route = got.inputs["routing"]
    choice = next((row for row in got.inputs["selection"]["candidates"]
                   if row["outcome"] == "selected"), {})
    return {"model": got.model, "effort": got.requested_effort,
            "effective_model": got.inputs.get("effective_model"),
            "attempt": route.get("attempt"),
            "exploratory": got.inputs["selection"].get("exploratory", False),
            "effort_floor_unverified": route.get("effort_floor_unverified", False),
            "verdict": choice.get("verdict"), "by": choice.get("by"),
            "statement": choice.get("statement")}


cases = json.load(sys.stdin)
print(json.dumps([selected(case) if case.get("select") else one(case) for case in cases],
                 ensure_ascii=False, separators=(",", ":")))

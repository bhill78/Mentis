"""Python oracle for the native M4 model/effort decision primitives."""
from __future__ import annotations

import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from mentis.core import selection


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


print(json.dumps([one(case) for case in json.load(sys.stdin)],
                 ensure_ascii=False, separators=(",", ":")))

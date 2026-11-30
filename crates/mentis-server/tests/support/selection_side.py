"""The retained Python selector as the oracle of native selection (`mars/chooser.rs`).

Stdin: `{"now": float, "scenarios": [{"backends", "capacity", "holds", "statements", "asks"}]}`.
Each scenario is one process's memory: its asks run in order against one `MentisService`, so the
least-recent order and the anti-starvation guard carry from one to the next, as they do in a
server. Stdout: per scenario, per ask, the whole `Selection` (timing aside) or the refusal's words.
"""

from __future__ import annotations

import json
import sys
import tempfile
import threading
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4]))

from mentis.core.service import MentisService  # noqa: E402
from mentis.execution import FakeExecution  # noqa: E402


def holds_of(rows):
    """`mentis.web.quota.quota_holds`' shape over the holds the record would give."""
    scopes = {}
    for hold in rows:
        key = (hold["runtime"], hold["model"])
        scopes[key] = {k: hold[k] for k in ("until", "why", "model", "since", "basis")}
    out = {}
    for (runtime, _), hold in scopes.items():
        kept = out.get(runtime)
        if kept is None or hold["until"] > kept["until"]:
            out[runtime] = dict(hold)
        out[runtime].setdefault("scopes", [])
    for (runtime, _), hold in scopes.items():
        out[runtime]["scopes"].append(hold)
    return out


def one(svc, scenario, ask):
    svc._capacity_read(threading.Event())
    kwargs = dict(
        difficulty="ordinary",
        runtime=ask.get("runtime"),
        model=ask.get("model"),
        effort=ask.get("effort"),
        requires=tuple(ask.get("requires") or ()),
        avoid=ask.get("avoid"),
        considered=tuple(ask.get("considered") or ()),
        prefer=ask.get("prefer"),
        holds=holds_of(scenario["holds"]),
        tier=ask.get("tier"),
        tier_sources=tuple(ask.get("tier_sources") or ()),
        need=ask.get("need"),
        requirements=ask.get("requirements"),
        standing=scenario["statements"],
    )
    try:
        if ask.get("judge"):
            return {"usable": svc.execution_usable(
                ask["judge"], kwargs["requires"], ask.get("model"), kwargs["holds"],
                tier=ask.get("tier"))}
        got = svc.execution_select(**kwargs)
    except Exception as error:  # the oracle's public refusal
        return {"error": str(error)}
    inputs = dict(got.inputs)
    inputs.pop("timing", None)
    # How long Python's cache has held its one answer: native asks MARS as it selects (0.0).
    inputs["capacity_age"] = {**inputs["capacity_age"], "held_s": 0.0}
    return {"runtime": got.runtime, "model": got.model, "effort": got.requested_effort,
            "because": list(got.because), "excluded": list(got.excluded), "inputs": inputs}


def main():
    asked = json.load(sys.stdin)
    now = asked["now"]
    time.time = lambda: now
    out = []
    with tempfile.TemporaryDirectory() as root:
        svc = MentisService(root, execution=FakeExecution([]))
        for scenario in asked["scenarios"]:
            svc.execution = FakeExecution(scenario["backends"], capacity=scenario["capacity"])
            with svc._lock:
                svc._capacity = None
                svc._capacity_flight = None
                svc._selections = 0
                svc._last_selected = {}
                svc._guard_missed = {}
            out.append([one(svc, scenario, ask) for ask in scenario["asks"]])
    json.dump(out, sys.stdout, ensure_ascii=False, separators=(",", ":"))


main()

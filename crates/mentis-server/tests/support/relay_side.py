"""Python's `MarsExecution` as the relay's client, for `tests/mars_relay.rs`.

    relay_side.py direct <fake agent>              -- MarsExecution starts the fake itself (before M1)
    relay_side.py relay <url> <fake agent>         -- through the front's relay (M1); the secret
                                                      is in MENTIS_BOOT_SECRET

Runs one fixed scenario and prints what each run came to, without what differs by nature between
two runs (times, session ids), so the two modes' answers can be compared byte for byte.
"""

from __future__ import annotations

import json
import os
import sys
import tempfile
import threading

from mentis.execution import RunSpec
from mentis.execution.mars import MarsExecution


def shown(result, events) -> dict:
    return {
        "started": result.started,
        "stop_reason": result.stop_reason,
        "error_kind": result.error_kind,
        "text": result.text,
        "tool_calls": result.tool_calls,
        "usage": result.usage,
        "events": [e.kind for e in events],
    }


def perform(execution, workspace, run_id, prompt, *, on_permission=None, then=None):
    events = []

    def on_event(event):
        events.append(event)
        if then is not None:
            then(event)

    spec = RunSpec(run_id=run_id, backend="mentis-test", workspace=workspace, prompt=prompt)
    result = execution.perform(spec, on_event, on_permission)
    return shown(result, events)


def main() -> int:
    mode = sys.argv[1]
    if mode == "direct":
        execution = MarsExecution([sys.executable, sys.argv[2]])
    else:
        execution = MarsExecution([], relay=(sys.argv[2], os.environ["MENTIS_BOOT_SECRET"]))
    # One workspace for both modes, so the paths the fake reports are the same.
    workspace = os.environ.get("RELAY_SIDE_WORKSPACE") or tempfile.mkdtemp(prefix="relay-side-")
    out = {}
    try:
        if mode == "relay":
            execution.tell_live(json.dumps({
                "instances": [["inst-run", "busy"]],
                "runs": [{"run": "opr-run", "instance": "inst-run", "opened_at": 1.0,
                          "performing_since": 2.0, "ended_at": None, "stop": None,
                          "outcome": None, "permissions": []}],
                "active": []}))
        out["run"] = perform(execution, workspace, "inst-run", "run")
        out["permission"] = perform(execution, workspace, "inst-permission", "permission")
        out["refused"] = perform(execution, workspace, "inst-refused", "permission",
                                 on_permission=lambda request: "no")

        def cancel_on_first(event):
            threading.Thread(target=execution.cancel, args=("inst-slow",)).start()

        out["cancelled"] = perform(execution, workspace, "inst-slow", "slow",
                                   then=cancel_on_first)
        both = {}
        threads = [threading.Thread(target=lambda n=n: both.__setitem__(
            n, perform(execution, workspace, f"inst-echo-{n}", f"echo {n}"))) for n in (1, 2)]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        out["concurrent"] = [both[1], both[2]]
        out["running_after"] = sorted(execution.running())
    finally:
        execution.close()
    print(json.dumps(out, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())

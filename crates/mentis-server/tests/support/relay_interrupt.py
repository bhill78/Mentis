"""A run cut off with the front, for `tests/mars_relay.rs`.

    relay_interrupt.py <url>     (the secret in MENTIS_BOOT_SECRET)

Starts a slow run through the relay and says `performing` once it has an event. The test then
kills the front and starts another on the same port, and writes a line here. The slow run must
end `interrupted`, the next run must go through the new front, and recovery (`on_relinked`) must
have been asked exactly once.
"""

from __future__ import annotations

import json
import os
import sys
import tempfile
import threading
import time

from mentis.execution import RunSpec
from mentis.execution.mars import MarsExecution


def main() -> int:
    execution = MarsExecution([], relay=(sys.argv[1], os.environ["MENTIS_BOOT_SECRET"]))
    relinked = []
    execution.on_relinked = lambda: relinked.append(time.time())
    workspace = tempfile.mkdtemp(prefix="relay-interrupt-")
    spec = lambda run, prompt: RunSpec(run_id=run, backend="mentis-test",  # noqa: E731
                                       workspace=workspace, prompt=prompt)
    started = threading.Event()
    got = {}
    slow = threading.Thread(target=lambda: got.setdefault(
        "slow", execution.perform(spec("inst-slow", "slow"), lambda event: started.set())))
    slow.start()
    if not started.wait(30):
        print("never-started", flush=True)
        return 1
    print("performing", flush=True)
    sys.stdin.readline()
    slow.join(60)
    after = execution.perform(spec("inst-after", "run"))
    deadline = time.time() + 10
    while not relinked and time.time() < deadline:
        time.sleep(0.05)
    cut = got.get("slow")
    print(json.dumps({
        "slow": None if cut is None else {"error_kind": cut.error_kind, "error": cut.error,
                                          "started": cut.started},
        "after": {"error_kind": after.error_kind, "text": after.text,
                  "stop_reason": after.stop_reason},
        "relinked": len(relinked),
    }), flush=True)
    execution.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())

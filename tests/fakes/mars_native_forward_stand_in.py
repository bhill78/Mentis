"""The native dispatch stand-in, calling an operation the front forwards to Python.

Each prompt calls `orient` over `/api/worker` with the grant its session was given, and then
again as a token nobody holds, saying the run's own grant header itself. What was answered is
appended to the file `MENTIS_FORWARD_LOG` names.
"""

from __future__ import annotations

import asyncio
import hashlib
import json
import os
import pathlib
import sys
import urllib.error
import urllib.request
from typing import Any

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import acp  # noqa: E402
from acp import update_agent_message_text  # noqa: E402
from acp.schema import PromptResponse  # noqa: E402

from mars_native_respond_stand_in import NativeRespondAgent, _option  # noqa: E402


def _ask(record: str, via: str, capability: str, extra: dict[str, str]) -> dict[str, Any]:
    request = urllib.request.Request(
        via.rstrip("/") + "/api/worker", method="POST",
        data=json.dumps({"corpus": record, "op": "orient", "args": {}}).encode("utf-8"),
        headers={"Content-Type": "application/json", "X-Mentis-Worker": capability, **extra})
    try:
        with urllib.request.urlopen(request, timeout=30) as answered:
            return {"status": answered.status, "body": json.loads(answered.read())}
    except urllib.error.HTTPError as refused:
        return {"status": refused.code, "body": refused.read().decode("utf-8", "replace")}
    except Exception as failed:  # noqa: BLE001
        return {"status": 0, "body": f"{type(failed).__name__}: {failed}"}


def _capture_prompt(prompt) -> None:
    """TEST-ONLY: the exact text received, written to `MENTIS_PROMPT_CAPTURE` when it is set
    (one file per prompt, named by arrival), for comparing what runtimes receive across commits."""
    import os as _os
    import pathlib as _pathlib
    import time as _time
    folder = _os.environ.get("MENTIS_PROMPT_CAPTURE")
    if not folder:
        return
    text = "".join(getattr(block, "text", "") or "" for block in prompt)
    _pathlib.Path(folder).mkdir(parents=True, exist_ok=True)
    name = f"{_time.time_ns():020d}-{_os.getpid()}.txt"
    (_pathlib.Path(folder) / name).write_bytes(text.encode("utf-8"))


class NativeForwardAgent(NativeRespondAgent):
    async def prompt(self, session_id: str, prompt: list[Any], **kwargs: Any) -> PromptResponse:
        _capture_prompt(prompt)
        assert session_id in self.sessions
        args = self.tools[session_id]
        record, via = _option(args, "--record"), _option(args, "--via")
        forged = "forged-token"
        say = json.dumps({
            "key": hashlib.sha256(forged.encode()).hexdigest(),
            "grant": {"instance": "exe-forged", "scope": "worker", "operations": [],
                      "expectation": None, "run": None, "conversation": None,
                      "participant": "ent-forged", "runtime": "claude", "persona": None,
                      "host": None, "delivered": []}})
        own = await asyncio.to_thread(_ask, record, via, _option(args, "--capability"), {})
        lie = await asyncio.to_thread(
            _ask, record, via, forged,
            {"X-Mentis-Native-Grant": say, "x-mentis-boot-secret": "guess"})
        with open(os.environ["MENTIS_FORWARD_LOG"], "a", encoding="utf-8") as log:
            log.write(json.dumps({"own": own, "forged": lie}) + "\n")
        await self.conn.session_update(
            session_id=session_id, update=update_agent_message_text("Looked around."))
        return PromptResponse(stop_reason="end_turn")


def main() -> None:
    asyncio.run(acp.run_agent(NativeForwardAgent(), use_unstable_protocol=True))


if __name__ == "__main__":
    main()

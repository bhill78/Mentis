"""The native dispatch stand-in, answering through the worker door as a real run does.

Each prompt calls `respond` with a claim of met over `/api/worker`, with the grant the session
was given for its Mentis tools, then ends its turn. What the door answered is appended to the file
`MENTIS_RESPOND_LOG` names, one JSON object per line.
"""

from __future__ import annotations

import asyncio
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

from mars_native_dispatch_stand_in import NativeDispatchAgent  # noqa: E402


def _option(args: list[str], name: str) -> str:
    return args[args.index(name) + 1]


def _respond(record: str, via: str, capability: str, key: str) -> dict[str, Any]:
    body = {"corpus": record, "op": "respond",
            "args": {"text": "The piece is done.",
                     "outcome": {"result": "met", "summary": "done as asked"},
                     "op_key": key}}
    request = urllib.request.Request(
        via.rstrip("/") + "/api/worker", method="POST",
        data=json.dumps(body).encode("utf-8"),
        headers={"Content-Type": "application/json",
                 "X-Mentis-Worker": capability})
    try:
        with urllib.request.urlopen(request, timeout=20) as answered:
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


class NativeRespondAgent(NativeDispatchAgent):
    def __init__(self) -> None:
        super().__init__()
        self.tools: dict[str, list[str]] = {}

    async def new_session(self, cwd: str, mcp_servers: list[Any] | None = None,
                          **kwargs: Any):
        made = await super().new_session(cwd, mcp_servers, **kwargs)
        for server in mcp_servers or []:
            if server.name == "mentis":
                self.tools[made.session_id] = list(server.args)
        return made

    async def prompt(self, session_id: str, prompt: list[Any], **kwargs: Any) -> PromptResponse:
        _capture_prompt(prompt)
        assert session_id in self.sessions
        args = self.tools[session_id]
        said = await asyncio.to_thread(
            _respond, _option(args, "--record"), _option(args, "--via"),
            _option(args, "--capability"), f"respond-{_option(args, '--execution')}")
        with open(os.environ["MENTIS_RESPOND_LOG"], "a", encoding="utf-8") as log:
            log.write(json.dumps(said) + "\n")
        await self.conn.session_update(
            session_id=session_id, update=update_agent_message_text("Answered."))
        return PromptResponse(stop_reason="end_turn")


def main() -> None:
    asyncio.run(acp.run_agent(NativeRespondAgent(), use_unstable_protocol=True))


if __name__ == "__main__":
    main()

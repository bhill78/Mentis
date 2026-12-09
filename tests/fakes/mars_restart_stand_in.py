"""A MARS stand-in for the native halt and restart on a narrowed consent
(`crates/mentis-server/tests/native_restart.rs`).

It offers one runtime named `claude`, whose session is sent compiled permission rules. The first
turn of a request says it is working and waits to be cancelled; a turn told it was restarted
answers and ends. Every prompt it is sent is appended to `--prompts <file>`.
"""

from __future__ import annotations

import asyncio
import json
import pathlib
import sys
from typing import Any

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import acp  # noqa: E402
from acp import update_agent_message_text  # noqa: E402
from acp.schema import PromptResponse  # noqa: E402

from mars_acp_agent import ScriptedAgent  # noqa: E402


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


class RestartAgent(ScriptedAgent):
    def __init__(self, prompts: pathlib.Path) -> None:
        super().__init__()
        self.prompts = prompts

    async def ext_method(self, method: str, params: dict[str, Any]) -> dict[str, Any]:
        if method == "mars/backends":
            return {
                "backends": [
                    {
                        "id": "claude",
                        "name": "Claude stand-in",
                        "available": True,
                        "supports": {"mcp": ["stdio"]},
                        "contract": {
                            # N3: MARS reports what it runs unasked (none here); without the
                            # report the runtime is not known to enforce a consent that asks.
                            "capabilities": {"permission_enforcement": {"unasked": []}},
                            "execution_modes": {
                                "default": "sandboxed",
                                "modes": {
                                    "sandboxed": {
                                        "state": "supported",
                                        "mechanism": "test-process",
                                        "permission_enforcement": "mentis",
                                    }
                                },
                            }
                        },
                    }
                ]
            }
        if method == "mars/capacity":
            return {"capacity": {"claude": {"state": "available"}}}
        raise acp.RequestError.method_not_found(f"_{method}")

    async def prompt(self, session_id: str, prompt: list[Any], **kwargs: Any) -> PromptResponse:
        _capture_prompt(prompt)
        session = self.sessions[session_id]
        text = "".join(getattr(block, "text", "") for block in prompt)
        with self.prompts.open("a", encoding="utf-8") as held:
            held.write(json.dumps(text) + "\n")
        if "Your previous session of this work was stopped" not in text:
            await self.conn.session_update(
                session_id=session_id, update=update_agent_message_text("working")
            )
            await session["cancelled"].wait()
            return PromptResponse(stop_reason="cancelled")
        await self.conn.session_update(
            session_id=session_id,
            update=update_agent_message_text(
                "continued\n\n```outcome\nresult: met\nsummary: continued under the new consent\n"
                "evidence:\n- local ACP stand-in answered\n```"
            ),
        )
        return PromptResponse(stop_reason="end_turn")


def main() -> None:
    prompts = pathlib.Path(sys.argv[sys.argv.index("--prompts") + 1])
    asyncio.run(acp.run_agent(RestartAgent(prompts), use_unstable_protocol=True))


if __name__ == "__main__":
    main()

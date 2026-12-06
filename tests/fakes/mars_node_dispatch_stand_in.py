"""A production-prompt stand-in used by the disposable two-machine M4 proof."""

from __future__ import annotations

import asyncio
import os
import pathlib
import sys
from typing import Any

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import acp  # noqa: E402
from acp import update_agent_message_text  # noqa: E402
from acp.schema import PromptResponse  # noqa: E402

from mars_acp_agent import ScriptedAgent  # noqa: E402


class NodeDispatchAgent(ScriptedAgent):
    async def ext_method(self, method: str, params: dict[str, Any]) -> dict[str, Any]:
        if method == "mars/backends":
            return {"backends": [{
                "id": "mentis-test",
                "name": "Remote production stand-in",
                "available": True,
                "host": os.uname().nodename if hasattr(os, "uname") else "",
                # N3: MARS reports what it runs unasked (none here); without the report
                # the runtime is not known to enforce a consent that asks.
                "contract": {"capabilities": {"permission_enforcement": {"unasked": []}},
                             "execution_modes": {
                    "default": "sandboxed",
                    "modes": {"sandboxed": {
                        "state": "supported",
                        "mechanism": "test-process",
                        "permission_enforcement": "mentis",
                    }},
                }},
            }]}
        if method == "mars/capacity":
            return {"capacity": {"mentis-test": {"state": "available", "how": "stand-in"}}}
        raise acp.RequestError.method_not_found(f"_{method}")

    async def prompt(self, session_id: str, prompt: list[Any], **kwargs: Any) -> PromptResponse:
        assert session_id in self.sessions
        text = "".join(getattr(block, "text", "") for block in prompt)
        if not text.startswith("# Your task"):
            raise acp.RequestError.invalid_params({"prompt": text})
        await self.conn.session_update(
            session_id=session_id,
            update=update_agent_message_text(
                "remote devbox answer\n\n"
                "```outcome\n"
                "result: met\n"
                "summary: remote native dispatch completed\n"
                "evidence:\n"
                "- devbox ACP stand-in answered\n"
                "```"
            ),
        )
        return PromptResponse(stop_reason="end_turn")


def main() -> None:
    asyncio.run(acp.run_agent(NodeDispatchAgent(), use_unstable_protocol=True))


if __name__ == "__main__":
    main()

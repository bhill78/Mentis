"""A complete local MARS stand-in for the native production-dispatch test.

It advertises one real-looking runtime and accepts the composed Mentis prompt, while retaining the
same ACP process boundary as production MARS.
"""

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


class NativeDispatchAgent(ScriptedAgent):
    async def new_session(self, cwd: str, mcp_servers: list[Any] | None = None, **kwargs: Any):
        # a runtime that cannot be started, as MARS says it (an adapter that fails to spawn)
        if os.environ.get("MENTIS_STAND_IN_REFUSE_SESSION"):
            raise acp.RequestError.internal_error({"details": "spawn EFTYPE"})
        made = await super().new_session(cwd, mcp_servers, **kwargs)
        # THE RUN'S LIMITS AS MARS RECEIVED THEM, said back in the answer so a test can see that
        # an asked deadline arrived as `mars/limits.hard_s`.
        meta = dict(kwargs.get("field_meta") or kwargs)
        limits = meta.get("mars/limits")
        if isinstance(limits, dict) and "hard_s" in limits:
            self.sessions[made.session_id]["hard_s"] = limits["hard_s"]
        return made

    async def ext_method(self, method: str, params: dict[str, Any]) -> dict[str, Any]:
        if method == "mars/backends":
            return {
                "backends": [
                    {
                        "id": "native-stand-in",
                        "name": "Native production stand-in",
                        "available": True,
                        "supports": {"mcp": ["stdio"]},
                        "contract": {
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
            return {"capacity": {"native-stand-in": {"state": "available"}}}
        raise acp.RequestError.method_not_found(f"_{method}")

    async def prompt(self, session_id: str, prompt: list[Any], **kwargs: Any) -> PromptResponse:
        assert session_id in self.sessions
        text = "".join(getattr(block, "text", "") for block in prompt)
        if not text.startswith("# Your task"):
            raise acp.RequestError.invalid_params({"prompt": text})
        await self.conn.session_update(
            session_id=session_id,
            update=update_agent_message_text(
                "native stand-in answer\n\n"
                "```outcome\n"
                "result: met\n"
                "summary: native production dispatch completed\n"
                "evidence:\n"
                "- local ACP stand-in answered\n"
                + (f"- mars/limits hard_s {self.sessions[session_id]['hard_s']}\n"
                   if "hard_s" in self.sessions[session_id] else "")
                + "```"
            ),
        )
        return PromptResponse(stop_reason="end_turn")


def main() -> None:
    asyncio.run(acp.run_agent(NativeDispatchAgent(), use_unstable_protocol=True))


if __name__ == "__main__":
    main()

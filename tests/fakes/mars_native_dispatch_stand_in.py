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
from acp.schema import PermissionOption, PromptResponse, ToolCallUpdate  # noqa: E402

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
            # B3d: MARS reports the runtime's sign-in as the agent itself said it (null =
            # not reported). A runtime that says it is not signed in is still available.
            signed_in = None
            if os.environ.get("MENTIS_STAND_IN_SIGNED_OUT"):
                signed_in = False
            return {
                "backends": [
                    {
                        "id": "native-stand-in",
                        "name": "Native production stand-in",
                        "available": True,
                        "authenticated": signed_in,
                        "supports": {"mcp": ["stdio"]},
                        # A MODEL WITH A KNOWN CONTEXT WINDOW, when a test names one
                        # (`MENTIS_STAND_IN_CONTEXT_WINDOW`): a prompt is judged against it.
                        **({"modelCatalogue": {"models": [{
                            "id": "stand-in-windowed",
                            "contextWindow": int(os.environ["MENTIS_STAND_IN_CONTEXT_WINDOW"])}]}}
                           if os.environ.get("MENTIS_STAND_IN_CONTEXT_WINDOW") else {}),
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
            return {"capacity": {"native-stand-in": {"state": "available"}}}
        raise acp.RequestError.method_not_found(f"_{method}")

    async def prompt(self, session_id: str, prompt: list[Any], **kwargs: Any) -> PromptResponse:
        _capture_prompt(prompt)
        assert session_id in self.sessions
        text = "".join(getattr(block, "text", "") for block in prompt)
        if not text.startswith("# Your task"):
            raise acp.RequestError.invalid_params({"prompt": text})
        echoed = f"prompt received:\n{text}\n\n" if os.environ.get("MENTIS_STAND_IN_ECHO_PROMPT") else ""
        asked = ""
        if os.environ.get("MENTIS_STAND_IN_ASK_MENTIS_TOOLS"):
            asked = await self._ask_mentis_tools(session_id)
        await self.conn.session_update(
            session_id=session_id,
            update=update_agent_message_text(
                echoed
                + asked
                + "native stand-in answer\n\n"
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

    async def _ask_mentis_tools(self, session_id: str) -> str:
        """Asks approval for the run's own Mentis tools as MARS forwards each runtime's request
        (mcpfix): codex-acp 2.3.0's MCP call (`kind: execute`, no command, named by MARS's
        `mars/tool`) and Claude's (named by `claudeCode.toolName`). Says what each got."""
        shapes = [
            ("codex-call-1", "execute", {"mars/tool": {"name": "mcp__mentis__resolve"}}),
            ("claude-call-1", None, {"claudeCode": {"toolName": "mcp__mentis__read_artifact"}}),
        ]
        said = []
        for call_id, kind, meta in shapes:
            response = await self.conn.request_permission(
                session_id=session_id,
                tool_call=ToolCallUpdate(tool_call_id=call_id, kind=kind, status="pending",
                                         field_meta=meta),
                options=[
                    PermissionOption(option_id="allow_once", name="Allow", kind="allow_once"),
                    PermissionOption(option_id="cancel", name="Cancel", kind="reject_once"),
                ],
            )
            said.append(f"permission {call_id}: {response.outcome.outcome}:"
                        f"{getattr(response.outcome, 'option_id', None)}\n")
        return "".join(said)


def main() -> None:
    asyncio.run(acp.run_agent(NativeDispatchAgent(), use_unstable_protocol=True))


if __name__ == "__main__":
    main()

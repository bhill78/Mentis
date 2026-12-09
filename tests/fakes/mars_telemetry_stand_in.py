"""A local MARS stand-in that plays one scripted telemetry transcript.

The same transcript is dispatched through Python's retained dispatcher (the oracle) and through the
native Rust dispatcher, and the run-end acts each records are compared
(`crates/mentis-server/tests/native_telemetry.rs`). Everything MARS reports that an end act keeps is
in it: session `_meta` (timing, resume token, tooling), thought and message chunks, tool calls with
`mars/tool` parent / worker facts and a credential to redact, a context reading, and the turn's
`mars/usage` (tokens, per-model rows, cost).

`--case` picks how the turn ends: `returned`, `rate_limited`, `backend_exited`, `auth_required`,
`option_rejected`, `permission_denied`, `turn_timeout`, `cancelled` (the turn stopped with a call
still running), `interrupted` (the node holding the run went away), `open` (an answer claiming
only part of the work). A session asked to resume says it did (`mars/resumed`).
"""

from __future__ import annotations

import asyncio
import os
import pathlib
import sys
from typing import Any

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import acp  # noqa: E402
from acp import start_tool_call, update_agent_message_text, update_tool_call  # noqa: E402
from acp.schema import (  # noqa: E402
    AgentThoughtChunk,
    NewSessionResponse,
    PromptResponse,
    TextContentBlock,
    ToolCallLocation,
    UsageUpdate,
)

from mars_native_dispatch_stand_in import NativeDispatchAgent  # noqa: E402

OPENED_META = {
    "mars/timing": {"spawn_ms": 12, "handshake_ms": 3, "adapter": "stand-in"},
    "mars/resume": {"token": "resume-token-1", "supported": True},
    "mars/tooling": {
        "backend": "native-stand-in",
        "model": {"id": "stand-in-model-1", "by": "session_new"},
    },
}

TURN_META = {
    "mars/usage": {
        "tokens": {"input": 1200, "output": 450, "cache_read": 300},
        "tokens_cover": "main_conversation_only",
        "by_model": [
            {"model": "stand-in-model-1", "tokens": {"input": 1000, "output": 350}},
            {"model": "stand-in-small", "tokens": {"input": 200, "output": 100}},
        ],
        "cost": {"amount": 0.042, "currency": "USD"},
        "context": {"used": 38728, "size": 200000},
        "how": "reported by the runtime",
    },
}

ANSWER = (
    "telemetry stand-in answer\n\n"
    "```outcome\n"
    "result: met\n"
    "summary: telemetry transcript completed\n"
    "evidence:\n"
    "- local ACP stand-in answered\n"
    "```"
)


#: An answer that leaves its work open, so a later post can resume it.
OPEN_ANSWER = (
    "telemetry stand-in answer\n\n"
    "```outcome\n"
    "result: partial\n"
    "summary: the first half is done\n"
    "evidence:\n"
    "- local ACP stand-in answered\n"
    "```"
)


def _with_meta(update: Any, meta: dict[str, Any]) -> Any:
    update.field_meta = meta
    return update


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


class TelemetryAgent(NativeDispatchAgent):
    def __init__(self, case: str) -> None:
        super().__init__()
        self.case = case

    async def new_session(
        self, cwd: str, mcp_servers: list[Any] | None = None, **kwargs: Any
    ) -> NewSessionResponse:
        made = await super().new_session(cwd, mcp_servers, **kwargs)
        meta = dict(OPENED_META)
        # The session an earlier run left, asked for by its token: said to be continued.
        asked = kwargs.get("mars/resume")
        if isinstance(asked, dict) and asked.get("token"):
            meta["mars/resumed"] = {"resumed": True, "why": "the stand-in holds that session"}
        return NewSessionResponse(session_id=made.session_id, field_meta=meta)

    async def _say(self, session_id: str, update: Any) -> None:
        await self.conn.session_update(session_id=session_id, update=update)

    async def prompt(self, session_id: str, prompt: list[Any], **kwargs: Any) -> PromptResponse:
        _capture_prompt(prompt)
        assert session_id in self.sessions
        # WHAT THE RUN WAS TOLD, for the oracle to compare (`MENTIS_STAND_IN_PROMPT` names a file).
        told = os.environ.get("MENTIS_STAND_IN_PROMPT")
        if told:
            pathlib.Path(told).write_text(
                "".join(getattr(block, "text", "") or "" for block in prompt), encoding="utf-8")
        if self.case == "auth_required":
            raise acp.RequestError.auth_required({"authMethods": ["stand-in-login"]})
        await self._say(
            session_id,
            AgentThoughtChunk(
                session_update="agent_thought_chunk",
                content=TextContentBlock(type="text", text="thinking about the request"),
            ),
        )
        await self._say(session_id, update_agent_message_text("Working on it."))
        await self._say(
            session_id,
            _with_meta(
                start_tool_call("call-w1", "Spawn Researcher", kind="other", status="in_progress"),
                {
                    "mars/tool": {
                        "name": "Agent",
                        "worker": {
                            "event": "started",
                            "agent_id": "sub-1",
                            "agent_type": "Explore",
                            "description": "explore repo",
                            "requested_model": "small",
                        },
                    }
                },
            ),
        )
        await self._say(
            session_id,
            _with_meta(
                start_tool_call(
                    "call-child",
                    'curl -H "Authorization: Bearer sk-ant-SECRET1234567890" https://api.example.com',
                    kind="execute",
                    status="completed",
                    locations=[ToolCallLocation(path="src/lib.rs", line=42)],
                ),
                {"mars/tool": {"name": "Bash", "parent": "call-w1"}},
            ),
        )
        if self.case == "cancelled":
            await self._say(
                session_id,
                start_tool_call("call-open", "cargo test", kind="execute", status="in_progress"),
            )
            return PromptResponse(stop_reason="cancelled", field_meta=dict(TURN_META))
        if self.case == "interrupted":
            raise acp.RequestError(
                -32603,
                "the node holding this run went away",
                {"mars": {"kind": "interrupted"}},
            )
        if self.case == "rate_limited":
            raise acp.RequestError(
                -32603,
                "429 Too Many Requests",
                {"mars": {"kind": "rate_limited", "retryAfterSeconds": 120}},
            )
        if self.case == "option_rejected":
            raise acp.RequestError(
                -32602,
                "model 'retired-model' is not offered",
                {"mars": {"kind": "option_rejected", "option": "model",
                          "offered": ["stand-in-model-1", "stand-in-small"]}},
            )
        if self.case == "permission_denied":
            raise acp.RequestError(
                -32603,
                "permission refused",
                {"mars": {"kind": "permission_denied",
                          "deniedActions": [{"action": "shell", "command": "rm -rf /tmp/build"}]}},
            )
        if self.case == "turn_timeout":
            raise acp.RequestError(
                -32603, "turn exceeded 600s deadline", {"mars": {"kind": "turn_timeout"}}
            )
        if self.case == "backend_exited":
            await self._say(
                session_id,
                start_tool_call(
                    "call-kill", "taskkill /F /IM node.exe /T", kind="execute", status="pending"
                ),
            )
            raise acp.RequestError(
                -32603,
                "backend 'native-stand-in' exited with code 1",
                {
                    "mars": {
                        "kind": "backend_exited",
                        "exitCode": 1,
                        "stderrTail": "Killed by signal\napi_key=sk-ant-SECRET99999999",
                    }
                },
            )
        await self._say(
            session_id,
            _with_meta(
                start_tool_call("call-w1-done", "Subagent finished", status="completed"),
                {"mars/tool": {"worker": {"event": "completed", "agent_id": "sub-1"}}},
            ),
        )
        await self._say(
            session_id,
            _with_meta(
                update_tool_call("call-w2", title="Background worker", status="completed"),
                {"mars/tool": {"worker": {"event": "launched", "agent_type": "background", "count": 2}}},
            ),
        )
        await self._say(
            session_id, UsageUpdate(session_update="usage_update", used=38728, size=200000)
        )
        answer = OPEN_ANSWER if self.case == "open" else ANSWER
        await self._say(session_id, update_agent_message_text(answer))
        return PromptResponse(stop_reason="end_turn", field_meta=dict(TURN_META))


def main() -> None:
    case = sys.argv[sys.argv.index("--case") + 1] if "--case" in sys.argv else "returned"
    asyncio.run(acp.run_agent(TelemetryAgent(case), use_unstable_protocol=True))


if __name__ == "__main__":
    main()

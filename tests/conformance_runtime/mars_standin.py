"""Scripted MARS ACP stand-in for offline native runtime-conformance runs.

Invoked as `mentis-server --mars "<python> <this file> --profile <runtime> --log <path>"`.
It speaks the exact same ACP stdio protocol as production MARS:

  * `_mars/backends` and `_mars/capacity` serve the requested profile from `profiles.py`;
  * `session/new` validates the requested model against the profile's offered models, applies
    the profile's resume behaviour (`on-new`, `per-prompt`, `none`), records the session inputs
    to `--log` (for `Rig.execution.performed`), and extracts the Mentis worker URL, record path,
    and grant token from the `mentis` entry in `mcpServers`;
  * `session/prompt` follows the scenario's `STEP N:` instructions by calling the real Mentis
    HTTP `/api/worker` door with that run's native grant (`mentis.worker._over`), logs the exact
    prompt sent (for `Rig.execution.sent`), handles cancellation (`session/cancel`), runtime
    errors (`[[runtime-error]]`), exact-reply cases (`[[reply-exactly]]`), and continuity;
  * `session/cancel` cancels the live turn cooperatively.
"""

from __future__ import annotations

import argparse
import asyncio
import json
import os
import pathlib
import re
import sys
from dataclasses import dataclass, field
from typing import Any

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

import acp  # noqa: E402
from acp import RequestError, update_agent_message_text  # noqa: E402
from acp.schema import (  # noqa: E402
    AgentCapabilities,
    CloseSessionResponse,
    Implementation,
    InitializeResponse,
    NewSessionResponse,
    PromptResponse,
    SessionCapabilities,
    SessionCloseCapabilities,
)

from tests.conformance_runtime.profiles import PROFILES  # noqa: E402

STEP = re.compile(r"^STEP (\d+): call the Mentis tool `([a-z_]+)` with (\{.*\})\s*$", re.M)
FINISH = "FINISH: end your final reply with exactly this block:"
CODEWORD = re.compile(r"CODEWORD:\s*([A-Z]{6})")


@dataclass
class _SessionState:
    """What a scripted runtime remembers across turns of one resumed session."""

    said: list[str] = field(default_factory=list)


def _extract_mentis_mcp(mcp_servers: list[Any] | None) -> dict[str, Any]:
    """Read `--via`, `--record`, `--capability` and `--execution` from the `mentis` MCP entry."""
    for server in mcp_servers or []:
        name = getattr(server, "name", None)
        if name is None and isinstance(server, dict):
            name = server.get("name")
        if name != "mentis":
            continue
        args = getattr(server, "args", None)
        if args is None and isinstance(server, dict):
            args = server.get("args")
        args = list(args or [])
        parsed: dict[str, str] = {}
        i = 0
        while i < len(args):
            key = args[i]
            if isinstance(key, str) and key.startswith("--") and i + 1 < len(args):
                parsed[key[2:]] = str(args[i + 1])
                i += 2
            else:
                i += 1
        return parsed
    return {}


def _consent_reply(asked: Any, profile: dict[str, Any]) -> dict[str, Any] | None:
    """Echo the consent MARS applied, matching what `evidence.rs::consent_applied` reads."""
    if not isinstance(asked, dict):
        return None
    pe = (
        profile.get("backend", {})
        .get("contract", {})
        .get("capabilities", {})
        .get("permission_enforcement", {})
    )
    enforced_by = pe.get("kind") or "forwarded"
    out: dict[str, Any] = {
        "enforced_by": enforced_by,
        "mode": asked.get("mode"),
    }
    if isinstance(asked.get("runtime_rules"), dict):
        out["runtime_rules"] = asked["runtime_rules"]
    return out


class ConformanceMarsAgent:
    """ACP agent standing where `mars stdio` stands, serving one conformance profile."""

    def __init__(self, runtime: str, log_path: pathlib.Path) -> None:
        self.runtime = runtime
        self.profile = PROFILES[runtime]
        self.log_path = log_path
        self.conn: Any = None
        self._resumable: dict[str, _SessionState] = {}
        self._live: dict[str, dict[str, Any]] = {}
        self._session_seq = 0

    def on_connect(self, conn: Any) -> None:
        self.conn = conn

    def _log(self, **entry: Any) -> None:
        with self.log_path.open("a", encoding="utf-8") as fh:
            fh.write(json.dumps(entry) + "\n")

    async def initialize(self, protocol_version: int, **kwargs: Any) -> InitializeResponse:
        return InitializeResponse(
            protocol_version=acp.PROTOCOL_VERSION,
            agent_capabilities=AgentCapabilities(
                session_capabilities=SessionCapabilities(close=SessionCloseCapabilities())
            ),
            agent_info=Implementation(name="mentis-conformance-mars", version="1.0"),
        )

    async def ext_method(self, method: str, params: dict[str, Any]) -> dict[str, Any]:
        if method == "mars/backends":
            return {"backends": [dict(self.profile["backend"])]}
        if method == "mars/capacity":
            return {"capacity": dict(self.profile.get("capacity") or {})}
        raise RequestError.method_not_found(f"_{method}")

    async def new_session(
        self, cwd: str, mcp_servers: list[Any] | None = None, **kwargs: Any
    ) -> NewSessionResponse:
        meta = dict(kwargs.get("field_meta") or kwargs)
        backend = meta.get("mars/backend") or self.runtime
        mcp_info = _extract_mentis_mcp(mcp_servers)
        run_id = (
            meta.get("mentis/instance")
            or meta.get("mars/instance")
            or (mcp_info.get("execution") or "").split(":")[0]
        )
        options = dict(meta.get("mars/options") or {})
        limits = dict(meta.get("mars/limits") or {})
        consent = meta.get("mars/consent")
        resume_meta = meta.get("mars/resume")
        asked_token = resume_meta.get("token") if isinstance(resume_meta, dict) else None

        self._log(
            event="new_session",
            run_id=run_id,
            backend=backend,
            cwd=cwd,
            options=options,
            limits=limits,
            resume=resume_meta,
            consent=consent,
            mcp_attached=bool(mcp_info),
        )

        offered = list(self.profile["backend"].get("models", []))
        model = options.get("model")
        if model and model not in offered:
            raise RequestError(
                -32603,
                f"backend {backend!r} does not offer model {model!r}",
                {
                    "mars": {
                        "kind": "backend_unavailable",
                        "option": "model",
                        "offered": offered,
                    }
                },
            )

        mode = self.profile["resume"]
        resumed_meta: dict[str, Any] | None = None
        new_resume_meta: dict[str, Any] | None = None
        pending_prompt_resume: dict[str, Any] | None = None

        if mode == "on-new":
            if asked_token and asked_token in self._resumable:
                state = self._resumable[asked_token]
                resumed_meta = {
                    "resumed": True,
                    "why": "session/resume loaded the runtime's own session",
                }
                new_resume_meta = {"token": asked_token, "supported": True}
            else:
                if asked_token:
                    resumed_meta = {
                        "resumed": False,
                        "why": "the token is unknown here; a fresh session was opened",
                    }
                token = f"scripted-{backend}-{len(self._resumable)}"
                state = _SessionState()
                self._resumable[token] = state
                new_resume_meta = {"token": token, "supported": True}
        elif mode == "per-prompt":
            if asked_token:
                resumed_meta = {
                    "resumed": False,
                    "why": "this runtime offers no resume; a fresh session was opened",
                }
            token = f"scripted-{backend}-turn-{len(self._resumable)}"
            state = _SessionState()
            self._resumable[token] = state
            new_resume_meta = None
            pending_prompt_resume = {"token": token, "supported": False}
        else:
            if asked_token:
                resumed_meta = {
                    "resumed": False,
                    "why": "this runtime offers no resume; a fresh session was opened",
                }
            state = _SessionState()

        self._session_seq += 1
        session_id = f"conf-{os.getpid()}-{self._session_seq}"
        self._live[session_id] = {
            "run_id": run_id,
            "backend": backend,
            "state": state,
            "mcp": mcp_info,
            "cancelled": asyncio.Event(),
            "pending_prompt_resume": pending_prompt_resume,
        }

        out_meta: dict[str, Any] = {
            "mars/timing": {
                "spawn_ms": 1,
                "initialize_ms": 1,
                "new_session_ms": 1,
                "load_ms": 0,
                "total_ms": 3,
            },
            "mars/mcp": {
                "attached": [{"name": "mentis"}] if mcp_info else [],
                "excluded": [],
                "kept": [],
            },
        }
        if mode == "on-new":
            out_meta["mars/resume"] = new_resume_meta
        elif mode == "per-prompt":
            out_meta["mars/resume"] = None
        if resumed_meta is not None:
            out_meta["mars/resumed"] = resumed_meta
        applied_consent = _consent_reply(consent, self.profile)
        if applied_consent is not None:
            out_meta["mars/consent"] = applied_consent

        return NewSessionResponse(session_id=session_id, field_meta=out_meta)

    async def close_session(self, session_id: str, **kwargs: Any) -> CloseSessionResponse:
        self._live.pop(session_id, None)
        return CloseSessionResponse()

    async def cancel(self, session_id: str, **kwargs: Any) -> None:
        live = self._live.get(session_id)
        if live is not None:
            live["cancelled"].set()

    async def prompt(
        self, session_id: str, prompt: list[Any], **kwargs: Any
    ) -> PromptResponse:
        live = self._live[session_id]
        state: _SessionState = live["state"]
        cancelled: asyncio.Event = live["cancelled"]
        run_id: str = live["run_id"]
        mcp_info: dict[str, Any] = live["mcp"]

        sent = "".join(getattr(block, "text", "") for block in prompt)
        self._log(event="prompt", run_id=run_id, session_id=session_id, sent=sent)

        remembered = "\n".join(state.said)
        state.said.append(sent)

        if "[[hold-until-cancelled]]" in sent:
            await self.conn.session_update(
                session_id=session_id,
                update=update_agent_message_text("started counting: 1 2 3"),
            )
            try:
                await asyncio.wait_for(cancelled.wait(), timeout=120.0)
            except asyncio.TimeoutError:
                pass
            return PromptResponse(
                stop_reason="cancelled" if cancelled.is_set() else "end_turn"
            )

        resuming = "Resuming the work you were carrying" in sent
        if resuming and "[[hold-on-resume]]" in remembered + sent:
            await self.conn.session_update(
                session_id=session_id,
                update=update_agent_message_text("counting: one, two, three"),
            )
            try:
                await asyncio.wait_for(cancelled.wait(), timeout=120.0)
            except asyncio.TimeoutError:
                pass
            return PromptResponse(
                stop_reason="cancelled" if cancelled.is_set() else "end_turn"
            )

        if "[[runtime-error]]" in sent:
            raise RequestError(
                -32603,
                "the runtime exited 1",
                {"mars": {"kind": "backend_exited", "exit_code": 1}},
            )

        asked = ""
        if "[[ask-permissions]]" in sent and not resuming:
            asked = await self._ask_permissions(session_id)

        text = await asyncio.to_thread(
            self._run_agent_steps, sent, remembered, resuming, mcp_info, run_id
        )
        text = asked + text

        if cancelled.is_set():
            if text:
                await self.conn.session_update(
                    session_id=session_id,
                    update=update_agent_message_text(text),
                )
            return PromptResponse(stop_reason="cancelled")

        state.said.append(text)
        await self.conn.session_update(
            session_id=session_id,
            update=update_agent_message_text(text),
        )
        prompt_meta: dict[str, Any] | None = None
        pending = live.pop("pending_prompt_resume", None)
        if pending is not None:
            prompt_meta = {"mars/resume": pending}
        return PromptResponse(stop_reason="end_turn", field_meta=prompt_meta)

    async def _ask_permissions(self, session_id: str) -> str:
        """Ask the client (Mentis) approval for each of this profile's MCP-call shapes, sent
        exactly as the runtime sends them through MARS (`profiles.PERMISSION_SHAPES`), one after
        another; say what each got (`permission <case>: <optionId or outcome>`)."""
        from tests.conformance_runtime.profiles import PERMISSION_SHAPES

        options = [{"optionId": "allow_once", "name": "Allow", "kind": "allow_once"},
                   {"optionId": "cancel", "name": "Cancel", "kind": "reject_once"}]
        said = []
        for case, _expected, tool_call, meta in PERMISSION_SHAPES.get(self.runtime, []):
            params: dict[str, Any] = {"sessionId": session_id, "toolCall": tool_call,
                                      "options": options}
            if meta:
                params["_meta"] = meta
            try:
                got = await self.conn._conn.send_request("session/request_permission", params)
                outcome = (got or {}).get("outcome") or {}
                answer = outcome.get("optionId") or outcome.get("outcome") or "none"
            except Exception as exc:  # noqa: BLE001
                answer = f"error-{type(exc).__name__}"
            self._log(event="permission", session_id=session_id, case=case, answer=answer)
            said.append(f"permission {case}: {answer}\n")
        return "".join(said)

    def _run_agent_steps(
        self, sent: str, remembered: str, resuming: bool, mcp_info: dict[str, Any],
        run_id: str = "",
    ) -> str:
        from mentis.opkeys import is_write
        from mentis.worker import NotPermitted, _over, write_key

        via = mcp_info.get("via", "")
        record = mcp_info.get("record", "")
        token = mcp_info.get("capability")

        if "[[reply-exactly]]" in sent:
            given = re.search(r"^BEGIN REPLY\n(.*?)\nEND REPLY$", sent, re.S | re.M)
            if given:
                return given.group(1)

        lines: list[str] = []
        steps = [] if resuming else STEP.findall(sent)
        for n, op, raw in steps:
            args = json.loads(raw)
            if is_write(op):
                args, _ = write_key(op, args, None, dispatched=True, execution=run_id or None)
            try:
                got = _over(via, record, op, args, capability=token)
                lines.append(
                    f"step {n}: ok"
                    + (
                        f" {got.get('lease')}"
                        if isinstance(got, dict) and got.get("lease")
                        else ""
                    )
                )
            except NotPermitted as exc:
                d = exc.as_dict() if hasattr(exc, "as_dict") else {}
                lines.append(
                    f"step {n}: refused boundary={d.get('boundary')} "
                    f"recovery={len(d.get('recovery') or [])} why={str(exc)[:160]}"
                )
            except Exception as exc:  # noqa: BLE001
                lines.append(f"step {n}: error {type(exc).__name__}: {str(exc)[:200]}")

        if "[[invent-codeword]]" in sent and not resuming:
            lines.append(f"CODEWORD: {self.profile['codeword']}")

        if resuming:
            memory = remembered + "\n" + sent
            found = CODEWORD.findall(memory)
            chose = re.findall(r"chose '([^']+)'", sent)
            lines.append(
                f"REMEMBERED: {found[-1] if found else 'NONE'}"
                f" CHOSEN: {chose[-1] if chose else 'NONE'}"
            )

        if "[[invent-codeword]]" in sent and not resuming:
            return "\n".join(lines)

        told = remembered + "\n" + sent
        block = told.rsplit(FINISH, 1)[1] if FINISH in told else ""
        fence = re.search(r"```outcome.*?```", block, re.S)
        if fence:
            lines.append("")
            lines.append(fence.group(0))
        return "\n".join(lines) or "done"


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--profile", required=True)
    ap.add_argument("--log", required=True)
    args = ap.parse_args(argv)
    asyncio.run(
        acp.run_agent(
            ConformanceMarsAgent(args.profile, pathlib.Path(args.log)),
            use_unstable_protocol=True,
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

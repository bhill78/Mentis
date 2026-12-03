"""The offline agent runtime of the UI acceptance (tools/acceptance/ui_acceptance.py).

It stands where an installation's MARS would: a separate process that speaks ACP over stdio,
advertises one runtime, and does its work through the Mentis worker door with the grant its
session was given, as a real run does. What a run does is chosen by a marker in the request's
words, each acted on once (a continued run carries the same words):

  UIA-DECIDE    asks the owner a decision with two options, then answers
  UIA-PROPOSE   records a rule and asks the owner to adopt it, then answers
  UIA-FORM      asks the owner to fill in the form of the post named in
                $UI_STAND_IN_STATE/form-post
  UIA-RECORD    records a lesson resting on the post named in
                $UI_STAND_IN_STATE/lesson-basis, then answers
  UIA-OVERVIEW  reads the work overview (whole, and of the Conversation named in
                $UI_STAND_IN_STATE/conversation) and the time spent on the post named in
                $UI_STAND_IN_STATE/timed-post, then answers
  UIA-ORGANISE  asks for what a dispatched run is not admitted to do (open a Conversation or a
                Topic, propose a rule, respond), then answers
  (none)        answers that the work is done

Everything the door answered is appended to $UI_STAND_IN_STATE/door.jsonl. It is a test double:
the Python it runs on belongs to the test, not to the installation.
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

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[2] / "tests" / "fakes"))

import acp  # noqa: E402
from acp import update_agent_message_text  # noqa: E402
from acp.schema import PromptResponse  # noqa: E402

from mars_native_dispatch_stand_in import NativeDispatchAgent  # noqa: E402

DECISION = "Which tide table should the survey use?"
RULE = "Always date a tide table before quoting it."
LESSON = "A tide table without its year misleads whoever reads it next."
FORM = ("Please fill this in.\n\n```form version=1 name=survey title=\"Survey\"\n"
        "topic: text \"Topic\" required\nremote: checkbox \"Join remotely\"\n```")
DONE = ("```outcome\nresult: met\nsummary: the stand-in runtime finished the request\n"
        "evidence:\n- the offline stand-in answered\n```")


def _state() -> pathlib.Path:
    return pathlib.Path(os.environ["UI_STAND_IN_STATE"])


def _first(marker: str) -> bool:
    try:
        os.close(os.open(_state() / marker, os.O_CREAT | os.O_EXCL | os.O_WRONLY))
    except FileExistsError:
        return False
    return True


class Door:
    def __init__(self, args: list[str]) -> None:
        value = lambda name: args[args.index(name) + 1]
        self.record, self.via = value("--record"), value("--via").rstrip("/")
        self.capability, self.execution = value("--capability"), value("--execution")

    def call(self, op: str, *, read: str | None = None, **args: Any) -> dict[str, Any]:
        """One operation. A read carries no write key, and is logged under the name `read`."""
        if read is None:
            args.setdefault("op_key", f"{op}-{self.execution}")
        request = urllib.request.Request(
            self.via + "/api/worker", method="POST",
            data=json.dumps({"corpus": self.record, "op": op, "args": args}).encode("utf-8"),
            headers={"Content-Type": "application/json", "X-Mentis-Worker": self.capability})
        try:
            with urllib.request.urlopen(request, timeout=30) as answered:
                said = {"status": answered.status, "body": json.loads(answered.read())}
        except urllib.error.HTTPError as refused:
            said = {"status": refused.code, "body": refused.read().decode("utf-8", "replace")}
        except Exception as failed:  # noqa: BLE001 -- recorded, never hidden
            said = {"status": 0, "body": f"{type(failed).__name__}: {failed}"}
        with open(_state() / "door.jsonl", "a", encoding="utf-8") as log:
            log.write(json.dumps({"op": read or op, **said}) + "\n")
        return said


def _entry(said: dict[str, Any]) -> str | None:
    body = said.get("body")
    if isinstance(body, dict):
        for key in ("entry", "id", "material"):
            if isinstance(body.get(key), str):
                return body[key]
    return None


def _act(door: Door, prompt: str) -> str:
    if "UIA-DECIDE" in prompt and _first("UIA-DECIDE"):
        door.call("request_decision", question=DECISION,
                  because="the survey cannot start without it",
                  options=[{"label": "The spring table",
                            "consequence": "the survey follows the larger tides"},
                           {"label": "The neap table",
                            "consequence": "the survey follows the smaller tides"}],
                  presentation={"version": 1, "type": "choice", "scope": "the tide survey",
                                "stages": [], "primary": None,
                                "primary_reason": "both tables are named in the choices"})
        return "I need one decision before the survey."
    if "UIA-FORM" in prompt and _first("UIA-FORM"):
        # The post with the form is the one the test put in this Conversation before asking.
        post = (_state() / "form-post").read_text(encoding="utf-8").strip()
        door.call("request_input", post=post, block="survey",
                  because="the survey needs its topic")
        return "The form is waiting for you."
    if "UIA-RECORD" in prompt and _first("UIA-RECORD"):
        # A lesson rests on something: the post the test put in this Conversation before asking.
        basis = (_state() / "lesson-basis").read_text(encoding="utf-8").strip()
        door.call("record_material", kind="lesson", body={"text": LESSON}, basis=[basis])
        return "I recorded a lesson.\n\n" + DONE
    if "UIA-PROPOSE" in prompt and _first("UIA-PROPOSE"):
        made = door.call("record_material", kind="rule", body={"text": RULE})
        entry = _entry(made)
        if entry:
            door.call("request_adoption", entry=entry,
                      because="quoting an undated table misled the last survey")
        return "I proposed a rule for you to adopt.\n\n" + DONE
    if "UIA-OVERVIEW" in prompt and _first("UIA-OVERVIEW"):
        here = (_state() / "conversation").read_text(encoding="utf-8").strip()
        timed = (_state() / "timed-post").read_text(encoding="utf-8").strip()
        door.call("work_overview", read="work_overview")
        door.call("work_overview", read="work_overview here", conversation=here)
        # `timer` is not one of the bridge's reads: a run's bridge sends it with a key.
        door.call("timer", about=timed)
        return "I read what is going on.\n\n" + DONE
    if "UIA-ORGANISE" in prompt and _first("UIA-ORGANISE"):
        here = (_state() / "conversation").read_text(encoding="utf-8").strip()
        door.call("open_conversation", name="Waders")
        door.call("open_topic", name="Waders", conversation=here)
        door.call("propose_material", kind="rule", body={"text": "Count waders at low water."})
        door.call("respond", text="an answer a dispatched run may not post this way")
        return "I tried to reorganise.\n\n" + DONE
    return "Done by the stand-in runtime.\n\n" + DONE


class Agent(NativeDispatchAgent):
    def __init__(self) -> None:
        super().__init__()
        self.tools: dict[str, list[str]] = {}

    async def new_session(self, cwd: str, mcp_servers: list[Any] | None = None, **kwargs: Any):
        made = await super().new_session(cwd, mcp_servers, **kwargs)
        for server in mcp_servers or []:
            if server.name == "mentis":
                self.tools[made.session_id] = list(server.args)
        return made

    async def prompt(self, session_id: str, prompt: list[Any], **kwargs: Any) -> PromptResponse:
        text = "".join(getattr(block, "text", "") for block in prompt)
        with open(_state() / "prompts.jsonl", "a", encoding="utf-8") as log:
            log.write(json.dumps({"session": session_id, "prompt": text}) + "\n")
        args = self.tools.get(session_id)
        answer = (await asyncio.to_thread(_act, Door(args), text) if args
                  else "Done by the stand-in runtime.\n\n" + DONE)
        await self.conn.session_update(
            session_id=session_id, update=update_agent_message_text(answer))
        return PromptResponse(stop_reason="end_turn")


if __name__ == "__main__":
    asyncio.run(acp.run_agent(Agent(), use_unstable_protocol=True))

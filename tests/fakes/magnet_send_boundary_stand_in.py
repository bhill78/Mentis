"""ACP fixture: acknowledge this prompt, then fail the runtime's turn."""
import asyncio
import sys

import acp
from acp import RequestError, update_agent_message_text
from mars_send_boundary_stand_in import SendBoundaryAgent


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


class AcknowledgedFailure(SendBoundaryAgent):
    async def prompt(self, session_id, prompt, **kwargs):
        _capture_prompt(prompt)
        self._write(event="prompt", session=session_id,
                    text="".join(getattr(block, "text", "") for block in prompt))
        await self.conn.session_update(session_id=session_id,
                                       update=update_agent_message_text("accepted, then failed"))
        raise RequestError.internal_error({"why": "runtime failed after acknowledgement"})


if __name__ == "__main__":
    asyncio.run(acp.run_agent(AcknowledgedFailure(sys.argv[1], "ack-fail"),
                              use_unstable_protocol=True))

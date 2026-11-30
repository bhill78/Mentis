"""A node's MARS for the execution-node tests (`crates/mentis-server/tests/exec_nodes.rs`) and the
two-machine rehearsal: the scripted ACP agent the relay tests use as MARS
(`mars_acp_agent.ScriptedAgent`), which also answers MARS's own `_mars/backends` and
`_mars/capacity` the way `docs/API.md` shapes them, so a node's capacity can be read and tagged.
No runtime is behind it."""

from __future__ import annotations

import asyncio
import os
import pathlib
import sys
from typing import Any

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import acp  # noqa: E402

from mars_acp_agent import ScriptedAgent  # noqa: E402


class NodeAgent(ScriptedAgent):
    async def new_session(self, cwd: str, mcp_servers: list[Any] | None = None, **kwargs: Any):
        # What the node's MARS was handed, said back so a test can read it.
        opened = await super().new_session(cwd, mcp_servers)
        opened.field_meta = {"mentis-test/options": kwargs.get("mars/options"),
                             "mentis-test/asked": "mentis/secret_deny" in kwargs}
        return opened

    async def ext_method(self, method: str, params: dict[str, Any]) -> dict[str, Any]:
        if method == "mars/backends":
            return {"backends": [{"id": "mentis-test", "name": "Scripted test backend",
                                  "available": True,
                                  "host": os.uname().nodename if hasattr(os, "uname") else ""}]}
        if method == "mars/capacity":
            return {"capacity": {"mentis-test": {"state": "available", "how": "stand-in"}}}
        raise acp.RequestError.method_not_found(f"_{method}")


def main() -> None:
    asyncio.run(acp.run_agent(NodeAgent(), use_unstable_protocol=True))


if __name__ == "__main__":
    main()

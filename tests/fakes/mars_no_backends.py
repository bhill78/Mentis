"""A local MARS stand-in with no subscriptions, for remote production-dispatch proof."""

from __future__ import annotations

import asyncio
import pathlib
import sys
from typing import Any

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import acp  # noqa: E402

from mars_acp_agent import ScriptedAgent  # noqa: E402


class NoBackendsAgent(ScriptedAgent):
    async def ext_method(self, method: str, params: dict[str, Any]) -> dict[str, Any]:
        if method == "mars/backends":
            return {"backends": []}
        if method == "mars/capacity":
            return {"capacity": {}}
        raise acp.RequestError.method_not_found(f"_{method}")


def main() -> None:
    asyncio.run(acp.run_agent(NoBackendsAgent(), use_unstable_protocol=True))


if __name__ == "__main__":
    main()

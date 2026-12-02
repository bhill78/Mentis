"""A local MARS stand-in that reports a fixed catalogue: the backends and capacity in the JSON file
`MENTIS_STAND_IN_CATALOGUE` names (`{"backends": [...], "capacity": {...}}`), over the same ACP
process boundary as production MARS. Used where the front must judge a runtime against what MARS
reports (`crates/mentis-server/tests/delegate_front.rs`).
"""

from __future__ import annotations

import asyncio
import json
import os
import pathlib
import sys
from typing import Any

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import acp  # noqa: E402

from mars_acp_agent import ScriptedAgent  # noqa: E402


def _catalogue() -> dict[str, Any]:
    with open(os.environ["MENTIS_STAND_IN_CATALOGUE"], encoding="utf-8") as fh:
        return json.load(fh)


class CatalogueAgent(ScriptedAgent):
    async def ext_method(self, method: str, params: dict[str, Any]) -> dict[str, Any]:
        if method == "mars/backends":
            return {"backends": _catalogue().get("backends") or []}
        if method == "mars/capacity":
            return {"capacity": _catalogue().get("capacity") or {}}
        raise acp.RequestError.method_not_found(f"_{method}")


def main() -> None:
    asyncio.run(acp.run_agent(CatalogueAgent(), use_unstable_protocol=True))


if __name__ == "__main__":
    main()

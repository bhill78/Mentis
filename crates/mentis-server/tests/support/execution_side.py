"""`GET /api/execution` as Python answers it, the oracle of `tests/execution_read.rs`.

stdin: `[{"backends": [...], "capacity": {...}, "hold_capacity": bool, "workspace": path}, ...]`,
each what one MARS answers. For each, the real route over the real service (`mentis.web._routes`,
`_State`, `MentisService`) with an Execution that answers exactly that; with `hold_capacity`, the
service has read capacity first (as `/api/capacity` does), so the contracts are laid over with
it. Prints `{"answers": [...]}`, each the body bytes the handler would send (`json.dumps(payload,
default=str)`), as text.
"""

from __future__ import annotations

import json
import sys
import tempfile


def main() -> None:
    from mentis.core.service import MentisService
    from mentis.execution import FakeExecution
    from mentis.web import _routes, _State, fixture

    asked = json.loads(sys.stdin.read())
    answers = []
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as work:
        root = f"{work}/corpus"
        fixture.build(root)
        for number, one in enumerate(asked):
            st = _State(root, one["workspace"])
            st.agents = MentisService(
                f"{work}/instances-{number}",
                execution=FakeExecution(one["backends"], capacity=one["capacity"]))
            try:
                if one.get("hold_capacity"):
                    st.agents.capacity_observe("any")
                payload = _routes(st, "/api/execution", {}, None, "GET")
                answers.append(json.dumps(payload, default=str))
            finally:
                st.corpus.close()
    print(json.dumps({"answers": answers}))


if __name__ == "__main__":
    main()

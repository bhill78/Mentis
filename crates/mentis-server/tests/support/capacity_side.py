"""`GET /api/capacity` as Python answers it, the oracle of `tests/native_capacity.rs`.

stdin: `[{"backends": [...], "capacity": {...}}, ...]`, each what one MARS answers. For each, the
real route over the real service (`mentis.web._routes`, `MentisService`) with an Execution that
answers exactly that. Prints one JSON array of the route's answers, in `json.dumps`' own order.
"""

from __future__ import annotations

import json
import sys
import tempfile


def main() -> None:
    from mentis.conversation.shared_answer import answers_of
    from mentis.core.service import MentisService
    from mentis.execution import FakeExecution
    from mentis.web import _routes, _State, fixture

    asked = json.loads(sys.stdin.read())
    answers = []
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as work:
        root = f"{work}/corpus"
        fixture.build(root)
        for number, one in enumerate(asked):
            st = _State(root, work)
            st.agents = MentisService(
                f"{work}/instances-{number}",
                execution=FakeExecution(one["backends"], capacity=one["capacity"]))
            try:
                # The route never waits for MARS (marsresp): its first answer is the one before
                # any reading, and the probe it started is what the next read gives.
                first = _routes(st, "/api/capacity", {}, None, "GET")
                assert first == {"capacity": {}}, first
                assert answers_of(st).settle("api/capacity", 30)
                answers.append(_routes(st, "/api/capacity", {}, None, "GET"))
            finally:
                st.corpus.close()
    print(json.dumps({"answers": answers}))


if __name__ == "__main__":
    main()

"""Retained Python-dispatcher oracle coverage for drain projection.

`/api/working` answers `draining` and `dispatches_held` beside its runs, and no record moves
them. The front answers that route itself, so the dispatcher tells it both in
`MentisService.live_dispatch`, read by `web.drain.peek`, still projects the oracle state whenever
either moves. Production native drain no longer sends this state over `_mentis/live`:
`admit`, `leave`, `request`, and a `read` that finds the drain past its bound.

`peek` changes nothing: a drain past its bound reads as none, and is cleared -- with what it held
released -- by the next call that observes it, exactly as before.
"""
from __future__ import annotations

import json
import threading
import types

import pytest

from mentis.core.service import MentisService
from mentis.execution import off_live_change, on_live_change
from mentis.web import drain


@pytest.fixture
def told():
    calls = []
    listener = lambda: calls.append(1)                     # noqa: E731
    on_live_change(listener)
    try:
        yield calls
    finally:
        off_live_change(listener)


def _st():
    return types.SimpleNamespace(drain=None, cv=None)


def _dispatch(st, mono=2.5):
    """`live_dispatch` on a dispatcher holding nothing but this server's drain."""
    service = types.SimpleNamespace(_lock=threading.Lock(), _live={}, _runs={},
                                    _DISPATCHED=MentisService._DISPATCHED,
                                    active_rows=None,
                                    drain_state=lambda: drain.peek(st, mono=mono))
    return json.loads(MentisService.live_dispatch(service))


def test_the_dispatcher_tells_the_drain_and_what_it_has_admitted(told):
    st = _st()
    assert _dispatch(st) == {"instances": [], "runs": [], "active": [],
                             "draining": None, "dispatches_held": 0}
    assert drain.admit(st, expectation="exp-1", mono=1.0) is None
    assert told and _dispatch(st)["dispatches_held"] == 1
    told.clear()
    got = drain.request(st, on=True, by="ent-owner", reason="deploy", mono=2.0)
    assert got["ok"] and told
    flag = _dispatch(st)["draining"]
    assert flag["reason"] == "deploy" and flag["phase"] == drain.DRAINING
    assert "id" not in flag and "deadline" not in flag
    told.clear()
    drain.leave(st, "exp-1")
    assert told and _dispatch(st)["dispatches_held"] == 0
    told.clear()
    drain.request(st, on=False, by="ent-owner", drain=got["drain"], mono=3.0)
    assert told and _dispatch(st)["draining"] is None


def test_a_refused_start_is_told_too(told):
    st = _st()
    drain.request(st, on=True, by="ent-owner", reason="deploy", mono=1.0)
    told.clear()
    assert drain.admit(st, expectation="exp-1", mono=2.0) is not None
    assert told
    assert _dispatch(st)["draining"]["refused"] == 1


def test_peek_changes_nothing_and_the_next_observer_ends_the_drain(told):
    st = _st()
    drain.request(st, on=True, by="ent-owner", reason="deploy", seconds=5, mono=10.0)
    assert drain.peek(st, mono=20.0)["draining"] is None
    assert st.drain["draining"] is not None, "peek cleared nothing"
    told.clear()
    assert drain.read(st, mono=20.0)["draining"] is None
    assert st.drain["draining"] is None and told, "the read that ended it said so"
    told.clear()
    drain.read(st, mono=21.0)
    assert not told, "a read that changes nothing says nothing"


def test_a_drain_that_cannot_be_read_is_absent_not_none():
    service = types.SimpleNamespace(_lock=threading.Lock(), _live={}, _runs={},
                                    _DISPATCHED=MentisService._DISPATCHED,
                                    active_rows=None, drain_state=lambda: 1 / 0)
    got = json.loads(MentisService.live_dispatch(service))
    assert "draining" not in got and "dispatches_held" not in got
    service.drain_state = None
    got = json.loads(MentisService.live_dispatch(service))
    assert "draining" not in got

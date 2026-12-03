"""A READ NEVER WAITS FOR MARS (marsresp; m3walks finding A, `probe-hung-32d6e03e.json`).

A MARS that started and never answers held `GET /api/execution` 30 s on every call (nothing
held since start, so each read waited for its catalogue) and `GET /api/capacity` 30 s on the
first probe and again each minute. Reads now answer at once with what is held, or with the shape
an unreachable MARS gives (no runtimes; `{"capacity": {}}`) before anything is, and start ONE
read in the background for the next reader. Dispatch paths still wait for a catalogue
(`test_execution_continuity.py::test_only_a_service_that_never_held_a_list_waits_for_one`).
The front's own `/api/capacity` is the same (`crates/mentis-server/tests/native_capacity.rs`).
"""

from __future__ import annotations

import sys
import threading
import time

import pytest

from mentis.conversation.shared_answer import answers_of
from mentis.core.service import MentisService
from mentis.execution import FakeExecution
from mentis.execution.mars import MarsExecution
from mentis.web import _routes, _State, fixture
from mentis import web as web_mod

#: A read that does not wait answers well inside this, on any machine that runs the suite.
AT_ONCE_S = 3.0

#: `mars stdio` stand-in that starts and never says anything (the m3walks probe used `sleep`).
HUNG = [sys.executable, "-c", "import time; time.sleep(600)"]


class _GatedMars(FakeExecution):
    """MARS that answers only once `gate` opens, counting what it was asked."""

    def __init__(self, *a, **kw):
        super().__init__(*a, **kw)
        self.generation = 1
        self.asked = 0
        self.capacity_asked = 0
        self.gate = threading.Event()

    def backends(self):
        self.asked += 1
        self.gate.wait(10)
        return super().backends()

    def capacity(self):
        self.capacity_asked += 1
        self.gate.wait(10)
        return super().capacity()


@pytest.fixture()
def state(tmp_path):
    root = str(tmp_path / "corpus")
    fixture.build(root)
    made = []

    def make(execution):
        st = _State(root, str(tmp_path))
        st.agents = MentisService(str(tmp_path / f"instances-{len(made)}"), execution=execution)
        made.append((st, execution))
        return st

    yield make
    for st, execution in made:
        st.corpus.close()
        close = getattr(execution, "close", None)
        if callable(close):
            close()


def _read(st, path):
    t0 = time.monotonic()
    got = _routes(st, path, {}, None, "GET")
    return got, time.monotonic() - t0


def _waits_for(cond, s=5.0):
    deadline = time.monotonic() + s
    while not cond() and time.monotonic() < deadline:
        time.sleep(0.01)
    return cond()


def test_a_hung_mars_never_holds_the_execution_or_capacity_read(state):
    # The m3walks probe's MARS took MarsExecution's own start-up bound (60 s; 30 s catalogue
    # timeout) per read; 10 s here keeps the unchanged code failing while the stand-in's
    # teardown stays short.
    st = state(MarsExecution(HUNG, startup_s=10))
    for _ in range(3):
        got, took = _read(st, "/api/execution")
        assert took < AT_ONCE_S, f"/api/execution waited {took:.1f} s on a hung MARS"
        assert got["runtimes"] == [], "nothing held: listed as an unreachable MARS lists them"
        got, took = _read(st, "/api/capacity")
        assert took < AT_ONCE_S, f"/api/capacity waited {took:.1f} s on a hung MARS"
        assert got == {"capacity": {}}


def test_the_execution_read_starts_one_background_read_and_lists_once_it_lands(state):
    ex = _GatedMars()
    st = state(ex)
    got, took = _read(st, "/api/execution")
    assert took < AT_ONCE_S and got["runtimes"] == []
    assert _waits_for(lambda: ex.asked == 1), "one catalogue read started in the background"
    got, took = _read(st, "/api/execution")
    assert took < AT_ONCE_S and got["runtimes"] == []
    assert ex.asked == 1, "a read in flight is shared, not repeated"
    ex.gate.set()
    assert _waits_for(lambda: not st.agents._backends_flight)
    got, _ = _read(st, "/api/execution")
    assert sorted(r["kind"] for r in got["runtimes"]) == [
        "antigravity", "claude", "codex", "local"]
    assert ex.asked == 1, "the held catalogue answers; nothing more asked"


def test_the_capacity_read_gives_the_last_reading_while_one_probe_runs(state, monkeypatch):
    cap = {"claude": {"plan": "max", "windows": [
        {"label": "five_hour", "usedFraction": 0.25, "resetsAt": time.time() + 3600}]}}
    ex = _GatedMars(capacity=cap)
    st = state(ex)
    got, took = _read(st, "/api/capacity")
    assert took < AT_ONCE_S and got == {"capacity": {}}, "not yet read"
    got, took = _read(st, "/api/capacity")
    assert took < AT_ONCE_S and got == {"capacity": {}}
    ex.gate.set()
    assert answers_of(st).settle("api/capacity", 10)
    first, _ = _read(st, "/api/capacity")
    assert first["capacity"]["claude"]["established"] is True
    assert first["capacity"]["claude"]["windows"][0]["used_fraction"] == 0.25
    assert ex.asked == 1, "one probe for every reader before it"
    # A minute later MARS is slow again: the last reading answers at once, and one probe runs.
    monkeypatch.setattr(web_mod, "CAPACITY_FRESH_S", 0.0)
    ex.gate.clear()
    st.agents._capacity = None
    again, took = _read(st, "/api/capacity")
    assert took < AT_ONCE_S and again == first
    _read(st, "/api/capacity")
    assert _waits_for(lambda: ex.capacity_asked == 2)
    assert ex.capacity_asked == 2, "one probe in flight, shared"
    ex.gate.set()
    assert answers_of(st).settle("api/capacity", 10)


def test_get_soon_keeps_nothing_from_a_failed_computation():
    from mentis.conversation.shared_answer import SharedAnswers
    answers = SharedAnswers()
    calls = []

    def boom():
        calls.append(1)
        raise RuntimeError("MARS went away")

    assert answers.get_soon("k", boom, empty="none", fresh_for=60) == "none"
    assert answers.settle("k", 5)
    assert answers.get_soon("k", lambda: "read", empty="none", fresh_for=60) == "none"
    assert answers.settle("k", 5)
    assert answers.get_soon("k", boom, empty="none", fresh_for=60) == "read"
    assert calls == [1]

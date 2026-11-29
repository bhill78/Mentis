"""The live rows a front's reads join, from their real producers on real classes:
`Conversations.active_execution_rows` and `MentisService.run_observations`, and what the dispatcher
tells a front holding MARS (`MentisService.live_dispatch`, M1), which replaced `/private/live`.

What Rust makes of them is `crates/mentis-server/tests/live_seam.rs`, against these same producers.
"""

from __future__ import annotations

import json
import sys
import threading
import time

import pytest

from mentis.conversation import Execution
from mentis.core.run_feed import RunFeed
from mentis.web import _State, fixture


@pytest.fixture()
def st(tmp_path):
    fixture.build(str(tmp_path / "brain"))
    return _State(str(tmp_path / "brain"))


@pytest.fixture()
def fast_switching():
    """Threads change hands as often as the interpreter allows, so a copy that isn't atomic shows."""
    held = sys.getswitchinterval()
    sys.setswitchinterval(1e-6)
    yield
    sys.setswitchinterval(held)


def _who(st):
    return st.cv.resolve_participant("@brian")


def _conversation(st):
    return st.cv.open_conversation("Live fields", attributed_to=_who(st))


def _open_run(st, run, instance="inst-1", *, activity=None):
    st.agents.agents_open_run(instance, run)
    if activity:
        st.agents._runs[run]["feed"].activity = activity
        st.agents._runs[run]["feed"].activity_at = 5.5


# -- active_executions ----------------------------------------------------------------------------


def test_only_the_six_named_members_of_what_is_not_ended_in_start_order(st):
    me, where = _who(st), _conversation(st)
    first = st.cv.begin_execution(participant=me, conversation=where, persona="ent-persona",
                                  runtime="claude", for_expectation="opr-e",
                                  material=("not for the snapshot",))
    gone = st.cv.begin_execution(participant=me, conversation=where)
    last = st.cv.begin_execution(participant=me)
    st.cv.end_execution(gone.reference)

    rows = st.cv.active_execution_rows()
    assert rows == [
        {"reference": first.reference, "participant": me, "conversation": where,
         "runtime": "claude", "persona": "ent-persona", "for_expectation": "opr-e"},
        {"reference": last.reference, "participant": me, "conversation": None,
         "runtime": None, "persona": None, "for_expectation": None},
    ]
    assert [r["reference"] for r in rows] == [e.reference for e in st.cv.active_executions()]
    assert "not for the snapshot" not in json.dumps(rows)


def test_the_registry_is_the_exact_dict_the_atomic_copy_argument_is_about(st):
    assert type(st.cv._executions) is dict


def test_ending_the_same_execution_twice_keeps_the_object_and_the_snapshot_excludes_it(st):
    execution = st.cv.begin_execution(participant=_who(st), conversation=_conversation(st),
                                      material=("invocation-only",))
    first = st.cv.end_execution(execution.reference)
    second = st.cv.end_execution(execution.reference)
    assert first is execution and second is execution
    assert execution.ended and execution.material == ()
    assert st.cv.active_execution_rows() == []


def test_100000_retained_executions_stay_inside_the_admission_cost_point(st):
    me, where = _who(st), _conversation(st)
    retained = {}
    for n in range(100_000):
        reference = f"exe-{n:06d}"
        retained[reference] = Execution(
            reference,
            me,
            where,
            persona="ent-persona",
            for_expectation=f"opr-{n:06d}",
            ended=n < 99_992,
            runtime="claude",
        )
    st.cv._executions = retained

    st.cv.active_execution_rows()  # warm the exact producer before measuring it
    samples = []
    for _ in range(40):
        started = time.perf_counter()
        rows = st.cv.active_execution_rows()
        samples.append(time.perf_counter() - started)
    p95 = sorted(samples)[37]
    assert len(rows) == 8
    assert [row["reference"] for row in rows] == [f"exe-{n:06d}" for n in range(99_992, 100_000)]
    assert p95 < 0.010, f"100,000 retained entries took {p95 * 1000:.3f} ms p95"


def _churning(st, stop):
    me, where = _who(st), _conversation(st)

    def churn():
        while not stop.is_set():
            ex = st.cv.begin_execution(participant=me, conversation=where)
            st.cv.end_execution(ex.reference)
    return churn


def test_the_lock_free_copy_survives_starts_and_ends_landing_during_it(st, fast_switching):
    """And the comprehension beside it, which is the control: the same dict and the same threads
    do break a copy that runs bytecode between items."""
    me, where = _who(st), _conversation(st)
    for _ in range(2000):
        st.cv.begin_execution(participant=me, conversation=where)
    stop = threading.Event()
    churn = threading.Thread(target=_churning(st, stop), daemon=True)
    churn.start()
    try:
        deadline = time.monotonic() + 5
        broke = None
        while broke is None and time.monotonic() < deadline:
            try:
                [e for e in st.cv._executions.values()]
            except RuntimeError as exc:
                broke = str(exc)
        assert broke and "changed size" in broke, "the control never broke: this shows nothing"

        # By the clock: the churn leaves every ended handle in the registry, as a real process does.
        copies, deadline = 0, time.monotonic() + 3
        while time.monotonic() < deadline:
            assert len(st.cv.active_execution_rows()) >= 2000
            copies += 1
        assert copies >= 1
    finally:
        stop.set()
        churn.join(timeout=10)


# -- run_observations -----------------------------------------------------------------------------


class _Stated:
    def __init__(self, inner, on_running):
        self._inner, self._on_running = inner, on_running

    def __getattr__(self, name):
        return getattr(self._inner, name)

    def running(self):
        self._on_running()
        return {"inst-running"}


def test_every_run_reads_as_agents_runs_says_member_by_member_and_in_its_order(st):
    agents = st.agents
    _open_run(st, "opr-new", "inst-running", activity="Run npm test")
    _open_run(st, "opr-asking", "inst-2")
    agents._runs["opr-asking"]["permissions"]["form-1"] = {"form": "form-1", "asked_at": 1.5}
    agents._runs["opr-asking"]["permissions"]["form-2"] = {"form": "form-2", "asked_at": 2.5}
    _open_run(st, "opr-done", "inst-3")
    row = agents._runs["opr-done"]
    row.update(performing_since=1.0, last_event={"kind": "k", "at": 2.0, "what": "w"},
               stop={"by": "me", "why": "enough", "at": 2.5},
               consent_applied={"mode": "client"}, tooling={"mcp": ["mentis"], "n": 1.5},
               outcome={"stop_reason": "end_turn", "error_kind": None, "error": None,
                        "stopped": True, "session_ended": False})
    agents.agents_end_run("opr-done")
    agents.execution = _Stated(agents.execution, lambda: None)

    got = agents.run_observations()
    want = agents.agents_runs()
    assert got == want
    assert list(got) == list(want)
    for run in want:
        assert list(got[run]) == list(want[run]), "as `agents_runs` lists them"
    assert got["opr-new"]["running"] is True
    assert got["opr-new"]["activity"] == "Run npm test"
    assert got["opr-asking"]["permission"]["form"] == "form-1"
    assert "tooling" not in got["opr-new"], "absent until the run has ended"
    assert got["opr-done"]["tooling"] == {"mcp": ["mentis"], "n": 1.5}


def test_only_the_named_members_go_and_nothing_held_is_handed_out(st):
    _open_run(st, "opr-1")
    st.agents._runs["opr-1"]["permissions"]["form-1"] = {"form": "form-1"}
    st.agents._runs["opr-1"]["not-named"] = "stays here"
    got = st.agents.run_observations()["opr-1"]
    assert "feed" not in got and "not-named" not in got
    got["permissions"].clear()
    assert st.agents._runs["opr-1"]["permissions"], "a copy"


def test_mars_is_read_with_no_service_lock_held_and_a_failed_read_is_nothing_running(st):
    agents = st.agents
    _open_run(st, "opr-1", "inst-running")
    free = []

    def on_running():
        taken = []

        def try_it():
            got = agents._lock.acquire(timeout=0)
            taken.append(got)
            if got:
                agents._lock.release()
        other = threading.Thread(target=try_it)
        other.start()
        other.join()
        free.extend(taken)

    agents.execution = _Stated(agents.execution, on_running)
    assert agents.run_observations()["opr-1"]["running"] is True
    assert free == [True]

    def raises():
        raise RuntimeError("no MARS")
    agents.execution = _Stated(agents.execution, raises)
    assert agents.run_observations()["opr-1"]["running"] is False


def test_a_real_feed_s_activity_is_read_without_its_lock_so_only_one_lock_is_ever_held(st):
    _open_run(st, "opr-1")
    feed = st.agents._runs["opr-1"]["feed"]
    assert isinstance(feed, RunFeed)
    with feed._lock:
        done = []
        reader = threading.Thread(target=lambda: done.append(st.agents.run_observations()))
        reader.start()
        reader.join(timeout=10)
        assert done, "it waited on a feed's lock"


def test_end_consent_and_tooling_landing_during_the_copy_change_nothing_it_encodes(st, fast_switching):
    """What a run's end writes it writes outside the service's lock (`core/service.py`), so a member
    can change beside the copy, but each is replaced whole: the row encodes as one or the other."""
    agents = st.agents
    for n in range(40):
        _open_run(st, f"opr-{n}", f"inst-{n}")
    rows = list(agents._runs.values())
    stop = threading.Event()

    def change():
        n = 0
        while not stop.is_set():
            n += 1
            for o in rows:
                o["ended_at"] = float(n)
                o["consent_applied"] = {"n": n}
                o["tooling"] = {"n": n, "mcp": ["mentis"]}
                o["last_event"] = {"kind": "k", "at": float(n), "what": "w"}
                o["permissions"][f"f{n}"] = {"form": f"f{n}"}
                o["permissions"].pop(f"f{n - 1}", None)
                o["stop"] = {"by": "b", "why": "w", "at": float(n)}

    other = threading.Thread(target=change, daemon=True)
    other.start()
    try:
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline:
            json.dumps(agents.run_observations(), allow_nan=False)
    finally:
        stop.set()
        other.join(timeout=10)


# -- what the dispatcher tells the front ------------------------------------------------------------


def _told(st) -> dict:
    return json.loads(st.agents.live_dispatch())


def test_the_dispatcher_tells_the_live_executions_and_each_held_run_s_dispatch_marks(st):
    me, where = _who(st), _conversation(st)
    st.cv.begin_execution(participant=me, conversation=where, for_expectation="opr-e")
    _open_run(st, "opr-1")
    st.agents._runs["opr-1"]["permissions"]["form-1"] = {"form": "form-1", "asked_at": 1.5}
    told = _told(st)
    assert told["active"] == st.cv.active_execution_rows()
    assert len(told["active"]) == 1
    [run] = [row for row in told["runs"] if row["run"] == "opr-1"]
    assert run["instance"] == "inst-1"
    assert run["permissions"] == [{"form": "form-1", "asked_at": 1.5}]
    observed = json.loads(json.dumps(st.agents.run_observations()))["opr-1"]
    for member in ("run", "instance", "opened_at", "performing_since", "ended_at", "stop",
                   "outcome", "permissions"):
        assert run[member] == observed[member], member
    assert "last_event" not in run and "activity" not in run, "what MARS says, the front observes"


def test_a_change_only_the_live_executions_see_is_told_too(st):
    _open_run(st, "opr-1")
    before = _told(st)
    st.cv.begin_execution(participant=_who(st), conversation=_conversation(st))
    after = _told(st)
    assert len(after["active"]) == len(before["active"]) + 1
    assert after["runs"] == before["runs"]


def test_a_live_executions_reader_that_raises_tells_none_and_keeps_the_runs(st, monkeypatch):
    def fails():
        raise RuntimeError("no")
    _open_run(st, "opr-1")
    monkeypatch.setattr(st.agents, "active_rows", fails)
    told = _told(st)
    assert told["active"] == []
    assert [row["run"] for row in told["runs"]] == ["opr-1"]


def test_tooling_as_a_real_run_returns_it_is_carried(st):
    """Through a real `perform` on `FakeExecution`, as far as a run's end writes it."""
    _open_run(st, "opr-1")
    from mentis.execution import RunResult
    result = RunResult(run_id="inst-1", backend="claude", started=True, tooling={"a": [1, {"b": None}]},
                       consent_applied={"mode": "x"}, started_at=1.0, finished_at=2.0)
    o = st.agents._runs["opr-1"]
    o["consent_applied"], o["tooling"] = result.consent_applied, result.tooling
    [run] = _told(st)["runs"]
    assert run["tooling"] == {"a": [1, {"b": None}]}
    assert run["consent_applied"] == {"mode": "x"}

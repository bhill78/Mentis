"""A live run reads as live, in the Python door as in Rust's (ops-delegated D2,
review N5; Rust: `crates/mentis-server/tests/ops_delegation_chain.rs`).

  * `runs.run_state` says "running" for a held run with an event; the
    overview's live set, its execution words and the stage's live set read it
    as running, not "unknown";
  * a start is observed in progress when the run itself is held, not ended
    and reported running, whatever its handle's liveness says; not when it
    has ended, is not running, or nothing could be asked.
"""
from __future__ import annotations

from mentis.operational import stage
from mentis.operational import work
from mentis.operational import work_overview as wo


class _Order:
    """Write order by position in the list given."""

    def __init__(self, acts):
        self._at = {a["id"]: n for n, a in enumerate(acts)}

    def key(self, a):
        return self._at[a["id"]]


def _start(rid, execution):
    return {"id": rid, "act": work.STARTED, "execution": execution,
            "caused_by": "opr-work"}


def _open_and_seen(runtime):
    own = [_start("opr-run-1", "inst-1")]
    open_, _orphaned, observed = work._runs(own, runtime, _Order(own))
    return [a["id"] for a in open_], observed


def test_the_words_for_a_running_run_are_live():
    assert "running" in wo._RUN_LIVE
    assert "running" in stage._LIVE_RUN
    assert wo._exec_state({"state": "running"}) == "running"
    for old in ("tool-running", "model-outstanding", "helper-outstanding"):
        assert old in wo._RUN_LIVE and wo._exec_state({"state": old}) == "running"
    assert wo._exec_state({"state": "not-running"}) == "unknown"
    execs = [{"expectation": "opr-work", "_open": True, "_run": "running",
              "state": "running"}]
    assert wo._seen_open(execs, "opr-work", {"runs": {}}) == ("live", None)


def test_a_run_held_and_running_is_observed_whatever_its_handle_says():
    held = {"opr-run-1": {"running": True, "ended_at": None}}
    assert _open_and_seen({"instances": {}, "runs": held}) \
        == (["opr-run-1"], ["inst-1"])
    # by its handle alone, as before
    assert _open_and_seen({"instances": {"inst-1": "busy"}, "runs": {}}) \
        == (["opr-run-1"], ["inst-1"])


def test_a_run_ended_or_not_running_is_not_observed_in_progress():
    for obs in ({"running": False, "ended_at": None},
                {"running": True, "ended_at": 12.5}):
        assert _open_and_seen({"instances": {}, "runs": {"opr-run-1": obs}}) \
            == (["opr-run-1"], [])
    # nothing could be asked: unknown, never observed
    assert _open_and_seen({"instances": None, "runs": None})[1] is None

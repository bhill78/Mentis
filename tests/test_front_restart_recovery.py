"""M1: the front holding MARS stopped with runs in it.

A run cut off with the front ends `interrupted`, the end every reader already knows for a run cut
off with its server, never as a failure of its work. When the relay is reached again the same two
bounded passes a server start runs go once: held starts, then delegations never started. The
end-to-end case with a killed front is `crates/mentis-server/tests/mars_relay.rs`.
"""

from __future__ import annotations

from mentis.api.types import Address, Instance, Liveness, Observed
from mentis.core.service import _outcome_of
from mentis.execution import RunResult


def _inst() -> Instance:
    return Instance(instance_id="i", address=Address(name="a"), participant="p",
                    runtime="claude", machine_id="m", session_ref=None,
                    requested_model=None, actual_model=Observed.unknown("n"),
                    requested_effort=None, actual_effort=Observed.unknown("n"),
                    liveness=Liveness.BUSY, started_at=0.0, workspace=".")


def test_a_run_cut_off_with_the_front_ends_interrupted_not_failed():
    cut = RunResult(run_id="i", backend="claude", started=True, error_kind="interrupted",
                    error="the front holding MARS stopped while this run was in it")
    outcome, _ = _outcome_of(_inst(), cut)
    assert outcome.terminal == "interrupted"
    other, _ = _outcome_of(_inst(), RunResult(run_id="i", backend="claude", started=True,
                                              error_kind="backend_unavailable", error="gone"))
    assert other.terminal == "failed"


def test_the_front_coming_back_runs_the_start_s_two_passes_once_in_order(monkeypatch):
    import mentis.web as web
    import mentis.web.dispatch as dispatch
    called = []
    monkeypatch.setattr(dispatch, "release_held",
                        lambda st, start=None, why="": called.append(("held", why))
                        or {"released": [], "not_released": []})
    monkeypatch.setattr(dispatch, "recover_delegations",
                        lambda st, start=None: called.append(("delegations", None))
                        or {"recovered": [], "not_recovered": []})
    out = web.after_front_restart(object())
    assert [c[0] for c in called] == ["held", "delegations"]
    assert "front holding MARS" in called[0][1]
    assert set(out) == {"held", "delegations"}


def test_a_pass_that_fails_does_not_keep_the_other_from_running(monkeypatch):
    import mentis.web as web
    import mentis.web.dispatch as dispatch

    def broken(st, start=None, why=""):
        raise RuntimeError("record unreadable")
    ran = []
    monkeypatch.setattr(dispatch, "release_held", broken)
    monkeypatch.setattr(dispatch, "recover_delegations",
                        lambda st, start=None: ran.append(1) or {})
    out = web.after_front_restart(object())
    assert "RuntimeError" in out["held"]["error"] and ran == [1]

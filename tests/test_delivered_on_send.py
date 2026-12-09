"""A run's grant takes what it was delivered only with its send (A-1, review CR2-2).

Through the real posting route and the real dispatch path (only the run is scripted): the
composition's governing sources are staged while the run is composed, reach the run's grant on
the runtime's first acknowledgement of its bytes (review CR3-1: never at the hand-over, which
Python reports before the bytes go), and are given back when the send then fails; a send that is
never acknowledged never puts them there. Rust's twin commits after its `prompt-sent` receipt is
written (`mars/observe.rs` `committing`).
"""
from __future__ import annotations

import time

from tests._loop import a_conversation, script_every_backend, world  # noqa: F401
from tests.test_workflow_change import _ask, _run_sent, _workflow


def _authorised(world, monkeypatch) -> list[list[str]]:
    """The delivered sources of every authorisation of a run's grant, in order."""
    svc = world["state"].agents
    seen: list[list[str]] = []
    real = svc.authority.authorise_for

    def spy(instance_id, authority):
        if authority is not None:
            seen.append(list(authority.get("delivered") or ()))
        return real(instance_id, authority)

    monkeypatch.setattr(svc.authority, "authorise_for", spy)
    return seen


def _governed_request(world):
    wf = _workflow(world, "Research", "Investigate and report findings; build nothing.")
    cid = a_conversation(world)
    asked = _ask(world, cid, "look into the slow page", work="look", governed=[wf])
    return wf, asked["expectations"][0]


def _scripted(world, *, failed: bool, acknowledged: bool = True):
    """A scripted runtime: it acknowledges its bytes on being called (as a real runtime's first
    session update does) unless told it never does, looks at its grant, then ends or fails."""
    from mentis.execution import RunResult
    svc = world["state"].agents
    during: list[list[str]] = []

    def delivered(spec):
        grant = svc.authority.grant_for(svc.authority.grant_of(spec.run_id),
                                        world["state"].path)
        return list(grant.get("delivered") or ())

    def perform(spec):
        during.append(delivered(spec))
        now = time.time()
        if failed:
            return RunResult(run_id=spec.run_id, backend=spec.backend, started=True,
                             error_kind="backend_unavailable", error="the transport went",
                             started_at=now, finished_at=now)
        return RunResult(run_id=spec.run_id, backend=spec.backend, started=True,
                         stop_reason="end_turn", text="done", started_at=now, finished_at=now)

    perform.acknowledges = acknowledged
    script_every_backend(svc, perform)
    return during


def test_the_grant_takes_the_composition_only_with_its_send(world, monkeypatch):
    wf, exp = _governed_request(world)
    seen = _authorised(world, monkeypatch)
    during = _scripted(world, failed=False)
    _run_sent(world, exp)
    assert during and wf in during[-1], during
    # staged while composed: the first authorisation naming it is the acknowledgement's (the
    # `supplied` report may repeat it); none before it, none after it takes it away
    first = next(i for i, d in enumerate(seen) if wf in d)
    assert all(wf in d for d in seen[first:]), seen
    assert len(seen) - first <= 2, seen


def test_a_send_that_fails_gives_back_what_it_was_given(world, monkeypatch):
    wf, exp = _governed_request(world)
    seen = _authorised(world, monkeypatch)
    during = _scripted(world, failed=True)
    _run_sent(world, exp)
    assert during and wf in during[-1], during
    assert wf in seen[-2] and wf not in seen[-1], seen


def test_a_send_handed_over_but_never_acknowledged_never_delivers(world, monkeypatch):
    """CR3-1: the hand-over alone (reported before the bytes go) puts nothing on the grant."""
    wf, exp = _governed_request(world)
    seen = _authorised(world, monkeypatch)
    during = _scripted(world, failed=True, acknowledged=False)
    _run_sent(world, exp)
    assert during and all(wf not in d for d in during), during
    assert seen and all(wf not in d for d in seen), seen


def test_a_send_never_handed_over_never_delivers(world, monkeypatch):
    wf, exp = _governed_request(world)
    seen = _authorised(world, monkeypatch)
    during = _scripted(world, failed=False)
    svc = world["state"].agents

    def transport_gone(spec):
        raise ConnectionError("the transport went before the bytes did")

    svc.execution.before_send = transport_gone
    _run_sent(world, exp)
    assert not during
    assert seen and all(wf not in d for d in seen), seen

"""Graceful draining for deployments (owner, 2026-11-28): "Allow existing work and necessary
child work to finish, hold new unrelated dispatches durably, deploy, and resume. Users should
remain able to submit requests. Reuse existing mechanisms and safely recover from timeout or
deployment failure."

`mentis.web.drain` decides, under its one lock, whether a dispatch is admitted (nothing
draining; or necessary child work of a dispatch it carries) or held; `mentis.web.dispatch`
records a hold (`dispatch-held`) and releases it once (`release_held`) when the drain ends on
the same server or the next server starts. The flag, the bound, the identity and the stopping
phase are tests/test_server_drain.py; the release tool's side is tests/test_release_drain.py.

What is tested here: child work of a run carried by this server starts while draining, and
stops being let through once that run ends; an unrelated dispatch is held and shown; the
owner's post and an Ask Mentis request are accepted while draining; held work starts exactly
once after a simulated restart, a lost start is tried again at most HOLD_RELEASE_ATTEMPTS
times over all processes and once per process, and a pass starts at most its limit; a wait
that runs out clears the drain and the held work starts on the same server, with no run
ended; a deployment that fails before its stop releases held work the same way; and the
owner's Stop of held work is respected.
"""
from __future__ import annotations

import json
import threading
import time

from mentis.web import dispatch as D
from mentis.web import drain
from tests._loop import _coordinator, a_conversation, get, post, rt, say, world  # noqa: F401
from tests.test_release_contract import me
from tests.test_server_drain import _asked, _holds, _starts


def _env(world):
    return {"name": "fixture", "port": int(world["base"].rsplit(":", 1)[1])}


def _delegation(world, grant, helper, work="draw the chart [[return]]"):
    """A carrier's `delegate`, and the dispatch its door makes after the commit."""
    from mentis.web import _surface
    from mentis.worker import _operate
    cv = world["cv"]
    world["sent"].clear()
    out = _operate(_surface(world["state"]), "delegate",
                   {"participant": helper, "work": work}, grant)
    kw = D._start_of(cv, cv._act(out["delegation"]), out["expectation"], "the door")
    kw["because"] = None
    world["sent"].clear()
    return out["expectation"], kw


def _coordinating(world):
    cv = world["cv"]
    cid = a_conversation(world)
    coach, parent, grant = _coordinator(world, cid)
    helper = cv.create_participant("@Helper", about="an agent")
    cv.join(helper, cid, attributed_to=world["who"]["@brian"])
    cv.record_act(actor=coach, act="execution-started", conversation=cid,
                  caused_by=parent, execution=grant["instance"], runtime="claude")
    return cid, parent, grant, helper


def _label(cv, exp):
    from mentis.operational.work import trunk_status
    return trunk_status(cv, exp)["state"]["label"]


# -- (b) necessary child work ------------------------------------------------------------

def test_child_work_of_a_run_carried_here_starts_while_draining(world, rt):
    st, cv = world["state"], world["cv"]
    cid, parent, grant, helper = _coordinating(world)
    # the coordinator's own dispatch is being carried by this server
    assert drain.admit(st, expectation=parent) is None
    answer = drain.request(st, on=True, by="owner", reason="deploying r2")
    assert answer["held"] == 1
    child, kw = _delegation(world, grant, helper)
    got = D.dispatch(st, **kw)
    assert got["ok"] is True, got
    assert len(_starts(cv, child)) == 1 and _holds(cv, child) == []
    now = drain.read(st)
    assert now["draining"]["children_admitted"] == 1 and now["draining"]["refused"] == 0
    assert now["held"] == 1, "the child finished; the coordinator is still carried"
    # the deployment cannot stop the server while the coordinator is carried
    stop = drain.request(st, on=True, by="owner", reason="deploying r2", stopping=True,
                         seconds=300, drain=answer["drain"])
    assert stop["ok"] is False and stop["held"] == 1
    # ITS RUN ENDS: from then on, more of that work is not child work of a run here -- held
    drain.leave(st, parent)
    later, kw2 = _delegation(world, grant, helper, work="draw another [[return]]")
    assert D.dispatch(st, **kw2)["held"] is True
    assert _starts(cv, later) == [] and len(_holds(cv, later)) == 1
    assert drain.request(st, on=True, by="owner", reason="deploying r2", stopping=True,
                         seconds=300, drain=answer["drain"])["ok"] is True


def test_in_the_stopping_phase_nothing_is_let_through_not_even_a_resumption():
    import types
    st = types.SimpleNamespace()
    mine = drain.request(st, on=True, by="owner", reason="r", mono=0.0)["drain"]
    assert drain.admit(st, resumed=True, mono=1.0) is None, "draining: a resumption starts"
    drain.leave(st)
    drain.request(st, on=True, by="owner", reason="r", stopping=True, seconds=300,
                  drain=mine, mono=2.0)
    assert drain.admit(st, resumed=True, child_of=("exp-1",), mono=3.0) is not None


# -- (c) unrelated work is accepted, held and shown ---------------------------------------

def test_an_owner_post_while_draining_is_accepted_held_and_shown(world, rt):
    st, cv = world["state"], world["cv"]
    cid = a_conversation(world)
    assert drain.admit(st, expectation="exp-other-work") is None     # other work runs here
    post(world, "/api/server/drain", {"on": True, "reason": "deploying r2"})
    exp, kw = _asked(world, cid)                       # THE POST IS ACCEPTED while draining
    assert cv.turns(cid), "the owner's Turn is recorded"
    got = D.dispatch(st, **kw)
    assert got["held"] is True and _starts(cv, exp) == [] and rt["grants"] == []
    work = get(world, f"/api/conversations/{cid}/work")
    assert "Held for a deployment" in json.dumps(work)
    assert _label(cv, exp) == "Held for a deployment"
    seen = get(world, "/api/working")
    assert seen["draining"]["refused_starts"][0]["expectation"] == exp
    assert seen["dispatches_held"] == 1
    drain.leave(st, "exp-other-work")


def test_an_ask_mentis_request_while_draining_is_accepted_and_held(world, rt):
    st, cv = world["state"], world["cv"]
    cid = a_conversation(world)
    post(world, "/api/server/drain", {"on": True, "reason": "deploying r2"})
    world["sent"].clear()
    out = say(world, cid, "somebody draw the chart [[return]]", action="ask-mentis")
    (kw,) = world["sent"]
    assert D.dispatch(st, **kw)["held"] is True
    assert len(_holds(cv, out["expectation"])) == 1
    assert _label(cv, out["expectation"]) == "Held for a deployment"


# -- (3) resume after a deployment: once, bounded -----------------------------------------

def _restart(st, monkeypatch, n):
    """A new server process on the same Brain: never draining, its own process id."""
    st.drain = {"draining": None, "admitted": 0}
    monkeypatch.setattr(D, "_PROCESS", f"process-{n}")


def test_held_work_starts_exactly_once_after_a_restart(world, rt, monkeypatch):
    st, cv = world["state"], world["cv"]
    cid = a_conversation(world)
    a, kw_a = _asked(world, cid, alias="@DrawerA")
    b, kw_b = _asked(world, cid, alias="@DrawerB")
    drain.request(st, on=True, by="owner", reason="deploying r2")
    assert D.dispatch(st, **kw_a)["held"] is True and D.dispatch(st, **kw_b)["held"] is True
    # THE DEPLOYMENT: the server is stopped while draining (nothing released), and the next
    # one starts on the Brain. Its first start is lost: the process dies before the runs begin
    _restart(st, monkeypatch, 2)
    lost = []
    done = D.release_held(st, start=lambda st_, **kw: lost.append(kw["expectation"]))
    assert sorted(lost) == sorted([a, b]) and len(done["released"]) == 2
    assert _label(cv, a) == "Held for a deployment · released, starting"
    # the same process never claims one twice
    assert D.release_held(st, start=lambda st_, **kw: lost.append(kw))["released"] == []
    assert len(lost) == 2
    # the next process starts each once, for real
    _restart(st, monkeypatch, 3)
    done = D.release_held(st, start=D.dispatch)
    assert sorted(r["expectation"] for r in done["released"]) == sorted([a, b])
    assert len(_starts(cv, a)) == 1 and len(_starts(cv, b)) == 1 and len(rt["grants"]) == 2
    # and no later start of a server starts either again
    _restart(st, monkeypatch, 4)
    later = D.release_held(st, start=D.dispatch)
    assert later["released"] == []
    # a started hold is recorded as ended, once
    assert [n["reason"] for n in later["not_released"]] == ["started", "started"]
    assert D.release_held(st, start=D.dispatch)["not_released"] == []
    assert len(_starts(cv, a)) == 1 and len(_starts(cv, b)) == 1
    assert "Held for a deployment" not in _label(cv, a)


def test_a_hold_is_released_at_most_its_attempts_and_a_pass_at_most_its_limit(world, monkeypatch):
    st, cv = world["state"], world["cv"]
    cid = a_conversation(world)
    asked = [_asked(world, cid, alias=f"@Drawer{i}") for i in range(3)]
    drain.request(st, on=True, by="owner", reason="deploying r2")
    for _, kw in asked:
        assert D.dispatch(st, **kw)["held"] is True
    starts = []

    def lost(st_, **kw):
        starts.append(kw["expectation"])
    # THE LIMIT: a pass starts at most `limit`; the rest are ended, said, and stay owed
    _restart(st, monkeypatch, 2)
    done = D.release_held(st, start=lost, limit=2)
    assert len(done["released"]) == 2 and [n["reason"] for n in done["not_released"]] == ["limit"]
    over = done["not_released"][0]["expectation"]
    assert "Held for a deployment" not in _label(cv, over)
    assert not cv.expectation_state(over).get("satisfied_by"), "ended hold, owed work"
    # THE ATTEMPTS: one more process may try the two whose start was lost; then they end
    _restart(st, monkeypatch, 3)
    assert len(D.release_held(st, start=lost)["released"]) == 2
    _restart(st, monkeypatch, 4)
    done = D.release_held(st, start=lost)
    assert done["released"] == [] and sorted(n["reason"] for n in done["not_released"]) == \
        ["attempts", "attempts"]
    assert len(starts) == 4 and len(set(starts)) == 2
    _restart(st, monkeypatch, 5)
    again = D.release_held(st, start=lost)
    assert again["released"] == [] and again["not_released"] == [] and len(starts) == 4


# -- (2) the release tool: a wait that runs out, a deployment that fails -------------------

def test_a_wait_that_runs_out_releases_held_work_on_the_same_server_and_ends_no_run(world, rt):
    st, cv = world["state"], world["cv"]
    cid = a_conversation(world)
    exp, kw = _asked(world, cid)
    assert drain.admit(st, expectation="exp-long-run") is None   # a run that does not end in time
    said = []

    def deploy():
        try:
            me.drain_to_quiet(_env(world), "deployment of r2: test", wait_s=1.0)
        except me.Refused as exc:
            said.append(str(exc))
    t = threading.Thread(target=deploy, daemon=True)
    t.start()
    deadline = time.time() + 10
    while drain.read(st)["draining"] is None and time.time() < deadline:
        time.sleep(0.01)
    world["sent"].clear()
    assert D.dispatch(st, **kw)["held"] is True          # a user's request arrives meanwhile
    t.join(30)
    (why,) = said
    assert "1 run(s) are in flight" in why and "Nothing was stopped" in why
    assert "No run was ended" in why and "1 start(s) begun on it now" in why
    # THE HELD WORK STARTS ON THE SAME SERVER, once
    (again,) = world["sent"]
    assert again["expectation"] == exp
    assert D.dispatch(st, **again)["ok"] is True and len(_starts(cv, exp)) == 1
    # NO RUN WAS KILLED: the long run is still carried, and nothing is draining
    assert drain.read(st) == {"draining": None, "held": 1}
    drain.leave(st, "exp-long-run")


def test_a_deployment_that_fails_before_its_stop_releases_held_work(world, rt):
    """`switch` clears its drain whenever it gives up before the stop (a refused stop, an
    interruption, the server holding something at the last moment): the same clear, so the
    same release. A failure AFTER the stop is the restart case: the release at the start of
    whichever server comes up (the new release, or the previous one on rollback)."""
    st, cv = world["state"], world["cv"]
    cid = a_conversation(world)
    exp, kw = _asked(world, cid)
    got = me.drain_to_quiet(_env(world), "deployment of r2: test")
    assert got["used"] is True and got["starts_held"] == 0
    assert D.dispatch(st, **kw)["held"] is True
    world["sent"].clear()
    said = me._drain_clear(_env(world), got["id"])
    assert said.startswith("cleared, and the server released") and "1 start(s)" in said
    (again,) = world["sent"]
    assert D.dispatch(st, **again)["ok"] is True and len(_starts(cv, exp)) == 1


# -- the owner's Stop ---------------------------------------------------------------------

def test_the_owners_stop_of_held_work_is_respected(world, rt):
    st, cv = world["state"], world["cv"]
    cid = a_conversation(world)
    exp, kw = _asked(world, cid)
    answer = post(world, "/api/server/drain", {"on": True, "reason": "deploying r2"})
    assert D.dispatch(st, **kw)["held"] is True
    assert post(world, f"/api/work/{exp}/stop", {"because": "not now"})["ok"] is True
    world["sent"].clear()
    cleared = post(world, "/api/server/drain", {"on": False, "drain": answer["drain"]})
    assert cleared["released"] == {"started": 0, "not_started": 1}
    assert world["sent"] == [] and _starts(cv, exp) == []
    (ended,) = [a for a in cv.history(caused_by=exp) if a["act"] == D.DISPATCH_HOLD_ENDED]
    assert ended["detail"]["reason"] == "owner-stopped-work"
    assert "the owner stopped this work" in ended["because"]
    assert "Held for a deployment" not in _label(cv, exp)
    # and no later start of a server starts it
    assert D.release_held(st, start=D.dispatch)["released"] == []
    assert _starts(cv, exp) == []

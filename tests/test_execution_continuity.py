"""WS-P (docs/modernization/CONTRACT.md): timing spans, capacity off the dispatch path, the
`mars/backends` cache, and session continuity across runs of the same work.

The execution boundary is tested against a stand-in for `mars stdio`
(`tests/fakes/mars_continuity_stand_in.py`) that either speaks the WS-P keys (`new`, `refuse`)
or does not (`old`). Dispatch is tested with the real dispatch, grants, acts and resumption, and
`FakeExecution` standing in for MARS: `resumes=None` is a MARS without continuity.
"""

from __future__ import annotations

import json
import sys
import threading
import time
from pathlib import Path

import pytest

from mentis.core import service as service_mod
from mentis.core.service import MentisService
from mentis.execution import FakeExecution, RunResult, RunSpec
from mentis.execution.mars import MarsExecution
from mentis.web import continuity as C
from mentis.web import dispatch as D
from tests._loop import a_conversation, grant_of_run, script_every_backend, world  # noqa: F401
from tests.test_delegate_coordinate import _present

STAND_IN = Path(__file__).with_name("fakes") / "mars_continuity_stand_in.py"


# -- the execution boundary --------------------------------------------------------------------

@pytest.fixture()
def mars(tmp_path):
    made = []

    def start(mode):
        log = tmp_path / f"told-{mode}-{len(made)}.jsonl"
        ex = MarsExecution([sys.executable, str(STAND_IN), str(log), mode], startup_s=30)
        made.append(ex)
        return ex, log

    yield start
    for ex in made:
        ex.close()


def _told(log):
    return [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()]


def _spec(tmp_path, run_id, prompt, **kw):
    return RunSpec(run_id=run_id, backend="stand-in", workspace=str(tmp_path), prompt=prompt,
                   **kw)


def test_timing_spans_and_mars_timing_are_recorded(mars, tmp_path):
    ex, _ = mars("new")
    res = ex.perform(_spec(tmp_path, "r1", "the full prompt"))
    assert res.stop_reason == "end_turn"
    t = res.timing
    order = ["loop_entered", "connected", "session_opened", "prompt_sent", "first_event",
             "last_event"]
    assert all(isinstance(t[k], float) for k in order), t
    assert [t[k] for k in order] == sorted(t[k] for k in order)
    assert res.started_at <= t["loop_entered"] <= res.finished_at
    assert t["mars"] == {"spawn_ms": 12, "initialize_ms": 30, "new_session_ms": 40,
                         "load_ms": 0, "resolve_ms": 1}
    assert res.runtime_session == {"token": "rt-0", "backend": "stand-in", "supported": True}
    assert res.resumed is None
    assert ex.generation == 1


def test_a_resumed_session_is_sent_the_continuation(mars, tmp_path):
    ex, log = mars("new")
    first = ex.perform(_spec(tmp_path, "r1", "the full prompt"))
    token = first.runtime_session["token"]
    second = ex.perform(_spec(tmp_path, "r2", "the full prompt again",
                              resume={"token": token}, continuation="only what is new"))
    assert second.resumed == {"asked": True, "resumed": True, "why": "loaded"}
    told = _told(log)
    news = [e for e in told if e["event"] == "new"]
    assert "mars/resume" not in news[0]["meta"]
    assert news[1]["meta"]["mars/resume"] == {"token": token}
    assert [e["text"] for e in told if e["event"] == "prompt"] == [
        "the full prompt", "only what is new"]


def test_a_mars_that_does_not_resume_is_sent_the_full_prompt(mars, tmp_path):
    ex, log = mars("refuse")
    first = ex.perform(_spec(tmp_path, "r1", "the full prompt"))
    second = ex.perform(_spec(tmp_path, "r2", "the full prompt again",
                              resume={"token": first.runtime_session["token"]},
                              continuation="only what is new"))
    assert second.resumed == {"asked": True, "resumed": False, "why": "not loaded"}
    assert [e["text"] for e in _told(log) if e["event"] == "prompt"][-1] == \
        "the full prompt again"


def test_an_older_mars_without_the_keys_works_unchanged(mars, tmp_path):
    ex, log = mars("old")
    first = ex.perform(_spec(tmp_path, "r1", "the full prompt"))
    assert first.stop_reason == "end_turn" and first.text == "ok"
    assert first.runtime_session is None and "mars" not in first.timing
    second = ex.perform(_spec(tmp_path, "r2", "the full prompt again",
                              resume={"token": "anything"}, continuation="only what is new"))
    assert second.resumed["resumed"] is False
    assert [e["text"] for e in _told(log) if e["event"] == "prompt"][-1] == \
        "the full prompt again"


def test_a_per_turn_backend_gives_its_token_on_the_prompt_result(mars, tmp_path):
    """agy: the conversation id is known only after a turn, so `mars/resume` is null on
    session/new and arrives on the session/prompt result; that token is the one kept."""
    ex, log = mars("perturn")
    first = ex.perform(_spec(tmp_path, "r1", "the full prompt"))
    assert first.runtime_session == {"token": "mars1.rt-0", "backend": "stand-in",
                                     "supported": True}
    assert first.timing["mars"]["total_ms"] == 83
    assert first.timing["mars"]["adapter"] == "agy-direct"
    second = ex.perform(_spec(tmp_path, "r2", "the full prompt again",
                              resume={"token": "mars1.rt-0"}, continuation="only what is new"))
    assert second.resumed["resumed"] is True
    assert [e["text"] for e in _told(log) if e["event"] == "prompt"][-1] == "only what is new"
    assert second.runtime_session["token"] == "mars1.rt-0"


# -- mars/backends, cached ---------------------------------------------------------------------

class _CountingMars(FakeExecution):
    """A FakeExecution that says which MARS process answers (`generation`)."""

    def __init__(self, *a, **kw):
        super().__init__(*a, **kw)
        self.generation = 1
        self.asked = 0
        self.gate = None

    def backends(self):
        self.asked += 1
        if self.gate is not None:
            self.gate.wait(10)
        return super().backends()


def _waits_for(cond, s=5):
    deadline = time.monotonic() + s
    while not cond() and time.monotonic() < deadline:
        time.sleep(0.01)
    return cond()


def test_backends_are_held_and_a_stale_list_never_waits(tmp_path):
    ex = _CountingMars()
    svc = MentisService(str(tmp_path / "instances"), execution=ex)
    for _ in range(5):
        svc.runtime_names()
        svc.execution_select()
    assert ex.asked == 1, "one dispatch's many reads are one ask"
    # MARS restarted and the next probe is slow (an initialize that does not answer):
    # selection uses the list it holds, and a newer one is read in the background
    ex.generation = 2
    ex.gate = threading.Event()
    t0 = time.monotonic()
    assert svc.execution_select().runtime
    assert svc.runtime_names() == ["antigravity", "claude", "codex", "local"]
    assert time.monotonic() - t0 < 2, "selection did not wait for MARS"
    ex.gate.set()
    assert _waits_for(lambda: ex.asked == 2), "one background refresh"


def test_only_a_service_that_never_held_a_list_waits_for_one(tmp_path):
    ex = _CountingMars()
    ex.gate = threading.Event()
    svc = MentisService(str(tmp_path / "instances"), execution=ex)
    got = []
    t = threading.Thread(target=lambda: got.append(svc.runtime_names()))
    t.start()
    t.join(0.3)
    assert t.is_alive() and not got, "nothing held: the first read waits"
    ex.gate.set()
    t.join(5)
    assert got and ex.asked == 1


def test_keep_current_primes_once_then_refreshes_only_while_active(tmp_path, monkeypatch):
    monkeypatch.setattr(service_mod, "KEEP_BACKENDS_S", 0.05)
    ex = _CountingMars()
    calls = []
    ex.capacity = lambda: calls.append(1) or {}
    svc = MentisService(str(tmp_path / "instances"), execution=ex)
    svc.keep_current()
    svc.keep_current()                                 # one keeper
    try:
        assert _waits_for(lambda: ex.asked >= 1), "primed at start"
        time.sleep(0.3)
        assert ex.asked == 1, "an idle server asks MARS nothing more"
        svc.note_activity()                            # a dispatch began
        assert _waits_for(lambda: ex.asked >= 3), "kept current while active"
        monkeypatch.setattr(service_mod, "ACTIVE_WINDOW_S", 0.0)
        time.sleep(0.1)
        asked = ex.asked
        time.sleep(0.3)
        assert ex.asked <= asked + 1, "and stops once activity is past"
        assert not calls, "capacity is never read to keep it warm"
    finally:
        svc.close()
    plain = MentisService(str(tmp_path / "plain"), execution=FakeExecution())
    plain.keep_current()
    assert plain._keeper is None, "nothing to keep for an execution without a MARS process"


def test_an_old_catalogue_is_refreshed_in_the_background(tmp_path, monkeypatch):
    ex = _CountingMars()
    svc = MentisService(str(tmp_path / "instances"), execution=ex)
    svc.runtime_names()
    monkeypatch.setattr(service_mod, "BACKENDS_REFRESH_S", 0.0)
    ex.gate = threading.Event()                        # the refresh is slow
    t0 = time.monotonic()
    assert svc.runtime_names() == ["antigravity", "claude", "codex", "local"]
    assert time.monotonic() - t0 < 2, "the held catalogue answered at once"
    ex.gate.set()
    deadline = time.monotonic() + 5
    while ex.asked < 2 and time.monotonic() < deadline:
        time.sleep(0.01)
    assert ex.asked == 2


def test_an_execution_without_a_generation_is_not_cached(tmp_path):
    ex = FakeExecution()
    svc = MentisService(str(tmp_path / "instances"), execution=ex)
    svc.runtime_names()
    ex._backends = ex._backends[:1]
    assert svc.runtime_names() == ["claude"]


# -- capacity: never waited for once one is held ------------------------------------------------

def test_selection_never_waits_for_capacity_once_one_is_held(tmp_path):
    from tests.test_capacity_selection import CountingExecution, TWO, _report, _window
    ex = CountingExecution(TWO, {"claude": _report(_window("five_hour", 1.0, 3600, 18000))},
                           delay=30)
    svc = MentisService(str(tmp_path / "instances"), execution=ex)
    # an OLD answer is held: claude exhausted
    held = {"claude": _report(_window("five_hour", 1.0, 3600, 18000))}
    svc._capacity = (time.monotonic() - 3 * service_mod.CAPACITY_REUSE_S, held, None)
    t0 = time.monotonic()
    sel = svc.execution_select()
    assert time.monotonic() - t0 < 1, "selection did not wait for MARS"
    assert sel.runtime == "codex" and "claude" in sel.excluded
    assert ex.calls == 1, "a newer answer is being read in the background"
    svc.execution_select()
    assert ex.calls == 1, "one read in flight, shared"
    ex.release.set()


def test_a_pending_capacity_reading_is_unknown_and_not_kept(tmp_path):
    from tests.test_capacity_selection import CountingExecution, TWO, _report, _window
    pending = {"claude": {**_report(_window("five_hour", 1.0, 3600, 18000)),
                          "pending": True, "ageSeconds": None},
               "codex": {**_report(_window("primary", 0.2, 3600, 18000)),
                         "ageSeconds": 12.5}}
    ex = CountingExecution(TWO, pending)
    svc = MentisService(str(tmp_path / "instances"), execution=ex)
    svc._capacity_read(threading.Event())              # what a first read gave
    sel = svc.execution_select()
    assert sel.inputs["capacity"]["claude"]["state"] == "unknown", \
        "a pending reading is neither exhausted nor plenty"
    assert "pending" in sel.inputs["capacity"]["claude"]["why"]
    assert sel.inputs["capacity_age"]["mars_age_s"] == {"claude": None, "codex": 12.5}
    assert sel.inputs["capacity_age"]["pending"] == ["claude"]
    assert isinstance(sel.inputs["capacity_age"]["held_s"], float)
    # held only briefly: the next selection after CAPACITY_PENDING_S asks again
    at, report, why = svc._capacity
    assert time.monotonic() - at >= service_mod.CAPACITY_REUSE_S - \
        service_mod.CAPACITY_PENDING_S - 1


def test_dispatch_starts_the_capacity_read_before_selection(world):
    svc = world["state"].agents
    seen = []
    svc.capacity_prime = lambda: seen.append(time.time())
    cid = a_conversation(world)
    pid = world["cv"].create_participant("@Ada")
    D.dispatch(world["state"], conversation=cid, turn=world["cv"].say(
        cid, world["who"]["@brian"], [{"type": "text", "text": "x"}]),
        participant=pid, work="do it")
    assert seen


# -- dispatch: timing on the start and the end -------------------------------------------------

def test_timing_is_on_the_start_and_on_the_end(world):
    cv = world["cv"]
    cid = a_conversation(world)
    owner = world["who"]["@brian"]
    pid = cv.create_participant("@Ada")
    turn = cv.say(cid, owner, [{"type": "text", "text": "do it"}])
    exp = cv.expect(turn, of=pid, kind="result", by=owner, conversation=cid)
    triggered = time.time() - 1
    out = D.dispatch(world["state"], conversation=cid, turn=turn, participant=pid,
                     work="do it", expectation=exp, triggered_at=triggered)
    assert out["ok"], out
    start = next(a for a in cv.history(caused_by=exp) if a["act"] == D.STARTED)
    end = next(a for a in cv.history(caused_by=start["id"]) if a["act"] == D.RETURNED)
    st, en = start["detail"]["timing"], end["detail"]["timing"]
    assert st["triggered_at"] == triggered
    for k in ("selection_started", "selection_done", "started_recorded"):
        assert st["triggered_at"] <= st[k] <= time.time()
    assert "runtime_bound" in st["steps"] and "requirements_read" in st["steps"]
    assert st["selection_started"] <= st["selection_done"] <= st["started_recorded"]
    for k in ("triggered_at", "selection_started", "selection_done", "started_recorded",
              "perform_called", "ended"):
        assert isinstance(en[k], float), k
    assert en["started_recorded"] <= en["perform_called"] <= en["ended"]
    assert "payload_built" in en["steps"] and "composed" in en["steps"]
    assert "timing" not in (end["detail"].get("runtime_evidence") or {})
    # a MARS without continuity: no session token, no continuity
    assert "runtime_session" not in end["detail"] and "continuity" not in end["detail"]


# -- dispatch: a resumed run continues its runtime session -------------------------------------

WRAP_UP = "Wrap up: give me a usable preview of what is finished. Start nothing new."


def _op(world, grant, name, **args):
    from mentis.web import _surface
    from mentis.worker import _operate
    return _operate(_surface(world["state"]), name, args, grant)


@pytest.fixture()
def team(world):
    """As `test_follow_up_attach.team`: each run of an expectation in `on_run` first calls its
    next function with the run's grant; one in `hold` waits on its gate. Every run returns."""
    svc = world["state"].agents
    plan = {"on_run": {}, "hold": {}, "results": []}

    def perform(spec):
        grant = grant_of_run(svc, spec, world["state"].path)
        queue = plan["on_run"].get(grant["expectation"]) or []
        if queue:
            plan["results"].append(queue.pop(0)(grant))
        gate = plan["hold"].get(grant["expectation"])
        if gate is not None:
            gate.wait(timeout=120)
        now = time.time()
        return RunResult(run_id=spec.run_id, backend=spec.backend, started=True,
                         stop_reason="end_turn", text="done: here is what I did",
                         started_at=now, finished_at=now)

    script_every_backend(svc, perform)
    return plan


def _resumed_with_a_follow_up(world, team, resumes, between=None, child_does=None):
    """The owner's request is carried; its carrier hands a part to a Builder and ends. While
    the Builder still runs, the owner follows up; the carrier is resumed with it. Returns the
    resumed run's spec as sent to MARS, the prompt actually sent, and its end act."""
    from tests.test_follow_up_attach import _ask_mentis, _run, _start
    cv = world["cv"]
    ex = world["state"].agents.execution
    ex.resumes = resumes
    cid = a_conversation(world)
    builder = _present(world, cid, "@Builder-1")
    work = _ask_mentis(world, cid, "Build the feature.")
    parts = []
    team["on_run"][work] = [lambda g: parts.append(
        {**_op(world, g, "delegate", participant=builder, work="part 1", return_to_me=True),
         "participant": builder})]
    _run(world, work)
    if child_does:
        team["on_run"][parts[0]["expectation"]] = [child_does]
    t, gate = _start(world, team, parts[0])
    try:
        follow = _ask_mentis(world, cid, WRAP_UP)
        team["on_run"][follow] = [lambda g: _op(world, g, "attach_follow_up", work=work,
                                                because="it wraps up that work")]
        _run(world, follow)
        out = team["results"][-1]
        resume = out["dispatches"][0]
        assert resume["resumed_from"] == out["resumed"]
        if between:
            between(cv, work)
        performed_before = len(ex.performed)
        starts_before = {a["id"] for a in cv.history(caused_by=work)
                         if a["act"] == D.STARTED}
        D.dispatch(world["state"], **resume)
        spec = ex.performed[performed_before]
        resumed_start = next(
            a for a in cv.history(caused_by=work)
            if a["act"] == D.STARTED and a["id"] not in starts_before
            and a.get("because") == resume.get("because"))
    finally:
        gate.set()
        t.join(60)
    starts = [a for a in cv.history(caused_by=work) if a["act"] == D.STARTED]
    end = max((a for a in cv.history(caused_by=resumed_start["id"])
               if a["act"] == D.RETURNED), key=lambda act: act["at"])
    first_end = next(a for a in cv.history(caused_by=starts[0]["id"])
                     if a["act"] == D.RETURNED)
    return {"spec": spec, "end": end, "first_end": first_end, "work": work}


def _sent_for(world, spec):
    ex = world["state"].agents.execution
    return ex.sent[max(i for i, s in enumerate(ex.performed) if s is spec)]


def test_a_resumed_run_is_sent_the_continuation_with_the_follow_up(world, team):
    got = _resumed_with_a_follow_up(world, team, resumes=True)
    spec, end = got["spec"], got["end"]
    token = got["first_end"]["detail"]["runtime_session"]["token"]
    assert spec.resume == {"token": token}
    sent = _sent_for(world, spec)
    assert sent == spec.continuation and sent != spec.prompt
    assert sent.startswith(C.RESUME_NOTICE)
    assert WRAP_UP in sent and "The owner gave a follow-up on this work" in sent
    # R1/A1: what the run may do, and what governs the work now, sent again
    assert "# What this run may do\n\nAuthority (" in sent
    assert "organising operations: " in sent and "scope organising" not in sent
    assert C.GOVERNS_NOW + "\n\n" + C.REESTABLISHED in sent
    assert sent.rstrip().splitlines()[0] == "# Continuing your session"
    assert "\n# Before you return" in sent
    assert sent.rfind("# Before you return") > sent.rfind(WRAP_UP)
    assert D.REPLY_HEADING not in sent, "the reply format is not sent again"
    # the full composition was still built, for a MARS that would not resume
    assert D.REPLY_HEADING in spec.prompt and WRAP_UP in spec.prompt
    detail = end["detail"]
    assert detail["continuity"]["asked"] and detail["continuity"]["resumed"]
    # the start says a continuation was asked, never that a new session opens
    start = world["cv"]._act(end["caused_by"])
    said = " ".join(start["detail"]["continuity"])
    assert "continuation asked" in said and "new session" not in said
    assert detail["runtime_session"]["token"] == token


def test_the_continuation_carries_what_changed_since_the_last_run(world, team):
    """A child's artifact returned and a lease taken since the carrier's previous run reach
    the resumed session in its continuation, not only in the full payload."""
    import base64

    def child(grant):
        from mentis.web import _surface
        from mentis.worker import _operate
        got = _op(world, grant, "return_artifact",
                  bytes_b64=base64.b64encode(b"<p>preview</p>").decode(),
                  claimed_name="preview.html", because="built")
        _operate(_surface(world["state"]), "claim_resource",
                 {"kind": "path", "name": world["state"].workspace,
                  "purpose": "building the preview"}, grant)
        return got
    got = _resumed_with_a_follow_up(world, team, resumes=True, child_does=child)
    spec = got["spec"]
    sent = _sent_for(world, spec)
    assert sent == spec.continuation
    ref = next(r["ref"] for r in team["results"] if isinstance(r, dict) and r.get("ref"))
    assert ref in sent, "the child's returned artifact is offered to the resumed session"
    assert "Shared resources: other live work holds leases" in sent
    assert "building the preview" in sent
    assert sent.rfind("# Before you return") > sent.rfind("building the preview")
    assert "Everything else below is as it stands NOW" in sent


def test_a_mars_that_does_not_resume_gets_the_full_prompt(world, team):
    got = _resumed_with_a_follow_up(world, team, resumes=False)
    spec, end = got["spec"], got["end"]
    assert spec.resume is not None
    assert _sent_for(world, spec) == spec.prompt
    assert end["detail"]["continuity"] == {
        "asked": True, "resumed": False, "why": "not resumable here",
        "decided": "same work, participant, runtime and terms"}
    assert "continuation asked" in " ".join(
        world["cv"]._act(end["caused_by"])["detail"]["continuity"])


def test_an_older_mars_gets_the_full_prompt_and_nothing_is_asked(world, team):
    got = _resumed_with_a_follow_up(world, team, resumes=None)
    spec, end = got["spec"], got["end"]
    assert spec.resume is None and spec.continuation is None
    assert _sent_for(world, spec) == spec.prompt
    assert end["detail"]["continuity"]["asked"] is False
    assert end["detail"]["continuity"]["decided"] == "the earlier run left no runtime session"


def test_narrowed_consent_forces_a_fresh_session(world, team):
    from mentis.operational import consent as _consent

    def narrow(cv, work):
        start = [a for a in cv.history(caused_by=work) if a["act"] == D.STARTED][-1]
        _consent.set_task(cv, start["id"], owner=world["who"]["@brian"],
                          consent={"mode": "deny"}, because="tighter now")
    got = _resumed_with_a_follow_up(world, team, resumes=True, between=narrow)
    spec, end = got["spec"], got["end"]
    assert spec.resume is None
    assert _sent_for(world, spec) == spec.prompt
    assert end["detail"]["continuity"]["decided"] == "fresh session: the run consent changed"
    assert ("a fresh runtime session: the run consent changed"
            in world["cv"]._act(end["caused_by"])["detail"]["continuity"])


# -- the decision, term by term ----------------------------------------------------------------

BASIS = dict(participant="ent-p", backend="claude", model="opus", context="c#abc",
             workspace="C:/x",
             authority={"scope": "worker", "organising": [], "permitted": ["respond"]},
             consent={"mode": "task", "workspaces": ["C:/x"], "categories": ["read"]},
             workflow_line=None)


@pytest.mark.parametrize("change, words", [
    ({"participant": "ent-q"}, "a different participant"),
    ({"backend": "codex"}, "a different runtime"),
    ({"model": "sonnet"}, "a different model"),
    ({"workspace": "C:/y"}, "a different workspace"),
    ({"consent": {"mode": "task", "workspaces": ["C:/x", "C:/y"], "categories": ["read"]}},
     "different additional directories"),
    ({"context": "c#def"}, "the governing material changed"),
    ({"workflow_line": "This request's Workflow was changed"}, "the Workflow changed"),
    ({"authority": {"scope": "worker", "organising": [], "permitted": []}},
     "what the work may do changed"),
    ({"consent": {"mode": "deny", "workspaces": ["C:/x"], "categories": ["read"]}},
     "the run consent changed"),
])
def test_any_change_of_terms_forces_a_fresh_session(monkeypatch, change, words):
    held = {"token": "t", **C.basis(**BASIS)}
    monkeypatch.setattr(C, "previous_session", lambda *a, **k: (held, None))
    monkeypatch.setattr(D, "withdrawal_of", lambda cv, e: None)
    same, why = C.decide(None, expectation="e", participant="ent-p", resumed_from="r",
                         now=C.basis(**BASIS))
    assert same == {"token": "t"}
    got, why = C.decide(None, expectation="e", participant="ent-p", resumed_from="r",
                        now=C.basis(**{**BASIS, **change}))
    assert got is None and why == f"fresh session: {words}"


def test_only_a_continuation_asks_and_never_a_withdrawn_request(monkeypatch):
    monkeypatch.setattr(C, "previous_session",
                        lambda *a, **k: ({"token": "t", **C.basis(**BASIS)}, None))
    assert C.decide(None, expectation="e", participant="ent-p", resumed_from=None,
                    now=C.basis(**BASIS))[0] is None
    monkeypatch.setattr(D, "withdrawal_of", lambda cv, e: {"act": "w"})
    assert C.decide(None, expectation="e", participant="ent-p", resumed_from="r",
                    now=C.basis(**BASIS)) == (None, "the request was withdrawn")


# -- WS-A: a halt asked before the session opens (`MarsExecution.precancel`) --------------------

def test_a_cancel_asked_before_perform_opens_no_session(mars, tmp_path):
    ex, log = mars("new")
    ex.expect("r-halted")                     # agents_perform, before perform
    assert ex.precancel("r-halted") is True
    res = ex.perform(_spec(tmp_path, "r-halted", "never sent"))
    assert res.stop_reason == "cancelled"
    told = _told(log) if log.exists() else []
    assert not [e for e in told if e["event"] in ("new", "prompt")]
    # and the precancel was taken up: the next run of the handle is untouched
    again = ex.perform(_spec(tmp_path, "r-halted", "the next run"))
    assert again.stop_reason == "end_turn"
    # ONCE ITS PERFORM HAS RETURNED, no cancel is held for the handle: a
    # narrowing landing before the run's end is recorded halts nothing
    assert ex.precancel("r-halted") is False
    assert ex.perform(_spec(tmp_path, "r-halted", "later")).stop_reason == "end_turn"


def test_a_halt_landing_while_the_session_opens_cancels_it_before_its_prompt(mars, tmp_path):
    ex, log = mars("slownew")
    assert ex.perform(_spec(tmp_path, "r-warm", "connect first")).stop_reason == "end_turn"
    got = {}
    t = threading.Thread(target=lambda: got.setdefault(
        "res", ex.perform(_spec(tmp_path, "r-opening", "never sent"))))
    t.start()
    deadline = time.time() + 20
    while time.time() < deadline and "r-opening" not in ex._running:
        time.sleep(0.01)
    time.sleep(0.4)                           # session/new is under way (it takes 1 s)
    assert ex.precancel("r-opening") is True
    t.join(30)
    assert got["res"].stop_reason == "cancelled"
    events = [e["event"] for e in _told(log)][2:]   # after the warm-up's new and prompt
    assert events[:2] == ["new", "cancel"] and "prompt" not in events


# -- context restoration reads the record as Mentis shows it (review M4) -------


def _work_with_runs(world, *runs):
    """The owner's request, and for each (participant, reply) a returned run of it
    whose reply is a Turn. Returns (expectation, request turn, [(start, reply turn)])."""
    cv = world["cv"]
    owner = world["who"]["@brian"]
    cid = a_conversation(world)
    turn = cv.say(cid, owner, [{"type": "text", "text": "Build the original feature."}])
    exp = cv.expect(turn, of=None, kind="result", by=owner)
    out = []
    for i, (pid, reply) in enumerate(runs):
        start = cv.record_act(actor=pid, act=D.STARTED, conversation=cid, turn=turn,
                              caused_by=exp, execution=f"inst-{i}", runtime="claude",
                              detail={"workspace": None})
        rt = cv.say(cid, pid, [{"type": "text", "text": reply}])
        cv.record_act(actor=pid, act=D.RETURNED, conversation=cid, turn=rt,
                      caused_by=start, execution=f"inst-{i}", runtime="claude",
                      detail={"final_text": reply})
        out.append((start, rt))
        time.sleep(0.002)
    return exp, turn, out


def test_restoration_does_not_restore_a_deleted_reply(world):
    from mentis.conversation import versions
    cid = a_conversation(world)
    me = _present(world, cid, "@Builder-1")
    exp, _, runs = _work_with_runs(world, (me, "SECRET REPLY the owner deleted"))
    assert "SECRET REPLY" in C.restoration_block(world["cv"], exp, participant=me)
    versions.delete(world["cv"], runs[0][1], by=world["who"]["@brian"], because="wrong")
    got = C.restoration_block(world["cv"], exp, participant=me)
    assert "SECRET REPLY" not in got, "neither from the Turn nor from the run's final_text"


def test_restoration_and_request_words_show_an_edited_request_as_it_now_reads(world):
    from mentis.conversation import versions
    cid = a_conversation(world)
    me = _present(world, cid, "@Builder-1")
    exp, turn, _ = _work_with_runs(world, (me, "did part one"))
    versions.edit(world["cv"], turn, by=world["who"]["@brian"],
                  text="Build the CORRECTED feature.")
    assert D.request_words(world["cv"], exp) == "Build the CORRECTED feature."
    got = C.restoration_block(world["cv"], exp, participant=me)
    assert "CORRECTED" in got and "original feature" not in got
    versions.delete(world["cv"], turn, by=world["who"]["@brian"], because="withdrawn")
    assert D.request_words(world["cv"], exp) == ""


def test_restoration_cuts_the_request_and_names_whose_run_it_shows(world):
    cv = world["cv"]
    cid = a_conversation(world)
    me = _present(world, cid, "@Builder-1")
    other = _present(world, cid, "@Builder-2")
    exp, _, _ = _work_with_runs(world, (me, "MINE"), (other, "THEIRS"))
    # the carrier's own latest run, not the newest run of anybody
    mine = C.restoration_block(cv, exp, participant=me)
    assert "MINE" in mine and "THEIRS" not in mine and "your previous run" in mine
    # a carrier with no run of its own is shown the latest, labelled as another's
    third = _present(world, cid, "@Builder-3")
    shown = C.restoration_block(cv, exp, participant=third)
    assert "THEIRS" in shown and "your previous run" not in shown
    assert "not you" in shown and "@Builder-2" in shown
    # a very long request is cut
    owner = world["who"]["@brian"]
    long_turn = cv.say(cid, owner, [{"type": "text", "text": "x" * (C.RESTORED_REQUEST_MAX + 500)}])
    long_exp = cv.expect(long_turn, of=None, kind="result", by=owner)
    got = C.restoration_block(cv, long_exp)
    assert "x" * C.RESTORED_REQUEST_MAX in got and "x" * (C.RESTORED_REQUEST_MAX + 1) not in got
    assert "cut to the first" in got
    assert f"read all of it with `resolve {long_turn}`" in got


# -- instruction integrity: what the run was given, and where to read it again -----------------

def test_a_continuation_points_the_run_back_at_its_request_turn(world, team):
    """A resumed session is not sent the request again, and its runtime may have compacted
    the session since: the continuation names the request Turn, its length, and `resolve`."""
    got = _resumed_with_a_follow_up(world, team, resumes=True)
    cv = world["cv"]
    asked_turn = cv._act(got["work"])["turn"]
    words = D.request_words(cv, got["work"]).strip()
    sent = _sent_for(world, got["spec"])
    pointer = C.request_pointer(asked_turn, words)
    assert pointer == (
        f"The request this work carries is Turn {asked_turn} ({len(words)} characters). This "
        "continuation does not repeat it. If your runtime compacted or summarised this session "
        "since you read it, or you are not sure you still hold all of it word for word, read it "
        f"again in full with `resolve {asked_turn}` before you continue.")
    assert sent.startswith(C.RESUME_NOTICE + "\n\n" + pointer + D.SPLIT), sent[:900]
    # the full composition, for a MARS that would not resume, opens with the task as before
    assert got["spec"].prompt.startswith("# Your task\n\n")


def test_every_start_records_the_task_it_was_given(world):
    """(a) The start keeps the length and SHA-256 of what "# Your task" held, and the request
    Turn it came for, so delivery can be checked against the stored Turn."""
    import hashlib
    cv = world["cv"]
    cid = a_conversation(world)
    owner = world["who"]["@brian"]
    pid = cv.create_participant("@Ada")
    words = "Do it — all of it, to the last word: ü😀"
    turn = cv.say(cid, owner, [{"type": "text", "text": words}])
    exp = cv.expect(turn, of=pid, kind="result", by=owner, conversation=cid)
    out = D.dispatch(world["state"], conversation=cid, turn=turn, participant=pid,
                     work="\n" + words + "\n", expectation=exp)
    assert out["ok"], out
    start = next(a for a in cv.history(caused_by=exp) if a["act"] == D.STARTED)
    assert start["detail"]["task"] == {
        "turn": turn, "source": "request", "chars": len(words),
        "sha256": hashlib.sha256(words.encode("utf-8")).hexdigest()}


def test_a_prompt_past_the_model_window_is_marked_never_cut():
    """(c) Judged against the catalogue's window: nothing cut, the request Turn named first
    and last; a prompt that fits, or one with no known window, is sent unchanged."""
    task = "# Your task\n\nDo it all."
    assert C.fit_prompt(task, None, "m", "ent-t", D.SPLIT) == (task, None)
    same, judged = C.fit_prompt(task, 4096, "m", "ent-t", D.SPLIT)
    assert same == task and judged["fits"] is True
    big = task + "\n\n" + "x" * 10_000
    marked, judged = C.fit_prompt(big, 4096, "llama3.2", "ent-t", D.SPLIT)
    assert judged == {"context_window": 4096, "window_source": "model", "model": "llama3.2", "prompt_chars": len(big),
                      "estimated_tokens": -(-len(big.encode()) // 3), "fits": False}
    assert marked.startswith("# Read this first: this prompt may not fit\n\n")
    assert D.SPLIT + big + D.SPLIT in marked, "nothing of the prompt is cut"
    assert "`resolve ent-t`" in marked[:400]
    assert marked.endswith("read it in full with `resolve ent-t`.)")


def test_the_context_window_is_read_from_the_catalogue_for_the_model():
    class Svc:
        def _backend(self, runtime):
            return {"id": runtime, "modelCatalogue": {"models": [
                {"id": "llama3.2", "contextWindow": 4096, "aliases": ["small"]},
                {"id": "unsaid"}]}}
    assert D._context_window(Svc(), "codex", "llama3.2") == 4096
    assert D._context_window(Svc(), "codex", "small") == 4096
    assert D._context_window(Svc(), "codex", "unsaid") is None
    assert D._context_window(Svc(), "codex", None) is None


def test_a_local_model_is_judged_at_the_context_it_is_served_at():
    """A local server serves a model at its loaded context, often far below the model's
    maximum, and drops what does not fit: that, when MARS reports it, is the window."""
    class Svc:
        def _capacity_answer(self, cached_only=False):
            assert cached_only, "the prompt never waits for MARS"
            return {"local": {"local": {"servers": [{"name": "ollama", "models": [
                {"id": "qwen2.5:7b", "contextLength": 32768, "contextLoaded": 4096},
                {"id": "idle", "contextLength": 8192, "contextLoaded": None}]}]}}}, None
    assert D._served_context(Svc(), "local", "qwen2.5:7b") == 4096
    assert D._served_context(Svc(), "local", "idle") is None
    assert D._served_context(Svc(), "codex", "qwen2.5:7b") is None
    marked, judged = C.fit_prompt("# Your task\n\n" + "x" * 40_000, 4096, "qwen2.5:7b",
                                  "ent-t", D.SPLIT, "served")
    assert judged["window_source"] == "served" and not judged["fits"]
    assert marked.startswith("# Read this first")

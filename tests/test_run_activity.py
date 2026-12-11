"""A run's live feed, what it is doing now, Stop and its execution.

`mentis.core.run_feed` (the bounded feed Fluid's run panel reads), the
`/api/runs/<run>/feed|stop` routes for a run this server does not hold, and
`/api/runs/<run>/execution` (its Execution Mode and permission history). The
MARS side of permissions is in test_execution_mars.py.
"""

from __future__ import annotations

import json
import urllib.error
import urllib.request

from mentis.core import run_feed
from mentis.core.run_feed import RunFeed
from mentis.conversation.owner import _owner
from tests._loop import world  # noqa: F401


def test_chunks_join_and_move_to_the_end():
    f = RunFeed()
    f.add("agent_message_chunk", {"text": "Hel"}, 1.0)
    f.add("agent_message_chunk", {"text": "lo"}, 2.0)
    first = f.since(0)
    assert [(e["kind"], e["text"]) for e in first] == [("message", "Hello")]
    seen = f.seq
    f.add("tool_call", {"tool_call_id": "t1", "title": "Read AGENTS.md",
                        "kind": "read", "status": "in_progress"}, 3.0)
    assert f.activity == "Read AGENTS.md"
    f.add("tool_call_update", {"tool_call_id": "t1", "status": "completed",
                               "raw_output": "x" * 5000}, 4.0)
    new = f.since(seen)
    assert [e["id"] for e in new] == ["tool-t1"]
    assert new[0]["status"] == "completed" and new[0]["title"] == "Read AGENTS.md"
    assert len(new[0]["raw_output"]) <= run_feed.FIELD_KEPT + 1
    # a new message after a tool is a new entry, not the old one continued
    f.add("agent_message_chunk", {"text": "Done."}, 5.0)
    assert [e["kind"] for e in f.since(0)] == ["message", "tool", "message"]
    assert f.activity == "Writing"


def test_plan_step_is_the_activity_unless_a_tool_runs():
    f = RunFeed()
    f.add("plan", {"entries": [{"content": "Run tests", "status": "in_progress"},
                               {"content": "Report", "status": "pending"}]}, 1.0)
    assert f.activity == "Run tests"
    f.add("tool_call", {"tool_call_id": "a", "title": "npm test", "status": "in_progress"}, 2.0)
    f.add("plan", {"entries": [{"content": "Report", "status": "in_progress"}]}, 3.0)
    assert f.activity == "npm test"
    assert [e["kind"] for e in f.since(0)] == ["tool", "plan"]


def test_feed_is_bounded():
    f = RunFeed()
    for i in range(run_feed.KEPT + 50):
        f.add("tool_call", {"tool_call_id": str(i), "title": f"t{i}", "status": "completed"}, i)
    got = f.since(0)
    assert len(got) == run_feed.KEPT and got[0]["id"] == "tool-50"


def _get(world, path):
    req = urllib.request.Request(world["base"] + path, headers={"X-Mentis-Client": "1"})
    with urllib.request.urlopen(req) as r:
        return json.loads(r.read())


def test_a_run_not_held_here_has_no_feed(world):
    got = _get(world, "/api/runs/nope/feed?after=3")
    assert got["held_here"] is False and got["events"] == [] and got["next"] == 3


def _post(world, path, body):
    req = urllib.request.Request(world["base"] + path, data=json.dumps(body).encode(),
                                 method="POST", headers={"X-Mentis-Client": "1",
                                                         "Content-Type": "application/json"})
    with urllib.request.urlopen(req) as r:
        return json.loads(r.read())


def test_a_runs_execution_is_its_mode_and_its_permission_history(world):
    """`GET /api/runs/<run>/execution`: the Execution Mode report and the permission
    questions an earlier release answered (history), nothing about consent. The retired
    consent route is gone."""
    cv = world["cv"]
    who = world["steward"]
    cid = cv.open_conversation("Execution read")
    run = cv.record_act(actor=who, act="execution-started", conversation=cid, turn=None,
                        execution="inst-x", runtime="claude", because="test run",
                        detail={"workspace": "C:/repo"})
    cv.record_act(actor=who, act="operation-answered", conversation=cid, execution="inst-x",
                  caused_by=run, because="allowed by task: Run npm test",
                  detail={"operation": {"summary": "Run npm test"}, "answer": "allowed",
                          "by": "task"})
    got = _get(world, f"/api/runs/{run}/execution")
    assert set(got) == {"run", "execution", "history"} and got["run"] == run
    assert set(got["execution"]) >= {"mode", "source", "applied_by_mars"}
    (row,) = got["history"]
    assert (row["answer"], row["by"], row["operation"]["summary"]) == (
        "allowed", "task", "Run npm test")
    for method in ("GET", "POST"):
        req = urllib.request.Request(world["base"] + f"/api/runs/{run}/consent",
                                     data=b"{}" if method == "POST" else None, method=method,
                                     headers={"X-Mentis-Client": "1",
                                              "Content-Type": "application/json"})
        try:
            urllib.request.urlopen(req)
            raise AssertionError(f"{method} /consent still answers")
        except urllib.error.HTTPError as exc:
            assert exc.code == 404, (method, exc.code)


def test_stop_needs_a_recorded_run(world):
    req = urllib.request.Request(world["base"] + "/api/runs/nope/stop", data=b"{}",
                                 method="POST", headers={"X-Mentis-Client": "1",
                                                         "Content-Type": "application/json"})
    try:
        urllib.request.urlopen(req)
        raise AssertionError("stopped an unrecorded run")
    except urllib.error.HTTPError as exc:
        assert exc.code == 400


def test_feed_read_is_one_moment():
    f = RunFeed()
    f.add("tool_call", {"tool_call_id": "a", "title": "Run tests", "status": "in_progress"}, 1.0)
    events, seq, activity, _ = f.read(0)
    assert seq == events[-1]["seq"] and activity == "Run tests"
    f.add("tool_call_update", {"tool_call_id": "a", "status": "completed"}, 2.0)
    later, seq2, _, _ = f.read(seq)
    assert [e["status"] for e in later] == ["completed"] and seq2 > seq


def test_a_stopped_session_is_worded_stopped_not_failed():
    from mentis.operational.runs import run_state
    start = {"id": "r", "execution": "i", "runtime": "claude", "at": 1.0}
    end = {"id": "e", "act": "delivery-failed", "at": 2.0,
           "because": "terminal 'cancelled', exit None: the turn ended with "
                      "stop reason 'cancelled'"}
    got = run_state(start, end)
    assert got["state"] == "stopped" and "stays open" in got["words"]
    other = run_state(start, {**end, "because": "backend_exited: boom"})
    assert other["state"] == "failed"


def _start(cv, who, conversation, instance, turn=None):
    """A run as dispatch opens it: its start act, then held by this process."""
    return cv.record_act(actor=who, act="execution-started",
                         conversation=conversation, turn=turn,
                         execution=instance, runtime="fake",
                         because="test run")


def test_working_scans_participants_once_for_its_repeated_owner_reads(
        world, monkeypatch):
    """The route asks for the owner through run consent several times, but
    one HTTP read resolves it from the participant rows once."""
    cv, corpus = world["cv"], world["state"].corpus
    owner = world["who"]["@brian"]
    conversation = world["conversations"]["design"]
    turn = cv.turns(conversation)[0]["turn"]
    request = cv.expect(turn, of=world["steward"], kind="result", by=owner)
    cv.record_act(actor=world["steward"], act="execution-started",
                  conversation=conversation, turn=turn, caused_by=request,
                  execution="owner-scan", runtime="fake",
                  because="exercise the working read")

    calls = []
    real = type(corpus).entries_of_kind

    def counted(self, kind, *args, **kwargs):
        if self is corpus and kind == "participant":
            calls.append(kind)
        return real(self, kind, *args, **kwargs)

    monkeypatch.setattr(type(corpus), "entries_of_kind", counted)

    # Outside a read scope, every call still reads exactly as it did before.
    assert [_owner(cv) for _ in range(3)] == [owner] * 3
    assert len(calls) == 3

    calls.clear()
    got = _get(world, "/api/working")
    assert any(row["expectation"] == request for row in got["open"])
    assert calls == ["participant"]


def test_activity_is_per_run_and_says_where_each_run_is(world):
    """Two runs of one Participant are two runs, each in ITS conversation;
    a conversation's working count is its own runs only, and says whose
    (the owner, 2026-10-27: work from other conversations showed in this
    one's indicators, and two @Caretaker runs were one)."""
    from tests._loop import a_conversation
    cv, st = world["cv"], world["state"]
    a, b = a_conversation(world, "Here"), a_conversation(world, "Elsewhere")
    care = world["steward"]
    runs = [_start(cv, care, a, "inst-1"), _start(cv, care, a, "inst-2"),
            _start(cv, care, b, "inst-3")]
    for i, r in enumerate(runs, 1):
        st.agents.agents_open_run(f"inst-{i}", r)
    # an open run nobody here holds is not somebody working
    _start(cv, care, b, "inst-4")

    rows = {r["participant"]: r for r in _get(world, "/api/activity")["activity"]}
    mine = rows[care]
    assert mine["has_live_execution"] is True
    by_run = {r["run"]: r for r in mine["runs"]}
    assert set(runs) <= set(by_run)
    assert [by_run[r]["conversation"] for r in runs] == [a, a, b]
    assert all(by_run[r]["live"] for r in runs)
    assert sum(1 for r in mine["runs"] if not r["live"]) == 1

    listed = {c["id"]: c for c in _get(
        world, "/fluid/api/conversations?activity=1&limit=40")["conversations"]}
    assert listed[a]["working"] == 2 and listed[b]["working"] == 1
    assert sorted(w["run"] for w in listed[a]["workers"]) == sorted(runs[:2])
    assert {w["participant"] for w in listed[a]["workers"]} == {care}
    assert listed[b]["workers"][0]["alias"] == "Steward"
    one = _get(world, f"/fluid/api/conversations?ids={a}")["conversations"][0]
    assert one["working"] == 2

    # a run that returned here is no longer working, before its end is recorded
    st.agents._runs[runs[0]]["ended_at"] = 1.0
    listed = {c["id"]: c for c in _get(
        world, "/fluid/api/conversations?activity=1&limit=40")["conversations"]}
    assert listed[a]["working"] == 1


def test_ten_waiting_permissions_are_all_in_feed_and_activity(world):
    """Rapid requests stay individually reachable; the singular field is
    retained only as the additive API's backwards-compatible first item."""
    from tests._loop import a_conversation
    cv, st = world["cv"], world["state"]
    cid = a_conversation(world, "Permissions")
    run = _start(cv, world["steward"], cid, "inst-permissions")
    st.agents.agents_open_run("inst-permissions", run)
    waiting = {
        f"form-{i}": {"form": f"form-{i}", "decision": f"decision-{i}",
                       "title": f"Tool {i}", "conversation": cid,
                       "post": f"post-{i}"}
        for i in range(10)
    }
    st.agents._runs[run]["permissions"] = waiting

    feed = _get(world, f"/api/runs/{run}/feed")
    assert [p["decision"] for p in feed["permissions"]] == [f"decision-{i}" for i in range(10)]
    assert feed["permission"] == feed["permissions"][0]

    rows = {r["participant"]: r for r in _get(world, "/api/activity")["activity"]}
    shown = next(r for r in rows[world["steward"]]["runs"] if r["run"] == run)
    assert [p["decision"] for p in shown["permissions"]] == [f"decision-{i}" for i in range(10)]
    assert shown["permission"] == shown["permissions"][0]


def test_a_run_says_its_persona_and_the_task_gravity_in_force(world):
    """Fluid's run details read Participant · Persona · runtime · Task
    Gravity (operating-model §6). The Persona is the one its grant carried,
    else its request's assignment; Task Gravity is the ORIGINAL request's
    permission with the run's generation below it -- a finding pursued under
    a depth-2 trunk is generation 1 of 2, never a fresh "ask"."""
    from tests._loop import a_conversation, say
    cv, care, persona = world["cv"], world["steward"], world["persona"]
    owner = world["who"]["@brian"]
    cid = a_conversation(world, "Gravity")
    turn = say(world, cid, "look into it")["turn"]
    trunk = cv.expect(turn, of=care, kind="result", by=owner,
                      detail={"follow_up": {"depth": 2}})
    cv.record_act(actor=owner, act="expectation-assigned", conversation=cid,
                  turn=turn, caused_by=trunk, about=[trunk],
                  detail={"carrier": care, "persona": persona})
    worn = cv.record_act(actor=care, act="execution-started", conversation=cid,
                         turn=turn, execution="inst-g1", runtime="fake",
                         caused_by=trunk, because="test run")
    found = cv.expect(turn, of=care, kind="result", by=care, caused_by=trunk)
    cv.record_act(actor=care, act="work-discovered", conversation=cid,
                  turn=turn, caused_by=trunk, about=[found])
    side = cv.record_act(actor=care, act="execution-started", conversation=cid,
                         turn=turn, execution="inst-g2", runtime="fake",
                         caused_by=found, because="test run",
                         detail={"authority": {"persona": None}})
    plain = cv.expect(turn, of=care, kind="result", by=owner)
    asks = cv.record_act(actor=care, act="execution-started", conversation=cid,
                         turn=turn, execution="inst-g3", runtime="fake",
                         caused_by=plain, because="test run")

    got = {r["id"]: r for r in _get(
        world, f"/fluid/api/runs?ids={worn},{side},{asks}")["runs"]}
    assert got[worn]["persona"] == persona
    assert got[worn]["persona_name"] == "Steward"
    assert got[worn]["follow_up"] == {"depth": 2}
    assert got[worn]["generation"] == 0 and got[worn]["runtime"] == "fake"
    assert got[side]["follow_up"] == {"depth": 2}
    assert got[side]["generation"] == 1 and got[side]["persona"] is None
    assert got[asks]["follow_up"] == "ask" and got[asks]["persona"] is None

    rows = {r["run"]: r for r in _get(world, "/api/working")["open"]}
    assert rows[worn]["persona_name"] == "Steward"
    assert rows[side]["generation"] == 1 and rows[asks]["follow_up"] == "ask"

# C2 exercises the exact integration section in memory, without modifying
# the shared web route file owned by the sole integrator.
def _with_c2_route(monkeypatch):
    import ast
    from pathlib import Path
    import mentis.web as web
    patch = (Path(__file__).parents[1] / 'integration/activity-feed-route.patch').read_text(encoding='utf-8')
    lines = patch.splitlines(keepends=True)
    hunk = lines[next(i for i, line in enumerate(lines) if line.startswith('@@')) + 1:]
    old = ''.join(line[1:] for line in hunk if line.startswith((' ', '-')))
    new = ''.join(line[1:] for line in hunk if line.startswith((' ', '+')))
    source = Path(web.__file__).read_text(encoding='utf-8')
    # ONCE THE INTEGRATOR HAS APPLIED IT, THE SERVED ROUTE IS THE ONE UNDER
    # TEST: the package installs its section in memory only while the shared
    # file still carries the old one. Either way these tests exercise exactly
    # the text of integration/activity-feed-route.patch.
    if source.count(new) == 1 and source.count(old) == 0:
        return
    assert source.count(old) == 1, 'integration patch no longer applies exactly'
    tree = ast.parse(source.replace(old, new))
    route = next(node for node in tree.body if isinstance(node, ast.FunctionDef) and node.name == '_routes')
    ns = dict(vars(web))
    exec(compile(ast.Module(body=[route], type_ignores=[]), web.__file__, 'exec'), ns)
    monkeypatch.setattr(web, '_routes', ns['_routes'])


import pytest


@pytest.mark.parametrize('terminal', ['reported_done', 'failed', 'cancelled', 'deadline'])
def test_recorded_end_survives_held_tail_eviction_and_reopen(world, monkeypatch, terminal):
    from mentis.operational.runs import recorded_end
    from mentis.web import _State
    _with_c2_route(monkeypatch)
    cv, svc = world['cv'], world['state'].agents
    run = _start(cv, world['steward'], world['conversations']['design'], 'retained')
    svc.agents_open_run('retained', run)
    obs = svc._runs[run]
    for i in range(320):
        obs['feed'].add('tool_call', {'tool_call_id': str(i), 'title': str(i)}, float(i))
    obs['ended_at'] = 9.0
    text = 'BEGIN\n' + 'x' * 11000 + '\nMIDDLE\n' + 'y' * 11000 + '\nTAIL\n'
    detail = {'terminal': terminal, 'collected_text': text, 'collected_text_chars': len(text),
              'collected_text_format': 'work-outcome-reported-v1', 'error': 'specific failure ' + 'z' * 500,
              'notes': ['full note ' + 'n' * 600], 'reply_turn': 'ent-answer',
              'returned_artifacts': ['adm-held'], 'response_owner': 'respond', 'run': run}
    end = cv.record_act(actor=world['steward'], act='result-returned' if terminal == 'reported_done' else 'delivery-failed',
                        conversation=world['conversations']['design'], caused_by=run,
                        execution='retained', detail=detail, because='specific end reason')
    before = cv.history()
    live = _get(world, f'/api/runs/{run}/feed?after=99999')
    assert live['held_here'] and live['ended_at'] and live['events'] == []
    assert live['recorded']['end'] == end
    assert live['recorded']['collected_text'] == text
    assert all(live['recorded'][k] == v for k, v in detail.items())
    assert 'recorded' not in svc.agents_run_feed(run), 'GET must not mutate held observations'
    svc._runs.pop(run)
    evicted = _get(world, f'/api/runs/{run}/feed?after=99999')
    assert not evicted['held_here'] and evicted['next'] == 99999
    assert evicted['recorded'] == live['recorded']
    reopened = _State(world['root'])
    assert recorded_end(reopened.cv, run) == live['recorded']
    assert cv.history() == before, 'GET appends nothing'


@pytest.mark.parametrize('text', [None, ''])
def test_recorded_end_distinguishes_missing_and_empty_collector(world, text):
    from mentis.operational.runs import recorded_end
    cv = world['cv']
    detail = {'terminal': 'failed', 'error': 'error only'}
    if text is not None:
        detail['collected_text'] = text
    cv.record_act(actor=world['steward'], act='delivery-failed', caused_by='run-error', detail=detail)
    got = recorded_end(cv, 'run-error')
    assert got['error'] == 'error only'
    assert got['availability']['collected_text'] == (text is not None)
    assert got.get('collected_text') == text
    assert recorded_end(cv, 'run-absent') is None


def test_publication_window_and_record_before_observation_end(world, monkeypatch):
    _with_c2_route(monkeypatch)
    cv, svc = world['cv'], world['state'].agents
    run = _start(cv, world['steward'], world['conversations']['design'], 'publishing')
    svc.agents_open_run('publishing', run)
    svc._runs[run]['ended_at'] = 9.0
    assert 'recorded' not in _get(world, f'/api/runs/{run}/feed')
    cv.record_act(actor=world['steward'], act='result-returned', caused_by=run,
                  detail={'terminal': 'reported_done', 'collected_text': 'now committed'})
    assert _get(world, f'/api/runs/{run}/feed')['recorded']['collected_text'] == 'now committed'
    svc._runs[run]['ended_at'] = None
    assert _get(world, f'/api/runs/{run}/feed')['recorded']['collected_text'] == 'now committed'


def test_recorded_end_read_failure_is_not_absence():
    from mentis.operational.runs import recorded_end
    class Broken:
        def history(self, **kwargs):
            raise RuntimeError('read failed')
    with pytest.raises(RuntimeError, match='read failed'):
        recorded_end(Broken(), 'run')

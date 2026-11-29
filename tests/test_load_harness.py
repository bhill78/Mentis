"""The load harness's own bookkeeping (tools/load/run_load.py): measurement tooling, no server."""
import importlib.util
import json
import pathlib
import sqlite3
import types

import pytest

HERE = pathlib.Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("run_load", HERE.parent / "tools" / "load" / "run_load.py")
R = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(R)


def _brain(tmp_path):
    brain = tmp_path / "brain"
    brain.mkdir()
    c = sqlite3.connect(brain / "corpus.db")
    c.execute("CREATE TABLE operational (seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT, act TEXT, detail TEXT)")
    c.execute("CREATE TABLE entry (id TEXT)")
    c.commit()
    c.close()
    return brain


def _record(brain, keys, *, worker=False):
    c = sqlite3.connect(brain / "corpus.db")
    for k in keys:
        name = f"worker:record_request:{k}" if worker else k
        c.execute("INSERT INTO operational (id, act, detail) VALUES (?, 'operation-keyed', ?)",
                  (f"opr-{abs(hash(k)) % 10**12:012d}", json.dumps({"op": name, "result": {"ok": True}})))
    c.commit()
    c.close()


def _agent(keys):
    return types.SimpleNamespace(keys=[("record_request", k, "ok", "ordinary") for k in keys], recovered=[])


def test_multi_level_keys_belong_to_their_level(tmp_path):
    """Each level's check sees only that level's keys: a later level does not report an earlier
    level's posts as answered and not recorded (the 4/8/16 false positives)."""
    brain = _brain(tmp_path)
    h = types.SimpleNamespace(brain=brain, run_id="lhTEST", post_keys=[])
    since = 0
    for level in range(3):
        R.begin_level(h)
        start = R.max_seq(brain) or 0
        assert since <= start
        posts = [f"lhTEST-w0-{level}-{i}" for i in range(5)]
        h.post_keys += [(k, "ok") for k in posts]
        work = [f"lhTEST-a0-{level}-{i}" for i in range(3)]
        _record(brain, posts)
        _record(brain, work, worker=True)
        k = R.correctness(h, start, [_agent(work)])["keyed_writes"]
        assert k["ok"], k["problems"]
        assert k["by_family"]["post"] == {"sent": 5, "recorded": 5, "answer_ok": 5}
        assert k["by_family"]["ordinary"]["recorded"] == 3
        since = start


def test_a_missing_or_doubled_key_is_still_found(tmp_path):
    brain = _brain(tmp_path)
    h = types.SimpleNamespace(brain=brain, run_id="lhTEST", post_keys=[("lhTEST-w0-a", "ok"), ("lhTEST-w0-b", "ok")])
    R.begin_level(h)
    h.post_keys += [("lhTEST-w0-a", "ok"), ("lhTEST-w0-b", "ok")]
    _record(brain, ["lhTEST-w0-a", "lhTEST-w0-a"])
    k = R.correctness(h, 0, [])["keyed_writes"]
    assert not k["ok"]
    assert any("recorded 2 times" in p for p in k["problems"])
    assert any("lhTEST-w0-b" in p and "not recorded" in p for p in k["problems"])


def test_a_restart_during_a_level_is_said(tmp_path):
    """New pids mid-level: the level is marked restarted with its gap, not silently empty."""
    h = types.SimpleNamespace(env_dir=tmp_path, brain=tmp_path, rec=R.Recorder())
    s = R.Sampler(h)

    def row(t, n):
        r = {"t": t, "db": {}}
        for role in ("front", "python", "mars"):
            r[role] = {"cpu": 10.0 * n, "rss_mb": 100.0 * n, "n": n}
        return r
    s.samples = [row(100 + 2 * i, 0 if 5 <= i < 17 else 1) for i in range(30)]
    s.restarts = [{"at": 134.0, "before": {"front": 1, "python": 2}, "after": {"front": 3, "python": 4},
                   "gap_s": 24.0}]
    out = s.summary(100, 160)
    assert out["environment_restarted_during_level"] is True
    assert out["longest_gap_without_server_s"] == pytest.approx(24.0)
    assert out["samples_without_server"] == 12
    assert out["restarts"][0]["gap_s"] == 24.0
    quiet = s.summary(140, 160)
    assert quiet["environment_restarted_during_level"] is False


def test_classified_front_forwards_are_not_counted_as_rust_answers():
    before = {
        "personas:forward:compat:case": {"count": 2},
        "working:forward:availability:record": {"count": 4},
        "pulse:answered": {"count": 7},
    }
    after = {
        "personas:forward:compat:case": {"count": 5},
        "working:forward:availability:record": {"count": 6},
        "pulse:answered": {"count": 11},
        "topics:busy:rust:interactive": {"count": 1},
    }
    delta = R.front_delta(before, after)
    assert delta["groups"] == {"forwarded": 5, "answered_by_rust": 4, "busy": 1}

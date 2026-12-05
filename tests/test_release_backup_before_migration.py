"""The deployment sequence backs the Brain up before it migrates it (opsmech item 4, 2026-12-04).

Before: `switch` stopped the server and applied the migration with no backup, so a release that
then failed to start left the environment DOWN with a migrated Brain and nothing to restore.
Now, with the server stopped and before the migration: a bounded backup is made (the helper's own
tests: tests/test_release_bounded_backup.py), its restore verified, older ones retained to
`resources.backups_keep`. A failed backup refuses the migration and the previous release is
started on the unchanged Brain.
"""

from __future__ import annotations

import pathlib
import sys

import pytest

REPO = pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO))
sys.path.insert(0, str(REPO / "tools" / "env"))
import mentis_env as me  # noqa: E402
from mentis.spine import migrations as M  # noqa: E402

from tests.test_env_release import _cfg  # noqa: E402
from tests.test_search_index_guard import _plan, _with_migrations  # noqa: E402

ALL = [m.id for m in M.MIGRATIONS]


def _world(tmp_path, monkeypatch, *, pending=1, backup_fails=False):
    cfg = _cfg(tmp_path, monkeypatch)
    old = _with_migrations(cfg, "r0", ALL[:-1], len(ALL) - 1)
    rid = _with_migrations(cfg, "r1", ALL, len(ALL))
    me.write_json(cfg.state("test") / "serving.json", {"current": {"release": old}, "history": []})
    brain = pathlib.Path(cfg.env("test")["brain"])
    brain.mkdir(parents=True, exist_ok=True)
    (brain / "corpus.db").write_bytes(b"")
    monkeypatch.setattr(me, "_migrate_plan", lambda c, env, r: {
        "exit": 0, "stderr": "", "plan": {**_plan(len(ALL) - pending, pending, len(ALL)),
                                          "problems": [], "breaking": []}})
    monkeypatch.setattr(me, "_answering", lambda env: False)
    # it was launched before (so the tool stops it), and is not answering now
    me.write_json(pathlib.Path(cfg.env("test")["run_dir"]) / "launch.json", {"release": old})
    steps = []

    def run(args, cwd=None, env=None, check=True, timeout=None):
        a = [str(x) for x in args]
        if "bounded_backup.py" in " ".join(a):
            steps.append(a[a.index(str(me.BOUNDED_BACKUP)) + 1])
            if backup_fails and steps[-1] == "backup":
                raise me.Failed("backup: disk full")
        elif "mentis.migrate" in a:
            steps.append("migrate")
        return type("R", (), {"stdout": "{}", "stderr": "", "returncode": 0})()
    monkeypatch.setattr(me, "run", run)
    monkeypatch.setattr(me, "stop_env", lambda c, e: steps.append("stop") or ["stopped"])
    monkeypatch.setattr(me, "start_env", lambda c, e, r, wait=300: steps.append(f"start {r}"))
    monkeypatch.setattr(me, "_verified_on", lambda c, n, r: None)
    return cfg, rid, steps


def test_the_brain_is_backed_up_and_its_restore_verified_before_it_is_migrated(tmp_path, monkeypatch):
    cfg, rid, steps = _world(tmp_path, monkeypatch)
    out = me.switch(cfg, "test", rid, why="t", approved=None, interrupt_runs=False, migrate=True)
    assert steps == ["stop", "backup", "verify-restore", "retain", "migrate", "start r1"]
    b = out["backup_before_migration"]
    assert b["restore_verified"] and pathlib.Path(b["backup"]).parent == cfg.state("test") / "backups"
    assert pathlib.Path(b["backup"]).name.startswith("pre-r1-")
    assert cfg.serving("test")["current"]["backup_before_migration"]["backup"] == b["backup"]


def test_a_failed_backup_migrates_nothing_and_the_previous_release_comes_back(tmp_path, monkeypatch):
    cfg, rid, steps = _world(tmp_path, monkeypatch, backup_fails=True)
    with pytest.raises(me.Failed, match="went back to r0"):
        me.switch(cfg, "test", rid, why="t", approved=None, interrupt_runs=False, migrate=True)
    assert "migrate" not in steps and steps[-1] == "start r0"


def test_no_migration_no_backup(tmp_path, monkeypatch):
    cfg, rid, steps = _world(tmp_path, monkeypatch, pending=0)
    out = me.switch(cfg, "test", rid, why="t", approved=None, interrupt_runs=False, migrate=False)
    assert steps == ["stop", "start r1"] and out["backup_before_migration"] is None


def test_retention_is_configured():
    import json
    doc = json.loads((REPO / "tools" / "env" / "environments.json").read_text("utf-8"))
    assert int(doc["resources"].get("backups_keep", me.BACKUPS_KEEP)) >= 2
    assert me.BOUNDED_BACKUP.is_file()


def test_every_deploy_records_the_sequence_version_and_the_preflight_it_passed(monkeypatch):
    """opsmech item 4: one versioned sequence; what a deploy went through is on its serving entry."""
    for f in ("off_integration", "tool_differs", "integration_dropped"):
        monkeypatch.setattr(me, f, lambda *a, **k: None)
    monkeypatch.setattr(me, "acceptance_gate", lambda *a, **k: [])
    monkeypatch.setattr(me, "qualification_gate", lambda *a, **k: ([], ""))
    monkeypatch.setattr(me, "dropped_tests", lambda *a, **k: [])
    seen = {}
    monkeypatch.setattr(me, "switch", lambda cfg, name, rid, **k: seen.update(k) or {"ok": True})

    class Cfg:
        def serving(self, name):
            return {}

    class A:
        release, environment, acceptance_override, owner_approved = "r1", "test", None, None
        interrupt_runs, migrate, removes_test, replaces_integration = False, False, [], None
    assert me._deploy_locked(Cfg(), {"name": "test", "role": "test"}, A()) == 0
    d = seen["extra"]["deployment"]
    assert d["sequence_version"] == me.SEQUENCE_VERSION and d["sequence"] == list(me.SEQUENCE)
    assert "reviewer acceptance and local CI" in d["preflight_passed"]
    assert d["preflight_passed"] == list(me.PREFLIGHT["deploy test"])
    assert d["preflight_version"] == me.PREFLIGHT_VERSION
    assert d["preflight_passed"][-1] == "no integrated work removed"

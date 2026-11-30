"""RELEASE GATE (owner, 2026-11-30, release-blocking): a serving release never exposes
`0004-entry-fts` or `0005-entry-fts-plan` without `0006-entry-fts-upkeep` -- where releases are
built, deployed, promoted, rolled back and started (`tools/env/mentis_env.py`,
`tools/linux/mentis_linux.py`) and where the record's runner opens a Brain
(`mentis/spine/migrations.py`). The Rust writer's refusal is
`crates/mentis-record/tests/writer.rs`.
"""
from __future__ import annotations

import importlib.util
import json
import pathlib
import sys

import pytest

from mentis.spine import migrations as M

REPO = pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO / "tools" / "env"))
import mentis_env as me  # noqa: E402

from tests.test_env_release import _Args, _cfg, _release  # noqa: E402

ALL = [m.id for m in M.MIGRATIONS]
OLD, FOUR, FIVE = ALL[:3], ALL[:4], ALL[:5]


def test_the_tools_name_the_migrations_the_record_declares():
    assert me.FTS_MIGRATIONS == (M.ENTRY_FTS.id, M.ENTRY_FTS_PLAN.id)
    assert me.FTS_UPKEEP == M.ENTRY_FTS_UPKEEP.id
    assert me.FTS_UNREPAIRED_VERSIONS == (M.ENTRY_FTS.to_version, M.ENTRY_FTS_PLAN.to_version)
    assert me.FTS_UPKEEP_VERSION == M.ENTRY_FTS_UPKEEP.to_version
    assert M.search_index_unrepaired(FOUR) and M.search_index_unrepaired(FIVE)
    assert not M.search_index_unrepaired(OLD) and not M.search_index_unrepaired(ALL)


def _plan(at, pending=0, to=6):
    return {"from_version": at, "to_version": to,
            "migrations": [{"id": m} for m in ALL[at:at + pending]]}


def test_what_may_serve_which_brain():
    found = me.brain_erasure_findings
    # a release that declares the index without its upkeep serves nothing
    for broken in (FOUR, FIVE):
        for plan in (None, _plan(3), _plan(6)):
            assert "no release like it is ever served" in found(broken, plan, True)[0]
    # a Brain left at 0004/0005 takes only a release that brings 0006, applying it
    assert found(ALL, _plan(5, 1), True) == [] and found(ALL, _plan(4, 2), True) == []
    assert "would leave it there" in found(ALL, _plan(5, 1), False)[0]
    assert "would leave it there" in found(OLD, _plan(5, 0, 3), True)[0]
    assert "would leave it there" in found(OLD, _plan(4, 0, 3), False)[0]
    # production's Brain (0001-0003): this release upgrades it whole; the one it serves is
    # still served
    assert found(ALL, _plan(3, 3), True) == [] and found(OLD, _plan(3, 0, 3), False) == []
    # back to a release from before 0006 on a repaired Brain: only on explicit words
    back = found(OLD, _plan(6, 0, 3), False)
    assert "predates 0006" in back[0] and "--accept-incomplete-erasure" in back[0]
    assert found(OLD, _plan(6, 0, 3), False, "owner: roll back now") == []
    # the words admit nothing else
    assert found(FIVE, _plan(6), False, "words")
    assert found(OLD, _plan(5, 0, 3), False, "words")
    # an unknown plan says nothing about the Brain; the release is still judged
    assert found(ALL, None, False) == [] and found(FIVE, None, False)


def test_a_manifest_that_lists_no_migrations_is_read_by_its_schema_target():
    def manifest(target):
        return {"components": {}, "migration": {"schema_target": target}}
    # production's older releases: from before the correction, on a Brain that has the index
    back = me.brain_erasure_findings(me.declared_migrations(manifest(3)), _plan(6, 0, 3), False)
    assert "predates 0006" in back[0]
    assert "ever served" in me.release_exposes_unrepaired_index(
        me.declared_migrations(manifest(5)))
    assert me.release_exposes_unrepaired_index(me.declared_migrations(manifest(6))) is None
    assert me.declared_migrations({"components": {"backend": {"migrations": ALL}}}) == ALL


def _with_migrations(cfg, rid, migrations, schema):
    top = cfg.release_dir(rid)
    _release(cfg, rid, schema=schema)
    doc = json.loads((top / "RELEASE.json").read_text("utf-8"))
    doc["components"] = {"backend": {"migrations": migrations}}
    (top / "RELEASE.json").write_text(json.dumps(doc), "utf-8")
    index = cfg.index()
    index[rid] = me.sha_file(top / "RELEASE.json")
    me.write_json(cfg.releases / "INDEX.json", index)
    return rid


@pytest.mark.parametrize("declared,at,refused", [
    (FIVE, 3, "ever served"),
    (OLD, 5, "would leave it there"),
    (OLD, 6, "predates 0006"),
])
def test_the_windows_tool_switches_nothing_that_would_expose_the_index(tmp_path, monkeypatch,
                                                                        declared, at, refused):
    cfg = _cfg(tmp_path, monkeypatch)
    rid = _with_migrations(cfg, "r1", declared, len(declared))
    monkeypatch.setattr(me, "_migrate_plan", lambda c, env, r: {
        "exit": 0, "stderr": "", "plan": {**_plan(at, 0, len(declared)), "problems": [],
                                          "breaking": []}})
    monkeypatch.setattr(me, "_answering", lambda env: False)
    brain = pathlib.Path(cfg.env("test")["brain"])
    brain.mkdir(parents=True, exist_ok=True)
    (brain / "corpus.db").write_bytes(b"")
    touched = []
    for name in ("stop_env", "start_env", "drain_to_quiet"):
        monkeypatch.setattr(me, name, lambda *a, **k: touched.append(a))
    with pytest.raises(me.Refused, match=refused):
        me.switch(cfg, "test", rid, why="t", approved=None, interrupt_runs=False, migrate=True)
    assert touched == [], "something was stopped or started"


def test_the_windows_tool_starts_no_release_that_declares_the_index_without_upkeep(
        tmp_path, monkeypatch):
    cfg = _cfg(tmp_path, monkeypatch)
    rid = _with_migrations(cfg, "r1", FIVE, 5)
    me.write_json(cfg.state("test") / "serving.json", {"current": {"release": rid}})
    monkeypatch.setattr(me, "_answering", lambda env: False)
    started = []
    monkeypatch.setattr(me, "start_env", lambda *a, **k: started.append(a))
    with pytest.raises(me.Refused, match="ever served"):
        me.cmd_start(cfg, _Args(environment="test"))
    assert started == []


def test_both_builds_refuse_such_a_release_before_recording_one():
    """Each build asks the one rule of the schema the commit itself declares, before any
    manifest is written."""
    import inspect
    for source, build in ((REPO / "tools" / "env" / "mentis_env.py",
                           inspect.getsource(me.cmd_build)),
                          (REPO / "tools" / "linux" / "mentis_linux.py", None)):
        text = build or source.read_text("utf-8").split("def build(root: Root, a)")[1]
        asked = text.index("release_exposes_unrepaired_index(schema.get(\"migrations\"))")
        assert asked < text.index("RELEASE.json\", doc)")
        assert "raise Refused" in text[asked:asked + 300]


@pytest.mark.skipif(sys.platform == "win32", reason="the Linux install's layout")
def test_the_linux_tool_serves_nothing_that_would_expose_the_index(tmp_path, monkeypatch):
    spec = importlib.util.spec_from_file_location(
        "mentis_linux_guard", REPO / "tools" / "linux" / "mentis_linux.py")
    ml = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(ml)
    root = ml.Root(str(tmp_path))

    def release(rid, migrations):
        top = root.release(rid)
        (top / "bin").mkdir(parents=True)
        doc = {"format": 1, "id": rid, "platform": "linux-x86_64", "description": "d",
               "components": {"backend": {"migrations": migrations}},
               "migration": {"schema_target": len(migrations), "min_reader_after": 2},
               "files": ml.shared.tree_files(top)}
        ml.shared.write_json(top / "RELEASE.json", doc)

    release("good", ALL)
    release("five", FIVE)
    release("old", OLD)
    root.point("good", None)
    # switch: the release alone
    assert ml.main(["--root", str(tmp_path), "switch", "five"]) == 2
    assert root.current() == "good"
    monkeypatch.setattr(ml, "instance_env",
                        lambda i: {"MENTIS_BRAIN": str(tmp_path / "brain"), "MENTIS_PORT": "1"})
    monkeypatch.setattr(ml, "held_runs", lambda base: [])
    plans = {"good": _plan(6, 0), "five": _plan(5, 0, 5), "old": _plan(6, 0, 3)}
    monkeypatch.setattr(ml, "migrate_plan", lambda r, rid, brain: {
        "exit": 0, "words": "", "doc": {**plans[rid], "status": "open"}})
    ran = []
    monkeypatch.setattr(ml, "systemctl", lambda *a, **k: ran.append(a))
    # update and rollback: before anything is stopped
    assert ml.main(["--root", str(tmp_path), "update", "--instance", "p", "five"]) == 2
    root.point("good", "old")
    assert ml.main(["--root", str(tmp_path), "rollback", "--instance", "p"]) == 2
    assert ran == [] and root.current() == "good"
    # a Brain left at 0005: only a release bringing 0006, with its migration applied
    plans["good"] = _plan(5, 1)
    with pytest.raises(ml.Refused, match="would leave it there"):
        ml.refuse_unrepaired_index(root, "good", plans["good"], False)
    ml.refuse_unrepaired_index(root, "good", plans["good"], True)
    # the owner's words admit going back, and nothing else
    ml.refuse_unrepaired_index(root, "old", plans["old"], False, "owner says so")
    with pytest.raises(ml.Refused, match="ever served"):
        ml.refuse_unrepaired_index(root, "five", plans["five"], False, "owner says so")


def test_the_record_runner_opens_an_unrepaired_brain_read_only_and_names_the_repair(tmp_path):
    from mentis.spine.store import Store
    for count in (4, 5):
        root = str(tmp_path / f"brain{count}")
        M.create_brain(root, ms=M.MIGRATIONS[:count])
        st = M.status_of(root)
        assert st.state == M.NEEDS_MIGRATE and not st.writable
        with pytest.raises(M.BrainNotWritable, match="remediate-erasure") as refused:
            Store(root, access="write")
        assert M.ENTRY_FTS_UPKEEP.id in str(refused.value)
        assert Store(root).read_only
        M.apply(root)
        Store(root, access="write").close()
    # a Brain from before the index is an ordinary upgrade, said as one
    root = str(tmp_path / "old")
    M.create_brain(root, ms=M.MIGRATIONS[:3])
    assert "remediate-erasure" not in M.status_of(root).explain(root)

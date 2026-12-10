"""Qualify once, deploy a qualified release (opsmech item 4, owner section 8, 2026-12-04).

"Qualify a release" is the comprehensive gate, run once on the merged tree and recorded with that
TREE (`mentis_env.py record <rid> tests --evidence <gate log naming the tree>`, written by the
integration entry points before `deploy test`). "Deploy a qualified release" only checks the record:
`deploy test` refuses a release whose tree has no passing record, unless the owner's words are
given (recorded first). An identical tree gated before (PRE_GATED_TREE) is qualified without a
second run. The preflight is one named, versioned list per kind of deploy, and what passed goes
on the serving entry.
"""

from __future__ import annotations

import json
import os
import pathlib
import subprocess
import sys

import pytest

REPO = pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO / "tools" / "env"))
import mentis_env as me  # noqa: E402

sys.path.insert(0, str(REPO))
from tests.test_env_release import _cfg, _doc, _served_in_test  # noqa: E402


def _git(repo, *args):
    return subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True,
                          text=True).stdout.strip()


@pytest.fixture
def world(tmp_path, monkeypatch):
    repo = tmp_path / "src"
    repo.mkdir()
    _git(repo, "init", "-q")
    _git(repo, "config", "user.email", "t@example.invalid")
    _git(repo, "config", "user.name", "t")
    (repo / "a.txt").write_text("one\n", "utf-8")
    _git(repo, "add", "a.txt")
    _git(repo, "commit", "-q", "-m", "one")
    c1 = _git(repo, "rev-parse", "HEAD")
    tree1 = _git(repo, "rev-parse", "HEAD^{tree}")
    # a different commit with the SAME tree (a re-merge of an identical tree)
    c1b = _git(repo, "commit-tree", tree1, "-p", c1, "-m", "same tree")
    (repo / "a.txt").write_text("two\n", "utf-8")
    _git(repo, "commit", "-q", "-am", "two")
    c2 = _git(repo, "rev-parse", "HEAD")
    qual = tmp_path / "qual"
    doc = _doc(tmp_path / "env", qualification={"records": str(qual), "required_for": ["test"]})
    cfg = _cfg(tmp_path, monkeypatch, doc=doc)
    monkeypatch.setattr(me, "integration_dropped", lambda *a, **k: None)
    monkeypatch.setattr(me, "dropped_tests", lambda *a, **k: [])
    monkeypatch.setattr(me, "acceptance_gate", lambda *a, **k: [])
    switched = []
    monkeypatch.setattr(me, "switch", lambda c, name, rid, **k: switched.append((rid, k)) or {"ok": rid})

    def release(rid, commit):
        top = cfg.release_dir(rid)
        (top / "code").mkdir(parents=True)
        (top / "code" / "a.py").write_text("x = 1\n", "utf-8")
        d = {"id": rid, "created_at": "2026-01-01 00:00:00", "description": "d",
             "source": {"commit": commit, "repository": str(repo)}, "runtime": {"packages_sha256": "pk1"},
             "migration": {"schema_target": 2, "min_reader_after": 2}, "components": {},
             "files": me.tree_files(top)}
        (top / "RELEASE.json").write_text(json.dumps(d), "utf-8")
        index = cfg.index()
        index[rid] = me.sha_file(top / "RELEASE.json")
        me.write_json(cfg.releases / "INDEX.json", index)
        return rid

    def log(name, tree, body="test result: ok. 10 passed; 0 failed"):
        p = tmp_path / name
        p.write_text(f"gate log\ntree {tree}\n{body}\n", "utf-8")
        return str(p)

    return type("W", (), dict(cfg=cfg, repo=repo, c1=c1, c1b=c1b, c2=c2, tree1=tree1,
                              tree2=_git(repo, "rev-parse", f"{c2}^{{tree}}"), qual=qual,
                              release=staticmethod(release), log=staticmethod(log), switched=switched))


class A:
    def __init__(self, release, **kw):
        self.release, self.environment = release, "test"
        self.acceptance_override = self.qualification_override = None
        self.owner_approved, self.interrupt_runs, self.migrate = None, False, False
        self.removes_test, self.replaces_integration = [], None
        self.__dict__.update(kw)


class R:
    def __init__(self, release, gate, result, by, evidence):
        self.release, self.gate, self.result, self.by, self.evidence = release, gate, result, by, evidence


def _deploy(w, rid, **kw):
    return me._deploy_locked(w.cfg, w.cfg.env("test"), A(rid, **kw))


def test_an_unqualified_release_is_not_deployed_and_nothing_changes(world):
    rid = world.release("r1", world.c1)
    with pytest.raises(me.Refused, match="not qualified: qualification: no tests recorded for tree"):
        _deploy(world, rid)
    assert world.switched == []


def test_recorded_tests_on_the_tree_qualify_it_and_the_deploy_records_the_preflight(world):
    rid = world.release("r1", world.c1)
    assert me.cmd_record(world.cfg, R(rid, "tests", "pass", "integrate.coord.sh",
                                      world.log("gate.log", world.tree1))) == 0
    recs = me.qualification_records(world.cfg, world.tree1)
    assert len(recs) == 1 and recs[0]["result"] == "pass" and recs[0]["commit"] == world.c1
    assert pathlib.Path(recs[0]["evidence"]).is_file()           # a kept copy, not the caller's file
    # it is the qualification, not the promotion `tests` gate (that is said after TEST verified it)
    assert me.gate_state(world.cfg.acceptance(rid))["tests"] == "missing"
    assert _deploy(world, rid) == 0
    d = world.switched[0][1]["extra"]["deployment"]
    assert d["preflight"] == "deploy test" and d["preflight_version"] == me.PREFLIGHT_VERSION
    assert d["preflight_passed"] == list(me.PREFLIGHT["deploy test"])
    assert "qualified: passing tests recorded for this tree" in d["preflight_passed"]
    assert d["preflight_notes"] == {}


def test_governed_release_check_uses_the_real_preflight_but_never_switches(world, capsys):
    rid = world.release("r1", world.c1)
    with pytest.raises(me.Refused, match="run the gate and `mentis_env.py record"):
        _deploy(world, rid, check_only=True)
    assert world.switched == []

    me.cmd_record(world.cfg, R(rid, "tests", "pass", "integrate.coord.sh",
                               world.log("governed-gate.log", world.tree1)))
    assert _deploy(world, rid, check_only=True) == 0
    assert world.switched == []
    output = capsys.readouterr().out
    checked = json.loads(output[output.rfind('{\n "ok"'):])
    assert checked == {"ok": True, "release": rid, "environment": "test",
                       "preflight": "deploy test"}


def test_check_only_through_main_reclaims_logs_and_switches_nothing(world, monkeypatch, capsys):
    """rev2 F1: the governed operation's preflight is `deploy test RID --check-only` through the
    tool's own command line. It must stop at the checks: no reclaim sweep, no lifecycle entry, no
    switch -- refused or passing."""
    rid = world.release("r1", world.c1)
    reclaimed, logged = [], []
    monkeypatch.setattr(me, "reclaim_after_switch", lambda cfg, what: reclaimed.append(what))
    monkeypatch.setattr(me, "lifecycle_log", lambda *a, **k: logged.append(a))
    argv = ["--config", str(world.cfg.path), "deploy", "test", rid, "--wait-for-runs", "5", "--check-only"]
    assert me.main(argv) == 2                                          # not qualified: refused in words
    assert "run the gate and `mentis_env.py record" in capsys.readouterr().err
    me.cmd_record(world.cfg, R(rid, "tests", "pass", "integrate.coord.sh",
                               world.log("governed-gate.log", world.tree1)))
    logged.clear()
    assert me.main(argv) == 0
    assert (reclaimed, logged, world.switched) == ([], [], [])
    # it carries no owner's words, so there is nothing it could record
    for extra in (["--qualification-override", "words"], ["--acceptance-override", "words"],
                  ["--owner-approved", "words"], ["--interrupt-runs"]):
        assert me.main(argv + extra) == 2
        assert "--check-only only checks" in capsys.readouterr().err
    assert (reclaimed, logged, world.switched) == ([], [], [])
    # the real deploy, unchanged, still reclaims after its switch
    assert me.main(argv[:-1]) == 0
    assert len(world.switched) == 1 and reclaimed == [f"deploy test {rid}"]


def test_only_a_test_environments_launcher_names_the_release_tooling(world):
    """rev2 F3: the governed deploy runs the release tool, Python and environments file that
    started TEST, written into TEST's launcher -- never PATH's Python or the serving release's
    bundled tool and config. Every other environment's launcher empties them."""
    rid = world.release("r1", world.c1)
    cfg = world.cfg
    text = me._launch_cmd(cfg, cfg.env("test"), rid).read_text("utf-8")
    want = {"MENTIS_RELEASE_PYTHON": os.path.abspath(cfg.python),
            "MENTIS_RELEASE_TOOL": os.path.abspath(me.__file__),
            "MENTIS_RELEASE_CONFIG": os.path.abspath(cfg.path),
            "MENTIS_RELEASE_LOGS": os.path.abspath(cfg.state("test") / "governed-releases")}
    for var, value in want.items():
        assert f'set "{var}={value}"' in text, var
    assert str(cfg.release_dir(rid)) not in "".join(want.values())
    prod = me._launch_cmd(cfg, cfg.env("prod"), rid).read_text("utf-8")
    for var in me.RELEASE_TOOLING_VARS:
        assert f'set "{var}="' in prod, var


def test_a_log_that_does_not_name_the_tree_is_no_evidence(world):
    rid = world.release("r2", world.c2)
    with pytest.raises(me.Refused, match="does not name tree"):
        me.cmd_record(world.cfg, R(rid, "tests", "pass", "integrate.coord.sh",
                                   world.log("other.log", world.tree1)))
    with pytest.raises(me.Refused, match="is not one"):
        me.cmd_record(world.cfg, R(rid, "tests", "pass", "integrate.coord.sh", str(world.qual / "nope.log")))
    assert me.qualification_records(world.cfg, world.tree2) == []


def test_an_identical_tree_gated_before_is_qualified_without_a_second_run(world):
    """PRE_GATED_TREE: the record is per tree, so a different commit with the same tree counts."""
    first = world.release("r1", world.c1)
    me.cmd_record(world.cfg, R(first, "tests", "pass", "gate-only run", world.log("g.log", world.tree1)))
    again = world.release("r1b", world.c1b)
    assert me.qualification_blockers(world.cfg, again, "test") == []
    assert _deploy(world, again) == 0
    other = world.release("r2", world.c2)
    assert me.qualification_blockers(world.cfg, other, "test")


def test_the_latest_record_decides_a_failure_after_a_pass_refuses(world):
    rid = world.release("r1", world.c1)
    me.cmd_record(world.cfg, R(rid, "tests", "pass", "x1", world.log("p.log", world.tree1)))
    me.cmd_record(world.cfg, R(rid, "tests", "fail", "x2", world.log("f.log", world.tree1, "1 failed")))
    with pytest.raises(me.Refused, match="latest tests record .* is fail"):
        _deploy(world, rid)
    assert world.switched == []


def test_a_changed_kept_log_no_longer_qualifies(world):
    rid = world.release("r1", world.c1)
    me.cmd_record(world.cfg, R(rid, "tests", "pass", "gate run", world.log("p.log", world.tree1)))
    kept = pathlib.Path(me.qualification_records(world.cfg, world.tree1)[-1]["evidence"])
    kept.write_text(kept.read_text("utf-8") + "edited\n", "utf-8")
    with pytest.raises(me.Refused, match="missing or changed"):
        _deploy(world, rid)


def test_a_damaged_record_refuses(world):
    rid = world.release("r1", world.c1)
    world.qual.mkdir(parents=True, exist_ok=True)
    (world.qual / f"{world.tree1}.jsonl").write_text('{"result": "pass"\n', "utf-8")
    with pytest.raises(me.Refused, match="damaged"):
        _deploy(world, rid)


def test_only_the_owners_recorded_words_override_and_the_deploy_says_so(world):
    rid = world.release("r1", world.c1)
    assert _deploy(world, rid, qualification_override="deploy it, I tested by hand (owner)") == 0
    lines = (world.qual / "overrides.jsonl").read_text("utf-8").splitlines()
    assert json.loads(lines[-1])["owner_words"].startswith("deploy it")
    d = world.switched[0][1]["extra"]["deployment"]
    assert d["preflight_notes"]["qualified: passing tests recorded for this tree"] == "OWNER OVERRIDE recorded"
    with pytest.raises(me.Refused):
        _deploy(world, rid, qualification_override="   ")


def test_after_test_verified_record_tests_is_the_promotion_gate_as_before(world):
    rid = world.release("r1", world.c1)
    _served_in_test(world.cfg, rid)
    me.cmd_record(world.cfg, R(rid, "tests", "pass", "someone", "gate log at somewhere"))
    assert me.gate_state(world.cfg.acceptance(rid))["tests"] == "pass"
    assert me.qualification_records(world.cfg, world.tree1) == []


def test_a_configuration_without_qualification_is_not_gated_and_says_so(tmp_path, monkeypatch, capsys):
    cfg = _cfg(tmp_path, monkeypatch)
    assert me.qualification_gate(cfg, "r-any", "test", "deploy test", None) == (
        [], "not required by this configuration")
    assert "requires no qualification" in capsys.readouterr().err


def test_the_preflight_list_not_the_caller_defines_what_passed():
    with pytest.raises(me.Failed, match="preflight 'deploy test'"):
        me.deployment_record("deploy test", {"release folder intact": ""})
    full = dict.fromkeys(me.PREFLIGHT["promote"], "")
    assert me.deployment_record("promote", full)["preflight_passed"] == list(me.PREFLIGHT["promote"])
    reordered = dict(reversed(list(full.items())))
    with pytest.raises(me.Failed):
        me.deployment_record("promote", reordered)


def test_the_real_configuration_follows_governance_for_test_qualification():
    """Owner brief 2026-12-10: full regression is not a prerequisite for TEST (Workflow
    ent-55a49d75d857); the qualification machinery stays available, nothing requires it for TEST."""
    doc = json.loads((REPO / "tools" / "env" / "environments.json").read_text("utf-8"))
    assert "test" not in doc["qualification"]["required_for"]
    assert set(me.PREFLIGHT) == {"deploy test", "deploy", "promote", "production"}

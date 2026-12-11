"""Build and qualify a release from a Mentis run (demonstration E, item 2, 2026-12-05).

`mentis_env.py release-test --commit C [--qualification-job OP]` is what the integration scripts
did by hand between the push and `deploy test`: C must be on the pushed integration line and
covered by acceptance; the release is built (or an intact one from C reused); it is qualified by
an identical tree's earlier record, or by the configured gate run as a node job whose report the
server wrote on TEST's Brain (read-only). `deploy test <commit>` then deploys the release built
from that commit. Real repository and remote; the binary builds are stubbed.
"""

from __future__ import annotations

import json
import pathlib
import sqlite3
import subprocess
import sys

import pytest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "tools" / "env"))
import mentis_env as me  # noqa: E402

from tests.test_acceptance_gate import OPERATIONAL, _git, world  # noqa: E402,F401
from tests.test_env_release import _doc  # noqa: E402

GATE = [{"name": "workspace tests", "argv": ["cargo", "test", "--workspace", "--locked", "--no-fail-fast", "-q"]}]
RUN = {"execution": "exe-carrier", "participant": "ent-carrier"}


def _act(db, i, act, detail, seq=[0]):
    seq[0] += 1
    con = sqlite3.connect(db)
    con.execute("INSERT INTO operational (id, at, actor, act, about, detail) VALUES (?, ?, 'mentis', ?, '[]', ?)",
                (i, 1000.0 + seq[0], act, json.dumps(detail)))
    con.commit()
    con.close()


@pytest.fixture
def rt(world, tmp_path, monkeypatch):
    brain = tmp_path / "test-brain"
    brain.mkdir()
    con = sqlite3.connect(brain / "corpus.db")
    con.execute(OPERATIONAL)
    con.commit()
    con.close()
    doc = _doc(tmp_path / "env", repo=str(world.repo), acceptance=world.doc,
               qualification={"records": str(tmp_path / "qual"), "required_for": ["test"],
                              "job": {"repo": "mentis", "platform": "linux-x86_64", "steps": GATE,
                                      "requires": ["fixtures:brain-data"]}})
    doc["environments"]["test"]["brain"] = str(brain)
    path = tmp_path / "environments.json"
    path.write_text(json.dumps(doc), "utf-8")
    cfg = me.Config(path)
    built = []

    def build(c, a):
        rid = f"20261205-{a.commit[:7]}-{len(built):08x}"
        top = c.release_dir(rid)
        (top / "code").mkdir(parents=True)
        d = {"id": rid, "created_at": f"2026-12-05 00:00:{len(built):02d}",
             "source": {"commit": a.commit, "repository": str(world.repo)}, "files": {},
             "describe": a.describe, "front_from": a.front_from}
        (top / "RELEASE.json").write_text(json.dumps(d), "utf-8")
        built.append(a)
        print(json.dumps({"built": rid, "commit": a.commit}))
        return 0

    binaries = []
    monkeypatch.setattr(me, "cmd_build", build)
    monkeypatch.setattr(me, "cmd_build_binaries", lambda c, a: binaries.append(a.component) or 0)
    monkeypatch.setattr(me, "verify_release", lambda c, rid: [])
    world.cfg, world.config, world.brain, world.built, world.binaries = cfg, path, brain / "corpus.db", built, binaries

    def job(op, commit, *, steps=GATE, result="succeeded", exits=(0,), platform="linux-x86_64", repo="mentis", env=None,
            requires=("os:linux", "fixtures:brain-data")):
        _act(world.brain, op, "detached-armed", {"job": {"steps": [{**s, "cwd": "."} for s in steps],
                                                         "workspace": {"repo": repo, "commit": commit},
                                                         "platform": platform, "env": env or {},
                                                         "requires": list(requires)}})
        _act(world.brain, f"rep-{op}", "detached-reported", {
            "operation": op, "reported_by": "mentis-job", "result": result,
            "job": {"node": "node-legion-wsl", "outcome": result, "durationMs": 1234,
                    "placed": {"log": "/jobs/logs/x.log"},
                    "steps": [{"name": "workspace tests", "program": "cargo", "exitCode": e,
                               "stdoutTail": "test result: ok. 900 passed; 0 failed"} for e in exits]}})

    def release_test(commit, *jobs, initiated_by=RUN):
        argv = ["--config", str(path), "release-test", "--commit", commit]
        for j in jobs:
            argv += ["--qualification-job", j]
        if initiated_by:
            argv += ["--initiated-by", json.dumps(initiated_by)]
        return me.main(argv)

    world.job, world.release_test = job, release_test
    return world


def _integrated(w, name="lane1"):
    h = w.lane(name)
    w.verdict(h, "ACCEPT")
    w.merge(h)                                      # a clean merge of an accepted head is covered
    assert w.push().returncode == 0
    return _git(w.repo, "rev-parse", "HEAD").stdout.strip()


def test_an_accepted_integrated_commit_is_built_and_qualified_from_its_gate_job(rt, capsys):
    c = _integrated(rt)
    tree = _git(rt.repo, "rev-parse", f"{c}^{{tree}}").stdout.strip()
    rt.job("opr-gate-1", c[:12])
    assert rt.release_test(c, "opr-gate-1") == 0
    out = json.loads(capsys.readouterr().out)
    assert out["qualified"] is True and out["how"] == "built" and out["commit"] == c
    rec = me.qualification_records(rt.cfg, tree)[-1]
    assert rec["result"] == "pass" and rec["release"] == out["built"]
    assert "opr-gate-1" in rec["by"] and "exe-carrier" in rec["by"]
    kept = pathlib.Path(rec["evidence"]).read_text("utf-8")
    assert tree in kept and "node-legion-wsl" in kept and "900 passed" in kept
    assert rt.binaries == ["front"], "no front from this tree existed, so it was built from C"
    # deploy test takes the commit and finds what was built from it
    assert me.release_of(rt.cfg, c[:12]) == out["built"]


def test_a_commit_not_on_the_pushed_line_or_not_accepted_is_never_built(rt, capsys):
    h = rt.lane("lane1")                            # not integrated
    rt.verdict(h, "ACCEPT")
    assert rt.release_test(h) == 2
    assert "is not on origin/test/integration" in capsys.readouterr().err
    c = _integrated(rt, "lane2")
    rt.verdict(rt.lane("lane2-x"), "ACCEPT")
    rt.verdict(c, "CHANGES NEEDED")                  # the batch head rejected after its push
    lane2 = _git(rt.repo, "rev-parse", "lane2").stdout.strip()
    rt.verdict(lane2, "CHANGES NEEDED")
    assert rt.release_test(c) == 2
    assert "not covered by current acceptance" in capsys.readouterr().err
    assert rt.built == []


@pytest.mark.parametrize("bad, why", [
    ({"steps": [{"name": "x", "argv": ["cargo", "test", "-p", "mentis-rules"]}]}, "not the configured qualification gate"),
    ({"platform": "windows-x86_64"}, "the gate runs on"),
    ({"repo": "mars"}, "the gate is of"),
    ({"env": {"CARGO_TARGET_DIR": "/elsewhere"}}, "CARGO_TARGET_DIR"),
    ({"commit": "BASE"}, "a gate is evidence only for the tree it ran on"),
    # B7a (12-05): placed on a node without the Brain-data fixtures the gate's tests read
    ({"requires": ()}, "does not require fixtures:brain-data"),
    ({"requires": ("os:linux",)}, "does not require fixtures:brain-data"),
])
def test_a_job_that_is_not_the_configured_gate_on_this_tree_does_not_qualify(rt, capsys, bad, why):
    c = _integrated(rt)
    commit = rt.base if bad.pop("commit", None) == "BASE" else c
    rt.job("opr-gate-x", commit, **bad)
    assert rt.release_test(c, "opr-gate-x") == 2
    assert why in capsys.readouterr().err
    tree = _git(rt.repo, "rev-parse", f"{c}^{{tree}}").stdout.strip()
    assert me.qualification_records(rt.cfg, tree) == []


def test_a_failed_gate_job_is_recorded_as_a_failure_and_the_release_is_not_qualified(rt, capsys):
    c = _integrated(rt)
    rt.job("opr-gate-f", c, result="failed", exits=(101,))
    assert rt.release_test(c, "opr-gate-f") == 3
    out = json.loads(capsys.readouterr().out)
    assert out["qualified"] is False and out["qualification"][0]["result"] == "fail"
    with pytest.raises(me.Refused, match="not qualified"):
        me._deploy_locked(rt.cfg, rt.cfg.env("test"), type("A", (), dict(
            release=out["built"], environment="test", acceptance_override=None, qualification_override=None,
            owner_approved=None, interrupt_runs=False, migrate=False, removes_test=[],
            replaces_integration=None))())


def test_an_identical_tree_qualified_before_and_an_existing_release_are_reused(rt, capsys):
    c = _integrated(rt)
    rt.job("opr-gate-1", c)
    assert rt.release_test(c, "opr-gate-1") == 0
    first = json.loads(capsys.readouterr().out)
    assert rt.release_test(c) == 0                  # no job named: nothing new needed
    again = json.loads(capsys.readouterr().out)
    assert again["built"] == first["built"] and again["how"].startswith("reused")
    assert again["qualification"] == "an identical tree was qualified before" and len(rt.built) == 1


def test_without_a_job_it_builds_and_says_how_to_qualify(rt, capsys):
    c = _integrated(rt)
    assert rt.release_test(c) == 3
    out = json.loads(capsys.readouterr().out)
    assert out["qualified"] is False and "--qualification-job" in out["qualification"]


def test_a_job_that_has_not_reported_is_not_evidence(rt, capsys):
    c = _integrated(rt)
    assert rt.release_test(c, "opr-never-ran") == 2
    assert "no report of a node job" in capsys.readouterr().err


def test_the_real_configuration_names_a_qualification_gate():
    cfg = me.Config(pathlib.Path(me.__file__).parent / "environments.json")
    spec = me.qualification_job_spec(cfg)
    # The workspace's tests, several test targets at a time (verification performance, 2026-12-11).
    assert spec["repo"] == "mentis" and spec["steps"][0]["argv"][:2] == ["python3", "tools/env/workspace_tests.py"]
    # B7a: the workspace's Brain-data tests (chain_verifier, erasure_differential, writer_stress,
    # door_query_plans, work_status) pass only where R1's Brain fixtures are: a node declares that.
    assert "fixtures:brain-data" in spec["requires"]


def test_the_governed_preflight_checks_and_builds_nothing(rt, capsys):
    c = _integrated(rt)
    assert me.main(["--config", str(rt.config), "release-test", "--commit", c, "--check-only"]) == 0
    out = json.loads(capsys.readouterr().out)
    assert out == {"ok": True, "commit": c, "environment": "test", "preflight": "release-test", "reuses": None}
    assert rt.built == [] and rt.binaries == []
    h = rt.lane("not-integrated")
    rt.verdict(h, "ACCEPT")
    assert me.main(["--config", str(rt.config), "release-test", "--commit", h, "--check-only"]) == 2


def test_a_named_job_is_imported_even_when_the_tree_was_already_qualified(rt, capsys):
    c = _integrated(rt)
    tree = _git(rt.repo, "rev-parse", f"{c}^{{tree}}").stdout.strip()
    rt.job("opr-gate-1", c)
    assert rt.release_test(c, "opr-gate-1") == 0
    capsys.readouterr()
    rt.job("opr-gate-2", c)
    assert rt.release_test(c, "opr-gate-2") == 0
    out = json.loads(capsys.readouterr().out)
    assert out["qualified"] is True and "opr-gate-2" in out["qualification"][0]["by"]
    assert "opr-gate-2" in me.qualification_records(rt.cfg, tree)[-1]["by"]
    # a failing job named for an already-qualified tree is not silently ignored either
    rt.job("opr-gate-3", c, result="failed", exits=(101,))
    assert rt.release_test(c, "opr-gate-3") == 3
    assert json.loads(capsys.readouterr().out)["qualification"][0]["result"] == "fail"


def test_a_refused_import_quotes_the_whole_commit_id(rt, capsys):
    c = _integrated(rt)
    rt.job("opr-gate-x", rt.base)
    assert rt.release_test(c, "opr-gate-x") == 2
    err = capsys.readouterr().err
    assert len(rt.base) == 40 and rt.base in err


def test_a_gate_job_reported_in_another_configured_brain_qualifies_the_tree(rt, tmp_path, monkeypatch, capsys):
    """Owner brief 2026-12-10 (B): Work is coordinated in DAY-TO-DAY, so a qualification job it
    dispatched is reported in DAY-TO-DAY's Brain, not TEST's. The release tool looks in the
    environment's Brain, then in each Brain the acceptance section reads reviews from (read-only)."""
    empty = tmp_path / "empty-brain"
    empty.mkdir()
    con = sqlite3.connect(empty / "corpus.db")
    con.execute(OPERATIONAL)
    con.commit()
    con.close()
    monkeypatch.setattr(me, "_job_brains", lambda cfg, env: [("test", empty), ("day-to-day", rt.brain.parent)])
    c = _integrated(rt)
    rt.job("opr-dd-1", c[:12])
    assert rt.release_test(c, "opr-dd-1") == 0
    assert json.loads(capsys.readouterr().out)["qualified"] is True
    monkeypatch.setattr(me, "_job_brains", lambda cfg, env: [("test", empty)])
    c2 = _integrated(rt, "lane2")
    assert rt.release_test(c2, "opr-dd-1") != 0
    assert "on the Brains of test" in capsys.readouterr().err


def test_the_brains_searched_for_a_job_are_the_environments_then_the_review_brains():
    class C:
        acceptance_doc = {"mentis_reviews": {"brains": [{"environment": "day-to-day", "brain": "X:/dd"},
                                                        {"environment": "test", "brain": "X:/test"}]}}
    assert [n for n, _p in me._job_brains(C(), {"name": "test", "brain": "X:/test"})] == ["test", "day-to-day"]
    C.acceptance_doc = {}
    assert [n for n, _p in me._job_brains(C(), {"name": "test", "brain": "X:/test"})] == ["test"]


def test_release_test_follows_the_roles_acceptance_requires(rt, capsys):
    """Review B1 (2026-12-10): release-test (the governed initiate_release build door) applies
    acceptance as `deploy test` does: with required_for naming only production, an unreviewed
    integrated commit is built for TEST; a recorded, unanswered rejection still refuses."""
    doc = json.loads(rt.config.read_text("utf-8"))
    doc["acceptance"]["required_for"] = ["production"]
    doc["qualification"]["required_for"] = []
    rt.config.write_text(json.dumps(doc), "utf-8")
    h = rt.lane("lane1")
    rt.merge(h)
    # test/integration is no longer a protected ref under this configuration (A); the fixture's
    # hook was installed with the older settings, so this push stands in for an ungated one
    _git(rt.repo, "push", "-q", "--no-verify", "origin", "HEAD:test/integration")
    c = _git(rt.repo, "rev-parse", "HEAD").stdout.strip()
    assert rt.release_test(c) == 0, capsys.readouterr().err
    capsys.readouterr()
    rt.verdict(h, "CHANGES NEEDED")
    rt.built.clear()
    for r in me.Config(rt.config).all_releases():
        me.shutil.rmtree(me.Config(rt.config).release_dir(r["id"]))
    assert rt.release_test(c) == 2
    assert "a reviewer rejected a commit" in capsys.readouterr().err
    assert rt.built == []

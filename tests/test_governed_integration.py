"""Integration by Mentis (demonstration E, 2026-12-05): `mentis_env.py integrate-test --commit C`.

A governed run (initiate_release, action "integrate", granted on its Work) moves TEST's
integration branch on the remote forward to an ACCEPTed commit: a fast-forward only, gated by
the same acceptance check as every protected push, pushed through the repository's installed
pre-push hook (which checks again at the moment of the push), never main. Real repository, real
bare remote, the real installed hook.
"""

from __future__ import annotations

import json
import pathlib
import subprocess
import sys

import pytest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "tools" / "env"))
import acceptance as ac  # noqa: E402
import mentis_env as me  # noqa: E402

from tests.test_acceptance_gate import _git, _remote_head, world  # noqa: E402,F401
from tests.test_env_release import _doc  # noqa: E402

RUN = {"execution": "exe-carrier", "participant": "ent-carrier", "work": "opr-work"}


@pytest.fixture
def it(world, tmp_path):
    doc = _doc(tmp_path / "env", repo=str(world.repo), acceptance=world.doc)
    path = tmp_path / "environments.json"
    path.write_text(json.dumps(doc), "utf-8")
    world.config = path
    world.cfg = me.Config(path)

    def integrate(commit, **kw):
        argv = ["--config", str(path), "integrate-test", "--commit", commit]
        if kw.get("initiated_by"):
            argv += ["--initiated-by", json.dumps(kw["initiated_by"])]
        return me.main(argv)

    def log():
        p = me._integrations_log(world.cfg)
        return [json.loads(x) for x in p.read_text("utf-8").splitlines()] if p.exists() else []

    world.integrate, world.log = integrate, log
    return world


def test_an_accepted_fast_forward_is_integrated_and_the_run_that_asked_is_recorded(it, capsys):
    h = it.lane("lane1")
    it.verdict(h, "ACCEPT")
    assert it.integrate(h, initiated_by=RUN) == 0
    assert _remote_head(it) == h
    last = it.log()[-1]
    assert last["result"] == "integrated" and last["from"] == it.base and last["to"] == h
    assert last["initiated_by"] == {**RUN, "through": "initiate_release"}
    assert json.loads(capsys.readouterr().out)["pushed"] is True


def test_an_unaccepted_commit_is_refused_and_nothing_is_pushed(it, capsys):
    h = it.lane("lane1")
    assert it.integrate(h, initiated_by=RUN) == 2
    assert _remote_head(it) == it.base
    assert "has no current ACCEPT" in capsys.readouterr().err
    assert it.log()[-1]["result"] == "refused"
    it.verdict(h, "ACCEPT")
    it.verdict(h, "CHANGES NEEDED")
    assert it.integrate(h) == 2 and _remote_head(it) == it.base


def test_only_a_fast_forward_and_never_a_rewind(it, capsys):
    a = it.lane("lane1")
    it.verdict(a, "ACCEPT")
    assert it.integrate(a) == 0
    b = it.lane("lane2", start=it.base)                 # does not contain what the branch holds now
    it.verdict(b, "ACCEPT")
    assert it.integrate(b) == 2
    assert "fast-forward only" in capsys.readouterr().err
    assert it.integrate(it.base) == 2, "going back is not a fast-forward either"
    assert _remote_head(it) == a
    assert it.integrate(a) == 0 and it.log()[-1]["result"] == "integrated"     # already there
    assert "already there" in capsys.readouterr().out


def test_the_installed_hook_still_decides_at_the_push(it, monkeypatch, capsys):
    """Even if this tool's own check were wrong, the installed hook (an installed copy of the
    gate, run by git) refuses the push."""
    h = it.lane("lane1")
    monkeypatch.setattr(ac, "uncovered", lambda *a, **k: [])
    monkeypatch.setattr(ac, "ci_blockers", lambda *a, **k: [])
    assert it.integrate(h) == 2
    assert _remote_head(it) == it.base
    err = capsys.readouterr().err
    assert "push" in err and "ACCEPTANCE GATE" in err
    assert it.log()[-1]["result"] == "push refused"


def test_without_the_hook_in_force_nothing_is_pushed(it, capsys):
    h = it.lane("lane1")
    it.verdict(h, "ACCEPT")
    common = pathlib.Path(_git(it.repo, "rev-parse", "--path-format=absolute", "--git-common-dir").stdout.strip())
    (common / "hooks" / "pre-push").unlink()
    assert it.integrate(h) == 2
    assert "hook is not in force" in capsys.readouterr().err and _remote_head(it) == it.base


def test_main_or_a_production_source_branch_is_never_moved(it, tmp_path, capsys):
    h = it.lane("lane1")
    it.verdict(h, "ACCEPT")
    doc = json.loads(it.config.read_text("utf-8"))
    doc["environments"]["test"]["integration_branch"] = "main"
    it.config.write_text(json.dumps(doc), "utf-8")
    assert it.integrate(h) == 2
    assert "never moved from here" in capsys.readouterr().err
    assert _git(it.remote, "branch", "--list", "main").stdout.strip() == ""


def test_an_unreadable_initiator_or_commit_is_refused_before_anything(it, capsys):
    h = it.lane("lane1")
    it.verdict(h, "ACCEPT")
    assert me.main(["--config", str(it.config), "integrate-test", "--commit", h,
                    "--initiated-by", json.dumps({"runtime": "x"})]) == 2
    assert me.main(["--config", str(it.config), "integrate-test", "--commit=zz-not-a-commit"]) == 2
    assert _remote_head(it) == it.base

"""What keeps integrated work on TEST (owner, 2026-11-28; evidence/systemic-2026-11-28/A-reversions.md).

Against a real repository and a real remote: a TEST deploy serves only commits on the pushed
integration branch; a branch that no longer holds what TEST serves refuses the next deploy; one
switch of an environment runs at a time; only the integration branch's copy of the tool switches
a test environment.
"""

from __future__ import annotations

import os
import pathlib
import subprocess

import pytest

from tests.test_release_contract import me


def _git(cwd, *args):
    return subprocess.run(["git", "-C", str(cwd), *args], capture_output=True, text=True,
                          check=True).stdout.strip()


class _Cfg:
    """The few things the guards read from a configuration."""

    def __init__(self, repo, state):
        self.repo, self._state = repo, state
        self.releases_by_id, self.serving_doc = {}, {}

    def env(self, name):
        return {"name": name, "role": "test"}

    def state(self, name):
        return self._state / name

    def release(self, rid):
        if rid not in self.releases_by_id:
            raise me.Refused(f"no release {rid}")
        return {"source": {"commit": self.releases_by_id[rid]}}

    def serving(self, name):
        return self.serving_doc


@pytest.fixture
def world(tmp_path):
    remote = tmp_path / "remote.git"
    subprocess.run(["git", "init", "--bare", "-q", str(remote)], check=True)
    repo = tmp_path / "repo"
    subprocess.run(["git", "init", "-q", "-b", "test/integration", str(repo)], check=True)
    _git(repo, "config", "user.email", "t@t")
    _git(repo, "config", "user.name", "t")
    (repo / "a.txt").write_text("1\n")
    _git(repo, "add", ".")
    _git(repo, "commit", "-qm", "base")
    _git(repo, "remote", "add", "origin", str(remote))
    _git(repo, "push", "-q", "origin", "test/integration")
    cfg = _Cfg(repo, tmp_path / "env")

    def commit(msg, *, push=False, branch=None):
        if branch:
            _git(repo, "checkout", "-q", "-B", branch)
        (repo / "a.txt").write_text((repo / "a.txt").read_text() + msg + "\n")
        _git(repo, "commit", "-qam", msg)
        if push:
            _git(repo, "push", "-q", "origin", "HEAD:test/integration")
        return _git(repo, "rev-parse", "HEAD")

    return cfg, repo, commit


def test_a_commit_on_the_pushed_integration_branch_may_be_deployed(world):
    cfg, repo, commit = world
    c = commit("integrated", push=True)
    cfg.releases_by_id["r1"] = c
    assert me.off_integration(cfg, "test", "r1") is None


def test_a_local_only_commit_is_refused_however_it_contains_what_test_serves(world):
    """The live case of 2026-11-28: TEST served a commit that existed only in one checkout."""
    cfg, repo, commit = world
    served = commit("served", push=True)
    local = commit("only here")
    cfg.releases_by_id.update(serving=served, candidate=local)
    cfg.serving_doc = {"current": {"release": "serving"}}
    why = me.off_integration(cfg, "test", "candidate")
    assert why and "not on origin/test/integration" in why and "preview" in why


def test_a_branch_that_no_longer_holds_what_test_serves_refuses_the_next_deploy(world):
    cfg, repo, commit = world
    base = _git(repo, "rev-parse", "HEAD")
    served = commit("served before", push=True)
    # the branch is rewound past what TEST serves, and a new commit pushed on top
    _git(repo, "reset", "-q", "--hard", base)
    after = commit("after a rewind")
    _git(repo, "push", "-q", "--force", "origin", "HEAD:test/integration")
    cfg.releases_by_id.update(serving=served, candidate=after)
    cfg.serving_doc = {"current": {"release": "serving"}}
    why = me.off_integration(cfg, "test", "candidate")
    assert why and "no longer contains what test serves" in why


def test_an_unreadable_integration_branch_refuses(world, tmp_path):
    cfg, repo, commit = world
    _git(repo, "remote", "set-url", "origin", str(tmp_path / "nowhere.git"))
    cfg.releases_by_id["r1"] = _git(repo, "rev-parse", "HEAD")
    assert "could not be read" in me.off_integration(cfg, "test", "r1")


def test_one_switch_at_a_time(world):
    cfg, _, _ = world
    with me._EnvLock(cfg, "test", "first"):
        with pytest.raises(me.Refused, match="another switch of this environment is in progress"):
            with me._EnvLock(cfg, "test", "second"):
                pass
    # released: the next one takes it
    with me._EnvLock(cfg, "test", "third"):
        assert (cfg.state("test") / "switch.lock").is_file()
    assert not (cfg.state("test") / "switch.lock").exists()


def test_a_lock_left_by_a_process_that_is_gone_is_replaced(world, monkeypatch):
    cfg, _, _ = world
    path = cfg.state("test") / "switch.lock"
    path.parent.mkdir(parents=True)
    path.write_text('{"pid": 999999, "what": "crashed deploy"}')
    monkeypatch.setattr(me, "_pid_alive", lambda pid: False)
    with me._EnvLock(cfg, "test", "after a crash"):
        assert "after a crash" in path.read_text()


def test_only_the_integration_branchs_copy_of_the_tool_switches_test(world, monkeypatch):
    cfg, repo, commit = world
    tool = repo / "tools" / "env" / "mentis_env.py"
    tool.parent.mkdir(parents=True)
    tool.write_bytes(pathlib.Path(me.__file__).read_bytes())
    _git(repo, "add", ".")
    _git(repo, "commit", "-qm", "the tool")
    _git(repo, "push", "-q", "origin", "HEAD:test/integration")
    _git(repo, "fetch", "-q", "origin")
    assert me.tool_differs(cfg, cfg.env("test")) is None
    tool.write_text("# an older copy\n")
    _git(repo, "commit", "-qam", "an older tool")
    _git(repo, "push", "-q", "origin", "HEAD:test/integration")
    _git(repo, "fetch", "-q", "origin")
    assert "not the one on origin/test/integration" in me.tool_differs(cfg, cfg.env("test"))


# -- delivered behaviour stays protected by its tests ------------------------------------------


def _releases(tmp_path, spec):
    class C:
        def release_dir(self, rid):
            return tmp_path / "releases" / rid
    for rid, files in spec.items():
        for rel, text in files.items():
            p = tmp_path / "releases" / rid / "code" / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(text, "utf-8")
    return C()


def test_a_release_that_keeps_every_test_passes(tmp_path):
    cfg = _releases(tmp_path, {
        "old": {"tests/test_a.py": "def test_badge():\n    pass\n"},
        "new": {"tests/test_a.py": "def test_badge():\n    pass\n\ndef test_more():\n    pass\n"}})
    assert me.dropped_tests(cfg, "new", "old") == []


def test_a_release_that_drops_a_test_is_named_and_can_say_so(tmp_path):
    """A change inside the integration line removed behaviour and the test that held it."""
    cfg = _releases(tmp_path, {
        "old": {"tests/test_a.py": "def test_badge():\n    pass\n",
                "apps/fluid-web/tests/badge_unit.ts": "x"},
        "new": {"tests/test_a.py": "def test_other():\n    pass\n"}})
    assert me.dropped_tests(cfg, "new", "old") == [
        "apps/fluid-web/tests/badge_unit.ts", "tests/test_a.py::test_badge"]
    assert me.dropped_tests(cfg, "new", "old", removes=[
        "tests/test_a.py::test_badge", "apps/fluid-web/tests/badge_unit.ts"]) == []
    assert me.dropped_tests(cfg, "new", None) == []

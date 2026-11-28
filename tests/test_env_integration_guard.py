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


# -- delivered behaviour that must still be present --------------------------------------------


def _release_with(tmp_path, files):
    class C:
        def release_dir(self, rid):
            return tmp_path / "releases" / rid
    for rel, text in files.items():
        p = tmp_path / "releases" / "r" / "code" / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, "utf-8")
    return C()


MANIFEST = ('{"format": 1, "features": ['
            '{"name": "badge", "since": "d", "kind": "dist", "text": "Puck badge"},'
            '{"name": "fn", "since": "d", "kind": "code", "path": "m/a.py", "text": "def kept"}]}')


def test_a_release_that_still_has_its_features_passes(tmp_path):
    cfg = _release_with(tmp_path, {"tools/env/features.json": MANIFEST, "m/a.py": "def kept(): pass\n",
                                   "apps/fluid-web/dist/assets/x.js": "...'Puck badge'..."})
    assert me.missing_features(cfg, "r") == []


def test_a_release_that_lost_delivered_behaviour_is_named(tmp_path):
    """A change inside the integration line removed it; every commit is still in the history."""
    cfg = _release_with(tmp_path, {"tools/env/features.json": MANIFEST, "m/a.py": "def other(): pass\n",
                                   "apps/fluid-web/dist/assets/x.js": "no badge here"})
    gone = me.missing_features(cfg, "r")
    assert [g.split()[0] for g in gone] == ["badge", "fn"]
    assert me.missing_features(cfg, "r", removes=["badge", "fn"]) == []


def test_the_integration_branchs_manifest_holds_today(tmp_path):
    """Every probe in the manifest is present in this checkout's own code (dist probes are
    checked against built releases at deploy)."""
    import json
    top = pathlib.Path(me.__file__).resolve().parents[2]
    doc = json.loads((top / "tools" / "env" / "features.json").read_text("utf-8"))
    for f in doc["features"]:
        if f["kind"] == "code":
            assert f["text"] in (top / f["path"]).read_text("utf-8"), f["name"]


def test_a_release_that_drops_a_feature_and_its_entry_is_still_refused(tmp_path):
    """Review E-6: what the serving release promised counts too."""
    class C:
        def release_dir(self, rid):
            return tmp_path / "releases" / rid
    for rid, files in {"old": {"tools/env/features.json": MANIFEST, "m/a.py": "def kept(): pass\n",
                               "apps/fluid-web/dist/assets/x.js": "Puck badge"},
                       "new": {"tools/env/features.json": '{"format": 1, "features": []}',
                               "m/a.py": "def other(): pass\n",
                               "apps/fluid-web/dist/assets/x.js": "nothing"}}.items():
        for rel, text in files.items():
            p = tmp_path / "releases" / rid / "code" / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(text, "utf-8")
    assert me.missing_features(C(), "new") == []
    assert [g.split()[0] for g in me.missing_features(C(), "new", also="old")] == ["badge", "fn"]

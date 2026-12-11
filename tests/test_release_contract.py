"""The DAY-TO-DAY deployment contract (tools/env/mentis_env.py, "the deployment contract").

"Deploy to DAY-TO-DAY" is the whole lifecycle: committed, integrated into main, main pushed and
confirmed on the remote, artifacts built from those exact commits, tests and independent review
passed, verified on TEST, promoted without interrupting work, production verified.

These run against REAL Git repositories (a working clone and a bare remote, both made here), so
"on the remote main" is asked of a remote, not stubbed. Only starting and stopping servers is
replaced; the full path with real servers is the rehearsal.
"""

import io
import json
import os
import pathlib
import subprocess
import sys
import tarfile

import pytest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "tools" / "env"))
import mentis_env as me  # noqa: E402


def git(repo, *args):
    r = subprocess.run(["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                        "-c", "commit.gpgsign=false", *args], capture_output=True, text=True)
    assert r.returncode == 0, (args, r.stderr)
    return r.stdout.strip()


def _repo(tmp_path, name, files):
    """A working clone with one commit on main, pushed to its own bare remote."""
    remote, work = tmp_path / f"{name}-remote.git", tmp_path / name
    subprocess.run(["git", "init", "-q", "--bare", "-b", "main", str(remote)], check=True)
    subprocess.run(["git", "init", "-q", "-b", "main", str(work)], check=True)
    git(work, "config", "core.autocrlf", "false")
    git(work, "remote", "add", "origin", str(remote))
    commit(work, files, "first")
    git(work, "push", "-q", "origin", "main")
    return work, remote


def commit(work, files, subject):
    for rel, text in files.items():
        p = work / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_bytes(text.encode())
    git(work, "add", "-A")
    git(work, "commit", "-q", "-m", subject)
    return git(work, "rev-parse", "HEAD")


class World:
    """Two repositories with remotes, an environments file, and what the stubbed servers serve."""

    def __init__(self, tmp_path, monkeypatch):
        self.mentis, self.mentis_remote = _repo(tmp_path, "mentis", {
            "mentis/a.py": "x = 1\n", "apps/fluid-web/src.ts": "ui\n", "crates/front.rs": "fn main() {}\n",
            "tools/release_modernize/route-table.json": "{}\n"})
        self.mars, self.mars_remote = _repo(tmp_path, "mars", {"rust/mars.rs": "fn main() {}\n"})
        root = tmp_path / "env"

        def env(name, role, port):
            return {"role": role, "label": name.upper(), "port": port, "private_port": port + 1,
                    "brain": str(root / name / "brain"), "workspace": str(root / name / "ws"),
                    "run_dir": str(root / name / "run"), "agents": False}
        path = tmp_path / "environments.json"
        path.write_text(json.dumps({
            "format": 1, "root": str(root), "python": sys.executable, "repo": str(self.mentis),
            "sources": {"mars": {"repo": str(self.mars)}},
            "environments": {"prod": env("prod", "production", 11), "test": env("test", "test", 13)}}), "utf-8")
        monkeypatch.setattr(me, "packages_digest", lambda python: "pk1")
        me._REMOTE_SEEN.clear()
        self.cfg = me.Config(path)
        for name in ("prod", "test"):
            brain = pathlib.Path(self.cfg.env(name)["brain"])
            brain.mkdir(parents=True)
            (brain / "corpus.db").write_bytes(b"")
        # WHAT AN ENVIRONMENT SERVES IS ALWAYS A RELEASE ON RECORD, as it is for a real one: a
        # test that says an environment serves "before" gets a recorded release of that name,
        # built from the commit the repository is at then.
        world = self

        class Serves(dict):
            def __setitem__(self, name, rid):
                if rid and not (world.cfg.release_dir(rid) / "RELEASE.json").is_file():
                    world.release(git(world.mentis, "rev-parse", "HEAD"), rid,
                                  mars=f"mars of {rid}".encode())
                super().__setitem__(name, rid)
        self.serves = Serves({"prod": None, "test": None})
        self.runs = {"prod": 0, "test": 0}
        self.started = []
        monkeypatch.setattr(me, "_migrate_plan", lambda c, e, r: {
            "exit": 0, "plan": {"migrations": [], "problems": [], "breaking": []}, "stderr": ""})
        def observe(c, name):
            e = c.env(name)
            return {"environment": name, "label": e["label"], "role": e["role"], "url": "http://x",
                    "up": self.is_up(name), "serves_release": self.serving(name), "brain": e["brain"],
                    "launched_from_release_folder": True, "notes": [],
                    "components": {"backend": {"digest": "b", "commit_at_start": "c", "pid": 1},
                                   "frontend": {"digest": "f"}, "front": {"sha256": "s"},
                                   "mars": {"sha256": "m"}}}
        monkeypatch.setattr(me, "observe", observe)
        monkeypatch.setattr(me, "_answering", lambda e: self.is_up(e["name"]))
        monkeypatch.setattr(me, "_open_runs", lambda e: self.runs[e["name"]])
        self.rows = {"prod": None, "test": None}     # what /api/working lists (None: could not say)
        monkeypatch.setattr(me, "_open_rows", lambda e: self.rows[e["name"]])
        self.unheld = {"prod": {}, "test": {}}       # run id -> when it started
        self.server_started = 5000.0
        monkeypatch.setattr(me, "_server_started", lambda e: self.server_started)
        self.stop_says = ["stopped"]
        monkeypatch.setattr(me, "stop_env", lambda c, e: list(self.stop_says))
        monkeypatch.setattr(me, "_unheld", lambda e: None if self.unheld[e["name"]] is None
                            else dict(self.unheld[e["name"]]))
        monkeypatch.setattr(me, "_verified_on", lambda c, name, rid: None)

        def start(c, e, rid, wait=300):
            self.serves[e["name"]] = rid
            self.started.append((e["name"], rid))
        monkeypatch.setattr(me, "start_env", start)
        self.mars_commit = git(self.mars, "rev-parse", "HEAD")
        self.front_commit = git(self.mentis, "rev-parse", "HEAD")
        self.release(self.front_commit, self.INITIAL, mars=b"mars-initial", ui="<html>initial</html>")

    def is_up(self, name):
        """Production answers once something was started on it; TEST always does."""
        return name == "test" or self.serves[name] is not None

    #: what TEST serves when a test has put nothing there: a recorded release, as a real TEST
    #: always serves one, built from the repository's first commit (an ancestor of everything)
    INITIAL = "r-initial"

    def serving(self, name):
        return self.serves[name] or (self.INITIAL if name == "test" else None)

    def binary(self, component, content: bytes, commit, repo, how="built by this tool"):
        """What `build-binaries` records for a file it built from `commit`."""
        import hashlib
        sha = hashlib.sha256(content).hexdigest()
        known = me.binaries(self.cfg)
        known[sha] = {"component": component, "commit": commit, "repository": str(repo), "how": how}
        me.write_json(self.cfg.releases / "BINARIES.json", known)
        return content

    def release(self, commit, rid, *, dist="built", tamper=None, mars=b"mars-1", front=b"front-1",
                launcher=b"launch-1", register=True, ui="<html>ui</html>"):
        """A release folder as `build` makes one: `git archive` of the commit, an interface, the
        three binaries, and a manifest recorded in the index."""
        cfg = self.cfg
        top = cfg.release_dir(rid)
        code = top / "code"
        code.mkdir(parents=True)
        tar = subprocess.run(["git", "-C", str(self.mentis), "archive", "--format=tar", commit],
                             capture_output=True, check=True).stdout
        with tarfile.open(fileobj=io.BytesIO(tar)) as t:
            t.extractall(code, filter="data")
        d = code / "apps" / "fluid-web" / "dist"
        d.mkdir(parents=True)
        (d / "index.html").write_text(ui, "utf-8")
        identity = {"commit": commit, "dirty": False}
        (d / "build-identity.json").write_text(json.dumps(identity), "utf-8")
        (code / "BUILD.json").write_text(json.dumps({"release": rid}), "utf-8")
        (top / "bin").mkdir()
        if register:
            self.binary("mars", mars, self.mars_commit, self.mars)
            self.binary("front", front, self.front_commit, self.mentis)
            self.binary("launcher", launcher, self.front_commit, self.mentis)
        (top / "bin" / "mars.exe").write_bytes(mars)
        (top / "bin" / "mentis-server.exe").write_bytes(front)
        (top / "bin" / "mentis-launch.exe").write_bytes(launcher)
        if tamper:
            tamper(code)
        doc = {"id": rid, "created_at": f"2026-01-01 00:00:{len(cfg.all_releases()):02d}", "description": "d",
               "source": {"commit": commit}, "runtime": {"packages_sha256": "pk1"},
               "migration": {"schema_target": 2, "min_reader_after": 2},
               "components": {
                   "frontend": {"digest": me.dist_digest(d), "how": dist,
                                "build_identity": identity if dist == "built" else None},
                   "front": {"sha256": me.sha_file(top / "bin" / "mentis-server.exe")},
                   "launcher": {"sha256": me.sha_file(top / "bin" / "mentis-launch.exe")},
                   "mars": {"sha256": me.sha_file(top / "bin" / "mars.exe")}},
               "files": me.tree_files(top)}
        (top / "RELEASE.json").write_text(json.dumps(doc), "utf-8")
        index = cfg.index()
        index[rid] = me.sha_file(top / "RELEASE.json")
        me.write_json(cfg.releases / "INDEX.json", index)
        return rid

    def accepted(self, rid, **over):
        """Served and verified in TEST, serving there now, every gate passed."""
        acc = self.cfg.acceptance(rid)
        if not acc["served_in"]:
            acc["served_in"].append({"environment": "test", "role": "test", "verified": True,
                                     "at": "2026-01-01 00:00:00", "python_packages": "pk1",
                                     "non_path_launch_settings": me.non_path_launch_settings(
                                         self.cfg, "test")})
        for gate in me.GATES:
            result = over.get(gate, "pass")
            if result:
                acc["records"].append({"gate": gate, "result": result, "by": "t", "evidence": "e",
                                       "at": me.now()})
        self.cfg.save_acceptance(rid, acc)
        self.serves["test"] = rid

    def remote_main(self, remote=None):
        return git(remote or self.mentis_remote, "rev-parse", "refs/heads/main")


class Args:
    def __init__(self, **kw):
        self.environment = None
        self.owner_approved = None
        self.interrupt_runs = False
        self.migrate = False
        self.to = None
        self.main_ahead_ok = None
        self.emergency = None
        self.json = False
        self.__dict__.update(kw)


@pytest.fixture
def w(tmp_path, monkeypatch):
    # the integration-branch and tool checks: tests/test_env_integration_guard.py
    monkeypatch.setattr(me, "off_integration", lambda c, name, rid: None)
    monkeypatch.setattr(me, "tool_differs", lambda c, env: None)
    return World(tmp_path, monkeypatch)


def head(w):
    return git(w.mentis, "rev-parse", "HEAD")


# -- 1. the source must be on the REMOTE main -----------------------------------------

def test_a_candidate_whose_source_is_only_on_a_branch_is_refused(w):
    git(w.mentis, "checkout", "-q", "-b", "candidate")
    c = commit(w.mentis, {"mentis/a.py": "x = 2\n"}, "candidate work")
    rid = w.release(c, "r-branch")
    w.accepted(rid)
    with pytest.raises(me.Refused, match=r"is not on origin/main"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes"))
    assert w.started == [], "nothing was switched"


def test_merged_locally_but_not_pushed_is_still_refused_because_the_remote_is_asked(w):
    c = commit(w.mentis, {"mentis/a.py": "x = 2\n"}, "on local main only")
    assert git(w.mentis, "rev-parse", "refs/heads/main") == c
    # even a local origin/main that claims it is no evidence: the remote itself is asked
    git(w.mentis, "update-ref", "refs/remotes/origin/main", c)
    rid = w.release(c, "r-unpushed")
    w.accepted(rid)
    with pytest.raises(me.Refused, match=r"is not on origin/main"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes"))
    life = me.lifecycle(w.cfg, rid)
    assert life["stages"][1]["done"] and not life["stages"][2]["done"], "integrated, not pushed"


def test_a_binary_built_from_a_commit_that_is_not_on_its_remote_main_is_refused(w):
    git(w.mars, "checkout", "-q", "-b", "fix")
    fix = commit(w.mars, {"rust/mars.rs": "fn main() { fixed() }\n"}, "a fix on a branch")
    w.mars_commit = fix
    rid = w.release(head(w), "r-mars-branch", mars=b"mars-fix")
    w.accepted(rid)
    with pytest.raises(me.Refused, match=r"mars \(built from .*is not on origin/main"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes"))


def test_an_unreachable_remote_is_not_known_and_not_known_refuses(w, monkeypatch):
    rid = w.release(head(w), "r1")
    w.accepted(rid)
    git(w.mentis, "remote", "set-url", "origin", str(w.mentis_remote) + "-gone")
    blockers = me.promotion_blockers(w.cfg, rid)
    assert any("could not be read from the remote" in b for b in blockers)


# -- 2. artifacts must be the commit's ------------------------------------------------

def test_code_that_is_not_the_commits_content_is_refused_even_with_a_consistent_manifest(w):
    def change(code):
        (code / "mentis" / "a.py").write_text("x = 'not what was committed'\n", "utf-8")
        (code / "mentis" / "extra.py").write_text("y = 1\n", "utf-8")
    rid = w.release(head(w), "r-tampered", tamper=change)
    w.accepted(rid)
    assert me.verify_release(w.cfg, rid) == [], "the folder matches its own manifest"
    blockers = me.promotion_blockers(w.cfg, rid)
    assert any("code is not commit" in b and "code/mentis/a.py is not the commit's content" in b
               and "code/mentis/extra.py is not in the commit" in b for b in blockers), blockers


def test_a_binary_nobody_built_from_a_commit_is_refused_whatever_it_is_called(w):
    rid = w.release(head(w), "r-unknown-bin", mars=b"some mars.exe", register=False)
    w.binary("front", b"front-1", w.front_commit, w.mentis)
    w.binary("launcher", b"launch-1", w.front_commit, w.mentis)
    w.accepted(rid)
    with pytest.raises(me.Refused, match="mars .* is not a binary this tool built from a commit"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes"))
    life = me.lifecycle(w.cfg, rid)
    assert not life["stages"][2]["done"] and not life["stages"][3]["done"],         "a binary of unknown source is neither on a remote main nor built from a commit"
    # and an emergency exception does not make an unidentified binary acceptable
    with pytest.raises(me.Refused, match="is not a binary this tool built from a commit"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes", emergency="now"))


def test_an_adopted_interface_counts_only_when_an_intact_release_built_the_same_tree(w):
    c = head(w)
    adopted = w.release(c, "r-adopted", dist="adopted")
    w.accepted(adopted)
    assert any("adopted" in b for b in me.promotion_blockers(w.cfg, adopted))
    w.release(c, "r-built", mars=b"mars-other")
    me._REMOTE_SEEN.clear()
    assert not any("adopted" in b for b in me.promotion_blockers(w.cfg, adopted))
    # the interface's source changed: the same bytes are no longer this commit's interface
    c2 = commit(w.mentis, {"apps/fluid-web/src.ts": "ui 2\n"}, "interface changed")
    git(w.mentis, "push", "-q", "origin", "main")
    later = w.release(c2, "r-adopted-later", dist="adopted")
    assert any("adopted" in f["text"] for f in me.contract_findings(w.cfg, later))


def test_build_reuses_an_interface_only_an_intact_release_built_clean_from_the_same_tree(w):
    """Performance (2026-12-10): `build` takes the interface an intact release built clean from a
    commit with this commit's apps/fluid-web tree, instead of npm ci && npm run build again.
    Exactly what frontend_matches_commit accepts; anything else is built."""
    first = head(w)
    built = w.release(first, "r-ui-built", ui="<html>built once</html>")
    rust_only = commit(w.mentis, {"crates/front.rs": "fn main() { rust_only() }\n"}, "Rust only")
    assert me._reusable_dist(w.cfg, rust_only) == {
        "release": built, "built_from": first,
        "apps_fluid_web_tree": git(w.mentis, "rev-parse", f"{rust_only}:apps/fluid-web")}
    # the reused bytes pass the contract's interface check for a release of the later commit
    def copied(code):          # as `build` does: the built release's dist, byte for byte
        target = code / "apps" / "fluid-web" / "dist"
        me.shutil.rmtree(target)
        me.shutil.copytree(w.cfg.release_dir(built) / "code" / "apps" / "fluid-web" / "dist", target)
    later = w.release(rust_only, "r-ui-reused", dist="reused", tamper=copied)
    assert not me.frontend_matches_commit(w.cfg, later)
    # bytes that were adopted rather than built are passed over, and so is a release not intact
    other = commit(w.mentis, {"mentis/a.py": "x = 3\n"}, "Python only")
    w.release(other, "r-ui-adopted", dist="adopted")
    assert me._reusable_dist(w.cfg, other)["release"] == built, "the adopted one is passed over"
    index = w.cfg.release_dir(built) / "code" / "apps" / "fluid-web" / "dist" / "index.html"
    index.chmod(0o666)
    index.write_text("tampered", "utf-8")
    found = me._reusable_dist(w.cfg, other)
    assert found and found["release"] not in (built, "r-ui-reused", "r-ui-adopted"), \
        "a release that is not intact is not a source (the older intact one is)"
    assert not me.verify_release(w.cfg, found["release"])
    # a different interface tree is never reused
    ui_change = commit(w.mentis, {"apps/fluid-web/src.ts": "ui 2\n"}, "interface changed")
    assert me._reusable_dist(w.cfg, ui_change) is None


def test_a_front_older_than_the_commits_crates_needs_its_recorded_reason(w):
    c2 = commit(w.mentis, {"crates/front.rs": "fn main() { new() }\n"}, "front source changed")
    git(w.mentis, "push", "-q", "origin", "main")
    rid = w.release(c2, "r-old-front")
    assert any("at the release's commit is different" in f["text"]
               for f in me.contract_findings(w.cfg, rid))


@pytest.mark.parametrize("path", ["Cargo.lock", "Cargo.toml", ".cargo/config.toml", "rust-toolchain.toml"])
def test_a_front_is_another_commits_only_when_everything_it_is_built_from_is_the_same(w, path):
    """Verification performance (2026-12-10): crates/ alone was compared, so a dependency bump
    (Cargo.lock) or a changed crt-static setting (.cargo/config.toml) kept an older front as this
    commit's. Every FRONT_INPUTS path counts; a change outside them (docs) does not."""
    base = head(w)
    docs = commit(w.mentis, {"docs/x.md": "words\n"}, "docs only")
    assert me.same_front_inputs(w.mentis, base, docs) is True
    changed = commit(w.mentis, {path: "changed\n"}, f"{path} changed")
    assert me.same_front_inputs(w.mentis, base, changed) is False
    git(w.mentis, "push", "-q", "origin", "main")
    rid = w.release(changed, "r-inputs")
    assert any("at the release's commit is different" in f["text"] for f in me.contract_findings(w.cfg, rid))


# -- 3. gates -------------------------------------------------------------------------

@pytest.mark.parametrize("gate", ["review", "tests", "browser", "owner"])
@pytest.mark.parametrize("result", ["fail", None])
def test_a_missing_or_failed_gate_refuses(w, gate, result):
    rid = w.release(head(w), "r1")
    w.accepted(rid, **{gate: result})
    with pytest.raises(me.Refused, match=f"{gate} is {'fail' if result else 'missing'}"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes"))
    assert w.started == []


def test_never_verified_in_test_or_not_serving_there_now_refuses(w):
    rid = w.release(head(w), "r1")
    with pytest.raises(me.Refused, match="never served and verified in a test environment"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes"))
    w.accepted(rid)
    w.serves["test"] = "something-else"
    with pytest.raises(me.Refused, match="no test environment is serving"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes"))


# -- 4. active runs are never interrupted ----------------------------------------------

def test_a_promotion_waits_for_runs_and_cannot_be_told_to_interrupt_them(w):
    w.release(head(w), "before", mars=b"mars-0")
    rid = w.release(head(w), "r1")
    w.accepted(rid)
    w.serves["prod"] = "before"
    w.runs["prod"] = 2
    with pytest.raises(me.Refused, match="2 run.s. are in flight.*Nothing was stopped: wait"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes"))
    with pytest.raises(me.Refused, match="a promotion never interrupts runs"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes", interrupt_runs=True))
    with pytest.raises(me.Refused, match="2 run.s. are in flight"):
        me.cmd_production(w.cfg, Args(release=rid, owner_approved="yes"))
    w.runs["prod"] = None
    with pytest.raises(me.Refused, match="could not read whether runs are in flight"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes"))
    assert w.started == [] and w.serves["prod"] == "before"


def test_test_interrupts_runs_only_with_explicit_words(w, capsys):
    rid = w.release(head(w), "r1")
    w.serves["test"] = None
    w.runs["test"] = 1
    with pytest.raises(me.Refused, match="1 run.s. are in flight"):
        me.cmd_deploy(w.cfg, Args(environment="test", release=rid))
    with pytest.raises(me.Refused, match="needs explicit authorization"):
        me.cmd_deploy(w.cfg, Args(environment="test", release=rid, interrupt_runs=True))
    assert w.started == []
    me.cmd_deploy(w.cfg, Args(environment="test", release=rid, interrupt_runs=True,
                              owner_approved="the owner: end that run"))
    cur = w.cfg.serving("test")["current"]
    assert cur["runs_interrupted"] is True and cur["runs_in_flight"] == 1
    assert cur["approved"] == "the owner: end that run"


# -- 5 and 7. the full lifecycle, and the way back -------------------------------------

def test_the_full_lifecycle_integrates_pushes_promotes_and_confirms(w, capsys):
    """A candidate on a branch, tested from that branch: `production` puts exactly that commit
    on the remote main (fast-forward), promotes, and reports all eight conditions as holding."""
    old = w.release(head(w), "r-old")
    w.accepted(old)
    assert me.cmd_production(w.cfg, Args(release=old, owner_approved="deploy r-old")) == 0
    git(w.mentis, "checkout", "-q", "-b", "candidate")
    c = commit(w.mentis, {"mentis/a.py": "x = 2\n"}, "candidate work")
    assert w.remote_main() != c
    rid = w.release(c, "r-new")
    # TEST takes it from the branch: nothing about main is asked of a TEST deploy
    me.cmd_deploy(w.cfg, Args(environment="test", release=rid))
    w.accepted(rid)
    life = me.lifecycle(w.cfg, rid)
    assert life["incomplete"] == [2, 3, 7, 8], "tested on TEST; not integrated, pushed or promoted"
    capsys.readouterr()
    assert me.cmd_production(w.cfg, Args(release=rid, owner_approved="Deploy to DAY-TO-DAY")) == 0
    said = capsys.readouterr().out
    assert "COMPLETE: all eight conditions hold" in said
    assert w.remote_main() == c, "exactly the tested commit is now the remote main"
    assert git(w.mentis, "rev-parse", "refs/heads/main") == c, "and the local main, checked out nowhere, followed"
    assert w.serves["prod"] == rid
    cur = w.cfg.serving("prod")["current"]
    assert cur["approved"] == "Deploy to DAY-TO-DAY" and cur["runs_interrupted"] is False
    life = me.lifecycle(w.cfg, rid)
    stages = [e["stage"] for e in life["events"]]
    assert life["complete"] and stages[-3:] == ["checks before promotion", "promote", "confirm"]
    pushes = [e["detail"] for e in life["events"] if e["stage"] == "integrate and push" and e["result"] == "done"]
    assert [d["commit"] for d in pushes if d.get("pushed_to")] == [c], "one push, of exactly that commit"
    assert me.cmd_lifecycle(w.cfg, Args(release=rid)) == 0
    # the way back is the release production ran before, with the owner's words, and Git is untouched
    assert cur["previous"] == old
    with pytest.raises(me.Refused, match="owner-approved"):
        me.cmd_rollback(w.cfg, Args(environment="prod"))
    me.cmd_rollback(w.cfg, Args(environment="prod", owner_approved="go back"))
    assert w.serves["prod"] == old and w.remote_main() == c
    assert w.cfg.serving("prod")["current"]["why"] == f"rolled back from {rid}"
    assert me.lifecycle(w.cfg, rid)["incomplete"] == [7, 8], "and the rolled-back release says so"


def test_integration_pushes_nothing_for_a_release_that_could_not_be_promoted(w):
    git(w.mentis, "checkout", "-q", "-b", "candidate")
    c = commit(w.mentis, {"mentis/a.py": "x = 2\n"}, "candidate work")
    before = w.remote_main()
    bad = w.release(c, "r-bad", tamper=lambda code: (code / "mentis" / "a.py").write_text("x = 3\n", "utf-8"))
    w.accepted(bad)
    with pytest.raises(me.Refused, match="code is not commit"):
        me.cmd_production(w.cfg, Args(release=bad, owner_approved="yes"))
    assert w.remote_main() == before and w.started == []
    # nor for one a gate has not passed, nor while production has work in flight
    good = w.release(c, "r-good", mars=b"mars-g")
    w.accepted(good, tests="fail")
    with pytest.raises(me.Refused, match="nothing was pushed: tests is fail"):
        me.cmd_production(w.cfg, Args(release=good, owner_approved="yes"))
    w.accepted(good)
    w.release(head(w), "running", mars=b"mars-r")
    w.serves["prod"], w.runs["prod"] = "running", 1
    with pytest.raises(me.Refused, match="1 run.s. are in flight.*Nothing was pushed or stopped"):
        me.cmd_production(w.cfg, Args(release=good, owner_approved="yes"))
    assert w.remote_main() == before and w.started == []
    with pytest.raises(me.Refused, match="owner-approved"):
        me.cmd_production(w.cfg, Args(release=bad))


# -- 6. main advancing ------------------------------------------------------------------

def test_main_advancing_after_verification_is_said_and_needs_a_stated_reason(w, capsys):
    c = head(w)
    rid = w.release(c, "r1")
    w.accepted(rid)
    newer = commit(w.mentis, {"mentis/b.py": "later = 1\n"}, "someone else's later work")
    git(w.mentis, "push", "-q", "origin", "main")
    with pytest.raises(me.Refused, match=r"origin/main has 1 commit\(s\) this release does not .*someone else's later work"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes"))
    assert w.started == []
    assert me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes",
                                      main_ahead_ok="the later commit is docs only")) == 0
    assert w.cfg.serving("prod")["current"]["main_ahead_ok"] == "the later commit is docs only"
    assert w.remote_main() == newer, "main is not moved back, and the later work is not pulled in"
    assert (w.cfg.release_dir(rid) / "code" / "mentis" / "b.py").exists() is False
    assert "this release does not" in capsys.readouterr().out, "the report keeps saying main is ahead"


def test_a_candidate_that_main_has_moved_past_is_never_merged_here(w):
    git(w.mentis, "checkout", "-q", "-b", "candidate")
    c = commit(w.mentis, {"mentis/a.py": "x = 2\n"}, "candidate work")
    git(w.mentis, "checkout", "-q", "main")
    other = commit(w.mentis, {"mentis/b.py": "other = 1\n"}, "unrelated work lands on main")
    git(w.mentis, "push", "-q", "origin", "main")
    rid = w.release(c, "r-diverged")
    w.accepted(rid)
    with pytest.raises(me.Refused, match="main has advanced.*Nothing was pushed.*verify THAT on TEST"):
        me.cmd_production(w.cfg, Args(release=rid, owner_approved="yes"))
    assert w.remote_main() == other and w.started == []
    events = me.lifecycle(w.cfg, rid)["events"]
    assert events[-1]["result"] == "refused, nothing was switched"


# -- 8. an incomplete deployment is reported as incomplete --------------------------------

def test_an_emergency_exception_is_explicit_recorded_and_incomplete_until_main_has_it(w, capsys):
    git(w.mentis, "checkout", "-q", "-b", "hotfix")
    c = commit(w.mentis, {"mentis/a.py": "x = 'hotfix'\n"}, "hotfix")
    rid = w.release(c, "r-hotfix")
    w.accepted(rid)
    with pytest.raises(me.Refused, match="is not on origin/main"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes"))
    # it waives the source being on main, and nothing else
    w.accepted(rid, review="fail")
    with pytest.raises(me.Refused, match="review is fail"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes", emergency="production is down"))
    w.accepted(rid)
    capsys.readouterr()
    with pytest.raises(me.Failed, match=r"now serves r-hotfix, but the deployment is NOT complete: conditions \[2, 3\]"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes", emergency="production is down"))
    said = capsys.readouterr().out
    assert "INCOMPLETE: 2 of 8 conditions do not hold (2, 3)" in said
    assert "EMERGENCY EXCEPTION IN FORCE: main reconciliation is still owed: production is down" in said
    assert w.serves["prod"] == rid, "it IS serving; what it is not is complete"
    cur = w.cfg.serving("prod")["current"]
    assert cur["emergency"]["words"] == "production is down" and cur["emergency"]["waived"]
    assert me.cmd_lifecycle(w.cfg, Args(release=rid)) == 3
    # nothing ordinary is promoted over the debt
    git(w.mentis, "checkout", "-q", "main")
    nxt = w.release(git(w.mentis, "rev-parse", "main"), "r-next", mars=b"mars-2")
    w.accepted(nxt)
    with pytest.raises(me.Refused, match="under an emergency exception whose source is still not on its remote main"):
        me.cmd_promote(w.cfg, Args(release=nxt, owner_approved="yes"))
    # reconciled: the hotfix reaches the remote main, and the same release is then complete
    git(w.mentis, "merge", "-q", "--ff-only", "hotfix")
    git(w.mentis, "push", "-q", "origin", "main")
    me._REMOTE_SEEN.clear()
    w.serves["test"] = rid
    life = me.lifecycle(w.cfg, rid)
    assert life["complete"] and life["emergency"]["reconciled"] is True


def test_status_says_when_what_production_runs_is_not_a_complete_deployment(w, capsys):
    rid = w.release(head(w), "r1")
    w.accepted(rid)
    w.serves["prod"] = rid                       # running, but nothing records a promotion
    me.cmd_status(w.cfg, Args())
    said = capsys.readouterr().out
    assert "release lifecycle: INCOMPLETE, conditions 7 do not hold" in said


# -- binaries are identified by the commit they were built from ---------------------------

def test_build_binaries_archives_one_commit_and_records_what_each_file_is(w, monkeypatch, capsys):
    built = {}
    real_run = me.run

    def fake(args, cwd=None, env=None, check=True, timeout=None):
        args = [str(a) for a in args]
        if args[0] == "cargo" and args[1] == "build":
            assert args[2:] == ["--release", "--locked", "-p", "mars"]
            assert (pathlib.Path(cwd) / "mars.rs").read_text() == "fn main() {}\n", "the commit's own source"
            out = pathlib.Path(env["CARGO_TARGET_DIR"]) / "release"
            out.mkdir(parents=True)
            (out / "mars.exe").write_bytes(b"built mars")
            built["cwd"] = cwd
            built["commit"] = env.get("MENTIS_BUILD_COMMIT")
            return subprocess.CompletedProcess(args, 0, "", "")
        if args[0] == "cargo":
            return subprocess.CompletedProcess(args, 0, "cargo 1.0", "")
        return real_run(args, cwd=cwd, env=env, check=check, timeout=timeout)
    monkeypatch.setattr(me, "run", fake)
    monkeypatch.setattr(me.shutil, "which", lambda name: "cargo")
    # uncommitted work in the checkout is not what gets built
    (w.mars / "rust" / "mars.rs").write_text("fn main() { uncommitted() }\n", "utf-8")
    assert me.cmd_build_binaries(w.cfg, Args(component="mars", commit="main")) == 0
    sha = me.hashlib.sha256(b"built mars").hexdigest()
    entry = me.binaries(w.cfg)[sha]
    assert entry["component"] == "mars" and entry["commit"] == w.mars_commit
    assert "git archive" in entry["how"]
    # the build cache keeps the synced source copy (and target dir); --cold removes its tree
    assert pathlib.Path(built["cwd"]).is_relative_to(w.cfg.root / "build" / "cache" / "mars")
    # the archive has no .git: the commit is handed to build.rs, so the binary knows it (D8)
    assert built["commit"] == w.mars_commit
    with pytest.raises(me.Refused, match="already exists"):
        me.cmd_build_binaries(w.cfg, Args(component="mars", commit="main"))
    with pytest.raises(me.Refused, match="owner-approved"):
        me.cmd_attest_binary(w.cfg, Args(file=str(w.mars / "rust" / "mars.rs"), component="mars", commit="main"))
    me.cmd_attest_binary(w.cfg, Args(file=str(w.mars / "rust" / "mars.rs"), component="mars", commit="main",
                                     owner_approved="this is the mars DAY-TO-DAY runs"))
    assert any(e.get("attested") for e in me.binaries(w.cfg).values()), "kept as an attestation, said so"


def test_build_binaries_keeps_a_build_cache_that_cannot_serve_another_commit_s_artifacts(w, monkeypatch):
    """Performance (2026-12-10): one source copy and one target dir per component are kept
    between builds. Each build still compiles exactly its commit: the archive is synced into the
    kept copy, writing (with the current time) only files whose bytes differ and removing those
    the commit lacks, so Cargo reuses only crates none of whose files changed; the archive's
    commit times are never used, so an older commit after a newer one is rebuilt. The binaries
    are removed before building. --cold is as before."""
    seen = []
    real_run = me.run

    def fake(args, cwd=None, env=None, check=True, timeout=None):
        args = [str(a) for a in args]
        if args[0] == "cargo" and args[1] == "build":
            target = pathlib.Path(env["CARGO_TARGET_DIR"])
            out = target / "release"
            src = pathlib.Path(cwd) / "mars.rs"
            other = pathlib.Path(cwd) / "lib.rs"
            seen.append({"target": target, "binary_left": (out / "mars.exe").exists(), "src": pathlib.Path(cwd),
                         "mtime": src.stat().st_mtime, "source": src.read_text(),
                         "other_mtime": other.stat().st_mtime if other.exists() else None,
                         "files": sorted(p.name for p in pathlib.Path(cwd).iterdir())})
            out.mkdir(parents=True, exist_ok=True)
            (out / "mars.exe").write_bytes(b"built " + src.read_bytes())
            return subprocess.CompletedProcess(args, 0, "", "")
        if args[0] == "cargo":
            return subprocess.CompletedProcess(args, 0, "cargo 1.0", "")
        return real_run(args, cwd=cwd, env=env, check=check, timeout=timeout)
    monkeypatch.setattr(me, "run", fake)
    monkeypatch.setattr(me.shutil, "which", lambda name: "cargo")
    started = me.time.time() - 1
    first = commit(w.mars, {"rust/lib.rs": "pub fn same() {}\n", "rust/gone.rs": "x\n"}, "with lib")
    assert me.cmd_build_binaries(w.cfg, Args(component="mars", commit=first)) == 0
    lib_time = seen[0]["other_mtime"]
    assert seen[0]["mtime"] >= started, "a written file carries the build's time, not the commit's"
    git(w.mars, "rm", "-q", "rust/gone.rs")
    second = commit(w.mars, {"rust/mars.rs": "fn main() { second() }\n"}, "a second commit")
    me.time.sleep(0.05)
    assert me.cmd_build_binaries(w.cfg, Args(component="mars", commit=second)) == 0
    assert seen[0]["target"] == seen[1]["target"], "the second build reuses the first's target dir"
    assert seen[1]["binary_left"] is False, "a binary from an earlier build is never there to be taken"
    assert seen[1]["source"] == "fn main() { second() }\n" and seen[1]["mtime"] > seen[0]["mtime"]
    assert seen[1]["other_mtime"] == lib_time, "an unchanged file keeps its time, so its crate is reused"
    assert "gone.rs" not in seen[1]["files"], "a file the commit does not have is removed"
    assert seen[1]["src"].exists() and (seen[1]["target"] / "release").exists(), "both are kept"
    # an OLDER commit after a newer one is rebuilt from its own source, with a newer time
    w.cfg.root.joinpath("binaries", f"mars-{first[:12]}").rename(w.cfg.root / "binaries" / "moved-aside")
    me.time.sleep(0.05)
    assert me.cmd_build_binaries(w.cfg, Args(component="mars", commit=first)) == 0
    assert seen[2]["binary_left"] is False and seen[2]["source"] != seen[1]["source"]
    assert seen[2]["mtime"] > seen[1]["mtime"] and "gone.rs" in seen[2]["files"]
    assert me.binaries(w.cfg)[me.hashlib.sha256(b"built " + seen[2]["source"].encode()).hexdigest()]["commit"] == first
    # --cold: a throwaway dir, removed afterwards
    third = commit(w.mars, {"rust/mars.rs": "fn main() { third() }\n"}, "a third commit")
    assert me.cmd_build_binaries(w.cfg, Args(component="mars", commit=third, cold=True)) == 0
    assert seen[3]["target"] != seen[0]["target"] and not seen[3]["target"].exists()


def test_a_second_build_of_a_component_is_refused_while_one_is_running(w, monkeypatch):
    lock = w.cfg.root / "build" / "cache" / "mars.lock"
    lock.parent.mkdir(parents=True, exist_ok=True)
    lock.write_text(json.dumps({"pid": os.getpid(), "since": "now", "what": "a build"}), "utf-8")
    monkeypatch.setattr(me.shutil, "which", lambda name: "cargo")
    with pytest.raises(me.Refused, match="another build of this component is in progress"):
        me.cmd_build_binaries(w.cfg, Args(component="mars", commit="main"))
    assert lock.exists(), "the holder's lock is left alone"


def windows_executable(imports=(), delayed=()) -> bytes:
    """A 64-bit PE image of one section that names these DLLs in its two import tables."""
    image = bytearray(0x600)

    def put(at, value, size=4):
        image[at:at + size] = value.to_bytes(size, "little")
    image[:2], image[0x40:0x44] = b"MZ", b"PE\0\0"
    put(0x3C, 0x40)
    optional = 0x40 + 24
    put(0x40 + 6, 1, 2)                  # one section
    put(0x40 + 20, 240, 2)               # size of the optional header
    put(optional, 0x20B, 2)
    put(optional + 108, 16)              # data directories
    section = optional + 240
    for at, value in ((8, 0x400), (12, 0x1000), (16, 0x400), (20, 0x200)):
        put(section + at, value)
    names = 0x1200
    for directory, names_in, table, entry_size, name_at in ((1, imports, 0x1000, 20, 12),
                                                            (13, delayed, 0x1100, 32, 4)):
        if not names_in:
            continue
        put(optional + 112 + 8 * directory, table)
        for i, name in enumerate(names_in):
            put(0x200 + table - 0x1000 + i * entry_size + name_at, names)
            image[0x200 + names - 0x1000:0x200 + names - 0x1000 + len(name)] = name.encode()
            names += len(name) + 1
    return bytes(image)


def test_a_binary_s_imports_are_read_from_both_its_import_tables(tmp_path):
    exe = tmp_path / "a.exe"
    exe.write_bytes(windows_executable(["KERNEL32.dll", "VCRUNTIME140.dll"], ["MSVCP140.dll", "msvcrt.dll"]))
    assert me.pe_imports(exe) == ["KERNEL32.dll", "VCRUNTIME140.dll", "MSVCP140.dll", "msvcrt.dll"]
    assert me.vc_runtime_imports(exe) == ["MSVCP140.dll", "VCRUNTIME140.dll"], "msvcrt.dll is Windows' own"
    exe.write_bytes(windows_executable(["KERNEL32.dll"]))
    assert me.vc_runtime_imports(exe) == []
    exe.write_bytes(b"not an executable")
    assert me.pe_imports(exe) is None
    exe.write_bytes(b"MZ" + b"\0" * 58 + (4000).to_bytes(4, "little"))
    assert me.pe_imports(exe) is None


def test_build_binaries_refuses_one_that_loads_the_visual_c_runtime(w, monkeypatch):
    real_run = me.run

    def fake(args, cwd=None, env=None, check=True, timeout=None):
        args = [str(a) for a in args]
        if args[0] == "cargo" and args[1] == "build":
            out = pathlib.Path(env["CARGO_TARGET_DIR"]) / "release"
            out.mkdir(parents=True)
            (out / "mars.exe").write_bytes(windows_executable(["KERNEL32.dll", "VCRUNTIME140.dll"]))
            return subprocess.CompletedProcess(args, 0, "", "")
        if args[0] == "cargo":
            return subprocess.CompletedProcess(args, 0, "cargo 1.0", "")
        return real_run(args, cwd=cwd, env=env, check=check, timeout=timeout)
    monkeypatch.setattr(me, "run", fake)
    monkeypatch.setattr(me.shutil, "which", lambda name: "cargo")
    before = me.binaries(w.cfg)
    with pytest.raises(me.Refused, match=r"mars\.exe .*loads VCRUNTIME140\.dll"):
        me.cmd_build_binaries(w.cfg, Args(component="mars", commit="main"))
    assert me.binaries(w.cfg) == before, "nothing is recorded"
    assert not list((w.cfg.root / "binaries").glob("mars-*")), "and nothing is left to release"


# -- corrections from independent review ------------------------------------------------

def test_mars_main_advancing_after_verification_is_said_too(w):
    rid = w.release(head(w), "r1")
    w.accepted(rid)
    commit(w.mars, {"rust/mars.rs": "fn main() { later() }\n"}, "later MARS work")
    git(w.mars, "push", "-q", "origin", "main")
    with pytest.raises(me.Refused, match=r"mars: origin/main has 1 commit\(s\) this release does not .*later MARS work"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes"))
    assert w.started == []
    assert me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes",
                                      main_ahead_ok="the later MARS commit is not needed by this release")) == 0


def test_two_repositories_are_checked_before_either_is_pushed_and_a_partial_push_is_said(w, monkeypatch):
    git(w.mentis, "checkout", "-q", "-b", "candidate")
    c = commit(w.mentis, {"mentis/a.py": "x = 2\n"}, "candidate work")
    git(w.mars, "checkout", "-q", "-b", "fix")
    fix = commit(w.mars, {"rust/mars.rs": "fn main() { fix() }\n"}, "MARS fix on a branch")
    git(w.mars, "checkout", "-q", "main")
    other = commit(w.mars, {"rust/other.rs": "// unrelated\n"}, "MARS main moves on")
    git(w.mars, "push", "-q", "origin", "main")
    w.mars_commit = fix
    rid = w.release(c, "r-two", mars=b"mars-fix")
    w.accepted(rid)
    before = w.remote_main()
    with pytest.raises(me.Refused, match="main has advanced"):
        me.cmd_production(w.cfg, Args(release=rid, owner_approved="yes"))
    assert w.remote_main() == before, "Mentis was not pushed, because MARS could not be"
    assert w.remote_main(w.mars_remote) == other
    # a push that fails after an earlier one succeeded is reported as exactly that
    real = me.integrate

    def second_fails(cfg, name, commit_, pushed=None):
        if name == "mars":
            raise me.Refused("the push to mars was refused, nothing changed: remote said no")
        return real(cfg, name, commit_, pushed)
    # (a MARS fix that COULD be fast-forwarded, so the check before pushing passes)
    git(w.mars, "checkout", "-q", "-b", "fix2", "main")
    w.mars_commit = commit(w.mars, {"rust/mars.rs": "fn main() { fix2() }\n"}, "MARS fix on current main")
    rid = w.release(c, "r-two-b", mars=b"mars-fix2")
    w.accepted(rid)
    monkeypatch.setattr(me, "integrate", second_fails)
    with pytest.raises(me.Failed, match=r"INTEGRATION IS PARTIAL: .* WAS pushed to origin/main.*then mars failed.*Nothing was switched"):
        me.cmd_production(w.cfg, Args(release=rid, owner_approved="yes"))
    events = me.lifecycle(w.cfg, rid)["events"]
    results = [e["result"] for e in events if e["stage"] == "integrate and push"]
    assert results[-1] == "PARTIAL" and "pushed, confirmation pending" in results and "done" in results
    assert w.remote_main() == c and w.started == []


def test_a_gate_is_not_recorded_on_nobodys_word_about_nothing(w):
    rid = w.release(head(w), "r1")
    w.accepted(rid, tests=None)
    for by, evidence in (("", "pytest: 40 passed"), ("codex", ""), ("  ", "   "), ("codex", "ok")):
        with pytest.raises(me.Refused, match="Neither can be blank"):
            me.cmd_record(w.cfg, Args(release=rid, gate="tests", result="pass", by=by, evidence=evidence))
    assert me.gate_state(w.cfg.acceptance(rid))["tests"] == "missing"
    me.cmd_record(w.cfg, Args(release=rid, gate="tests", result="pass", by="codex",
                              evidence="pytest tests/: 40 passed, log in evidence/run.log"))
    assert me.gate_state(w.cfg.acceptance(rid))["tests"] == "pass"


def test_a_run_that_starts_while_the_switch_is_prepared_stops_it(w, monkeypatch):
    w.release(head(w), "before", mars=b"mars-0")
    rid = w.release(head(w), "r1")
    w.accepted(rid)
    w.serves["prod"] = "before"
    asked = []

    def runs(env):
        asked.append(env["name"])
        return 0 if len(asked) < 2 else 1          # idle when first asked, busy at the last moment
    monkeypatch.setattr(me, "_open_runs", runs)
    with pytest.raises(me.Refused, match="1 run.s. started while this was being prepared.*Nothing was stopped"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes"))
    assert w.started == [] and w.serves["prod"] == "before"


def test_records_made_before_the_contract_are_incomplete_not_a_crash(w, capsys):
    """An older release: no tests gate, a promotion that recorded nothing about runs, binaries
    nobody registered. It reports as incomplete, and production can still be rolled back to it."""
    old = w.release(head(w), "r-old", register=False)
    new = w.release(head(w), "r-new", mars=b"mars-2")
    acc = w.cfg.acceptance(old)
    acc["served_in"].append({"environment": "test", "role": "test", "verified": True,
                             "at": "2026-01-01 00:00:00", "python_packages": "pk1"})
    acc["records"] = [{"gate": g, "result": "pass", "by": "t", "evidence": "e", "at": "2026-01-02 00:00:00"}
                      for g in ("review", "browser", "owner")]
    w.cfg.save_acceptance(old, acc)
    entry = {"release": old, "since": "2026-01-03 00:00:00", "why": "promoted from TEST", "approved": "yes",
             "previous": None, "migrated": False, "gap_seconds": 1.0}
    me.write_json(w.cfg.state("prod") / "serving.json",
                  {"environment": "prod", "current": entry, "history": [entry]})
    w.serves["prod"] = old
    life = me.lifecycle(w.cfg, old)
    assert life["incomplete"] == [2, 3, 4, 5, 7]
    me.cmd_status(w.cfg, Args())
    assert "INCOMPLETE, conditions 2, 3, 4, 5, 7" in capsys.readouterr().out
    w.accepted(new)
    assert me.cmd_production(w.cfg, Args(release=new, owner_approved="deploy")) == 0
    me.cmd_rollback(w.cfg, Args(environment="prod", owner_approved="go back"))
    assert w.serves["prod"] == old, "recovery to a release production already ran is still possible"


def test_a_run_the_restart_ended_is_found_afterwards_and_the_deployment_is_not_complete(w, capsys, monkeypatch):
    """The instant between the last count and the stop cannot be closed from outside the server.
    What can be done is never to SAY nothing was interrupted without reading it back."""
    w.release(head(w), "before", mars=b"mars-0")
    rid = w.release(head(w), "r1")
    w.accepted(rid)
    w.serves["prod"] = "before"
    w.unheld["prod"] = {"old-orphan": 1000.0}              # open and unheld long before this switch
    real_start = me.start_env

    def start(c, e, r, wait=300):
        real_start(c, e, r, wait)
        if e["name"] == "prod" and w.unheld["prod"] is not None:
            w.unheld["prod"] = {"old-orphan": 1000.0, "run-that-began-in-the-gap": me.time.time()}
    monkeypatch.setattr(me, "start_env", start)
    with pytest.raises(me.Failed, match=r"NOT complete: conditions \[7\]"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes"))
    cur = w.cfg.serving("prod")["current"]
    assert cur["runs_ended_by_restart"] == ["run-that-began-in-the-gap"] and cur["runs_interrupted"] is True
    assert "the switch ended run(s) that were in flight: ['run-that-began-in-the-gap']" in capsys.readouterr().out
    # and when the record could not be read back, nothing is claimed either way
    w.release(head(w), "r2", mars=b"mars-2")
    w.accepted("r2")
    w.unheld["prod"] = None
    with pytest.raises(me.Failed, match=r"NOT complete: conditions \[7\]"):
        me.cmd_promote(w.cfg, Args(release="r2", owner_approved="yes"))
    assert w.cfg.serving("prod")["current"]["runs_interrupted"] is None
    assert "could not be established from the record that the switch ended no run" in capsys.readouterr().out


def test_a_server_that_could_not_ask_is_not_zero_runs(monkeypatch):
    monkeypatch.setattr(me, "http_json", lambda url, timeout=15.0: {"open": [], "ended": [], "why_not": "locked"})
    assert me._open_rows({"port": 1}) is None and me._open_runs({"port": 1}) is None
    monkeypatch.setattr(me, "http_json", lambda url, timeout=15.0: {"error": "missing X-Mentis-Client"})
    assert me._open_rows({"port": 1}) is None
    monkeypatch.setattr(me, "http_json", lambda url, timeout=15.0: {"open": [
        {"run": "a", "held_here": True}, {"run": "b", "held_here": False}], "ended": []})
    assert me._open_runs({"port": 1}) == 1 and me._unheld({"port": 1}) == {"b": None}


def test_a_push_is_on_the_record_even_when_the_remote_cannot_be_read_back(w, monkeypatch):
    git(w.mentis, "checkout", "-q", "-b", "candidate")
    c = commit(w.mentis, {"mentis/a.py": "x = 2\n"}, "candidate work")
    rid = w.release(c, "r-new")
    w.accepted(rid)
    real, real_gitr, state = me.on_remote_main, me._gitr, {"pushed": False}

    def gitr(repo, *args, timeout=600):
        r = real_gitr(repo, *args, timeout=timeout)
        if args and args[0] == "push" and r.returncode == 0:
            state["pushed"] = True
        return r
    monkeypatch.setattr(me, "_gitr", gitr)
    monkeypatch.setattr(me, "on_remote_main", lambda src, commit_: (
        {"on_main": None, "why": "the remote stopped answering"} if state["pushed"] else real(src, commit_)))
    with pytest.raises(me.Failed, match=r"INTEGRATION IS PARTIAL: .* WAS pushed to origin/main.*could not be read back"):
        me.cmd_production(w.cfg, Args(release=rid, owner_approved="yes"))
    results = [e["result"] for e in me.read_json(w.cfg.root / "lifecycle" / f"{rid}.json")["events"]]
    assert "pushed, confirmation pending" in results and "PARTIAL" in results
    assert w.remote_main() == c and w.started == []


def test_a_dispatch_caught_between_recorded_and_held_is_never_counted_as_nothing(w, capsys):
    """A dispatch writes `execution-started` before the process takes hold of the run. Seen in
    that moment it is open and unheld BEFORE the stop too, so "unheld after and not before"
    would miss it. However long ago it started, a run that began while the stopped server
    process was alive is not excluded; only one older than that process is."""
    assert me.ended_by_restart({"old": 100.0}, {"old": 100.0}, 5000.0) == ([], [])
    assert me.ended_by_restart({}, {"new": 6000.0}, 5000.0) == (["new"], [])
    assert me.ended_by_restart({"hours-ago-same-process": 5001.0}, {"hours-ago-same-process": 5001.0},
                               5000.0) == ([], ["hours-ago-same-process"])
    assert me.ended_by_restart({"undated": None}, {"undated": None}, 5000.0) == ([], ["undated"])
    assert me.ended_by_restart({"old": 100.0}, {"old": 100.0}, None) == ([], ["old"]), \
        "with no known start of the server process, nothing is excluded"
    assert me.ended_by_restart(None, {}, 5000.0) == (None, None)
    w.release(head(w), "before", mars=b"mars-0")
    rid = w.release(head(w), "r1")
    w.accepted(rid)
    w.serves["prod"] = "before"
    w.unheld["prod"] = {"from-a-copied-record": 100.0, "recorded-under-this-server": 5600.0}
    with pytest.raises(me.Failed, match=r"NOT complete: conditions \[7\]"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes"))
    cur = w.cfg.serving("prod")["current"]
    assert cur["runs_interrupted"] is None and cur["runs_not_excluded"] == ["recorded-under-this-server"]
    assert "['recorded-under-this-server']" in capsys.readouterr().out
    # with only the one older than the server process, the same switch is complete
    w.release(head(w), "r2", mars=b"mars-2")
    w.accepted("r2")
    w.unheld["prod"] = {"from-a-copied-record": 100.0}
    assert me.cmd_promote(w.cfg, Args(release="r2", owner_approved="yes")) == 0
    assert w.cfg.serving("prod")["current"]["runs_interrupted"] is False


def test_processes_stopped_while_the_environment_was_not_answering_leave_it_unknown(w, monkeypatch):
    rid = w.release(head(w), "r1")
    w.accepted(rid)
    assert w.serves["prod"] is None, "not answering"
    me.write_json(pathlib.Path(w.cfg.env("prod")["run_dir"]) / "launch.json", {"a": "launch record"})
    w.stop_says = ["backend tree 123 stopped"]
    with pytest.raises(me.Failed, match=r"NOT complete: conditions \[7\]"):
        me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes"))
    assert w.cfg.serving("prod")["current"]["runs_interrupted"] is None


def test_starting_an_environment_that_was_down_ends_no_run_whatever_its_record_holds(w):
    """Found by the rehearsal: a fixture Brain carries runs its record calls open. A first
    start, with nothing serving before it, cannot have ended them."""
    rid = w.release(head(w), "r1")
    w.accepted(rid)
    assert w.serves["prod"] is None
    w.unheld["prod"] = {"open-in-a-copied-record": me.time.time()}
    w.stop_says = ["nothing was running"]
    assert me.cmd_promote(w.cfg, Args(release=rid, owner_approved="yes")) == 0
    cur = w.cfg.serving("prod")["current"]
    assert cur["runs_ended_by_restart"] == [] and cur["runs_interrupted"] is False


# -- TEST is a persistent integration environment ---------------------------------------

def test_a_candidate_that_lacks_what_test_serves_is_refused_and_says_what_it_would_drop(w, capsys):
    """Owner, 2026-11-19: nothing integrated leaves TEST because something else needs verifying.
    The two main-based candidates that displaced the Brain editor from TEST would be refused here."""
    main = head(w)
    git(w.mentis, "checkout", "-q", "-b", "integration")
    integrated = commit(w.mentis, {"mentis/feature.py": "FEATURE = 1\n"}, "an integrated feature, not on main")
    serving = w.release(integrated, "r-integration")
    me.cmd_deploy(w.cfg, Args(environment="test", release=serving))
    assert w.serves["test"] == serving
    # a candidate from main: it does not contain the integrated feature
    git(w.mentis, "checkout", "-q", "main")
    other = commit(w.mentis, {"mentis/other.py": "OTHER = 1\n"}, "new work, on main alone")
    candidate = w.release(other, "r-from-main", mars=b"mars-2")
    with pytest.raises(me.Refused, match=r"would REMOVE integrated work from test: 1 commit\(s\).*"
                                         r"an integrated feature, not on main.*Nothing was changed"):
        me.cmd_deploy(w.cfg, Args(environment="test", release=candidate))
    assert w.serves["test"] == serving and w.started == [("test", serving)]
    # the same work merged INTO what TEST serves is accepted
    git(w.mentis, "checkout", "-q", "integration")
    git(w.mentis, "merge", "-q", "--no-edit", "main")
    merged = w.release(head(w), "r-integrated-further", mars=b"mars-3")
    me.cmd_deploy(w.cfg, Args(environment="test", release=merged))
    assert w.serves["test"] == merged
    # and so is redeploying the same release, or a first deploy to an environment serving nothing
    me.cmd_deploy(w.cfg, Args(environment="test", release=merged))
    assert main != integrated


def test_removing_integrated_work_from_test_takes_the_owners_words_and_is_recorded(w, monkeypatch):
    git(w.mentis, "checkout", "-q", "-b", "integration")
    serving = w.release(commit(w.mentis, {"mentis/feature.py": "FEATURE = 1\n"}, "an integrated feature"),
                        "r-integration")
    me.cmd_deploy(w.cfg, Args(environment="test", release=serving))
    git(w.mentis, "checkout", "-q", "main")
    candidate = w.release(commit(w.mentis, {"mentis/other.py": "OTHER = 1\n"}, "on main alone"),
                          "r-from-main", mars=b"mars-2")
    for kw in ({"replaces_integration": "drop the feature"}, {"owner_approved": "yes"},
               {"replaces_integration": "  ", "owner_approved": "yes"}):
        with pytest.raises(me.Refused, match="would REMOVE integrated work"):
            me.cmd_deploy(w.cfg, Args(environment="test", release=candidate, **kw))
    assert w.serves["test"] == serving
    me.cmd_deploy(w.cfg, Args(environment="test", release=candidate,
                              replaces_integration="the feature is withdrawn",
                              owner_approved="the owner: remove it from TEST"))
    cur = w.cfg.serving("test")["current"]
    assert w.serves["test"] == candidate and "REPLACES integrated work: the feature is withdrawn" in cur["why"]
    events = me.read_json(w.cfg.root / "lifecycle" / f"{candidate}.json")["events"]
    assert events[-1]["result"].startswith("REPLACES INTEGRATED WORK")
    assert events[-1]["detail"]["dropped"]["commits"] and events[-1]["detail"]["approved"] == "the owner: remove it from TEST"
    # going back to what TEST served before is recovery when what it drops was never on the
    # integration branch (here: the integration branch is at what TEST served before)
    was = me.read_json(w.cfg.release_dir(serving) / "RELEASE.json")["source"]["commit"]
    monkeypatch.setattr(me, "remote_integration_head", lambda c, env: was)
    me.cmd_rollback(w.cfg, Args(environment="test", to=serving))
    assert w.serves["test"] == serving


def test_what_would_be_dropped_is_not_assumed_when_it_cannot_be_shown(w):
    serving = w.release(head(w), "r-serving")
    me.cmd_deploy(w.cfg, Args(environment="test", release=serving))
    # a candidate whose commit this repository does not hold cannot be shown to contain anything
    candidate = w.release(head(w), "r-unknown", mars=b"mars-2")
    doc = me.read_json(w.cfg.release_dir(candidate) / "RELEASE.json")
    doc["source"]["commit"] = "0" * 40
    import os
    os.chmod(w.cfg.release_dir(candidate) / "RELEASE.json", 0o666)
    (w.cfg.release_dir(candidate) / "RELEASE.json").write_text(json.dumps(doc), "utf-8")
    index = w.cfg.index()
    index[candidate] = me.sha_file(w.cfg.release_dir(candidate) / "RELEASE.json")
    me.write_json(w.cfg.releases / "INDEX.json", index)
    with pytest.raises(me.Refused, match="would REMOVE integrated work"):
        me.cmd_deploy(w.cfg, Args(environment="test", release=candidate))
    assert w.serves["test"] == serving


def test_the_guard_fails_closed_when_what_test_serves_cannot_be_identified(w, monkeypatch):
    candidate = w.release(head(w), "r-candidate")
    # running, and no recorded release matches what runs
    real = me.observe
    monkeypatch.setattr(me, "_answering", lambda e: True)
    monkeypatch.setattr(me, "observe", lambda c, name: {**real(c, name), "up": True, "serves_release": None,
                                                        "why_no_release": "its components match no one release"})
    with pytest.raises(me.Refused, match="serving something no recorded release matches"):
        me.cmd_deploy(w.cfg, Args(environment="test", release=candidate))
    assert w.started == []
    # down, and the release it is recorded as serving is no longer on record
    monkeypatch.setattr(me, "_answering", lambda e: False)
    me.write_json(w.cfg.state("test") / "serving.json",
                  {"environment": "test", "current": {"release": "r-gone"}, "history": [{"release": "r-gone"}]})
    with pytest.raises(me.Refused, match="r-gone.*no longer on record"):
        me.cmd_deploy(w.cfg, Args(environment="test", release=candidate))
    assert w.started == []
    # down, no current entry, but a history: what it last served is what must not be dropped
    git(w.mentis, "checkout", "-q", "-b", "integration")
    last = w.release(commit(w.mentis, {"mentis/feature.py": "FEATURE = 1\n"}, "integrated, not on main"),
                     "r-last-served", mars=b"mars-last")
    git(w.mentis, "checkout", "-q", "main")
    me.write_json(w.cfg.state("test") / "serving.json",
                  {"environment": "test", "current": None, "history": [{"release": "r-older"}, {"release": last}]})
    with pytest.raises(me.Refused, match="would REMOVE integrated work.*integrated, not on main"):
        me.cmd_deploy(w.cfg, Args(environment="test", release=candidate))
    assert w.started == []
    # down, and nothing was ever served there: a first deploy has nothing to drop
    me.write_json(w.cfg.state("test") / "serving.json", {"environment": "test", "current": None, "history": []})
    assert me.integration_dropped(w.cfg, "test", candidate) is None


def test_the_build_cache_sync_handles_a_file_that_becomes_a_directory_and_back(tmp_path):
    """Review N1: stale paths are cleared before writing, and written files are newer than kept."""
    src, dest = tmp_path / "src", tmp_path / "dest"
    (src / "foo").parent.mkdir(parents=True)
    (src / "foo").write_text("file\n")
    (src / "keep.rs").write_text("same\n")
    me._sync_tree(src, dest)
    kept_time = (dest / "keep.rs").stat().st_mtime
    me.shutil.rmtree(src)
    (src / "foo").mkdir(parents=True)
    (src / "foo" / "bar.rs").write_text("now a dir\n")
    (src / "keep.rs").write_text("same\n")
    r = me._sync_tree(src, dest)
    assert (dest / "foo" / "bar.rs").read_text() == "now a dir\n" and r["kept"] == 1
    assert (dest / "foo" / "bar.rs").stat().st_mtime > kept_time
    assert (dest / "keep.rs").stat().st_mtime == kept_time
    me.shutil.rmtree(src)
    src.mkdir()
    (src / "foo").write_text("file again\n")
    me._sync_tree(src, dest)
    assert (dest / "foo").read_text() == "file again\n" and not (dest / "keep.rs").exists()


def test_an_unnamed_front_is_one_already_built_from_the_same_inputs(w):
    """Verification performance (2026-12-10): `build` and `release-test` reuse any front this tool
    built from a commit with the same FRONT_INPUTS, not only the one TEST serves; a front whose
    inputs differ, or whose binaries are gone, is never taken."""
    a = head(w)

    def built(c):
        folder = w.cfg.root / "binaries" / f"front-{c[:12]}"
        folder.mkdir(parents=True, exist_ok=True)
        index = me.binaries(w.cfg)
        for name in ("mentis-server.exe", "mentis-launch.exe"):
            (folder / name).write_bytes(f"{name} {c}".encode())
            index[me.sha_file(folder / name)] = {"component": "front" if name == "mentis-server.exe"
                                                 else "launcher", "commit": c}
        w.cfg.releases.mkdir(parents=True, exist_ok=True)
        (w.cfg.releases / "BINARIES.json").write_text(json.dumps(index), "utf-8")
        return folder

    assert me.matching_front(w.cfg, a) is None
    fa = built(a)
    docs = commit(w.mentis, {"docs/y.md": "only words\n"}, "docs")
    assert me.matching_front(w.cfg, docs) == fa, "docs-only: the front built from a is this commit's"
    lock = commit(w.mentis, {"Cargo.lock": "bumped\n"}, "dependency bump")
    assert me.matching_front(w.cfg, lock) is None, "a lock-file change needs its own front"
    fl = built(lock)
    assert me.matching_front(w.cfg, lock) == fl
    (fa / "mentis-launch.exe").unlink()
    assert me.matching_front(w.cfg, docs) is None, "a folder missing a binary is never taken"


def test_dep_info_lists_the_files_in_the_source_tree_a_binary_was_built_from(tmp_path):
    src = tmp_path / "src dir"
    d = tmp_path / "mentis-server.d"
    lines = [
        str(tmp_path / "t" / "mentis-server.exe") + ": "
        + " ".join([
            str(src / "crates" / "a" / "src" / "lib.rs").replace(" ", "\\ "),
            (str(src / "crates" / "b" / "src") + "\\../../../mentis/bootstrap/x.png").replace(" ", "\\ "),
            str(tmp_path / "registry" / "serde" / "lib.rs"),
        ]),
        "",
        str(src / "crates" / "a" / "src" / "lib.rs").replace(" ", "\\ ") + ":",
    ]
    d.write_text("\n".join(lines), "utf-8")
    assert me._dep_info_inputs(d, src) == ["crates/a/src/lib.rs", "mentis/bootstrap/x.png"]
    assert me._dep_info_inputs(tmp_path / "missing.d", src) is None


def test_a_recorded_front_is_reused_exactly_when_none_of_its_inputs_changed(w):
    """Verification performance (2026-12-10): a front that recorded what it was built from
    (dep-info) is this commit's when none of those files, no manifest and no build script
    differ: a test-only change under crates/ needs no new front; anything it read does."""
    base = commit(w.mentis, {"crates/front/src/main.rs": "fn main() {}\n",
                             "crates/front/Cargo.toml": "[package]\n",
                             "mentis/bootstrap/shot.png": "png\n",
                             "crates/front/tests/t.rs": "#[test] fn t() {}\n"}, "front layout")
    inputs = ["crates/front/src/main.rs", "mentis/bootstrap/shot.png"]
    test_only = commit(w.mentis, {"crates/front/tests/t.rs": "#[test] fn t2() {}\n"}, "test only")
    assert me.same_front_inputs(w.mentis, base, test_only, inputs) is True
    assert me.same_front_inputs(w.mentis, base, test_only) is False, "the trees alone see crates/ change"
    for path, why in (("crates/front/src/main.rs", "a file it read"),
                      ("mentis/bootstrap/shot.png", "an embedded asset outside crates/"),
                      ("crates/front/Cargo.toml", "a crate manifest"),
                      ("crates/front/build.rs", "a build script, even a new one"),
                      ("Cargo.lock", "the lock file")):
        c = commit(w.mentis, {path: f"changed for {why}\n"}, why)
        assert me.same_front_inputs(w.mentis, base, c, inputs) is False, why
        git(w.mentis, "reset", "-q", "--hard", test_only)


def test_without_recorded_inputs_the_bootstrap_assets_count_too(w):
    base = head(w)
    shot = commit(w.mentis, {"mentis/bootstrap/screenshots/a.png": "new\n"}, "a tour screenshot")
    assert me.same_front_inputs(w.mentis, base, shot) is False


def test_build_binaries_records_what_each_binary_was_built_from(w, monkeypatch):
    real_run = me.run

    def fake(args, cwd=None, env=None, check=True, timeout=None):
        args = [str(a) for a in args]
        if args[0] == "cargo" and args[1] == "build":
            out = pathlib.Path(env["CARGO_TARGET_DIR"]) / "release"
            out.mkdir(parents=True, exist_ok=True)
            (out / "mars.exe").write_bytes(b"built")
            (out / "mars.d").write_text(f"{out / 'mars.exe'}: {pathlib.Path(cwd) / 'mars.rs'}\n", "utf-8")
            return subprocess.CompletedProcess(args, 0, "", "")
        if args[0] == "cargo":
            return subprocess.CompletedProcess(args, 0, "cargo 1.0", "")
        return real_run(args, cwd=cwd, env=env, check=check, timeout=timeout)
    monkeypatch.setattr(me, "run", fake)
    monkeypatch.setattr(me.shutil, "which", lambda name: "cargo")
    assert me.cmd_build_binaries(w.cfg, Args(component="mars", commit=w.mars_commit)) == 0
    entry = me.binaries(w.cfg)[me.hashlib.sha256(b"built").hexdigest()]
    assert entry["inputs"] == ["rust/mars.rs"]

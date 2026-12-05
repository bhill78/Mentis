"""Acceptance is a mechanical precondition of integration and deployment (owner, 2026-12-04).

Incident: a reviewer superseded its ACCEPT of a head with CHANGES NEEDED (a CRITICAL finding);
the coordinator's driver pushed the integration branch and deployed TEST five minutes later.
These tests use real repositories, a real bare remote and the installed pre-push hook:
a superseded ACCEPT, a missing verdict and a CHANGES NEEDED each refuse the push and the
deploy; a verdict written between an early check and the push is seen at the push; clean
integration merges are covered by the merged heads' verdicts, a resolved/amended merge is not;
only the assigned reviewer counts; the owner's override is recorded before it is used.
"""

from __future__ import annotations

import json
import os
import pathlib
import subprocess
import sys

import pytest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "tools" / "env"))
import acceptance as ac  # noqa: E402
import mentis_env as me  # noqa: E402


def _git(cwd, *args, check=True, env=None, input=None):
    r = subprocess.run(["git", "-C", str(cwd), *args], capture_output=True, text=True,
                       env={**os.environ, **(env or {})}, input=input)
    if check and r.returncode != 0:
        raise AssertionError(f"git {args}: {r.stdout}{r.stderr}")
    return r


@pytest.fixture
def world(tmp_path):
    remote = tmp_path / "remote.git"
    subprocess.run(["git", "init", "--bare", "-q", "-b", "test/integration", str(remote)], check=True)
    repo = tmp_path / "repo"
    subprocess.run(["git", "init", "-q", "-b", "test/integration", str(repo)], check=True)
    for k, v in (("user.email", "t@t"), ("user.name", "t"), ("core.autocrlf", "false")):
        _git(repo, "config", k, v)
    (repo / "a.txt").write_text("base\n")
    (repo / "b.txt").write_text("base\n")
    _git(repo, "add", ".")
    _git(repo, "commit", "-qm", "base")
    _git(repo, "remote", "add", "origin", str(remote))
    _git(repo, "push", "-q", "origin", "test/integration")
    base = _git(repo, "rev-parse", "HEAD").stdout.strip()
    doc = {"verdicts": str(tmp_path / "verdicts.jsonl"), "overrides": str(tmp_path / "overrides.jsonl"),
           "reviewers": {"*": ["rev2"]}, "baseline": base,
           "protected_refs": ["refs/heads/test/integration", "refs/heads/main"]}
    s = ac.Settings(doc, "test")
    ac.install_hook(s, repo, sys.executable)

    class W:
        pass
    w = W()
    w.repo, w.remote, w.base, w.s, w.doc, w.tmp = repo, remote, base, s, doc, tmp_path

    def lane(name, files=("a.txt",), start="test/integration"):
        _git(repo, "checkout", "-q", "-B", name, start)
        for f in files:
            p = repo / f
            p.write_text(p.read_text() + name + "\n")
        _git(repo, "commit", "-qam", f"{name} work")
        head = _git(repo, "rev-parse", "HEAD").stdout.strip()
        _git(repo, "checkout", "-q", "test/integration")
        return head

    def merge(head, msg="integrate"):
        _git(repo, "merge", "--no-ff", "-q", head, "-m", msg)
        return _git(repo, "rev-parse", "HEAD").stdout.strip()

    def verdict(head, v, lane="lane1", reviewer="rev2"):
        return ac.record(s, repo, head, lane, reviewer, v, evidence="e")

    def push(env=None):
        return _git(repo, "push", "-q", "origin", "HEAD:test/integration", check=False, env=env)

    w.lane, w.merge, w.verdict, w.push = lane, merge, verdict, push
    return w


def _remote_head(w):
    return _git(w.remote, "rev-parse", "test/integration").stdout.strip()


def test_hook_is_installed_in_the_common_hooks_folder(world):
    assert ac.hook_installed(world.repo) is None
    wt = world.tmp / "wt"
    _git(world.repo, "worktree", "add", "-q", "--detach", str(wt))
    assert ac.hook_installed(wt) is None


def test_missing_verdict_refuses_the_push(world):
    h = world.lane("lane1")
    world.merge(h)
    r = world.push()
    assert r.returncode != 0 and "ACCEPTANCE GATE" in r.stderr and h[:12] in r.stderr
    assert _remote_head(world) == world.base


def test_current_accept_allows_the_push_and_clean_merge_is_covered(world):
    h = world.lane("lane1")
    world.verdict(h, "ACCEPT")
    m = world.merge(h)
    r = world.push()
    assert r.returncode == 0, r.stderr
    assert _remote_head(world) == m


def test_superseded_accept_refuses_the_push(world):
    h = world.lane("lane1")
    world.verdict(h, "ACCEPT")
    world.verdict(h, "CHANGES NEEDED")
    world.merge(h)
    r = world.push()
    assert r.returncode != 0 and "CHANGES NEEDED" in r.stderr
    assert _remote_head(world) == world.base


def test_changes_needed_refuses_the_push(world):
    h = world.lane("lane1")
    world.verdict(h, "CHANGES NEEDED")
    world.merge(h)
    assert world.push().returncode != 0


def test_verdict_written_between_check_and_push_is_seen_at_the_push(world):
    h = world.lane("lane1")
    world.verdict(h, "ACCEPT")
    m = world.merge(h)
    assert ac.uncovered(world.s, world.repo, m, exclude=[world.base]) == []   # the early check passes
    world.verdict(h, "CHANGES NEEDED")                                          # then the reviewer withdraws
    r = world.push()
    assert r.returncode != 0 and "CHANGES NEEDED" in r.stderr
    assert _remote_head(world) == world.base


def test_one_unaccepted_head_in_a_batch_refuses_the_whole_push(world):
    a = world.lane("lane1", files=("a.txt",))
    b = world.lane("lane2", files=("b.txt",))
    world.verdict(a, "ACCEPT")
    world.merge(a)
    world.merge(b)
    r = world.push()
    assert r.returncode != 0 and b[:12] in r.stderr and a[:12] not in r.stderr


def test_resolved_or_amended_merge_needs_its_own_verdict(world):
    a = world.lane("lane1")
    world.verdict(a, "ACCEPT")
    world.merge(a)
    (world.repo / "b.txt").write_text("slipped in during integration\n")
    _git(world.repo, "commit", "-q", "-a", "--amend", "--no-edit")
    m = _git(world.repo, "rev-parse", "HEAD").stdout.strip()
    r = world.push()
    assert r.returncode != 0 and m[:12] in r.stderr and "not a clean merge" in r.stderr
    # a batch verdict on the integration head covers it
    world.verdict(m, "ACCEPT", lane="batch-c")
    assert world.push().returncode == 0


def test_later_accept_of_a_corrected_head_answers_an_earlier_rejection(world):
    h = world.lane("lane1")
    world.verdict(h, "CHANGES NEEDED")
    _git(world.repo, "checkout", "-q", "lane1")
    (world.repo / "a.txt").write_text((world.repo / "a.txt").read_text() + "fix\n")
    _git(world.repo, "commit", "-qam", "fix F4")
    fixed = _git(world.repo, "rev-parse", "HEAD").stdout.strip()
    _git(world.repo, "checkout", "-q", "test/integration")
    world.verdict(fixed, "ACCEPT")
    world.merge(fixed)
    assert world.push().returncode == 0


def test_rejection_already_on_the_line_still_refuses_what_contains_it(world):
    # pushed under the old process (owner override), then the reviewer's CHANGES NEEDED stands:
    h = world.lane("lane1")
    world.verdict(h, "ACCEPT")
    world.merge(h)
    assert world.push().returncode == 0
    world.verdict(h, "CHANGES NEEDED")
    c = world.lane("lane2", files=("b.txt",))
    world.verdict(c, "ACCEPT", lane="lane2")
    world.merge(c)
    r = world.push()
    assert r.returncode != 0 and h[:12] in r.stderr


def test_only_the_assigned_reviewer_counts_and_never_the_lane_itself(world):
    h = world.lane("lane1")
    with pytest.raises(ac.NotCovered):
        ac.record(world.s, world.repo, h, "lane1", "lane1", "ACCEPT", "e")
    with pytest.raises(ac.NotCovered):
        ac.record(world.s, world.repo, h, "lane1", "coord", "ACCEPT", "e")
    # a hand-written line by someone else does not count either
    with open(world.s.verdicts, "a") as f:
        f.write(json.dumps({"time": "x", "head": h, "lane": "lane1", "reviewer": "coord",
                            "verdict": "ACCEPT"}) + "\n")
    world.merge(h)
    assert world.push().returncode != 0


def test_damaged_record_refuses(world):
    h = world.lane("lane1")
    world.verdict(h, "ACCEPT")
    with open(world.s.verdicts, "a") as f:
        f.write("{not json\n")
    world.merge(h)
    r = world.push()
    assert r.returncode != 0 and "cannot be read" in r.stderr


def test_unprotected_refs_are_not_gated(world):
    world.lane("lane1")
    r = _git(world.repo, "push", "-q", "origin", "lane1", check=False)
    assert r.returncode == 0, r.stderr


def test_owner_override_is_recorded_before_it_is_used(world):
    h = world.lane("lane1")
    world.merge(h)
    r = world.push(env={"MENTIS_ACCEPTANCE_OVERRIDE": "owner: ship it, I accept the risk"})
    assert r.returncode == 0, r.stderr
    rows = [json.loads(x) for x in world.s.overrides.read_text().splitlines()]
    assert rows and rows[-1]["owner_words"].startswith("owner: ship it") and h[:12] in rows[-1]["would_have_refused"]


# -- the release tool --------------------------------------------------------------------

class _Cfg:
    def __init__(self, w, commit, components=None, sources=None):
        self.repo, self.acceptance_doc, self.path = w.repo, w.doc, "cfg"
        self._commit = commit
        self.components = components or {}
        self.sources = sources or {}
        self.releases = w.tmp / "releases"
        self.logged = []

    def release(self, rid):
        return {"source": {"commit": self._commit}, "components": self.components}


def test_release_tool_refuses_an_unaccepted_or_superseded_commit(world, monkeypatch):
    monkeypatch.setattr(me, "lifecycle_log", lambda *a, **k: None)
    h = world.lane("lane1")
    m = world.merge(h)
    cfg = _Cfg(world, m)
    assert me.acceptance_gate(cfg, "r1", "deploy test", None)          # missing verdict
    world.verdict(h, "ACCEPT")
    assert me.acceptance_gate(cfg, "r1", "deploy test", None) == []
    world.verdict(h, "CHANGES NEEDED")                                  # superseded
    why = me.acceptance_gate(cfg, "r1", "deploy test", None)
    assert why and "CHANGES NEEDED" in why[0]
    # the owner's override: recorded, then waived
    assert me.acceptance_gate(cfg, "r1", "deploy test", "owner's words") == []
    assert "owner's words" in world.s.overrides.read_text()


def test_deploy_refuses_before_changing_anything(world, monkeypatch):
    h = world.lane("lane1")
    m = world.merge(h)
    cfg = _Cfg(world, m)
    monkeypatch.setattr(me, "off_integration", lambda *a: None)
    monkeypatch.setattr(me, "tool_differs", lambda *a: None)
    monkeypatch.setattr(me, "switch", lambda *a, **k: pytest.fail("switched an unaccepted release"))

    class A:
        release, environment, acceptance_override = "r1", "test", None
    with pytest.raises(me.Refused, match="not covered by current reviewer ACCEPTs"):
        me._deploy_locked(cfg, {"name": "test", "role": "test"}, A())


def test_promotion_blockers_include_acceptance(world, monkeypatch):
    h = world.lane("lane1")
    cfg = _Cfg(world, world.merge(h))
    cfg.acceptance = lambda rid: {"served_in": [], "records": []}
    out = me.promotion_blockers(cfg, "r1")
    assert any(x.startswith("acceptance") for x in out)


def test_no_acceptance_section_is_said_not_silent(world, capsys):
    cfg = _Cfg(world, world.base)
    cfg.acceptance_doc = None
    assert me.acceptance_blockers(cfg, "r1") == []
    assert "configures no acceptance gate" in capsys.readouterr().err


def test_real_environments_file_configures_the_gate():
    cfg_doc = json.loads((pathlib.Path(me.HERE) / "environments.json").read_text("utf-8"))
    s = ac.Settings(cfg_doc["acceptance"], "environments.json")
    assert "refs/heads/test/integration" in s.protected and "refs/heads/main" in s.protected
    assert s.assigned("anything") and s.baseline


def _second_repo(w, name):
    """Another repository (MARS's shape): its own baseline commit, its own lane heads."""
    r = w.tmp / name
    subprocess.run(["git", "init", "-q", "-b", "main", str(r)], check=True)
    for k, v in (("user.email", "t@t"), ("user.name", "t"), ("core.autocrlf", "false")):
        _git(r, "config", k, v)
    (r / "m.txt").write_text("base\n")
    _git(r, "add", ".")
    _git(r, "commit", "-qm", "mars base")
    base = _git(r, "rev-parse", "HEAD").stdout.strip()
    _git(r, "checkout", "-q", "-b", "lane")
    (r / "m.txt").write_text("base\nlane\n")
    _git(r, "commit", "-qam", "mars lane work")
    head = _git(r, "rev-parse", "HEAD").stdout.strip()
    return r, base, head


def test_a_second_repository_needs_its_own_baseline_and_verdicts(world):
    mars, mbase, mhead = _second_repo(world, "mars")
    assert "no acceptance baseline" in ac.uncovered(world.s, mars, mhead)[0]
    doc = {**world.doc, "baseline": [world.base, mbase]}
    s = ac.Settings(doc, "test")
    assert any(mhead[:12] in w for w in ac.uncovered(s, mars, mhead))
    v = ac.record(s, mars, mhead, "marslane", "rev2", "ACCEPT", "e")
    assert v["repo"] == "mars"
    assert ac.uncovered(s, mars, mhead) == []
    ac.record(s, mars, mhead, "marslane", "rev2", "CHANGES NEEDED", "e")
    assert ac.uncovered(s, mars, mhead)


def test_release_tool_checks_every_component_commit(world, monkeypatch):
    """rev2 N2: a release carrying an unaccepted MARS binary is refused like its Mentis commit."""
    monkeypatch.setattr(me, "lifecycle_log", lambda *a, **k: None)
    mars, mbase, mhead = _second_repo(world, "mars")
    world.doc["baseline"] = [world.base, mbase]
    h = world.lane("lane1")
    m = world.merge(h)
    world.verdict(h, "ACCEPT")
    comps = {"mars": {"sha256": "aa" * 32}}
    cfg = _Cfg(world, m, components=comps, sources={"mars": {"repo": str(mars)}})
    monkeypatch.setattr(me, "components_of", lambda c: {"mars": "mars"} if c else {})
    monkeypatch.setattr(me, "binaries", lambda c: {})
    why = me.acceptance_blockers(cfg, "r1")
    assert why and "no recorded commit" in why[0]
    monkeypatch.setattr(me, "binaries", lambda c: {"aa" * 32: {"commit": mhead}})
    why = me.acceptance_blockers(cfg, "r1")
    assert why and all(w.startswith(f"acceptance (mars {mhead[:12]})") for w in why)
    ac.record(ac.Settings(world.doc, "t"), mars, mhead, "marslane", "rev2", "ACCEPT", "e")
    assert me.acceptance_blockers(cfg, "r1") == []


# -- local CI results (owner, 2026-12-04: no hosted CI; coverage preserved, never waived) ----

STEPS = ["toolchain", "build", "test", "clippy", "python-dev", "probe-python", "conformance-python",
         "probe-rust", "conformance-rust", "python-local", "unit-contract", "cargo-deny"]
WIN = "x86_64-pc-windows-msvc"


def _ci_doc(w, has):
    return {**w.doc, "ci": {"records": str(w.tmp / "ci-records.jsonl"),
                            "repos": [{"name": "MARS", "has": has, "required": [WIN], "steps": STEPS}]}}


def _ci(w, commit, platform=WIN, result="passed", clean=True, fail=(), drop=(), reason=None):
    steps = [{"name": n, "exit": 1 if n in fail else 0, "log": f"{n}.log"} for n in STEPS if n not in drop]
    rec = {"commit": commit, "platform": platform, "result": result, "clean": clean, "steps": steps,
           "finished": "t", "run_dir": "d"}
    if reason:
        rec["reason"], rec["steps"] = reason, []
    with open(w.tmp / "ci-records.jsonl", "a", encoding="utf-8") as f:
        f.write(json.dumps(rec) + "\n")


def test_ci_needs_a_passing_clean_complete_required_platform_record_for_the_exact_commit(world):
    mars, mbase, mhead = _second_repo(world, "mars")
    s = ac.Settings(_ci_doc(world, mbase), "t")
    assert "no local CI result on required platform" in ac.ci_blockers(s, mars, mhead)[0]
    _ci(world, mbase)                                              # another commit's pass
    assert ac.ci_blockers(s, mars, mhead)
    _ci(world, mhead, platform="x86_64-unknown-linux-gnu")         # readiness platform only
    _ci(world, mhead, platform="aarch64-apple-darwin", result="not run", reason="not run: no machine")
    assert "no local CI result on required platform" in ac.ci_blockers(s, mars, mhead)[0]
    _ci(world, mhead, result="failed", fail=("clippy",))
    assert "clippy" in ac.ci_blockers(s, mars, mhead)[0]
    _ci(world, mhead, drop=("cargo-deny",))                        # "passed" but a step missing
    assert "cargo-deny" in ac.ci_blockers(s, mars, mhead)[0]
    _ci(world, mhead, clean=False)
    assert "not clean" in ac.ci_blockers(s, mars, mhead)[0]
    _ci(world, mhead)
    assert ac.ci_blockers(s, mars, mhead) == []
    _ci(world, mhead, result="failed", fail=("test",))             # a later failure withdraws the pass
    assert ac.ci_blockers(s, mars, mhead)
    # a repository the ci section does not name (Mentis) needs no CI record
    assert ac.ci_blockers(s, world.repo, world.base) == []


def test_ci_record_unreadable_refuses(world):
    mars, mbase, mhead = _second_repo(world, "mars")
    s = ac.Settings(_ci_doc(world, mbase), "t")
    with open(world.tmp / "ci-records.jsonl", "a") as f:   # a run that failed before knowing its platform
        f.write(json.dumps({"commit": mhead, "platform": None, "result": "failed", "steps": []}) + "\n")
    _ci(world, mhead)
    assert ac.ci_blockers(s, mars, mhead) == []
    with open(world.tmp / "ci-records.jsonl", "a") as f:
        f.write("{not json\n")
    assert "cannot be read" in ac.ci_blockers(s, mars, mhead)[0]


def test_protected_push_needs_the_ci_result_through_the_installed_hook(world):
    doc = _ci_doc(world, world.base)                    # this repository is the CI-gated one
    s = ac.Settings(doc, "t")
    ac.install_hook(s, world.repo, sys.executable)
    h = world.lane("lane1")
    m = world.merge(h)
    ac.record(s, world.repo, h, "lane1", "rev2", "ACCEPT", "e")
    r = world.push()
    assert r.returncode != 0 and "no local CI result on required platform" in r.stderr
    assert _remote_head(world) == world.base
    _ci(world, h)                                       # the lane head's pass is not the merge's
    assert world.push().returncode != 0
    _ci(world, m)
    r = world.push()
    assert r.returncode == 0, r.stderr
    assert _remote_head(world) == m
    out = subprocess.run([sys.executable, str(pathlib.Path(ac.__file__)), "--settings",
                          str(pathlib.Path(_git(world.repo, "rev-parse", "--path-format=absolute",
                                                "--git-common-dir").stdout.strip()) / "hooks" / ac.HOOK_MARK
                              / "settings.json"), "--repo", str(world.repo), "ci", m],
                         capture_output=True, text=True)
    assert out.returncode == 0 and "CI satisfied" in out.stdout and WIN in out.stdout


def test_release_tool_refuses_a_component_without_its_ci_result(world, monkeypatch):
    monkeypatch.setattr(me, "lifecycle_log", lambda *a, **k: None)
    mars, mbase, mhead = _second_repo(world, "mars")
    world.doc.update(_ci_doc(world, mbase))
    world.doc["baseline"] = [world.base, mbase]
    h = world.lane("lane1")
    m = world.merge(h)
    world.verdict(h, "ACCEPT")
    s = ac.Settings(world.doc, "t")
    ac.record(s, mars, mhead, "marslane", "rev2", "ACCEPT", "e")
    cfg = _Cfg(world, m, components={"mars": {"sha256": "aa" * 32}}, sources={"mars": {"repo": str(mars)}})
    monkeypatch.setattr(me, "components_of", lambda c: {"mars": "mars"} if c else {})
    monkeypatch.setattr(me, "binaries", lambda c: {"aa" * 32: {"commit": mhead}})
    why = me.acceptance_blockers(cfg, "r1")
    assert why and all(w.startswith(f"local CI (mars {mhead[:12]})") for w in why)
    _ci(world, mhead)
    assert me.acceptance_blockers(cfg, "r1") == []


def test_real_environments_file_requires_windows_ci_for_mars():
    doc = json.loads((pathlib.Path(me.HERE) / "environments.json").read_text("utf-8"))["acceptance"]
    (mars,) = [r for r in doc["ci"]["repos"] if r["name"] == "MARS"]
    assert mars["required"] == [WIN] and mars["steps"] == STEPS
    assert mars["has"] in doc["baseline"]


def test_ci_pass_counts_only_from_a_script_a_reviewer_accepted(world):
    """rev2 r33 F2: the commit under test never supplies its own judge. A record from a
    ci/local_ci.py that differs from the script at every ACCEPTed head does not pass, even when
    it says it passed; the accepted script's record does (hashed with LF line endings)."""
    import hashlib
    mars, mbase, mhead = _second_repo(world, "mars")
    (mars / "ci").mkdir()
    (mars / "ci" / "local_ci.py").write_bytes(b"print('accepted runner')\n")
    _git(mars, "add", ".")
    _git(mars, "commit", "-qm", "runner")
    runner_head = _git(mars, "rev-parse", "HEAD").stdout.strip()
    (mars / "ci" / "local_ci.py").write_bytes(b"print('skips steps, says passed')\n")
    _git(mars, "commit", "-qam", "candidate edits its judge")
    cand = _git(mars, "rev-parse", "HEAD").stdout.strip()
    doc = _ci_doc(world, mbase)
    doc["ci"]["repos"][0]["script"] = "ci/local_ci.py"
    s = ac.Settings(doc, "t")
    good = hashlib.sha256(b"print('accepted runner')\n").hexdigest()
    own = hashlib.sha256(b"print('skips steps, says passed')\n").hexdigest()

    def rec(sha):
        _ci(world, cand)
        rows = (world.tmp / "ci-records.jsonl").read_text("utf-8").splitlines()
        last = json.loads(rows[-1])
        last["script_sha256"] = sha
        (world.tmp / "ci-records.jsonl").write_text("\n".join(rows[:-1] + [json.dumps(last)]) + "\n", "utf-8")

    rec(good)
    assert "not the script of any head with a current reviewer ACCEPT" in ac.ci_blockers(s, mars, cand)[0]
    ac.record(s, mars, runner_head, "opsmech", "rev2", "ACCEPT", "e")          # the runner is reviewed
    assert ac.ci_blockers(s, mars, cand) == []
    rec(own)                                                                   # the candidate judged itself
    assert "not the script of any head" in ac.ci_blockers(s, mars, cand)[0]
    rec(good)
    ac.record(s, mars, runner_head, "opsmech", "rev2", "CHANGES NEEDED", "e")  # runner acceptance withdrawn
    assert ac.ci_blockers(s, mars, cand)


def test_real_environments_file_pins_the_ci_script_to_accepted_heads():
    doc = json.loads((pathlib.Path(me.HERE) / "environments.json").read_text("utf-8"))["acceptance"]
    (mars,) = [r for r in doc["ci"]["repos"] if r["name"] == "MARS"]
    assert mars["script"] == "ci/local_ci.py"

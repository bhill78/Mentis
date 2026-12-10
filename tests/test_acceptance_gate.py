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

    def verdict(head, v, lane="lane1", reviewer="rev2", **kw):
        return ac.record(s, repo, head, lane, reviewer, v, evidence="e", **kw)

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
    # a batch verdict on the integration head covers it (a merge's ACCEPT says what it covered)
    world.verdict(m, "ACCEPT", lane="batch-c", whole=True)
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
    m = world.merge(h)
    r = world.push(env={"MENTIS_ACCEPTANCE_OVERRIDE": f"owner: ship {m[:7]} with lane1 {h[:7]}, I accept the risk"})
    assert r.returncode == 0, r.stderr
    rows = [json.loads(x) for x in world.s.overrides.read_text().splitlines()]
    assert rows and rows[-1]["owner_words"].startswith("owner: ship ") and h[:12] in rows[-1]["would_have_refused"]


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
    # the owner's override: recorded, then waived (the words name the release's commit, and the
    # rejected commit they waive)
    assert me.acceptance_gate(cfg, "r1", "deploy test", f"owner's words for {m[:7]} and {h[:7]}") == []
    assert "owner's words" in world.s.overrides.read_text()


def test_a_role_that_does_not_require_acceptance_refuses_only_a_recorded_rejection(world, monkeypatch, capsys):
    """Owner brief 2026-12-10 (Workflow ent-55a49d75d857: review and full regression are not
    prerequisites for TEST): `required_for` names the roles needing full acceptance and local CI.
    Elsewhere a missing or pending review refuses nothing, but a rejection recorded and not
    answered still does (owner, 2026-12-04: a rejected candidate is never deployed)."""
    monkeypatch.setattr(me, "lifecycle_log", lambda *a, **k: None)
    world.doc["required_for"] = ["production"]
    h = world.lane("lane1")
    m = world.merge(h)
    cfg = _Cfg(world, m)
    assert me.acceptance_gate(cfg, "r1", "deploy test", None, "test") == [], "no review: TEST goes ahead"
    assert "only a recorded rejection refuses" in capsys.readouterr().err
    assert me.acceptance_gate(cfg, "r1", "promote", None), "production still needs the ACCEPT"
    world.verdict(h, "CHANGES NEEDED")
    why = me.acceptance_gate(cfg, "r1", "deploy test", None, "test")
    assert why and "CHANGES NEEDED" in why[0], "a recorded rejection refuses TEST too"
    fix = world.lane("lane1", start=h)                 # the same lane's correction, reviewed
    world.verdict(fix, "ACCEPT")
    cfg._commit = world.merge(fix)
    assert me.acceptance_gate(cfg, "r1", "deploy test", None, "test") == []
    # integrate-test reads the same section: the doc's roles, not a fixed list
    assert ac.Settings(world.doc, "t").requires("production") and not ac.Settings(world.doc, "t").requires("test")
    assert ac.Settings({k: v for k, v in world.doc.items() if k != "required_for"}, "t").requires("test"), \
        "a section that names no roles keeps the earlier behaviour"


def test_deploy_to_a_role_that_does_not_require_acceptance_passes_that_check(world, monkeypatch):
    world.doc["required_for"] = ["production"]
    h = world.lane("lane1")
    cfg = _Cfg(world, world.merge(h))
    monkeypatch.setattr(me, "off_integration", lambda *a: None)
    monkeypatch.setattr(me, "tool_differs", lambda *a: None)

    class Reached(Exception):
        pass

    def qualification(*a, **k):
        raise Reached
    monkeypatch.setattr(me, "qualification_gate", qualification)

    class A:
        release, environment, acceptance_override = "r1", "test", None
    with pytest.raises(Reached):
        me._deploy_locked(cfg, {"name": "test", "role": "test"}, A())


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
    s = ac.Settings(ac.resolve_section(cfg_doc), "environments.json")
    assert "refs/heads/main" in s.protected
    assert s.assigned("anything") and s.baseline
    # governance, not the tool, says what TEST needs (owner brief 2026-12-10): production needs full
    # acceptance and local CI; TEST and its integration branch do not; a rejection refuses anywhere
    assert s.requires("production") and not s.requires("test")
    assert "refs/heads/test/integration" not in s.protected
    assert "test" not in (cfg_doc["qualification"].get("required_for") or [])
    assert "ent-55a49d75d857" in cfg_doc["acceptance"]["basis"]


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


# -- E-7: Mentis's own review verdicts, read from the Brain the environment serves --------------

OPERATIONAL = """CREATE TABLE operational (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, at REAL NOT NULL,
    actor TEXT NOT NULL, act TEXT NOT NULL, conversation TEXT, turn TEXT, execution TEXT,
    runtime TEXT, because TEXT, caused_by TEXT, about TEXT NOT NULL, detail TEXT NOT NULL,
    prev_hash TEXT, hash TEXT)"""


class Brain:
    """A Brain's operational record as `record_review_verdict` and delegation leave it: an
    enclosing Work (the carrier's), a Builder's Work inside it, and review requests that declare
    which Work they review, asked of a Reviewer."""

    def __init__(self, folder):
        import sqlite3
        import time
        folder.mkdir()
        self.folder, self.t = folder, time.time() - 3600
        con = sqlite3.connect(folder / "corpus.db")
        con.execute(OPERATIONAL)
        con.commit()
        con.close()
        self.n = 0
        self.act("E", "expectation-recorded", "owner", about=["p-carrier"],
                 detail={"constraints": {"runtime": "claude"}})
        self.act("W", "expectation-recorded", "p-carrier", caused_by="E", about=["p-builder"],
                 detail={"constraints": {"runtime": "claude"}, "repository": {"path": "x"}})
        self.act("W-run", "execution-started", "p-builder", caused_by="W", execution="x-builder", runtime="claude")
        self.act("W-claim", "outcome-claimed", "p-builder", caused_by="W", execution="x-builder", runtime="claude")

    def act(self, i, act, actor, caused_by=None, about=(), detail=None, execution=None, runtime=None):
        import sqlite3
        self.n += 1
        con = sqlite3.connect(self.folder / "corpus.db")
        con.execute("INSERT INTO operational (id, at, actor, act, execution, runtime, caused_by, about, detail) "
                    "VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    (i, self.t + self.n, actor, act, execution, runtime, caused_by, json.dumps(list(about)),
                     json.dumps(detail or {})))
        con.commit()
        con.close()
        return i

    checkout = "x"

    def review(self, rid, of="W", asked="p-rev", under="E", checkout=None):
        return self.act(rid, "expectation-recorded", "p-carrier", caused_by=under, about=[asked],
                        detail={"repository": {"path": checkout or self.checkout, "review_of": of}})

    def verdict(self, vid, commit, verdict="pass", request="R1", actor="p-rev", execution="x-rev",
                runtime="codex", caused_by=None):
        return self.act(vid, "review-verdict", actor, caused_by=caused_by or request, about=[request],
                        execution=execution, runtime=runtime,
                        detail={"verdict": verdict, "commit": commit, "runtime": runtime, "summary": "s"})


@pytest.fixture
def mworld(world):
    world.brain = Brain(world.tmp / "brain")
    world.brain.checkout = str(world.repo)                       # the reviews declare this checkout
    # "mentis" is an assignable reviewer: Brain verdicts count only where `reviewers` lets them
    doc = {**world.doc, "reviewers": {"*": ["rev2", "mentis"]},
           "mentis_reviews": {"environment": "test", "brain": str(world.brain.folder)}}
    world.s = ac.Settings(doc, "test")
    ac.install_hook(world.s, world.repo, sys.executable)        # the hook reads the Brain too
    world.brain.review("R1")
    return world


def test_a_mentis_review_pass_by_the_assigned_reviewer_lets_the_push_through_the_installed_hook(mworld):
    h = mworld.lane("lane1")
    m = mworld.merge(h)
    assert mworld.push().returncode != 0, "nothing accepted it yet"
    mworld.brain.verdict("V1", h[:12])                           # a short commit, as agents write it
    assert ac.uncovered(mworld.s, mworld.repo, m, exclude=[mworld.base]) == []
    r = mworld.push()
    assert r.returncode == 0, r.stderr
    assert _remote_head(mworld) == m
    v = ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))[h]
    assert v["verdict"] == "ACCEPT" and v["lane"] == "mentis:E" and v["reviewer"] == "mentis:p-rev"
    assert "V1" in v["evidence"] and "W" in v["evidence"]


def test_a_mentis_block_refuses_until_a_later_pass_of_the_correction_in_the_same_work(mworld):
    h = mworld.lane("lane1")
    mworld.brain.verdict("V1", h, verdict="block")
    m = mworld.merge(h)
    r = mworld.push()
    assert r.returncode != 0 and "CHANGES NEEDED" in r.stderr and "mentis:p-rev" in r.stderr
    # the correction: a second Work in the same enclosing Work, reviewed by a second request
    _git(mworld.repo, "reset", "-q", "--hard", mworld.base)
    _git(mworld.repo, "checkout", "-q", "lane1")
    (mworld.repo / "a.txt").write_text("fixed\n")
    _git(mworld.repo, "commit", "-qam", "correction")
    fixed = _git(mworld.repo, "rev-parse", "HEAD").stdout.strip()
    _git(mworld.repo, "checkout", "-q", "test/integration")
    mworld.brain.act("W2", "expectation-recorded", "p-carrier", caused_by="E", about=["p-builder"],
                     detail={"constraints": {"runtime": "claude"}})
    mworld.brain.review("R2", of="W2")
    mworld.brain.verdict("V2", fixed, request="R2", execution="x-rev-2")
    m = mworld.merge(fixed)
    r = mworld.push()
    assert r.returncode == 0, r.stderr


@pytest.mark.parametrize("case", ["author", "author-runtime", "carrier", "not-asked", "undeclared",
                                  "outside-the-run", "no-commit", "builder-run"])
def test_a_review_that_is_not_the_assigned_independent_reviewers_does_not_count(mworld, case):
    h = mworld.lane("lane1")
    b = mworld.brain
    if case == "author":
        b.review("R9", asked="p-builder")
        b.verdict("V", h, request="R9", actor="p-builder")
    elif case == "author-runtime":
        b.verdict("V", h, runtime="claude")                      # same runtime as the Work's runs
    elif case == "carrier":
        b.review("R9", asked="p-carrier")
        b.verdict("V", h, request="R9", actor="p-carrier")
    elif case == "not-asked":
        b.verdict("V", h, actor="p-other")
    elif case == "undeclared":
        b.act("R9", "expectation-recorded", "p-carrier", caused_by="E", about=["p-rev"],
              detail={"persona": "Reviewer"})
        b.verdict("V", h, request="R9")
    elif case == "outside-the-run":
        b.verdict("V", h, caused_by="E")
    elif case == "no-commit":
        b.verdict("V", "")
    elif case == "builder-run":
        b.verdict("V", h, execution="x-builder")
    mworld.merge(h)
    assert mworld.push().returncode != 0
    assert h not in ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))


def test_incomplete_withdraws_an_earlier_pass_of_that_head(mworld):
    h = mworld.lane("lane1")
    mworld.brain.verdict("V1", h)
    mworld.brain.verdict("V2", h, verdict="incomplete")
    mworld.merge(h)
    assert mworld.push().returncode != 0


def test_an_assigned_reviewers_changes_needed_is_not_superseded_by_a_mentis_pass(mworld):
    """rev2 run 61 G1 (replaces test_the_latest_verdict_for_a_head_decides_across_the_file_and_the_brain):
    a later Mentis pass of a head the assigned reviewer rejected in the verdicts file does not turn
    it ACCEPT, from the same Work's reviewer or an unrelated Work's. Only the assigned reviewer's own
    later verdict (or the correction, reviewed as such) answers it."""
    h = mworld.lane("lane1")
    mworld.brain.verdict("V1", h)                    # an hour ago (the fixture's clock)
    mworld.verdict(h, "CHANGES NEEDED")              # rev2, now
    m = mworld.merge(h)
    r = mworld.push()
    assert r.returncode != 0 and "CHANGES NEEDED" in r.stderr
    b = mworld.brain
    b.t += 7200                                      # later Mentis passes of the same head
    b.verdict("V2", h, execution="x-rev-2")
    b.act("U", "expectation-recorded", "p-carrier", caused_by="E", about=["p-other-builder"],
          detail={"constraints": {"runtime": "claude"}})
    b.review("RU", of="U", asked="p-rev")
    b.verdict("VU", h, request="RU", execution="x-rev-u")
    cur = ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))[h]
    assert cur["verdict"] == "CHANGES NEEDED" and cur["reviewer"] == "rev2"
    assert mworld.push().returncode != 0
    assert _remote_head(mworld) == mworld.base
    mworld.verdict(h, "ACCEPT")                      # the assigned reviewer's own later word does
    assert mworld.push().returncode == 0


def test_a_mentis_block_then_pass_does_not_launder_an_assigned_reviewers_changes_needed(mworld):
    """A Mentis block of a head the file already rejects does not become the head's current verdict,
    so that Work's later pass cannot answer the file's rejection through it."""
    h = mworld.lane("lane1")
    mworld.merge(h)
    mworld.verdict(h, "CHANGES NEEDED")              # rev2
    b = mworld.brain
    b.t = __import__("time").time() + 5
    b.verdict("V1", h, verdict="block")
    b.verdict("V2", h, execution="x-rev-2")
    cur = ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))[h]
    assert cur["verdict"] == "CHANGES NEEDED" and cur["reviewer"] == "rev2"
    assert mworld.push().returncode != 0


def test_a_mentis_block_is_not_superseded_by_another_works_pass(mworld):
    """The same rule inside the Brain: a block by one Work's reviewer is answered by a later pass in
    that Work (the correction), never by the reviewer of an unrelated Work passing the same head."""
    h = mworld.lane("lane1")
    b = mworld.brain
    b.verdict("V1", h, verdict="block")
    b.act("E2", "expectation-recorded", "owner", about=["p-carrier2"], detail={})
    b.act("U", "expectation-recorded", "p-carrier2", caused_by="E2", about=["p-other-builder"], detail={})
    b.review("RU", of="U", asked="p-rev3", under="E2")
    b.verdict("VU", h, request="RU", actor="p-rev3", execution="x-rev-u", caused_by="RU")
    cur = ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))[h]
    assert cur["verdict"] == "CHANGES NEEDED" and cur["lane"] == "mentis:E"
    mworld.merge(h)
    assert mworld.push().returncode != 0


def test_mentis_verdicts_count_only_where_the_reviewers_assignment_names_mentis(mworld):
    """rev2 run 61 G2: `reviewers` decides for Brain verdicts too ("mentis" is the assignable name).
    Not assigned -> they count nowhere; a lane the owner assigned to a named reviewer keeps only that
    reviewer's verdicts, also when "*" includes mentis and the head is that lane's (the file says so)."""
    h = mworld.lane("lane1")
    mworld.merge(h)                                  # the reviews' declared checkout holds h
    mworld.brain.verdict("V1", h)
    mworld.s = ac.Settings({**mworld.s.doc, "reviewers": {"lane1": ["rev3"], "*": ["rev2"]}}, "test")
    assert h not in ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))
    mworld.s = ac.Settings({**mworld.s.doc, "reviewers": {"lane1": ["rev3"], "*": ["rev2", "mentis"]}}, "test")
    assert ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))[h]["verdict"] == "ACCEPT"
    # the head is lane1's (a verdict on it in the file names the lane): only rev3 decides it
    ac.record(mworld.s, mworld.repo, h, "lane1", "rev3", "CHANGES NEEDED", evidence="e")
    mworld.brain.t += 7200
    mworld.brain.verdict("V2", h, execution="x-rev-2")
    cur = ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))[h]
    assert cur["verdict"] == "CHANGES NEEDED" and cur["reviewer"] == "rev3"
    # a Mentis-specific assignment: mentis:<Work> keys work like lanes
    mworld.s = ac.Settings({**mworld.s.doc, "reviewers": {"*": ["rev2"], "mentis:E": ["mentis"]}}, "test")
    h2 = mworld.lane("lane2", files=("b.txt",))
    mworld.merge(h2)
    mworld.brain.verdict("V3", h2, execution="x-rev-3")
    assert ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))[h2]["verdict"] == "ACCEPT"


def test_a_mentis_pass_counts_only_for_a_commit_in_the_reviewed_works_checkout(mworld, tmp_path):
    """rev2 run 61: the verdict's commit is bound to the Work under review: it must be in the history
    of the checkout the review request declares (a checkout of this repository), full id or short.
    A pass of a commit that checkout never held does not count."""
    h = mworld.lane("lane1")
    work = tmp_path / "work-checkout"
    _git(mworld.repo, "worktree", "add", "-q", "--detach", str(work), mworld.base)
    mworld.brain.review("R5", checkout=str(work))
    mworld.brain.verdict("V5", h, request="R5")                  # the full id: not in that checkout
    assert h not in ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))
    _git(work, "checkout", "-q", "--detach", h)                  # the Work's checkout holds h
    assert ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))[h]["verdict"] == "ACCEPT"


def test_the_verdicts_file_keeps_working_with_a_brain_configured(mworld):
    h = mworld.lane("lane1")
    mworld.verdict(h, "ACCEPT")
    m = mworld.merge(h)
    assert mworld.push().returncode == 0
    assert _remote_head(mworld) == m


def test_a_file_line_cannot_pose_as_a_mentis_review(mworld):
    h = mworld.lane("lane1")
    with open(mworld.doc["verdicts"], "a", encoding="utf-8") as f:
        f.write(json.dumps({"time": "2026-12-05T08:00:00-05:00", "head": h, "lane": "mentis:E",
                            "reviewer": "mentis:p-rev", "verdict": "ACCEPT", ac.BRAIN_MARK: "V1"}) + "\n")
    mworld.merge(h)
    assert mworld.push().returncode != 0


def test_a_configured_brain_that_cannot_be_read_refuses_everything(mworld):
    h = mworld.lane("lane1")
    mworld.verdict(h, "ACCEPT")
    mworld.merge(h)
    (mworld.brain.folder / "corpus.db").rename(mworld.brain.folder / "moved.db")
    r = mworld.push()
    assert r.returncode != 0 and "cannot be read" in r.stderr.replace("has no database: its verdicts cannot be read",
                                                                         "cannot be read")


def test_the_brain_is_the_one_the_named_environment_serves_and_is_opened_read_only(world, tmp_path):
    b = Brain(tmp_path / "served")
    doc = {"acceptance": {**world.doc, "mentis_reviews": {"environment": "test"}},
           "environments": {"test": {"brain": str(b.folder)}, "day-to-day": {"brain": "elsewhere"}}}
    sec = ac.resolve_section(doc)
    assert sec["mentis_reviews"]["brain"] == str(b.folder)
    assert "brain" not in doc["acceptance"]["mentis_reviews"], "the configuration itself is not changed"
    s = ac.Settings(sec, "t")
    con = ac._brain(s.brain)
    import sqlite3
    with pytest.raises(sqlite3.OperationalError):
        con.execute("INSERT INTO operational (id, at, actor, act, about, detail) VALUES ('x', 1, 'a', 'b', '[]', '{}')")
    con.close()
    with pytest.raises(ac.NotCovered, match="names no Brain"):
        ac.Settings({**world.doc, "mentis_reviews": {"environment": "nowhere"}}, "t")


def test_real_environments_file_counts_the_reviews_test_and_day_to_day_record():
    """Maintenance 2026-12-06: Work DAY-TO-DAY coordinates is reviewed in DAY-TO-DAY's Brain; the gate
    reads both Brains (read-only), each verdict judged against its own Brain."""
    doc = json.loads((pathlib.Path(me.__file__).parent / "environments.json").read_text("utf-8"))
    assert doc["acceptance"]["mentis_reviews"] == {"environments": ["test", "day-to-day"]}
    assert "mentis" in doc["acceptance"]["reviewers"]["*"], "Mentis's reviews count only where assigned"
    want = [{"environment": n, "brain": doc["environments"][n]["brain"]} for n in ("test", "day-to-day")]
    assert ac.resolve_section(doc)["mentis_reviews"]["brains"] == want
    assert me.Config(pathlib.Path(me.__file__).parent / "environments.json").acceptance_doc["mentis_reviews"]["brains"]         == want


def test_a_short_commit_counts_only_in_the_repository_its_review_declares(mworld, tmp_path):
    """A Brain holds reviews of many repositories, and agents write short commit ids: another
    repository's 7-character prefix could name a commit here by chance. A short id counts only when
    the review's declared checkout is a checkout of this repository holding it."""
    other = tmp_path / "other"
    subprocess.run(["git", "init", "-q", str(other)], check=True)
    h = mworld.lane("lane1")
    mworld.brain.review("R8", checkout=str(other))
    mworld.brain.verdict("V8", h[:12], request="R8")
    mworld.brain.review("R7", checkout=str(tmp_path / "gone"))
    mworld.brain.verdict("V7", h[:12], request="R7", execution="x-rev-7")
    assert h not in ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))
    # a full id names one commit anywhere, but a pass still counts only when the review's declared
    # checkout holds it (rev2 run 61: bound to the reviewed Work)
    mworld.brain.verdict("V9", h, request="R8", execution="x-rev-9")
    assert h not in ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))
    mworld.merge(h)                                                         # R1's checkout holds h
    mworld.brain.verdict("V10", h, request="R1", execution="x-rev-10")
    assert ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))[h]["verdict"] == "ACCEPT"


def test_a_mentis_block_is_answered_by_its_works_pass_of_the_correction_also_accepted_in_the_file(mworld):
    """The demonstration's shape (fa96b881 blocked, 3b6ee60c passed by the same Work's reviewer, then
    rev2 accepted 3b6ee60c too): the file's later ACCEPT of the correction does not hide the Work's
    own pass that answers the block."""
    h = mworld.lane("lane1")
    mworld.merge(h)
    b = mworld.brain
    b.verdict("V1", h, verdict="block")
    fixed = mworld.lane("lane1", start="lane1")
    m = mworld.merge(fixed)
    b.verdict("V2", fixed, execution="x-rev-2")
    mworld.verdict(fixed, "ACCEPT")                  # rev2, later: the current verdict of `fixed`
    assert ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))[fixed]["reviewer"] == "rev2"
    assert ac.uncovered(mworld.s, mworld.repo, m, exclude=[mworld.base]) == []
    assert mworld.push().returncode == 0


def test_mentis_reviews_of_the_accepted_baseline_line_decide_nothing(mworld):
    """The Brain holds Mentis's reviews from before the gate counted them; a block of a commit already
    in the configured baseline line (accepted by definition) does not refuse every later push."""
    old = mworld.lane("old")
    mworld.merge(old)
    line = _git(mworld.repo, "rev-parse", "HEAD").stdout.strip()
    mworld.brain.verdict("V0", old, verdict="block")
    mworld.s = ac.Settings({**mworld.s.doc, "baseline": line}, "test")
    assert old not in ac.current(mworld.s, ac.verdicts_for(mworld.s, mworld.repo))
    h = mworld.lane("lane1")
    m = mworld.merge(h)
    mworld.verdict(h, "ACCEPT")
    assert ac.uncovered(mworld.s, mworld.repo, m, exclude=[line]) == []


def test_an_explicit_empty_required_for_means_no_role(world):
    """Review B2: [] is a choice (no role needs full acceptance), not a missing key."""
    assert not ac.Settings({**world.doc, "required_for": []}, "t").requires("test")
    assert not ac.Settings({**world.doc, "required_for": []}, "t").requires("production")
    assert ac.Settings(world.doc, "t").requires("production"), "absent: every role, as before"
    cfg = _Cfg(world, world.base)
    cfg.acceptance_doc = {**world.doc, "required_for": []}
    assert me._acceptance_required(cfg, "production") is False
    cfg.acceptance_doc = dict(world.doc)
    assert me._acceptance_required(cfg, "production") is True

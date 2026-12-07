"""tools/reclaim.py: what is reclaimable is decided mechanically, and only that is removed.

Against real Git repositories with a bare remote, all made here; nothing on the host is touched.
"""

from __future__ import annotations

import io
import json
import os
import pathlib
import stat
import subprocess
import sys
import time

import pytest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "tools"))
import reclaim as rc  # noqa: E402

ENV = {**os.environ, "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.invalid",
       "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.invalid"}


def git(cwd, *args, env=None):
    r = subprocess.run(["git", "-C", str(cwd), "-c", "commit.gpgsign=false", *args],
                       capture_output=True, text=True, env=env or ENV)
    assert r.returncode == 0, (args, r.stderr)
    return r.stdout.strip()


@pytest.fixture
def world(tmp_path):
    remote = tmp_path / "remote.git"
    subprocess.run(["git", "init", "--bare", "-q", "-b", "main", str(remote)], check=True)
    repo = tmp_path / "repo"
    subprocess.run(["git", "init", "-q", "-b", "main", str(repo)], check=True)
    (repo / ".gitignore").write_text("ignored/\n")
    (repo / "a.txt").write_text("1\n")
    git(repo, "add", ".")
    git(repo, "commit", "-qm", "base")
    git(repo, "remote", "add", "origin", str(remote))
    git(repo, "push", "-q", "origin", "main")
    git(repo, "push", "-q", "origin", "main:test/integration")
    git(repo, "fetch", "-q", "origin")
    wt = tmp_path / "wt"
    wt.mkdir()
    log = tmp_path / "reclaim-log.jsonl"

    def add(name, *, commit=None, push_to=None):
        path = wt / name
        git(repo, "worktree", "add", "-q", "-b", name, str(path), "origin/main")
        if commit:
            (path / "a.txt").write_text(commit + "\n")
            git(path, "commit", "-qam", commit)
            if push_to:
                git(path, "push", "-q", "origin", f"HEAD:{push_to}")
                git(repo, "fetch", "-q", "origin")
        return path

    def ctx(**kw):
        return rc.Context([repo], [wt], grace_days=0, procs=[], **kw)

    return repo, wt, add, ctx, log


def one(ctx, path):
    return rc.classify_path(ctx, path)


def test_a_dirty_worktree_is_kept(world):
    repo, wt, add, ctx, _ = world
    p = add("dirty")
    (p / "a.txt").write_text("changed\n")
    it = one(ctx(), p)
    assert it["class"] == "keep" and any("tracked change" in r for r in it["reasons"])


def test_untracked_work_is_kept_but_test_temp_is_not(world):
    repo, wt, add, ctx, _ = world
    p = add("untracked")
    (p / "notes.md").write_text("evidence\n")
    assert one(ctx(), p)["class"] == "keep"
    (p / "notes.md").unlink()
    (p / ".pytest_tmp").mkdir()
    (p / ".pytest_tmp" / "x").write_text("x")
    assert one(ctx(), p)["class"] == "reclaimable"


def test_a_worktree_with_a_unique_commit_is_kept(world):
    repo, wt, add, ctx, _ = world
    p = add("unique", commit="only here")
    it = one(ctx(), p)
    assert it["class"] == "keep"
    assert it["facts"]["contained_in"] == "none" and it["facts"]["unpushed"] == 1
    # pushed to a feature branch is still not integrated
    git(p, "push", "-q", "origin", "HEAD:refs/heads/unique")
    git(repo, "fetch", "-q", "origin")
    assert one(ctx(), p)["class"] == "keep"


def test_a_stash_keeps_a_worktree(world):
    repo, wt, add, ctx, _ = world
    p = add("stashed")
    (p / "a.txt").write_text("wip\n")
    git(p, "stash", "-q")
    it = one(ctx(), p)
    assert it["class"] == "keep" and any("stash" in r for r in it["reasons"])


def test_a_merged_clean_worktree_is_reclaimable_and_reclaim_removes_it(world):
    repo, wt, add, ctx, log = world
    p = add("merged", commit="integrated", push_to="main")
    c = ctx()
    it = one(c, p)
    assert it["class"] == "reclaimable" and it["facts"]["contained_in"] == "origin/main"

    out = io.StringIO()
    assert rc.cmd_reclaim(c, [str(p)], False, log, out) == 0
    assert "would" in out.getvalue() and p.exists() and not log.exists()

    # a fresh context: reclaim classifies again at the moment it acts
    git(repo, "merge", "-q", "--ff-only", "origin/main")
    out = io.StringIO()
    assert rc.cmd_reclaim(ctx(), [str(p)], True, log, out) == 0, out.getvalue()
    assert not p.exists()
    assert "merged" not in git(repo, "branch", "--list", "merged")
    rows = [json.loads(x) for x in log.read_text().splitlines()]
    assert {r["result"] for r in rows} == {"done"} and {r["kind"] for r in rows} == {"worktree", "branch"}


def test_reclaim_refuses_a_kept_item_and_logs_the_refusal(world):
    repo, wt, add, ctx, log = world
    p = add("unique2", commit="mine")
    out = io.StringIO()
    assert rc.cmd_reclaim(ctx(), [str(p), "unique2"], True, log, out) == 2
    assert p.exists() and "unique2" in git(repo, "branch", "--list", "unique2")
    rows = [json.loads(x) for x in log.read_text().splitlines()]
    assert [r["result"] for r in rows] == ["refused", "refused"]


def test_the_grace_period_keeps_new_work(world):
    repo, wt, add, ctx, _ = world
    p = add("fresh")
    c = rc.Context([repo], [wt], grace_days=2, procs=[])
    assert one(c, p)["class"] == "keep"


def test_primary_checkout_and_processes_are_in_use(world):
    repo, wt, add, ctx, _ = world
    p = add("running")
    assert one(ctx(), repo)["class"] == "in-use"
    c = rc.Context([repo], [wt], grace_days=0,
                   procs=[{"pid": 7, "name": "node.exe", "exe": "C:/x/node.exe",
                           "cmd": f'node "{p}\\server.js"'}])
    assert one(c, p)["class"] == "in-use"


def test_a_leftover_folder_is_detected_and_reclaimable(world):
    repo, wt, add, ctx, log = world
    husk = wt / "half-removed"
    (husk / ".pytest_tmp" / "deep").mkdir(parents=True)
    f = husk / ".pytest_tmp" / "deep" / "ro.txt"
    f.write_text("x")
    os.chmod(f, stat.S_IREAD)
    other = wt / "evidence-only"
    other.mkdir()
    (other / "shot.png").write_bytes(b"png")
    c = ctx()
    assert one(c, husk)["class"] == "leftover"
    assert one(c, other)["class"] == "unknown"
    assert rc.cmd_reclaim(c, [str(husk), str(other)], True, log, io.StringIO()) == 2
    assert not husk.exists() and other.exists()


def test_a_clone_whose_head_the_repo_lacks_is_kept(world, tmp_path):
    repo, wt, add, ctx, _ = world
    clone = wt / "side"
    subprocess.run(["git", "clone", "-q", str(repo), str(clone)], check=True)
    assert one(ctx(), clone)["class"] == "reclaimable"
    git(clone, "worktree", "add", "-q", str(wt / "side-wt"))
    it = one(ctx(), clone)
    assert it["class"] == "keep" and any("linked worktree" in r for r in it["reasons"])
    assert one(ctx(), wt / "side-wt")["kind"] == "foreign-worktree"
    git(clone, "worktree", "remove", str(wt / "side-wt"))
    (clone / "a.txt").write_text("side\n")
    git(clone, "commit", "-qam", "only in the clone")
    it = one(ctx(), clone)
    assert it["class"] == "keep" and not it["facts"]["head_known_to_repo"]


def test_branches(world):
    repo, wt, add, ctx, _ = world
    git(repo, "branch", "done", "origin/main")
    git(repo, "branch", "open", "origin/main")
    p = add("other")
    (p / "a.txt").write_text("x\n")
    git(p, "commit", "-qam", "x")
    git(repo, "branch", "-f", "open", "other")
    got = {b["facts"]["branch"]: b["class"] for b in rc.classify_branches(ctx(), ctx().repos[0])}
    assert got == {"done": "reclaimable", "open": "keep", "other": "in-use", "main": "in-use"}


def test_the_hook_records_who_made_a_worktree_and_keeps_an_existing_hook(world):
    repo, wt, add, ctx, _ = world
    hooks = repo / ".git" / "hooks"
    old = hooks / "post-checkout"
    old.write_text('#!/bin/sh\necho ran >> "$(git rev-parse --git-common-dir)/old-hook-ran"\n', newline="\n")
    old.chmod(0o755)  # an existing hook is executable; on POSIX git runs no other
    assert rc.install_hook(repo, io.StringIO()) == 0
    assert (hooks / "post-checkout.chained").is_file()
    assert rc.install_hook(repo, io.StringIO()) == 0  # again: idempotent, chained hook kept
    env = {**ENV, "MENTIS_PARTICIPANT": "@builder", "MENTIS_EXPECTATION": "exp-1", "USERNAME": "u"}
    path = wt / "owned"
    git(repo, "worktree", "add", "-q", "-b", "owned", str(path), "origin/main", env=env)
    rows = [json.loads(x) for x in (repo / ".git" / rc.OWNERS_FILE).read_text().splitlines()]
    assert len(rows) == 1
    assert rc.norm(rows[0]["path"]) == rc.norm(path) and rows[0]["branch"] == "owned"
    assert rows[0]["creator"]["MENTIS_PARTICIPANT"] == "@builder"
    assert rows[0]["creator"]["MENTIS_EXPECTATION"] == "exp-1"
    assert (repo / ".git" / "old-hook-ran").is_file()
    # an ordinary checkout is not a creation
    git(path, "checkout", "-q", "-b", "again")
    assert len((repo / ".git" / rc.OWNERS_FILE).read_text().splitlines()) == 1
    it = one(ctx(), path)
    assert it["facts"]["owner"]["MENTIS_PARTICIPANT"] == "@builder" and it["facts"]["owner_age_days"] is not None
    assert it["class"] == "reclaimable"  # owned, but the newly made worktree is clean and contained
    assert rc.Context([repo], [wt], grace_days=2, procs=[]) and \
        one(rc.Context([repo], [wt], grace_days=2, procs=[]), path)["class"] == "keep"


class _Cfg:
    def __init__(self, root):
        self.root = root
        self.releases = root / "releases"
        self.envs = {"day-to-day": {}, "test": {}}

    def serving(self, name):
        return json.loads((self.root / name / "serving.json").read_text())


def test_release_retention(tmp_path, world):
    repo, wt, add, _, log = world
    root = tmp_path / "env"
    now = time.time()

    def rel(rid, days_old):
        d = root / "releases" / rid
        (d / "code").mkdir(parents=True)
        f = d / "code" / "x.py"
        f.write_text("x")
        os.chmod(f, stat.S_IREAD)
        made = time.strftime("%Y-%m-%d %H:%M:%S", time.localtime(now - days_old * 86400))
        (d / "RELEASE.json").write_text(json.dumps({"id": rid, "created_at": made}))

    for i in range(1, 9):
        rel(f"r{i}", 30 - i)
    rel("built-old", 10)
    rel("built-new", 1)
    (root / "releases" / "broken").mkdir()

    def serve(env, history, current, previous):
        (root / env).mkdir(parents=True, exist_ok=True)
        (root / env / "serving.json").write_text(json.dumps({
            "current": {"release": current, "previous": previous},
            "history": [{"release": r} for r in history]}))

    serve("day-to-day", ["r1", "r2", "r3"], "r3", "r2")
    serve("test", ["r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8"], "r8", "r7")
    serve("candidate", ["r1"], "r1", None)  # an older state folder, not in the config
    c = rc.Context([repo], [wt], grace_days=0, procs=[], config=_Cfg(root), retain=3, now=now)
    got = {r["id"]: r["class"] for r in rc.classify_releases(c)}
    assert got == {
        "r1": "in-use",       # serving candidate
        "r2": "in-use",       # day-to-day rollback
        "r3": "in-use",       # serving day-to-day
        "r4": "reclaimable",  # served on test, outside its last 3
        "r5": "reclaimable",
        "r6": "keep",         # one of test's last 3
        "r7": "in-use",       # test rollback
        "r8": "in-use",
        "built-old": "reclaimable",
        "built-new": "keep",
        "broken": "unknown",
    }
    out = io.StringIO()
    assert rc.cmd_reclaim(c, ["r4", "built-old", "r6", "r8"], True, log, out) == 2
    assert not (root / "releases" / "r4").exists() and not (root / "releases" / "built-old").exists()
    assert (root / "releases" / "r6").exists() and (root / "releases" / "r8").exists()


def test_report_is_read_only_and_counts(world):
    repo, wt, add, ctx, _ = world
    add("merged-r")
    p = add("dirty-r")
    (p / "a.txt").write_text("changed\n")
    before = git(repo, "worktree", "list")
    doc = rc.report(ctx())
    assert doc["counts"]["checkouts"]["reclaimable"] == 1 and doc["counts"]["checkouts"]["keep"] == 1
    out = io.StringIO()
    rc.print_report(doc, out)
    assert "COUNTS" in out.getvalue() and str(p) in out.getvalue()
    assert git(repo, "worktree", "list") == before and p.exists()


def test_a_branch_only_in_test_integration_is_deleted_at_its_verified_tip(world):
    """2026-12-07: `git branch -d` judged "merged" against the primary checkout's stale HEAD and
    refused 39 of 66 branches reclaim had verified. Now the verified tip itself is deleted."""
    repo, wt, add, ctx, log = world
    p = add("ti-only", commit="on t/i", push_to="test/integration")
    git(repo, "worktree", "remove", str(p))
    c = ctx()
    b = [x for x in rc.classify_branches(c, c.repos[0]) if x["facts"]["branch"] == "ti-only"][0]
    assert b["class"] == "reclaimable" and b["facts"]["contained_in"] == "origin/test/integration"
    assert "update-ref -d refs/heads/ti-only " + b["facts"]["tip"] in b["action"]
    out = io.StringIO()
    assert rc.cmd_reclaim(c, ["ti-only"], True, log, out) == 0, out.getvalue()
    assert not git(repo, "branch", "--list", "ti-only")
    assert json.loads(log.read_text().splitlines()[-1])["result"] == "done"


def test_a_branch_that_moved_or_was_checked_out_after_classification_is_not_deleted(world):
    repo, wt, add, ctx, log = world
    git(repo, "branch", "moving", "origin/main")
    git(repo, "branch", "taken", "origin/main")
    c = ctx()
    got = {x["facts"]["branch"]: x for x in rc.classify_branches(c, c.repos[0])}
    assert got["moving"]["class"] == "reclaimable" and got["taken"]["class"] == "reclaimable"
    # the branch moves after it was classified: update-ref refuses, the new tip survives
    p = add("elsewhere", commit="new work")
    git(repo, "branch", "-f", "moving", "elsewhere")
    ok, said = rc.remove_item(c, got["moving"], log)
    assert not ok and git(repo, "rev-parse", "moving") == git(p, "rev-parse", "HEAD")
    # checked out somewhere after it was classified: never deleted
    git(repo, "worktree", "add", "-q", str(wt / "taken-wt"), "taken")
    ok, said = rc.remove_item(c, got["taken"], log)
    assert not ok and "checked out" in said and git(repo, "branch", "--list", "taken")


def test_a_folder_that_cannot_be_read_needs_elevation_not_a_failed_removal(world, monkeypatch):
    """2026-12-07: folders made in the Codex sandbox have ACLs the user cannot list or delete;
    27 removals failed with WinError 5 while the sweep said needs_elevation: []."""
    repo, wt, add, ctx, log = world
    husk = wt / "sandboxed"
    (husk / ".pytest_tmp" / "locked").mkdir(parents=True)
    real = os.scandir

    def scandir(d):
        if os.path.basename(str(d)) == "locked":
            raise PermissionError(13, "Access is denied", str(d))
        return real(d)
    monkeypatch.setattr(rc.pg, "SWITCH_LOCKS", ())
    monkeypatch.setattr(rc.os, "scandir", scandir)
    it = one(ctx(), husk)
    assert it["class"] == "unknown" and it["facts"]["needs_elevation"]
    got = rc.cmd_sweep(ctx(), True, log, io.StringIO())
    assert str(husk) in got["needs_elevation"] and got["not_done"] == 0 and husk.exists()
    monkeypatch.setattr(rc.os, "scandir", real)
    # readable, but the removal itself is refused: reported the same way
    assert one(ctx(), husk)["class"] == "leftover"

    def denied(top):
        raise PermissionError(13, "Access is denied", str(top))
    monkeypatch.setattr(rc, "rm_tree", denied)
    got = rc.cmd_sweep(ctx(), True, log, io.StringIO())
    assert got["not_done"] == 1 and str(husk) in got["needs_elevation"]


def test_a_timestamp_in_the_future_does_not_hold_a_folder_recent(world):
    """2026-12-07: one file of C:/Work/MARS dated 2027-01-15 kept it 'recent' for good."""
    repo, wt, add, ctx, log = world
    husk = wt / "future"
    (husk / ".pytest_tmp").mkdir(parents=True)
    f = husk / ".pytest_tmp" / "x"
    f.write_text("x")
    old, future = time.time() - 10 * 86400, time.time() + 400 * 86400
    os.utime(f, (future, future))
    for d in (husk / ".pytest_tmp", husk):
        os.utime(d, (old, old))
    newest, _ = rc.newest_mtime(husk)
    assert newest < time.time()
    c = rc.Context([repo], [wt], grace_days=2, procs=[])
    assert one(c, husk)["class"] == "leftover"


def test_a_process_working_in_a_checkout_makes_it_in_use(world):
    """Linux /proc gives a process's working folder; a checkout it works in is in use."""
    repo, wt, add, ctx, _ = world
    p = add("cwd-used")
    c = rc.Context([repo], [wt], grace_days=0,
                   procs=[{"pid": 9, "name": "cargo", "exe": "/usr/bin/cargo", "cmd": "cargo build",
                           "cwd": str(p / "crates")}])
    assert one(c, p)["class"] == "in-use"


@pytest.mark.skipif(os.name != "nt", reason="directory junctions are a Windows thing")
def test_junctions_protect_their_target_and_are_unlinked_not_followed(world):
    """Lesson 2026-11-10: `git worktree remove` follows a node_modules junction and empties
    its target. A checkout linked into is in use; a removed checkout's links are unlinked first."""
    import _winapi
    repo, wt, add, ctx, log = world
    shared = add("shared")
    (shared / "ignored" / "pkg").mkdir(parents=True)
    (shared / "ignored" / "pkg" / "index.js").write_text("keep me")
    user = add("user")
    _winapi.CreateJunction(str(shared / "ignored"), str(user / "node_modules"))
    c = ctx()
    it = one(c, shared)
    assert it["class"] == "in-use" and any("linked into" in r for r in it["reasons"])
    assert one(c, user)["class"] == "reclaimable"
    git(repo, "merge", "-q", "--ff-only", "origin/main")
    out = io.StringIO()
    assert rc.cmd_reclaim(ctx(), [str(user)], True, log, out) == 0, out.getvalue()
    assert not user.exists()
    assert (shared / "ignored" / "pkg" / "index.js").read_text() == "keep me"
    # no longer linked into, but its ignored content is not build output: kept (review F M2)
    assert one(ctx(), shared)["class"] == "keep"



def test_sweep_removes_only_the_reclaimable_and_keeps_work(world):
    """What the release tool runs after every switch (owner, 2026-11-28)."""
    repo, wt, add, ctx, log = world
    merged = add("merged", commit="done", push_to="main")
    dirty = add("dirty")
    (dirty / "a.txt").write_text("unsaved\n")
    unique = add("unique", commit="only here")
    out = io.StringIO()
    dry = rc.cmd_sweep(ctx(), False, log, out)
    assert dry["candidates"] >= 1 and dry["done"] == 0 and merged.exists()
    got = rc.cmd_sweep(ctx(), True, log, out)
    assert not merged.exists()
    assert dirty.exists() and unique.exists()
    assert "free_before" in got and "recovered" in got
    assert any('"sweep"' in line for line in log.read_text().splitlines())


def test_the_release_tool_sweeps_after_a_switch(monkeypatch, tmp_path):
    sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "tools" / "env"))
    import mentis_env as me
    monkeypatch.delenv("MENTIS_NO_RECLAIM", raising=False)
    seen = {}
    monkeypatch.setattr(me.subprocess, "run", lambda args, **kw: seen.setdefault("args", args) and
                        type("R", (), {"stdout": "sweep: 1 reclaimable; 1 removed, 0 not", "returncode": 0})())
    cfg = type("C", (), {"path": tmp_path / "environments.json"})()
    me.reclaim_after_switch(cfg, "deploy test r1")
    assert seen["args"][1].endswith("reclaim.py") and seen["args"][2:4] == ["sweep", "--yes"]
    monkeypatch.setenv("MENTIS_NO_RECLAIM", "1")
    seen.clear()
    me.reclaim_after_switch(cfg, "deploy test r1")
    assert not seen


def test_gitignored_evidence_keeps_a_checkout_but_build_output_does_not(world):
    """Review F M2: .gitignore also keeps evidence out of commits."""
    repo, wt, add, ctx, _ = world
    p = add("merged-with-evidence", commit="done", push_to="main")
    (p / "ignored").mkdir()
    (p / "ignored" / "INTEGRATION-REPORT-1.md").write_text("evidence\n")
    it = one(ctx(), p)
    assert it["class"] == "keep" and any("ignored" in r for r in it["reasons"])
    q = add("merged-with-target", commit="done2", push_to="main")
    (q / ".gitignore").write_text("ignored/\ntarget/\n")
    git(q, "commit", "-qam", "ignore target")
    git(q, "push", "-q", "origin", "HEAD:main")
    git(repo, "fetch", "-q", "origin")
    (q / "target").mkdir()
    (q / "target" / "x.o").write_text("bin")
    assert one(ctx(), q)["class"] == "reclaimable"


def test_a_failed_process_scan_keeps_every_checkout_in_use(world):
    repo, wt, add, ctx, _ = world
    p = add("merged-unscanned", commit="done", push_to="main")
    c = rc.Context([repo], [wt], grace_days=0, procs=[])
    c.procs = None
    assert one(c, p)["class"] == "in-use"


def test_a_new_branch_has_the_grace_period(world):
    repo, wt, add, ctx, _ = world
    git(repo, "branch", "fresh", "origin/main")
    got = [b for b in rc.classify_branches(rc.Context([repo], [wt], grace_days=2, procs=[]),
                                            rc.Repo(repo, rc.DEFAULT_INTEGRATED)) if b["facts"]["branch"] == "fresh"]
    assert got and got[0]["class"] == "keep"


def test_past_the_retention_limit_a_worktree_goes_whatever_it_holds(world):
    """Owner, 2026-11-28: uncommitted or unpushed work in an inactive worktree is no reason to keep it."""
    repo, wt, add, ctx, log = world
    p = add("abandoned", commit="unpushed")
    (p / "a.txt").write_text("uncommitted")
    old = time.time() - 10 * 86400
    for dirpath, dirs, files in os.walk(p, topdown=False):
        for f in files + dirs:
            os.utime(os.path.join(dirpath, f), (old, old))
    os.utime(p, (old, old))
    c = rc.Context([repo], [wt], grace_days=0, procs=[], max_idle_days=7)
    it = one(c, p)
    assert it["class"] == "reclaimable" and it["facts"].get("expired")
    assert one(ctx(), p)["class"] == "keep"                  # without the limit: kept, as before
    out = io.StringIO()
    assert rc.cmd_reclaim(c, [str(p)], True, log, out) == 0, out.getvalue()
    assert not p.exists()
    assert "abandoned" not in git(repo, "worktree", "list")
    assert "abandoned" not in git(repo, "branch", "--list", "abandoned")


def test_the_sweep_waits_for_a_switch_and_for_another_sweep(world, monkeypatch, tmp_path):
    repo, wt, add, ctx, log = world
    import prune_generated as pg
    lock = tmp_path / "switch.lock"
    lock.write_text("{}")
    monkeypatch.setattr(pg, "SWITCH_LOCKS", (str(lock),))
    monkeypatch.setattr(rc, "DEFAULT_LOG", str(tmp_path / "reclaim-log.jsonl"))
    merged = add("merged-during-switch", commit="done", push_to="main")
    got = rc.cmd_sweep(ctx(), True, log, io.StringIO())
    assert got.get("skipped") and merged.exists()
    lock.unlink()
    (tmp_path / "sweep.lock").write_text(str(os.getpid()))          # this process: alive
    got = rc.cmd_sweep(ctx(), True, log, io.StringIO())
    assert got.get("skipped") == "another sweep" and merged.exists()


def test_a_marked_permanent_checkout_is_never_expired_or_reclaimed(world):
    """opsmech item 3 (2026-12-04): the 12-01 sweep removed the permanent R1 fixture checkout as
    'inactive'. A `.mentis-permanent` file in the folder or any folder above it protects it."""
    repo, wt, add, ctx, log = world
    p = add("fixture-py-old")
    old = time.time() - 30 * 86400
    for dirpath, dirs, files in os.walk(p, topdown=False):
        for f in files + dirs:
            os.utime(os.path.join(dirpath, f), (old, old))
    os.utime(p, (old, old))
    c = rc.Context([repo], [wt], grace_days=0, procs=[], max_idle_days=7)
    assert one(c, p)["class"] == "reclaimable"                 # unmarked: expired, as before
    (wt / rc.PERMANENT_MARK).write_text("R1 fixtures: tools/r1/seed_brain.py reads them\n")
    it = one(c, p)
    assert it["class"] == "keep" and "R1 fixtures" in it["reasons"][0] and not it["action"]
    out = io.StringIO()
    assert rc.cmd_reclaim(c, [str(p)], True, log, out) == 2
    assert p.exists() and "fixture-py-old" in git(repo, "worktree", "list")
    assert json.loads(log.read_text().splitlines()[-1])["result"] == "refused"


def test_a_branch_is_not_deleted_when_the_worktree_list_cannot_be_read(world, monkeypatch):
    """Review A1: `update-ref -d` does not refuse a checked-out branch, so unknown means no."""
    repo, wt, add, ctx, log = world
    git(repo, "branch", "unlisted", "origin/main")
    c = ctx()
    b = [x for x in rc.classify_branches(c, c.repos[0]) if x["facts"]["branch"] == "unlisted"][0]
    real = rc.git
    monkeypatch.setattr(rc, "git", lambda cwd, *a, **kw: (124, "", "timed out")
                        if a[:2] == ("worktree", "list") else real(cwd, *a, **kw))
    ok, said = rc.remove_item(c, b, log)
    assert not ok and "worktree list" in said and git(repo, "branch", "--list", "unlisted")


def test_a_sharing_violation_is_skipped_in_use_not_needing_elevation(world, monkeypatch):
    """Review D4: winerror 32 is a file another process holds open."""
    repo, wt, add, ctx, log = world
    monkeypatch.setattr(rc.pg, "SWITCH_LOCKS", ())
    husk = wt / "held-open"
    (husk / ".pytest_tmp").mkdir(parents=True)

    def held(top):
        e = PermissionError(13, "The process cannot access the file", str(top))
        e.winerror = 32
        raise e
    monkeypatch.setattr(rc, "rm_tree", held)
    got = rc.cmd_sweep(ctx(), True, log, io.StringIO())
    assert str(husk) in got["skipped_in_use"] and str(husk) not in got["needs_elevation"]


def test_only_future_timestamps_count_as_recent(world):
    repo, wt, add, ctx, log = world
    husk = wt / "all-future"
    (husk / ".pytest_tmp").mkdir(parents=True)
    future, old = time.time() + 400 * 86400, time.time() - 30 * 86400
    os.utime(husk / ".pytest_tmp", (future, future))
    os.utime(husk, (old, old))
    c = rc.Context([repo], [wt], grace_days=2, procs=[])
    assert one(c, husk)["class"] == "keep"

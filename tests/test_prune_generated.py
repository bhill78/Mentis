"""tools/prune_generated.py: reproducible output in idle scratch folders goes; evidence stays."""

from __future__ import annotations

import io
import os
import pathlib
import sys
import time

import pytest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "tools"))
import prune_generated as pg  # noqa: E402


def _old(p: pathlib.Path, days=10):
    t = time.time() - days * 86400
    for dirpath, _, files in os.walk(p):
        for f in files:
            os.utime(os.path.join(dirpath, f), (t, t))


def _unit(root, name, files):
    for rel, text in files.items():
        f = root / name / rel
        f.parent.mkdir(parents=True, exist_ok=True)
        f.write_text(text)
    return root / name


def test_reproducible_output_goes_and_evidence_stays(tmp_path):
    root = tmp_path / "tmp"
    u = _unit(root, "review-x", {"brain/corpus.db": "db", "brain/artifacts/a": "x" * 1000,
                                 "app/node_modules/pkg/i.js": "js", "target/debug/b": "bin",
                                 "shots/1.png": "png", "REPORT.md": "evidence"})
    _old(u, days=5)                       # idle, but inside the 7-day limit: only output goes
    rows = pg.plan([root], 3.0, [])
    (row,) = rows
    assert row["action"] == "prune" and row["bytes"] > 1000
    got = pg.prune(rows, True, str(tmp_path / "log.jsonl"))
    assert got["freed"] > 1000
    assert not (u / "brain").exists() and not (u / "target").exists()
    assert not (u / "app" / "node_modules").exists()
    assert (u / "shots" / "1.png").exists() and (u / "REPORT.md").exists()


def test_recent_used_and_live_units_are_kept(tmp_path):
    root = tmp_path / "tmp"
    recent = _unit(root, "recent", {"brain/corpus.db": "db"})
    used = _unit(root, "used", {"brain/corpus.db": "db"})
    _old(used)
    rows = {pathlib.Path(r["unit"]).name: r
            for r in pg.plan([root], 3.0, [pg.norm_cmd("python serve.py --brain " + str(used / "brain"))])}
    assert rows["recent"]["action"] == "keep" and "changed" in rows["recent"]["why"]
    assert rows["used"]["action"] == "keep" and "running process" in rows["used"]["why"]
    assert all(r["action"] == "keep" for r in pg.plan([root], 3.0, None))   # scan failed: nothing


def test_default_roots_exclude_general_workspace_and_evidence():
    # Aged notes, evidence, and user folders are not made disposable by their location.
    assert not any(pg.norm(p) == pg.norm(r"C:\Work") for p in pg.DEFAULT_ROOTS)
    assert not any(pg.in_evidence(p) for p in pg.DEFAULT_ROOTS)


def test_failed_process_scan_does_not_prune_file_in_scratch(tmp_path):
    root = tmp_path / "scratch"
    root.mkdir()
    old = root / "old.txt"
    old.write_text("notes")
    t = time.time() - 20 * 86400
    os.utime(old, (t, t))
    assert not any(r["action"] == "prune" for r in pg.plan([root], 3.0, None))
    assert any(r["unit"] == str(old) and r["action"] == "prune" for r in pg.plan([root], 3.0, []))


def test_a_shared_cargo_target_is_reproducible_whole(tmp_path):
    root = tmp_path / "cargo-target"
    u = _unit(root, "old-branch", {"release/x.exe": "bin", "debug/y": "bin"})
    _old(u)
    (row,) = pg.plan([root], 3.0, [])
    assert row["action"] == "prune" and row["dirs"] == [str(u)]
    pg.prune([row], True, str(tmp_path / "log.jsonl"))
    assert not u.exists()


def test_past_the_retention_limit_the_whole_unit_goes(tmp_path):
    """Owner, 2026-11-28: inactive longer than 7 days is removed, reports and screenshots too."""
    root = tmp_path / "tmp"
    u = _unit(root, "old-review", {"shots/1.png": "png", "REPORT.md": "evidence"})
    _old(u, days=9)
    (row,) = pg.plan([root], 3.0, [])
    assert row["action"] == "prune" and row["dirs"] == [str(u)]
    pg.prune([row], True, str(tmp_path / "log.jsonl"))
    assert not u.exists()


def test_the_permanent_set_is_never_removed(tmp_path, monkeypatch):
    root = tmp_path / "ws"
    keep = _unit(root, "r1-fixtures", {"f.json": "x"})
    _old(keep, days=30)
    monkeypatch.setattr(pg, "PERMANENT", (str(keep),))
    (row,) = pg.plan([root], 3.0, [])
    assert row["action"] == "keep"


def test_an_open_runs_folder_is_kept_and_unknown_runs_keep_everything(tmp_path):
    """The sweep must not interrupt running agent work (owner, 2026-11-28)."""
    root = tmp_path / "ws"
    busy = _unit(root, "busy", {"f.txt": "x"})
    idle = _unit(root, "idle", {"f.txt": "x"})
    _old(busy, days=20)
    _old(idle, days=20)
    rows = {pathlib.Path(r["unit"]).name: r for r in pg.plan([root], 3.0, [], live=[str(busy / "sub")])}
    assert rows["busy"]["action"] == "keep" and "open agent run" in rows["busy"]["why"]
    assert rows["idle"]["action"] == "prune"
    # a run working in the shared root itself does not hold every folder under it
    rows = {pathlib.Path(r["unit"]).name: r for r in pg.plan([root], 3.0, [], live=[str(root)])}
    assert rows["idle"]["action"] == "prune"
    assert all(r["action"] == "keep" for r in pg.plan([root], 3.0, [], live=None))


def test_nothing_is_pruned_while_a_switch_is_in_progress(tmp_path, monkeypatch, capsys):
    lock = tmp_path / "switch.lock"
    lock.write_text("{}")
    monkeypatch.setattr(pg, "SWITCH_LOCKS", (str(lock),))
    root = tmp_path / "ws"
    u = _unit(root, "old", {"f.txt": "x"})
    _old(u, days=20)
    assert pg.main(["prune", "--root", str(root), "--yes"]) == 0
    assert u.exists() and "switch is in progress" in capsys.readouterr().out


def test_a_repository_others_depend_on_is_kept(tmp_path):
    """2026-11-28: removing an idle clone broke the parity fixtures' worktree pointing into it."""
    import subprocess
    root = tmp_path / "wt"
    repo = root / "old-clone"
    repo.mkdir(parents=True)
    subprocess.run(["git", "init", "-q", str(repo)], check=True)
    (repo / "a.txt").write_text("x")
    subprocess.run(["git", "-C", str(repo), "add", "."], check=True)
    subprocess.run(["git", "-C", str(repo), "-c", "user.email=t@t", "-c", "user.name=t",
                    "commit", "-qm", "x"], check=True)
    fixture = tmp_path / "fixtures" / "py-old"
    fixture.parent.mkdir()
    subprocess.run(["git", "-C", str(repo), "worktree", "add", "-q", "--detach", str(fixture)], check=True)
    _old(repo, days=30)
    (row,) = pg.plan([root], 3.0, [])
    assert row["action"] == "keep" and "worktrees elsewhere" in row["why"]
    # once the dependent worktree is gone, the limit applies again
    subprocess.run(["git", "-C", str(repo), "worktree", "remove", "--force", str(fixture)], check=True)
    _old(repo, days=30)
    (row,) = pg.plan([root], 3.0, [])
    assert row["action"] == "prune"


def test_a_folder_a_permanent_resource_names_is_kept(tmp_path):
    root = tmp_path / "wt"
    unit = root / "fixture-host"
    unit.mkdir(parents=True)
    (unit / "f.txt").write_text("x")
    _old(unit, days=30)
    (row,) = pg.plan([root], 3.0, [], refs={pg.norm(unit / "sub" / "venv")})
    assert row["action"] == "keep" and "depended on" in row["why"]
    (row,) = pg.plan([root], 3.0, [], refs=set())
    assert row["action"] == "prune"


def _cargo_target(checkout: pathlib.Path) -> pathlib.Path:
    t = checkout / "target"
    (t / "debug" / "deps").mkdir(parents=True)
    (t / "CACHEDIR.TAG").write_text("Signature: 8a477f597d28d172789f06886806bc55")
    (t / "debug" / "deps" / "lib.rlib").write_text("x" * 5000)
    return t


def _age(p: pathlib.Path, hours):
    t = time.time() - hours * 3600
    for dirpath, dirs, files in os.walk(p, topdown=False):
        for f in files + dirs:
            os.utime(os.path.join(dirpath, f), (t, t))
    os.utime(p, (t, t))


def test_idle_build_output_goes_from_an_active_unit(tmp_path):
    """2026-12-07: a 73 GB Mentis-workspace\\test\\node-jobs-fl2\\target idle since 12-05 was kept
    because another checkout in the same unit was busy."""
    root = tmp_path / "ws"
    idle = _cargo_target(root / "test" / "node-jobs-fl2")
    _age(idle, 30)
    tmp = root / "test" / "node-jobs-fl2" / ".pytest_tmp"
    (tmp / "x").mkdir(parents=True)
    _age(tmp, 30)
    busy = _cargo_target(root / "test" / "other")            # written just now
    (root / "test" / "other" / "src.rs").write_text("fn main() {}")
    not_cargo = root / "test" / "other" / "docs" / "target"   # just a folder called target
    not_cargo.mkdir(parents=True)
    (not_cargo / "notes.md").write_text("evidence")
    _age(not_cargo, 100)
    (row,) = pg.plan([root], 3.0, [])
    assert row["action"] == "prune" and row.get("build")
    assert sorted(row["dirs"]) == sorted([str(idle), str(tmp)]) and row["bytes"] >= 5000
    pg.prune([row], True, str(tmp_path / "log.jsonl"))
    assert not idle.exists() and not tmp.exists() and busy.exists() and not_cargo.exists()
    assert (root / "test" / "other" / "src.rs").exists() and (root / "test" / "node-jobs-fl2").exists()


def test_build_output_a_process_works_in_or_that_is_recent_is_kept(tmp_path):
    root = tmp_path / "ws"
    t = _cargo_target(root / "test" / "co")
    (root / "test" / "co" / "src.rs").write_text("x")
    _age(t, 30)
    cwd_inside = pg.processes([{"pid": 1, "cmd": "cargo test", "exe": "/usr/bin/cargo",
                                "cwd": str(root / "test" / "co")}])
    (row,) = pg.plan([root], 3.0, cwd_inside)
    assert row["action"] == "keep" and "running process" in row["why"]
    (row,) = pg.plan([root], 3.0, [], live=[str(root / "test" / "co")])
    assert row["action"] == "keep"
    (t / "debug" / "deps" / "fresh.rlib").write_text("new")     # written within the day
    (row,) = pg.plan([root], 3.0, [])
    assert row["action"] == "keep"
    (row,) = pg.plan([root], 3.0, [], build_idle_hours=0.0)
    assert row["action"] == "prune"
    (root / "test" / "co" / pg.PERMANENT_MARK).write_text("fixture")
    (row,) = pg.plan([root], 3.0, [], build_idle_hours=0.0)
    assert row["action"] == "keep"


def test_a_build_root_only_ever_loses_idle_build_output(tmp_path):
    """Source trees (/home/dev/src): never removed whole, however old."""
    src = tmp_path / "src"
    t = _cargo_target(src / "proj")
    (src / "proj" / "main.rs").write_text("x")
    (src / "proj" / "node_modules" / "p").mkdir(parents=True)
    _age(src / "proj", 24 * 30)
    (row,) = pg.plan([], 3.0, [], build_roots=[src])
    assert row["action"] == "prune" and row["dirs"] == [str(t)]
    pg.prune([row], True, str(tmp_path / "log.jsonl"))
    assert (src / "proj" / "main.rs").exists() and (src / "proj" / "node_modules").exists()


def test_a_future_timestamp_does_not_pin_a_unit(tmp_path):
    """2026-12-07: one file of C:/Work/MARS dated 2027-01-15 kept it 'recent' for good."""
    root = tmp_path / "tmp"
    u = _unit(root, "old", {"REPORT.md": "x", "bad-clock.txt": "x"})
    _old(u, days=10)
    future = time.time() + 400 * 86400
    os.utime(u / "bad-clock.txt", (future, future))
    assert pg.newest_mtime(u) < time.time()
    (row,) = pg.plan([root], 3.0, [])
    assert row["action"] == "prune"


def test_only_prefixed_idle_folders_of_a_temp_root_are_units(tmp_path):
    """2026-12-07: ~10,000 leaked test temp folders in R11's %TEMP%."""
    temp = tmp_path / "Temp"
    leaked = [temp / n for n in ("mentis-nodes-abc", "magnet-route-fixture-1", "pytest-of-dev")]
    for d in leaked:
        (d / "sub").mkdir(parents=True)
        (d / "sub" / "f").write_text("x")
        _age(d, 72)
    other = temp / "someones-installer"
    other.mkdir()
    _age(other, 24 * 90)
    fresh = temp / "mentis-fresh"
    fresh.mkdir()
    used = temp / "mentis-used"
    used.mkdir()
    _age(used, 72)
    (temp / "mentis-a-file.txt").write_text("x")
    procs = [pg.norm_cmd(f"python -m pytest --basetemp {used}")]
    rows = {pathlib.Path(r["unit"]).name: r for r in pg.plan_temp([temp], procs)}
    assert set(rows) == {d.name for d in leaked} | {"mentis-fresh", "mentis-used"}
    assert all(rows[d.name]["action"] == "prune" for d in leaked)
    assert rows["mentis-fresh"]["action"] == "keep" and rows["mentis-used"]["action"] == "keep"
    assert all(r["action"] == "keep" for r in pg.plan_temp([temp], None))
    only = {pathlib.Path(r["unit"]).name for r in pg.plan_temp([temp], [], prefixes=("magnet-",))}
    assert only == {"magnet-route-fixture-1"}
    pg.prune(pg.plan_temp([temp], procs), True, str(tmp_path / "log.jsonl"))
    assert not any(d.exists() for d in leaked)
    assert other.exists() and fresh.exists() and used.exists() and (temp / "mentis-a-file.txt").exists()


def test_linux_processes_are_read_from_proc(tmp_path):
    """The Linux devbox: command line, executable and working folder from /proc (a seam here)."""
    proc = tmp_path / "proc"
    for pid, cmd in (("41", b"cargo\0build\0--release\0"), ("42", b"python\0-m\0pytest\0")):
        (proc / pid).mkdir(parents=True)
        (proc / pid / "cmdline").write_bytes(cmd)
    (proc / "self").mkdir()
    links = {str(proc / "41" / "cwd"): "/build/nodes/dd/workspace/run-1",
             str(proc / "41" / "exe"): "/usr/bin/cargo"}

    def readlink(p):
        if p not in links:
            raise PermissionError(13, "denied", p)        # another user's process
        return links[p]
    table = sorted(pg.proc_table(str(proc), readlink), key=lambda p: p["pid"])
    assert [p["pid"] for p in table] == [41, 42]
    assert table[0]["cmd"] == "cargo build --release" and table[0]["cwd"] == "/build/nodes/dd/workspace/run-1"
    assert table[1]["cwd"] is None and table[1]["name"] == "python"
    procs = pg.processes(table)
    assert pg.named_by_process("/build/nodes/dd/workspace/run-1", procs)
    assert not pg.named_by_process("/build/nodes/dd/workspace/run-2", procs)
    assert pg.proc_table(str(tmp_path / "no-proc")) is None


def test_paths_compare_by_this_platforms_separator(tmp_path):
    unit = tmp_path / "u"
    assert pg.depended_on(unit, {pg.norm(unit / "a" / "b")})
    assert not pg.depended_on(unit, {pg.norm(tmp_path / "u2" / "a")})
    assert pg.live_inside(unit, [str(unit / "x")]) and not pg.live_inside(unit, [str(tmp_path / "u2")])


def test_a_folder_merely_called_target_is_not_build_output(tmp_path):
    """Review D1: `target/release/REVIEW.md` is evidence, not Cargo output."""
    root = tmp_path / "ws"
    notes = root / "unit" / "lane-a" / "target" / "release"
    notes.mkdir(parents=True)
    (notes / "REVIEW.md").write_text("notes about a release target")
    _age(root / "unit" / "lane-a", 30)
    (root / "unit" / "now.txt").write_text("the unit is active")
    (row,) = pg.plan([root], 3.0, [])
    assert row["action"] == "keep" and (notes / "REVIEW.md").exists()


def test_build_output_under_an_evidence_path_keeps_the_unit_rule(tmp_path):
    """Review D1/D2: a retained failing run's basetemp in an evidence unit is evidence."""
    root = tmp_path / "evidence"
    t = _cargo_target(root / "programme" / "lane")
    tmp = root / "programme" / "lane" / "basetemp"
    (tmp / "shot").mkdir(parents=True)
    _age(root / "programme" / "lane", 30)
    (root / "programme" / "now.txt").write_text("active")
    (row,) = pg.plan([root], 3.0, [])
    assert row["action"] == "keep" and t.exists() and tmp.exists()


def test_an_idle_cargo_target_dir_of_its_own_goes_after_a_day(tmp_path):
    r"""2026-12-07: C:\Work\Mentis-env\cargo-target\opsmech-mars (a CARGO_TARGET_DIR, idle 1.3
    days) was kept by the 3-day unit rule, though builders and reviewers are told to build there
    and a `target` in a checkout goes after 24 h idle."""
    root = tmp_path / "cargo-target"
    idle = _cargo_target(root / "x").rename(root / "rev-old")        # the unit IS the target
    (root / "x").rmdir()
    _age(idle, 30)                                                  # 30 h: under 3 days
    busy = _cargo_target(root / "y").rename(root / "builder-now")   # written just now
    (root / "y").rmdir()
    plain = _unit(root, "not-cargo", {"notes.md": "x"})            # not a Cargo target dir
    _age(plain, 30)
    rows = {pathlib.Path(r["unit"]).name: r for r in pg.plan([root], 3.0, [])}
    assert rows["rev-old"]["action"] == "prune" and rows["rev-old"].get("build")
    assert rows["rev-old"]["dirs"] == [str(idle)]
    assert rows["builder-now"]["action"] == "keep" and rows["not-cargo"]["action"] == "keep"
    exe = str(idle / "release" / "mentis-server.exe")
    named = pg.processes([{"pid": 1, "cmd": f"{exe} serve", "exe": exe, "cwd": ""}])
    assert {pathlib.Path(r["unit"]).name: r for r in pg.plan([root], 3.0, named)}["rev-old"]["action"] == "keep"
    pg.prune([rows["rev-old"], rows["builder-now"]], True, str(tmp_path / "log.jsonl"), io.StringIO(),
             procs=lambda: [])
    assert not idle.exists() and busy.exists() and plain.exists()


def test_a_cargo_target_dir_written_since_planning_is_kept(tmp_path):
    root = tmp_path / "cargo-target"
    t = _cargo_target(root / "x").rename(root / "rev")
    (root / "x").rmdir()
    _age(t, 30)
    rows = pg.plan([root], 3.0, [])
    assert rows[0]["action"] == "prune"
    (t / "debug" / ".cargo-lock").write_text("")                    # a build started meanwhile
    got = pg.prune(rows, True, str(tmp_path / "log.jsonl"), io.StringIO(), procs=lambda: [])
    assert t.exists() and got["freed"] == 0


def test_a_build_tree_is_checked_again_just_before_deletion(tmp_path):
    """Review D3: written since it was planned, or the unit named by a process now: skipped."""
    root = tmp_path / "ws"
    t = _cargo_target(root / "test" / "co")
    (root / "test" / "co" / "src.rs").write_text("x")
    _age(t, 30)
    rows = pg.plan([root], 3.0, [])
    assert rows[0]["action"] == "prune"
    named = lambda: [pg.norm_cmd(f"cargo build --manifest-path {root / 'test' / 'co'}/Cargo.toml")]
    got = pg.prune(rows, True, str(tmp_path / "log.jsonl"), io.StringIO(), procs=named)
    assert t.exists() and got["in_use"] == [str(root / "test")]
    (t / "debug" / "new.rlib").write_text("a build started")        # debug's mtime is now
    got = pg.prune(rows, True, str(tmp_path / "log.jsonl"), io.StringIO(), procs=lambda: [])
    assert t.exists() and str(t) in got["in_use"] and got["freed"] == 0
    _age(t, 30)
    got = pg.prune(rows, True, str(tmp_path / "log.jsonl"), io.StringIO(), procs=lambda: [])
    assert not t.exists() and got["freed"] > 0


def test_a_sharing_violation_is_in_use_not_needing_elevation(tmp_path, monkeypatch):
    """Review D4: Windows winerror 32 means another process holds the file open."""
    e = PermissionError(13, "The process cannot access the file")
    e.winerror = 32
    assert pg.refusal(e) == pg.IN_USE
    root = tmp_path / "ws"
    u = _unit(root, "old", {"f.txt": "x"})
    _old(u, days=20)
    rows = pg.plan([root], 3.0, [])
    monkeypatch.setattr(pg, "rm_tree", lambda top: [f"{top}/f.txt: {pg.IN_USE}"])
    got = pg.prune(rows, True, str(tmp_path / "log.jsonl"), io.StringIO())
    assert got["in_use"] == [str(u)] and got["elevated"] == []
    monkeypatch.setattr(pg, "rm_tree", lambda top: [f"{top}/f.txt: PermissionError"])
    got = pg.prune(rows, True, str(tmp_path / "log.jsonl"), io.StringIO())
    assert got["elevated"] == [str(u)] and got["in_use"] == []


def test_a_unit_with_only_future_timestamps_counts_as_recent(tmp_path):
    root = tmp_path / "tmp"
    u = _unit(root, "skewed", {"a.txt": "x", "b.txt": "y"})
    future = time.time() + 400 * 86400
    for f in ("a.txt", "b.txt"):
        os.utime(u / f, (future, future))
    old = time.time() - 30 * 86400
    os.utime(u, (old, old))
    (row,) = pg.plan([root], 3.0, [])
    assert row["action"] == "keep" and "changed" in row["why"]


@pytest.mark.skipif(os.name == "nt", reason="POSIX folder permissions")
def test_a_folder_without_read_rights_is_removed_not_a_crash(tmp_path):
    """On POSIX, rmtree reports a folder it cannot open through `os.open`; retrying that call
    crashed the whole prune with a TypeError (devbox, 2026-12-07). It is removed instead."""
    unit = tmp_path / "unit"
    locked = unit / "a" / "locked"
    locked.mkdir(parents=True)
    (locked / "f.txt").write_text("x")
    os.chmod(locked, 0)
    try:
        assert pg.rm_tree(unit) == []
        assert not unit.exists()
    finally:
        if locked.exists():
            os.chmod(locked, 0o700)

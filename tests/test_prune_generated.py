"""tools/prune_generated.py: reproducible output in idle scratch folders goes; evidence stays."""

from __future__ import annotations

import os
import pathlib
import sys
import time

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

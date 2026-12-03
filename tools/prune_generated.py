"""Prune reproducible generated content from the dev host's scratch roots, keeping evidence.

    python tools/prune_generated.py report [--root R]... [--days N] [--json]
    python tools/prune_generated.py prune  [--root R]... [--days N] --yes

WHY (owner, 2026-11-28). Disk filled with REPRODUCIBLE output that nothing ever removed: Brain
copies made for dev servers, rehearsals and reviews (3-4 GB each, often several per folder), Rust
`target` trees, `node_modules`, virtual environments and pytest temp trees. They are gitignored or
outside Git, so checkout reclamation (`reclaim.py`) never saw them; "gitignored" is not a reason
to keep reproducible output.

WHAT IS PRUNED. In each top-level folder of a scratch root ("unit") whose newest file is older than
`--days` (default 3) and that no running process names: every directory that IS reproducible --
a Brain copy (a folder holding `corpus.db` or an `artifacts` tree beside a `mentis-corpus.json`),
`target`, `node_modules`, `.venv`/`venv`, `__pycache__`, `.pytest_cache`, pytest temp trees
(`.pytest_tmp`, `.final-test-temp`, `pytest-of-*`, `basetemp`), and Rust `debug`/`incremental`
caches. Everything else in the unit -- screenshots, reports, logs, notes, JSON -- is kept, so
evidence survives. A unit left with nothing but empty folders is removed.

WHAT IS NEVER TOUCHED. The DAY-TO-DAY and TEST Brains and their environments: their folders are
not under a scratch root, and a unit naming one (or any `Mark-IV` path) is refused. Release
folders (they have their own retention in `reclaim.py`). Anything a running process names.
A directory reached through a junction or symlink is unlinked, never followed.

Deletion clears read-only attributes and logs every removal (with its bytes) to
C:\\Work\\Mentis-env\\reclaim-log.jsonl. What Windows refuses (another account's ACL) is reported
as needing elevated rights and left alone.
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import shutil
import stat
import subprocess
import sys
import time

DEFAULT_ROOTS = [r"C:\tmp", r"C:\Work\Mentis-Test-Server", r"C:\Work\Mentis-workspace",
                 r"C:\Work\Mentis-workspace\day-to-day", r"C:\Work\Mentis-wt", r"C:\Work\MARS-wt",
                 r"C:\Work\Mentis-env\cargo-target", r"C:\Work\evidence", r"C:\Work\Mentis-env\evidence",
                 r"C:\Work\Mentis-env\build", r"C:\Work\Mentis-env\candidate",
                 r"C:\Work\Mentis-env\test\workspace", r"C:\Work"]
#: THE RETENTION LIMIT (owner, 2026-11-28, tools/reclaim.py MAX_IDLE_DAYS): a unit inactive longer
#: than this is removed WHOLE -- reports, screenshots and logs included. Before that, reproducible
#: output in a unit idle for `--days` (3) is pruned early.
MAX_IDLE_DAYS = 7.0
#: The permanent set: never removed by this tool, however old.
PERMANENT = (r"C:\Work\Mentis-workspace\day-to-day", r"C:\Work\Mentis-workspace\r1-fixtures",
             r"C:\Work\Mentis-workspace\releases",
             # C:\Work itself: the canonical repositories, the environments, designated backups,
             # persistent development environments, and the roots this tool walks on their own
             r"C:\Work\.claude", r"C:\Work\evidence", r"C:\Work\homelab", r"C:\Work\homelab-wt",
             r"C:\Work\MARS", r"C:\Work\MARS-venv", r"C:\Work\MARS-wt", r"C:\Work\Mentis",
             r"C:\Work\Mentis-brains", r"C:\Work\Mentis-env", r"C:\Work\Mentis-Test-Server",
             r"C:\Work\Mentis-test-venv", r"C:\Work\Mentis-workspace", r"C:\Work\Mentis-workspace-wt",
             r"C:\Work\Mentis-wt", r"C:\tmp",
             # the Mark IV reference checkout (Mark IV is the reference: Brain rule ent-c17fc292c822)
             r"C:\Work\Project_Mentis_Mark_IV")
#: roots whose every unit IS reproducible output (a shared Cargo target per branch name)
WHOLLY_REPRODUCIBLE = {"cargo-target"}
DEFAULT_LOG = r"C:\Work\Mentis-env\reclaim-log.jsonl"
REPRODUCIBLE = {"target", "node_modules", ".venv", "venv", "__pycache__", ".pytest_cache",
                ".pytest_tmp", ".final-test-temp", "basetemp", "incremental", ".test-temp",
                "pytest-tmp"}
NEVER = ("Mark-IV",)


def norm(p) -> str:
    return os.path.normcase(os.path.abspath(str(p)))


def is_link(p: pathlib.Path) -> bool:
    try:
        return p.is_symlink() or bool(os.lstat(p).st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT)
    except (OSError, AttributeError):
        return False


def processes() -> list[str] | None:
    if os.name != "nt":
        return []
    try:
        r = subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command",
                            "Get-CimInstance Win32_Process | ForEach-Object { $_.CommandLine }"],
                           capture_output=True, text=True, encoding="utf-8", errors="replace",
                           timeout=90)
        return [norm_cmd(x) for x in r.stdout.splitlines() if x.strip()] if r.returncode == 0 else None
    except (OSError, subprocess.TimeoutExpired):
        return None


#: The live environments: their server (for open runs) and Brain (for where each run works).
LIVE = ((8760, r"%LOCALAPPDATA%\Mentis\Mark-IV\brain\corpus.db"),
        (8780, r"C:\Work\Mentis-env\test\brain\corpus.db"))
#: A switch of either environment in progress: the sweep does nothing meanwhile.
SWITCH_LOCKS = (r"C:\Work\Mentis-env\test\switch.lock", r"C:\Work\Mentis-env\day-to-day\switch.lock")


def live_workspaces() -> list[str] | None:
    """The folders open agent runs work in, on DAY-TO-DAY and TEST: asked of each server's
    `/api/working`, and each run's folder read (read-only) from its start record. A server that is
    not running has no open runs; one that answers wrongly makes this None, and the caller then
    removes nothing it would otherwise judge by activity alone (fail closed)."""
    import sqlite3
    import urllib.error
    import urllib.request
    out = []
    for port, brain in LIVE:
        try:
            req = urllib.request.Request(f"http://127.0.0.1:{port}/api/working",
                                         headers={"X-Mentis-Client": "1"})
            with urllib.request.urlopen(req, timeout=20) as r:
                runs = [x["run"] for x in json.loads(r.read()).get("open") or []]
        except urllib.error.URLError as e:
            if isinstance(getattr(e, "reason", None), ConnectionRefusedError):
                continue                         # not running: nothing of it is live
            return None
        except (OSError, ValueError, KeyError):
            return None
        if not runs:
            continue
        try:
            db = sqlite3.connect("file:" + os.path.expandvars(brain) + "?mode=ro", uri=True, timeout=10)
            for rid in runs:
                row = db.execute("select detail from operational where id=?", (rid,)).fetchone()
                ws = (json.loads(row[0]) or {}).get("workspace") if row and row[0] else None
                if ws:
                    out.append(ws)
            db.close()
        except (sqlite3.Error, ValueError):
            return None
    return out


def switching() -> str | None:
    """A switch lock that is held, or None."""
    for p in SWITCH_LOCKS:
        if os.path.exists(p):
            return p
    return None


#: Where permanent resources name the paths they depend on.
REFERENCE_FILES = (r"C:\Work\Mentis\tools\env\environments.json", r"C:\Work\Mentis-env\test\launch.cmd",
                   r"%LOCALAPPDATA%\Mentis\run\8760\launch.json", r"%LOCALAPPDATA%\Mentis\Mark-IV\start-mentis.ps1",
                   r"C:\Work\Mentis-env\maintenance\retention.ps1")
_PATH = None


def referenced_paths() -> set[str]:
    """Every absolute path a permanent resource names: the environments configuration, DAY-TO-DAY's
    and TEST's launch files, and the actions of registered scheduled tasks. A unit any of them
    names (or names something inside) is depended on and never removed."""
    import re
    global _PATH
    _PATH = _PATH or re.compile(r"[A-Za-z]:[\\/][^\"'\s<>|*?]+")
    texts = []
    for f in REFERENCE_FILES:
        try:
            texts.append(pathlib.Path(os.path.expandvars(f)).read_text("utf-8", errors="replace"))
        except OSError:
            pass
    if os.name == "nt":
        try:
            r = subprocess.run(["schtasks", "/query", "/fo", "csv", "/v"], capture_output=True, text=True,
                               errors="replace", timeout=120)
            texts.append(r.stdout)
        except (OSError, subprocess.TimeoutExpired):
            pass
    out = set()
    for t in texts:
        for m in _PATH.findall(t.replace("\\\\", "\\")):
            out.add(norm(m.rstrip(".,;)")))
    return out


def link_targets(roots, depth=4, limit=200000) -> set[str]:
    """Targets of junctions and symlinks found within `roots` (to `depth`): a unit something else
    links into is in use (the node_modules junction lesson)."""
    out, seen = set(), 0
    for root in roots:
        root = pathlib.Path(root)
        if not root.is_dir():
            continue
        stack = [(root, 0)]
        while stack:
            d, lvl = stack.pop()
            try:
                entries = list(os.scandir(d))
            except OSError:
                continue
            for e in entries:
                seen += 1
                if seen > limit:
                    return out
                p = pathlib.Path(e.path)
                if is_link(p):
                    try:
                        out.add(norm(os.path.realpath(p)))
                    except OSError:
                        pass
                elif e.is_dir(follow_symlinks=False) and lvl < depth and e.name not in (".git", "target", "node_modules"):
                    stack.append((p, lvl + 1))
    return out


def dependency_refs(roots) -> set[str]:
    """What permanent resources and anything within the roots depend on."""
    return referenced_paths() | link_targets([*roots, *PERMANENT])


def depended_on(unit, refs) -> str | None:
    u = norm(unit).rstrip("\\")
    for r in refs:
        if r == u or r.startswith(u + "\\"):
            return r
    return None


def external_worktrees(unit) -> list[str]:
    """Worktrees outside `unit` that still exist and whose Git metadata lives in `unit`'s
    repository (`<unit>/.git/worktrees/*/gitdir`). Removing such a repository breaks them."""
    out = []
    admin = pathlib.Path(unit) / ".git" / "worktrees"
    if not admin.is_dir():
        return out
    for entry in admin.iterdir():
        try:
            target = pathlib.Path((entry / "gitdir").read_text(encoding="utf-8").strip()).parent
        except OSError:
            continue
        u = norm(unit)
        t = norm(target)
        if not (t == u or t.startswith(u.rstrip("\\") + "\\")) and target.exists():
            out.append(str(target))
    return out


def live_inside(unit, live) -> bool:
    """Whether `unit` is, or contains, a live run's folder. A run working in a shared root does
    not hold every folder under it: there, activity decides."""
    u = norm(unit)
    return any(norm(w) == u or norm(w).startswith(u.rstrip("\\") + "\\") for w in live)


def norm_cmd(s: str) -> str:
    return s.replace("/", "\\").lower()


def newest_mtime(top: pathlib.Path, limit=400000) -> float:
    newest, seen = 0.0, 0
    for dirpath, dirnames, filenames in os.walk(top):
        dirnames[:] = [d for d in dirnames if not is_link(pathlib.Path(dirpath, d))]
        for name in filenames:
            seen += 1
            try:
                newest = max(newest, os.lstat(os.path.join(dirpath, name)).st_mtime)
            except OSError:
                pass
            if seen >= limit:
                return newest or time.time()
    return newest or os.lstat(top).st_mtime


def is_brain_copy(d: pathlib.Path) -> bool:
    try:
        return (os.path.lexists(d / "corpus.db")
                or (os.path.isdir(d / "artifacts") and os.path.lexists(d / "mentis-corpus.json")))
    except OSError:
        return False


def tree_bytes(top: pathlib.Path) -> int:
    total = 0
    for dirpath, dirnames, filenames in os.walk(top):
        dirnames[:] = [d for d in dirnames if not is_link(pathlib.Path(dirpath, d))]
        for name in filenames:
            try:
                total += os.lstat(os.path.join(dirpath, name)).st_size
            except OSError:
                pass
    return total


def reproducible_dirs(unit: pathlib.Path) -> list[pathlib.Path]:
    """The reproducible directories in a unit, outermost only."""
    found = []
    if is_brain_copy(unit):
        return [unit]
    for dirpath, dirnames, _ in os.walk(unit):
        keep_walking = []
        for d in dirnames:
            p = pathlib.Path(dirpath, d)
            if is_link(p):
                continue
            low = d.lower()
            if (low in REPRODUCIBLE or low.startswith("pytest-of-") or is_brain_copy(p)
                    or (low in ("debug", "deps") and pathlib.Path(dirpath).name.lower() in ("target", "debug"))):
                found.append(p)
            else:
                keep_walking.append(d)
        dirnames[:] = keep_walking
    return found


def rm_tree(top: pathlib.Path) -> list[str]:
    """Remove a tree, clearing read-only bits and unlinking junctions; returns what was refused."""
    refused = []

    def onerror(func, path, exc):
        try:
            os.chmod(path, stat.S_IWRITE)
            func(path)
        except OSError as e:
            refused.append(f"{path}: {e.__class__.__name__}")

    for dirpath, dirnames, _ in os.walk(top):
        for d in list(dirnames):
            p = os.path.join(dirpath, d)
            if is_link(pathlib.Path(p)):
                try:
                    os.rmdir(p)          # removes the junction itself, never its target
                except OSError as e:
                    refused.append(f"{p}: {e.__class__.__name__}")
                dirnames.remove(d)
    shutil.rmtree(top, onexc=lambda f, p, e: onerror(f, p, e)) if sys.version_info >= (3, 12) \
        else shutil.rmtree(top, onerror=lambda f, p, e: onerror(f, p, e))
    return refused


def plan(roots, days, procs, now=None, max_idle=MAX_IDLE_DAYS, live=(), refs=None) -> list[dict]:
    """`refs`: paths permanent resources depend on (referenced_paths() | link_targets()); None = not checked."""
    now = now or time.time()
    out = []
    if live is None:                                  # whether a run uses a folder is not known
        return [{"unit": str(r), "action": "keep", "why": "open runs could not be read",
                 "bytes": 0, "dirs": []} for r in roots]
    for root in roots:
        root = pathlib.Path(root)
        if not root.is_dir():
            continue
        for unit in sorted(root.iterdir(), key=lambda p: p.name.lower()):
            if is_link(unit):
                continue
            if unit.is_file():
                try:
                    age = (now - unit.stat().st_mtime) / 86400
                except OSError:
                    continue
                if (max_idle and age > max_idle and not any(norm(p) == norm(unit) for p in PERMANENT)
                        and not any(norm_cmd(str(unit)) in c for c in (procs or []))):
                    out.append({"unit": str(unit), "action": "prune", "file": True,
                                "why": f"inactive {age:.0f} days: past the retention limit",
                                "dirs": [], "bytes": unit.stat().st_size})
                continue
            if not unit.is_dir():
                continue
            row = {"unit": str(unit), "action": "keep", "why": "", "bytes": 0, "dirs": []}
            n = norm(unit)
            if any(x.lower() in n for x in NEVER) or any(norm(p) == n for p in PERMANENT):
                row["why"] = "a live environment's or permanent folder"
            elif procs is None:
                row["why"] = "the process scan failed"
            elif live_inside(unit, live):
                row["why"] = "an open agent run works in it"
            elif refs is not None and depended_on(unit, refs):
                row["why"] = f"depended on: {depended_on(unit, refs)} names it"
            elif external_worktrees(unit):
                # A REPOSITORY OTHERS DEPEND ON (2026-11-28: removing an idle clone broke the
                # parity fixtures and the Mark IV run worktrees that pointed into it).
                row["why"] = ("a repository with worktrees elsewhere: "
                              + ", ".join(external_worktrees(unit)[:3]))
            elif any(norm_cmd(str(unit)).rstrip("\\") + "\\" in c or c.endswith(norm_cmd(str(unit)))
                     for c in procs):
                row["why"] = "named by a running process"
            else:
                age_days = (now - newest_mtime(unit)) / 86400
                row["age_days"] = round(age_days, 1)
                if max_idle and age_days > max_idle:
                    row.update(action="prune", why=f"inactive {age_days:.0f} days: past the retention limit",
                               dirs=[str(unit)], bytes=tree_bytes(unit))
                elif age_days < days:
                    row["why"] = f"changed {age_days:.1f} days ago"
                else:
                    dirs = ([unit] if root.name.lower() in WHOLLY_REPRODUCIBLE
                            else reproducible_dirs(unit))
                    if dirs:
                        row.update(action="prune", why="reproducible output in an idle unit",
                                   dirs=[str(d) for d in dirs],
                                   bytes=sum(tree_bytes(d) for d in dirs))
            out.append(row)
    return out


def log(path, rec) -> None:
    try:
        with open(path, "a", encoding="utf-8") as f:
            f.write(json.dumps({"at": time.strftime("%Y-%m-%dT%H:%M:%S"), "tool": "prune_generated",
                                **rec}) + "\n")
    except OSError:
        pass


def prune(rows, yes, logpath, out=sys.stdout) -> dict:
    freed = refused_total = 0
    elevated = []
    for r in rows:
        if r["action"] != "prune":
            continue
        if r.get("file"):
            if yes:
                try:
                    os.chmod(r["unit"], stat.S_IWRITE)
                    os.remove(r["unit"])
                    freed += r["bytes"]
                    log(logpath, {"unit": r["unit"], "freed": r["bytes"]})
                except OSError as e:
                    elevated.append(r["unit"])
            else:
                out.write(f"would delete {r['bytes'] / 1e9:6.2f} GB  {r['unit']}\n")
            continue
        if not yes:
            out.write(f"would prune {r['bytes'] / 1e9:6.2f} GB  {r['unit']}  ({len(r['dirs'])} dir(s))\n")
            continue
        refused = []
        for d in r["dirs"]:
            refused += rm_tree(pathlib.Path(d))
        unit = pathlib.Path(r["unit"])
        left = tree_bytes(unit) if unit.exists() else 0
        if unit.exists() and left == 0 and not any(p.is_file() for p in unit.rglob("*")):
            refused += rm_tree(unit)
        gone = r["bytes"] - sum(tree_bytes(pathlib.Path(d)) for d in r["dirs"] if pathlib.Path(d).exists())
        freed += max(0, gone)
        if refused:
            elevated.append(r["unit"])
            refused_total += len(refused)
        log(logpath, {"unit": r["unit"], "freed": gone, "refused": refused[:20]})
        out.write(f"pruned {gone / 1e9:6.2f} GB  {r['unit']}" + (f"  ({len(refused)} refused)" if refused else "") + "\n")
    return {"freed": freed, "elevated": elevated, "refused": refused_total}


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("cmd", choices=("report", "prune"))
    ap.add_argument("--root", action="append")
    ap.add_argument("--days", type=float, default=3.0)
    ap.add_argument("--max-idle-days", type=float, default=MAX_IDLE_DAYS)
    ap.add_argument("--yes", action="store_true")
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--log", default=DEFAULT_LOG)
    a = ap.parse_args(argv)
    held = switching()
    if held and a.cmd == "prune":
        print(f"prune: a switch is in progress ({held}); nothing done")
        return 0
    roots = a.root or DEFAULT_ROOTS
    rows = plan(roots, a.days, processes(), max_idle=a.max_idle_days or None,
                live=live_workspaces(), refs=dependency_refs(roots))
    if a.cmd == "report" and a.json:
        print(json.dumps(rows, indent=1))
        return 0
    total = sum(r["bytes"] for r in rows if r["action"] == "prune")
    if a.cmd == "report":
        for r in sorted(rows, key=lambda r: -r["bytes"]):
            if r["action"] == "prune":
                print(f"{r['bytes'] / 1e9:7.2f} GB  {r['unit']}")
        print(f"prunable: {total / 1e9:.1f} GB in {sum(r['action'] == 'prune' for r in rows)} unit(s)")
        return 0
    got = prune(rows, a.yes, a.log)
    print(f"prune: {got['freed'] / 1e9:.1f} GB freed of {total / 1e9:.1f} GB planned"
          + (f"; {len(got['elevated'])} unit(s) need elevated rights for some files" if got["elevated"] else ""))
    for u in got["elevated"]:
        print(f"  needs elevation: {u}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

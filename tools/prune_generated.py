"""Prune reproducible generated content from the dev host's scratch roots, keeping evidence.

    python tools/prune_generated.py report [--root R]... [--build-root R]... [--temp-root T]... [--json]
    python tools/prune_generated.py prune  [--root R]... [--build-root R]... [--temp-root T]... --yes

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

BUILD OUTPUT IN AN ACTIVE UNIT (2026-12-07: agent runs wrote 31 GB of `target` in 5 hours, while a
73 GB `Mentis-workspace\\test\\node-jobs-fl2\\target` idle since 12-05 was kept because another
checkout in the same unit was busy). A Rust `target` (a `target` holding `CACHEDIR.TAG` or
`.rustc_info.json`, which Cargo writes there; a folder merely called `target` with `debug` or
`release` in it may be evidence -- review D1) or a pytest temp tree, up to 4 levels inside a unit,
is pruned once ITS OWN newest entry is older than `--build-idle-hours` (24), however active the
rest of the unit is -- unless a running process names the unit or works in it, an open run works
in it, it is permanent or depended on, or its path has an `evidence` segment (a retained failing
run's `basetemp` is evidence). Just before each deletion the process table and the tree's top
entries are read again; if the unit is named now or the tree was written since, it is skipped.
Brain copies, `node_modules` and venvs keep the unit rule. Under a `--build-root` (source trees:
`/home/dev/src`) ONLY this rule applies: no unit is ever removed whole. A unit of a wholly
reproducible root (`cargo-target`: one CARGO_TARGET_DIR per builder or reviewer) that Cargo uses as
its target directory is such a Rust target itself: it goes once idle 24 h, with the same checks.

TEMP ROOTS (2026-12-07: ~10,000 leaked test temp folders in R11's %TEMP%). In a `--temp-root` only
a folder whose name starts with `mentis-`, `magnet-route-` or `pytest-of-` (`--temp-prefix`
replaces the list) is a unit -- nothing else there is ever touched -- and it is removed whole once
idle `--temp-idle-hours` (48) and not in use.

WHAT IS NEVER TOUCHED. The DAY-TO-DAY and TEST Brains and their environments: their folders are
not under a scratch root, and a unit naming one (or any `Mark-IV` path) is refused. Release
folders (they have their own retention in `reclaim.py`). Anything a running process names or
(Linux) works in. Anything under a `.mentis-permanent` marker. A directory reached through a
junction or symlink is unlinked, never followed. A timestamp more than a day in the future is
ignored (2026-12-07: one file of C:\\Work\\MARS dated 2027-01-15 held it "recent" for good).

PORTABLE (2026-12-07): R11, the Windows node Legion and the Linux devbox run it with no AI runtime.
The Windows defaults (roots, PERMANENT, live servers, switch locks) simply match nothing elsewhere;
roots and the log come from the command line. Processes: one CIM query on Windows (command line
and executable; a process's working folder is not readable there), /proc elsewhere (command line,
executable and working folder).

Deletion clears read-only attributes and logs every removal (with its bytes) to
C:\\Work\\Mentis-env\\reclaim-log.jsonl (elsewhere ~/.local/state/mentis/reclaim-log.jsonl;
`--log`). What the system refuses (another account's ACL, a Codex sandbox's folders) is reported
as needing elevated rights and left alone; a file another process holds open (Windows sharing
violation, winerror 32/33) is reported as in use, to retry later -- never as needing elevation.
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
import tempfile
import time

DEFAULT_ROOTS = [r"C:\tmp", r"C:\Work\Mentis-Test-Server", r"C:\Work\Mentis-workspace",
                 r"C:\Work\Mentis-workspace\day-to-day", r"C:\Work\Mentis-wt", r"C:\Work\MARS-wt",
                 r"C:\Work\Mentis-env\cargo-target",
                 r"C:\Work\Mentis-env\build", r"C:\Work\Mentis-env\candidate",
                 r"C:\Work\Mentis-env\test\workspace"]
# The workspace root and evidence roots are not scratch. Their direct children can be unrelated
# user files or the only copy of an outcome; age and a filename do not establish disposability.
# Dedicated scratch roots above retain their existing retention and output-cleanup rules.
#: THE RETENTION LIMIT (owner, 2026-11-28, tools/reclaim.py MAX_IDLE_DAYS): a unit inactive longer
#: than this is removed WHOLE -- reports, screenshots and logs included. Before that, reproducible
#: output in a unit idle for `--days` (3) is pruned early.
MAX_IDLE_DAYS = 7.0
#: Build output idle this long goes even from an active unit (2026-12-07).
BUILD_IDLE_HOURS = 24.0
#: How deep inside a unit build output is looked for (Mentis-workspace\test\<checkout>\target is 2).
BUILD_DEPTH = 4
#: Leaked test temp: the only folders of a temp root that are units, and how long they idle first.
TEMP_PREFIXES = ("mentis-", "magnet-route-", "pytest-of-")
TEMP_IDLE_HOURS = 48.0
#: A timestamp further than this in the future is a bad clock or a bad copy, not activity.
FUTURE_SLACK_S = 86400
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
#: The generic permanent marker (tools/reclaim.py PERMANENT_MARK).
PERMANENT_MARK = ".mentis-permanent"
#: roots whose every unit IS reproducible output (a shared Cargo target per branch name)
WHOLLY_REPRODUCIBLE = {"cargo-target"}


def _default_log() -> str:
    if os.name == "nt":
        return r"C:\Work\Mentis-env\reclaim-log.jsonl"
    state = os.environ.get("XDG_STATE_HOME") or os.path.join(os.path.expanduser("~"), ".local", "state")
    return os.path.join(state, "mentis", "reclaim-log.jsonl")


DEFAULT_LOG = _default_log()
REPRODUCIBLE = {"target", "node_modules", ".venv", "venv", "__pycache__", ".pytest_cache",
                ".pytest_tmp", ".final-test-temp", "basetemp", "incremental", ".test-temp",
                "pytest-tmp"}
PYTEST_TEMP = {".pytest_tmp", ".final-test-temp", "basetemp"}
NEVER = ("Mark-IV",)


def norm(p) -> str:
    return os.path.normcase(os.path.abspath(str(p)))


def inside(child, parent) -> bool:
    """`child` is `parent` or below it, in this platform's spelling."""
    c, p = norm(child).rstrip("\\/"), norm(parent).rstrip("\\/")
    return c == p or c.startswith(p + os.sep)


def is_link(p: pathlib.Path) -> bool:
    try:
        return p.is_symlink() or bool(os.lstat(p).st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT)
    except (OSError, AttributeError):
        return False


def proc_table(proc_root="/proc", readlink=os.readlink) -> list[dict] | None:
    """[{pid, name, exe, cmd, cwd}] of running processes; None when they cannot be read (callers
    then keep everything). Windows: one CIM query (no working folder there). Elsewhere /proc:
    `cmdline`, and the `exe` and `cwd` links (unreadable for another user's process: then only its
    command line counts). `proc_root`/`readlink` are seams for tests."""
    if os.name == "nt" and proc_root == "/proc":
        script = ("Get-CimInstance Win32_Process | ForEach-Object { @{ pid = $_.ProcessId; name = $_.Name;"
                  " exe = $_.ExecutablePath; cmd = $_.CommandLine } } | ConvertTo-Json -Compress")
        try:
            r = subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", script],
                               capture_output=True, text=True, encoding="utf-8", errors="replace",
                               timeout=90)
            if r.returncode != 0 or not (r.stdout or "").strip():
                return None
            got = json.loads(r.stdout)
            return got if isinstance(got, list) else [got]
        except (OSError, subprocess.TimeoutExpired, ValueError):
            return None
    try:
        pids = [n for n in os.listdir(proc_root) if n.isdigit()]
    except OSError:
        return None
    out = []
    for pid in pids:
        base = os.path.join(proc_root, pid)
        try:
            with open(os.path.join(base, "cmdline"), "rb") as f:
                cmd = f.read().replace(b"\0", b" ").decode("utf-8", "replace").strip()
        except OSError:
            continue                                     # exited meanwhile

        def link(name):
            try:
                return readlink(os.path.join(base, name))
            except OSError:
                return None
        exe, cwd = link("exe"), link("cwd")
        out.append({"pid": int(pid), "name": os.path.basename(exe or (cmd.split(" ")[0] if cmd else "")),
                    "exe": exe, "cmd": cmd, "cwd": cwd})
    return out


def processes(table=None) -> list[str] | None:
    """Normalized strings that name where running processes are: each command line, executable
    and (where readable) working folder, the folder with a trailing separator."""
    table = proc_table() if table is None else table
    if table is None:
        return None
    out = []
    for p in table:
        for key in ("cmd", "exe", "cwd"):
            if p.get(key):
                out.append(norm_cmd(p[key]) + ("\\" if key == "cwd" else ""))
    return out


def named_by_process(path, procs) -> bool:
    p = norm_cmd(str(path)).rstrip("\\")
    return any(p + "\\" in c or c.endswith(p) for c in procs or [])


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
    for r in refs:
        if inside(r, unit):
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
        if not inside(target, unit) and target.exists():
            out.append(str(target))
    return out


def live_inside(unit, live) -> bool:
    """Whether `unit` is, or contains, a live run's folder. A run working in a shared root does
    not hold every folder under it: there, activity decides."""
    return any(inside(w, unit) for w in live)


def permanent_mark(path) -> str | None:
    """The `.mentis-permanent` marker in `path` or a folder above it, or None."""
    p = pathlib.Path(os.path.abspath(str(path)))
    for d in (p, *p.parents):
        try:
            if (d / PERMANENT_MARK).is_file():
                return str(d / PERMANENT_MARK)
        except OSError:
            return str(d / PERMANENT_MARK)
    return None


def norm_cmd(s: str) -> str:
    return s.replace("/", "\\").lower()


def newest_mtime(top: pathlib.Path, limit=400000) -> float:
    """The newest file's mtime; a time more than FUTURE_SLACK_S ahead is ignored (2026-12-07)."""
    cap = time.time() + FUTURE_SLACK_S
    newest, seen, future = 0.0, 0, False
    for dirpath, dirnames, filenames in os.walk(top):
        dirnames[:] = [d for d in dirnames if not is_link(pathlib.Path(dirpath, d))]
        for name in filenames:
            seen += 1
            try:
                m = os.lstat(os.path.join(dirpath, name)).st_mtime
                if m <= cap:
                    newest = max(newest, m)
                else:
                    future = True
            except OSError:
                pass
            if seen >= limit:
                return newest or time.time()
    if newest:
        return newest
    if future:
        return time.time()          # only future times: unknown, so recent (as before)
    try:
        m = os.lstat(top).st_mtime
    except OSError:
        return time.time()
    return m if m <= cap else time.time()


def newest_entry(top: pathlib.Path, limit=3_000_000) -> float:
    """Newest mtime of any file OR folder in a build tree (a build that only adds files shows in
    its folders' mtimes). Unknown -- unreadable or over `limit` entries -- counts as now: the
    tree is then not idle (fail closed)."""
    cap, now = time.time() + FUTURE_SLACK_S, time.time()
    try:
        newest = os.lstat(top).st_mtime
    except OSError:
        return now
    newest = newest if newest <= cap else 0.0
    stack, seen = [str(top)], 0
    while stack:
        d = stack.pop()
        try:
            with os.scandir(d) as it:
                for e in it:
                    seen += 1
                    if seen > limit:
                        return now
                    try:
                        m = e.stat(follow_symlinks=False).st_mtime
                    except OSError:
                        return now
                    if m <= cap:
                        newest = max(newest, m)
                    if e.is_dir(follow_symlinks=False) and not is_link(pathlib.Path(e.path)):
                        stack.append(e.path)
        except OSError:
            return now
    return newest or now


def is_brain_copy(d: pathlib.Path) -> bool:
    try:
        return (os.path.lexists(d / "corpus.db")
                or (os.path.isdir(d / "artifacts") and os.path.lexists(d / "mentis-corpus.json")))
    except OSError:
        return False


def is_build_output(p: pathlib.Path) -> bool:
    """A Rust `target` (recognised by what Cargo puts in it) or a pytest temp tree."""
    low = p.name.lower()
    if low in PYTEST_TEMP or low.startswith("pytest-of-"):
        return True
    if low == "target":
        return is_cargo_dir(p)
    return False


def is_cargo_dir(p: pathlib.Path) -> bool:
    """A folder Cargo uses as a target directory: it writes these two files at its top."""
    return any(os.path.lexists(p / m) for m in ("CACHEDIR.TAG", ".rustc_info.json"))


def in_evidence(path) -> bool:
    """A path with an `evidence` segment (C:\\Work\\evidence, Mentis-env\\evidence, ...)."""
    return any(part.lower() == "evidence" for part in pathlib.Path(os.path.abspath(str(path))).parts)


def build_dirs(unit: pathlib.Path, depth=BUILD_DEPTH) -> list[pathlib.Path]:
    """Build output within `depth` levels of `unit`, outermost only; links are never followed."""
    out, level = [], [pathlib.Path(unit)]
    for _ in range(depth):
        nxt = []
        for d in level:
            try:
                entries = list(os.scandir(d))
            except OSError:
                continue
            for e in entries:
                p = pathlib.Path(e.path)
                if not e.is_dir(follow_symlinks=False) or is_link(p) \
                        or e.name.lower() in (".git", "node_modules", ".venv", "venv"):
                    continue
                if is_build_output(p):
                    out.append(p)
                else:
                    nxt.append(p)
        level = nxt
    return out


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
        # Retried once with the owner's rights given back. Not by calling `func` again: on POSIX
        # rmtree reports a folder it could not open with `os.open`, which takes flags (devbox,
        # Python 3.13, fleet recovery 2026-12-07: the sweep died with a TypeError there).
        try:
            if func is os.open:                    # a POSIX folder it could not open
                os.chmod(path, stat.S_IRWXU)
                shutil.rmtree(path)
            else:                                  # unlink/rmdir, a junction's own rmdir too
                os.chmod(path, stat.S_IWRITE)
                func(path)
        except FileNotFoundError:
            pass                                   # already gone: nothing was refused
        except OSError as e:
            refused.append(f"{path}: {refusal(e)}")

    for dirpath, dirnames, _ in os.walk(top):
        for d in list(dirnames):
            p = os.path.join(dirpath, d)
            if is_link(pathlib.Path(p)):
                try:
                    if os.path.islink(p) and os.name != "nt":
                        os.unlink(p)     # a POSIX symlink to a folder
                    else:
                        os.rmdir(p)      # removes the junction itself, never its target
                except OSError as e:
                    refused.append(f"{p}: {refusal(e)}")
                dirnames.remove(d)
    shutil.rmtree(top, onexc=lambda f, p, e: onerror(f, p, e)) if sys.version_info >= (3, 12) \
        else shutil.rmtree(top, onerror=lambda f, p, e: onerror(f, p, e))
    return refused


#: Windows ERROR_SHARING_VIOLATION / ERROR_LOCK_VIOLATION: another process has it open.
IN_USE_WINERRORS = (32, 33)
IN_USE = "in use"


def refusal(e: OSError) -> str:
    """'in use' for a file another process holds open, else the exception's class name."""
    return IN_USE if getattr(e, "winerror", None) in IN_USE_WINERRORS else e.__class__.__name__


def still_idle(d: pathlib.Path, hours, now=None) -> bool:
    """Re-read just before deleting (review D3): the tree and its top entries (and those of
    `debug`/`release`, where a build writes first) are all older than `hours`."""
    cut = (now or time.time()) - hours * 3600
    try:
        for top in (d, d / "debug", d / "release"):
            if not top.is_dir():
                continue
            if os.lstat(top).st_mtime > cut:
                return False
            with os.scandir(top) as it:
                for e in it:
                    if e.stat(follow_symlinks=False).st_mtime > cut:
                        return False
    except OSError:
        return False
    return True


def _protected_never(path) -> bool:
    low = os.path.abspath(str(path)).lower()
    return any(x.lower() in low for x in NEVER)


def idle_build(row, unit, now, hours, refs, whole=False) -> None:
    """Turn `row` (a unit kept as active) into a prune of its build output idle over `hours`.
    `whole`: the unit itself is one Cargo target directory (a CARGO_TARGET_DIR under a
    wholly reproducible root), so it is the build output judged."""
    dirs = []
    for d in ([unit] if whole else build_dirs(unit)):
        if (_protected_never(d) or permanent_mark(d) or in_evidence(d)
                or any(inside(p, unit) and inside(d, p) for p in PERMANENT)
                or (refs is not None and depended_on(d, refs))):
            continue
        if (now - newest_entry(d)) / 3600 > hours:
            dirs.append(d)
    if dirs:
        row.update(action="prune", build=True, idle_hours=hours, dirs=[str(d) for d in dirs],
                   bytes=sum(tree_bytes(d) for d in dirs),
                   why=f"build output idle over {hours:g} h (the unit is kept: {row['why']})")


def plan(roots, days, procs, now=None, max_idle=MAX_IDLE_DAYS, live=(), refs=None,
         build_idle_hours=BUILD_IDLE_HOURS, build_roots=()) -> list[dict]:
    """`refs`: paths permanent resources depend on (referenced_paths() | link_targets()); None = not checked.
    `build_roots`: roots where only idle build output is pruned (source trees)."""
    now = now or time.time()
    out = []
    if live is None:                                  # whether a run uses a folder is not known
        return [{"unit": str(r), "action": "keep", "why": "open runs could not be read",
                 "bytes": 0, "dirs": []} for r in [*roots, *build_roots]]
    for root, build_only in [*((r, False) for r in roots), *((r, True) for r in build_roots)]:
        root = pathlib.Path(root)
        if not root.is_dir():
            continue
        for unit in sorted(root.iterdir(), key=lambda p: p.name.lower()):
            if is_link(unit):
                continue
            if unit.is_file():
                if build_only:
                    continue
                try:
                    age = (now - unit.stat().st_mtime) / 86400
                except OSError:
                    continue
                if (procs is not None and max_idle and age > max_idle and not any(norm(p) == norm(unit) for p in PERMANENT)
                        and not any(norm_cmd(str(unit)) in c for c in (procs or []))):
                    out.append({"unit": str(unit), "action": "prune", "file": True,
                                "why": f"inactive {age:.0f} days: past the retention limit",
                                "dirs": [], "bytes": unit.stat().st_size})
                continue
            if not unit.is_dir():
                continue
            row = {"unit": str(unit), "action": "keep", "why": "", "bytes": 0, "dirs": []}
            n = norm(unit)
            if _protected_never(unit) or any(norm(p) == n for p in PERMANENT) or permanent_mark(unit):
                row["why"] = "a live environment's or permanent folder"
            elif procs is None:
                row["why"] = "the process scan failed"
            elif live_inside(unit, live):
                row["why"] = "an open agent run works in it"
            elif refs is not None and depended_on(unit, refs):
                row["why"] = f"depended on: {depended_on(unit, refs)} names it"
            elif named_by_process(unit, procs):
                row["why"] = "named by a running process"
            elif build_only:
                row["why"] = "a source tree: only idle build output is pruned"
                idle_build(row, unit, now, build_idle_hours, refs)
            elif external_worktrees(unit):
                # A REPOSITORY OTHERS DEPEND ON (2026-11-28: removing an idle clone broke the
                # parity fixtures and the Mark IV run worktrees that pointed into it).
                row["why"] = ("a repository with worktrees elsewhere: "
                              + ", ".join(external_worktrees(unit)[:3]))
                idle_build(row, unit, now, build_idle_hours, refs)
            else:
                age_days = (now - newest_mtime(unit)) / 86400
                row["age_days"] = round(age_days, 1)
                if max_idle and age_days > max_idle:
                    row.update(action="prune", why=f"inactive {age_days:.0f} days: past the retention limit",
                               dirs=[str(unit)], bytes=tree_bytes(unit))
                elif age_days < days:
                    row["why"] = f"changed {age_days:.1f} days ago"
                    # A CARGO_TARGET_DIR of its own (C:\Work\Mentis-env\cargo-target\<name>, where
                    # builders and reviewers are told to build) IS a Rust target: the 24 h rule
                    # applies to it as to a `target` in a checkout (2026-12-07: one idle 1.3 days
                    # was kept for the 3-day unit rule; 12-05: 108 GB in that root).
                    idle_build(row, unit, now, build_idle_hours, refs,
                               whole=root.name.lower() in WHOLLY_REPRODUCIBLE and is_cargo_dir(unit))
                else:
                    dirs = ([unit] if root.name.lower() in WHOLLY_REPRODUCIBLE
                            else reproducible_dirs(unit))
                    if dirs:
                        row.update(action="prune", why="reproducible output in an idle unit",
                                   dirs=[str(d) for d in dirs],
                                   bytes=sum(tree_bytes(d) for d in dirs))
            out.append(row)
    return out


def plan_temp(roots, procs, now=None, idle_hours=TEMP_IDLE_HOURS, prefixes=TEMP_PREFIXES,
              live=()) -> list[dict]:
    """Leaked test temp folders: in a temp root only a folder named with one of `prefixes` is a
    unit (nothing else there is ever a candidate); it goes whole once idle `idle_hours` and not
    in use."""
    now = now or time.time()
    prefixes = tuple(p.lower() for p in prefixes)
    if live is None:
        return [{"unit": str(r), "action": "keep", "why": "open runs could not be read",
                 "bytes": 0, "dirs": []} for r in roots]
    out = []
    for root in roots:
        try:
            entries = sorted(os.scandir(root), key=lambda e: e.name.lower())
        except OSError:
            continue
        for e in entries:
            unit = pathlib.Path(e.path)
            if not e.name.lower().startswith(prefixes) or not e.is_dir(follow_symlinks=False) \
                    or is_link(unit):
                continue
            row = {"unit": str(unit), "action": "keep", "why": "", "bytes": 0, "dirs": [], "temp": True}
            if procs is None:
                row["why"] = "the process scan failed"
            elif _protected_never(unit) or permanent_mark(unit):
                row["why"] = "a live environment's or permanent folder"
            elif live_inside(unit, live):
                row["why"] = "an open agent run works in it"
            elif named_by_process(unit, procs):
                row["why"] = "named by a running process"
            else:
                idle = (now - newest_entry(unit)) / 3600
                row["age_hours"] = round(idle, 1)
                if idle > idle_hours:
                    row.update(action="prune", why=f"leaked test temp, idle {idle:.0f} h",
                               dirs=[str(unit)], bytes=tree_bytes(unit))
                else:
                    row["why"] = f"changed {idle:.1f} h ago"
            out.append(row)
    return out


def log(path, rec) -> None:
    try:
        pathlib.Path(path).parent.mkdir(parents=True, exist_ok=True)
        with open(path, "a", encoding="utf-8") as f:
            f.write(json.dumps({"at": time.strftime("%Y-%m-%dT%H:%M:%S"), "tool": "prune_generated",
                                **rec}) + "\n")
    except OSError:
        pass


def prune(rows, yes, logpath, out=sys.stdout, procs=None) -> dict:
    """`procs`: how to read the process table again before each build deletion (a test seam)."""
    procs = procs or processes
    freed = refused_total = 0
    elevated, in_use = [], []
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
                    (in_use if refusal(e) == IN_USE else elevated).append(r["unit"])
            else:
                out.write(f"would delete {r['bytes'] / 1e9:6.2f} GB  {r['unit']}\n")
            continue
        if not yes:
            out.write(f"would prune {r['bytes'] / 1e9:6.2f} GB  {r['unit']}  ({len(r['dirs'])} dir(s))\n")
            continue
        refused = []
        if r.get("build"):
            now_procs = procs()
            if now_procs is None or named_by_process(r["unit"], now_procs):
                in_use.append(r["unit"])
                log(logpath, {"unit": r["unit"], "rule": "build", "freed": 0,
                              "skipped": "a running process names the unit now"})
                out.write(f"skipped (in use now)  {r['unit']}\n")
                continue
            busy = [d for d in r["dirs"] if not still_idle(pathlib.Path(d), r.get("idle_hours", BUILD_IDLE_HOURS))]
            if busy:
                in_use.extend(busy)
                log(logpath, {"unit": r["unit"], "rule": "build", "skipped": busy[:20],
                              "why": "written since it was planned"})
                r = {**r, "dirs": [d for d in r["dirs"] if d not in busy]}
                r["bytes"] = sum(tree_bytes(pathlib.Path(d)) for d in r["dirs"])
                if not r["dirs"]:
                    continue
        for d in r["dirs"]:
            refused += rm_tree(pathlib.Path(d))
        unit = pathlib.Path(r["unit"])
        if not r.get("build"):                      # an active unit is never removed as "empty"
            left = tree_bytes(unit) if unit.exists() else 0
            if unit.exists() and left == 0 and not any(p.is_file() for p in unit.rglob("*")):
                refused += rm_tree(unit)
        gone = r["bytes"] - sum(tree_bytes(pathlib.Path(d)) for d in r["dirs"] if pathlib.Path(d).exists())
        freed += max(0, gone)
        if refused:
            if all(x.endswith(": " + IN_USE) for x in refused):
                in_use.append(r["unit"])
            else:
                elevated.append(r["unit"])
            refused_total += len(refused)
        rule = "temp" if r.get("temp") else "build" if r.get("build") else "unit"
        log(logpath, {"unit": r["unit"], "rule": rule, "dirs": r["dirs"][:20], "freed": gone,
                      "refused": refused[:20]})
        out.write(f"pruned {gone / 1e9:6.2f} GB  {r['unit']}" + (f"  ({len(refused)} refused)" if refused else "") + "\n")
    return {"freed": freed, "elevated": elevated, "in_use": in_use, "refused": refused_total}


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("cmd", choices=("report", "prune"))
    ap.add_argument("--root", action="append", help="repeatable scratch root; default: R11's")
    ap.add_argument("--build-root", action="append", default=[],
                    help="repeatable; a source tree where only idle build output is pruned")
    ap.add_argument("--temp-root", action="append", default=[],
                    help="repeatable; a temp folder whose prefixed folders are leaked test temp")
    ap.add_argument("--temp-prefix", action="append",
                    help="repeatable; replaces " + ", ".join(TEMP_PREFIXES))
    ap.add_argument("--temp-idle-hours", type=float, default=TEMP_IDLE_HOURS)
    ap.add_argument("--days", type=float, default=3.0)
    ap.add_argument("--max-idle-days", type=float, default=MAX_IDLE_DAYS)
    ap.add_argument("--build-idle-hours", type=float, default=BUILD_IDLE_HOURS)
    ap.add_argument("--no-live", action="store_true",
                    help="no Mentis servers on this host to ask for open runs (a node)")
    ap.add_argument("--yes", action="store_true")
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--log", default=DEFAULT_LOG)
    a = ap.parse_args(argv)
    held = switching()
    if held and a.cmd == "prune":
        print(f"prune: a switch is in progress ({held}); nothing done")
        return 0
    roots = a.root if a.root is not None else ([] if (a.build_root or a.temp_root) else DEFAULT_ROOTS)
    procs = processes()
    live = [] if a.no_live else live_workspaces()
    rows = plan(roots, a.days, procs, max_idle=a.max_idle_days or None, live=live,
                refs=dependency_refs([*roots, *a.build_root]), build_idle_hours=a.build_idle_hours,
                build_roots=a.build_root)
    rows += plan_temp(a.temp_root, procs, idle_hours=a.temp_idle_hours,
                      prefixes=tuple(a.temp_prefix or TEMP_PREFIXES), live=live)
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
    for u in got["in_use"]:
        print(f"  in use, retry later: {u}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

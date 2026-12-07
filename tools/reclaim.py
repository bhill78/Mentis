"""Who owns what on the development host, and what can be reclaimed: classified mechanically.

    python tools/reclaim.py report [--json]                      read-only; changes nothing
    python tools/reclaim.py reclaim <path|branch|release>... [--yes]
    python tools/reclaim.py install-hook --repo <repo>           record who makes each worktree

A standalone tool, run by whoever is tidying up. It is NOT part of Mentis or MARS, it is not a
service, a timer or a watchdog, and nothing runs it on its own (the Brain's Git rule, `ent-10d3837420aa`).
It replaces "remember what you made and look at the end" with one deterministic reading.

WHAT IT READS (all read-only: `git status` runs with GIT_OPTIONAL_LOCKS=0, nothing is fetched)

  checkouts   every registered worktree of each `--repo` (default C:\\Work\\Mentis), and every
              folder directly under each `--root` (default C:\\Work\\Mentis-wt,
              C:\\Work\\Mentis-workspace\\day-to-day, C:\\Work\\MARS-wt): a worktree, a separate
              clone, a worktree of some other clone, a half-removed worktree, or a plain folder
  branches    the local branches of each repo
  releases    the Mentis release folders, through tools/env/mentis_env.py's Config and every
              environment's serving.json

THE CLASSES

  in-use       a repo's primary checkout; a checkout a running process runs from or names on its
               command line; a checkout another checkout's node_modules junction points into;
               the checkout this tool runs in; a branch checked out somewhere; a release an
               environment serves, its rollback target, or one a process runs from
  keep         anything in or under a folder holding `.mentis-permanent` (permanent shared
               infrastructure such as the R1 fixtures: never expired, never reclaimed);
               anything with tracked changes, untracked files (other than throw-away test/build
               output), a stash, commits not contained in a pushed integrated ref
               (origin/main, origin/test/integration), a HEAD the repo does not have, a locked
               worktree, an integration branch itself, anything touched within the grace period
               (default 2 days), and the last N (default 5) releases each environment served
  reclaimable  clean, nothing untracked but throw-away output, every commit contained in a
               pushed integrated ref, not in use, older than the grace period; a served release
               outside the retention set; a never-served release older than 7 days
  leftover     a folder of a removed worktree: no .git, only test temp / build output left
  unknown      anything this tool cannot read with certainty (git failed or timed out, a folder
               that is not a checkout, a release folder without a readable RELEASE.json)

Nothing with uncommitted or untracked work, a stash, or a unique commit is ever reclaimable.

RECLAIM acts only on items that are reclaimable or leftover WHEN IT RUNS (each is classified
again first), and only with non-forcing operations: `git worktree remove` (never --force),
deleting a branch at the exact tip it just verified (never -D), deleting a clone that has no
worktrees of its own, deleting a leftover folder or a release folder (read-only attribute
cleared). Without --yes it says what it would do. Every action, done or refused, is appended to
the log (default C:\\Work\\Mentis-env\\reclaim-log.jsonl; elsewhere
~/.local/state/mentis/reclaim-log.jsonl).

BRANCHES GO BY THEIR VERIFIED TIP (2026-12-07: 39 of 66 failures in one sweep). `git branch -d`
judges "merged" against the HEAD of the checkout it runs in -- C:\\Work\\Mentis, often stale --
so it refused branches this tool had just found contained in origin/main or origin/test/integration.
A branch is now deleted with `git update-ref -d refs/heads/<b> <tip>`: only that tip, which was
classified a moment before; if the branch moved meanwhile git refuses, and a branch checked out
in any worktree is never deleted. That is still not -D: nothing unverified goes.

NEEDS ELEVATION (2026-12-07). Folders made inside the Codex sandbox carry ACLs the user cannot
list or delete. A folder this tool cannot read is "unknown" (never reclaimable-and-failing), and
both it and any removal the system refuses are listed under the sweep's `needs_elevation`.

OWNERSHIP. `install-hook --repo R` installs a `post-checkout` hook (an existing hook is kept and
still runs) that, when git creates a worktree, appends {path, branch, head, created_at, creator}
to `<git-common-dir>/mentis-owners.jsonl`. The creator comes from the environment
(MENTIS_PARTICIPANT, MENTIS_EXPECTATION, MENTIS_EXECUTION, MENTIS_RUN, CLAUDE_CODE_SESSION_ID,
CLAUDE_SESSION_ID, CODEX_SESSION_ID, USERNAME), so no agent has to remember to say who it is.
The report shows each checkout's owner and age from it.

Exit: 0 done, 2 refused or nothing to do, 1 a removal failed.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import datetime as dt
import json
import os
import pathlib
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import threading
import time

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE / "env"))
sys.path.insert(0, str(HERE))                    # prune_generated, also under `python -I`
import mentis_env as me  # noqa: E402
import prune_generated as pg  # noqa: E402

DEFAULT_REPOS = [r"C:\Work\Mentis", r"C:\Work\MARS"]
DEFAULT_ROOTS = [r"C:\Work\Mentis-wt", r"C:\Work\Mentis-workspace\day-to-day", r"C:\Work\MARS-wt"]
DEFAULT_INTEGRATED = ["origin/main", "origin/test/integration"]
DEFAULT_LOG = pg.DEFAULT_LOG
#: THE RETENTION LIMIT (owner, 2026-11-28): a temporary development resource inactive for longer
#: than this is removed -- worktrees, clones, local branches, releases, Brain copies, previews,
#: build output, screenshots, reports, logs -- whatever it holds. Uncommitted or unpushed work in
#: it, an old registration, an unfinished task or a suspended session is not a reason to keep it.
#: Only the permanent set below, pushed work (on the remote) and running work are protected.
MAX_IDLE_DAYS = 7.0
INTEGRATION_BRANCHES = {"main", "master", "test/integration"}
OWNERS_FILE = "mentis-owners.jsonl"
HOOK_MARK = "# mentis-reclaim ownership hook"
CREATOR_VARS = ("MENTIS_PARTICIPANT", "MENTIS_EXPECTATION", "MENTIS_EXECUTION", "MENTIS_RUN",
                "CLAUDE_CODE_SESSION_ID", "CLAUDE_SESSION_ID", "CODEX_SESSION_ID", "USERNAME")

#: test temp and build output: never work. A folder holding only these is a leftover; an
#: untracked path inside one of these does not make a checkout "keep".
THROWAWAY = {".pytest_tmp", ".final-test-temp", ".pytest_cache", "__pycache__", "target",
             "node_modules", ".tmp", ".test-temp", "pytest-tmp"}
#: not descended into when looking for the newest file
NO_WALK = {".git", "node_modules", "target", ".venv", "dist", "__pycache__"}
CLASSES = ("in-use", "keep", "reclaimable", "leftover", "unknown")
#: THE PERMANENT SET, generically (opsmech item 3, 2026-12-04; the 12-01 sweep removed the R1
#: fixture checkout r1-fixtures\py-3dea184 as "inactive"): a folder holding this file, or inside a
#: folder holding it, is permanent shared infrastructure. It is always "keep", never expired by the
#: retention limit and never reclaimed. The file's first line says what it is and who relies on it.
PERMANENT_MARK = ".mentis-permanent"
GIT_TIMEOUT_S = 120
WALK_LIMIT = 4000
SIZE_LIMIT = 20000


# -- small helpers ----------------------------------------------------------------------


def _refs(ctx):
    """Dependency references, computed once per context (empty when the scan is unavailable)."""
    if getattr(ctx, "_refs", None) is None:
        try:
            ctx._refs = pg.referenced_paths()
        except Exception:                                  # noqa: BLE001
            ctx._refs = set()
    return ctx._refs


def _depended_on(path, refs):
    return pg.depended_on(path, refs)


def norm(p) -> str:
    return os.path.normcase(os.path.abspath(str(p))).rstrip("\\/")


def under(path, top) -> bool:
    p, t = norm(path), norm(top)
    return p == t or p.startswith(t + os.sep)


def git(cwd, *args, timeout=GIT_TIMEOUT_S, gitdir=False):
    """(returncode, stdout, stderr); never raises. Read-only by default: no optional locks."""
    env = {**os.environ, "GIT_OPTIONAL_LOCKS": "0", "GIT_TERMINAL_PROMPT": "0", "LC_ALL": "C"}
    cmd = ["git", f"--git-dir={cwd}" if gitdir else "-C", *([] if gitdir else [str(cwd)]), *args]
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8",
                           errors="replace", timeout=timeout, env=env)
        return r.returncode, r.stdout.strip(), r.stderr.strip()
    except (OSError, subprocess.TimeoutExpired) as exc:
        return 124, "", f"{type(exc).__name__}: {exc}"


def ts(epoch) -> str | None:
    return dt.datetime.fromtimestamp(epoch).strftime("%Y-%m-%d %H:%M") if epoch else None


def parse_time(text) -> float | None:
    if not text:
        return None
    for fmt in ("%Y-%m-%dT%H:%M:%S%z", "%Y-%m-%dT%H:%M:%SZ", "%Y-%m-%d %H:%M:%S"):
        try:
            d = dt.datetime.strptime(text, fmt)
            if fmt.endswith("Z"):
                d = d.replace(tzinfo=dt.timezone.utc)
            return d.timestamp()
        except ValueError:
            pass
    try:
        return dt.datetime.fromisoformat(text).timestamp()
    except ValueError:
        return None


def newest_mtime(top: pathlib.Path, limit=WALK_LIMIT, denied=None):
    """(newest mtime, complete?) over at most `limit` entries, skipping .git and build output.
    A time more than a day in the future is ignored (2026-12-07: one file of C:\\Work\\MARS dated
    2027-01-15 kept it "touched within the grace period" for good). Folders that cannot be listed
    for lack of rights are appended to `denied`."""
    cap = time.time() + pg.FUTURE_SLACK_S
    newest, seen, stack = 0.0, 0, [str(top)]
    try:
        newest = os.stat(top).st_mtime
    except OSError:
        return None, False
    newest = newest if newest <= cap else 0.0
    real = future = False
    while stack:
        d = stack.pop()
        try:
            with os.scandir(d) as it:
                for e in it:
                    seen += 1
                    if seen > limit:
                        return newest or None, False
                    try:
                        st = e.stat(follow_symlinks=False)
                    except OSError:
                        continue
                    if st.st_mtime <= cap:
                        newest = max(newest, st.st_mtime)
                        real = True
                    else:
                        future = True
                    if e.is_dir(follow_symlinks=False) and not is_link(e.path) and e.name not in NO_WALK:
                        stack.append(e.path)
        except PermissionError:
            if denied is not None:
                denied.append(d)
        except OSError:
            continue
    if future and not real:
        return time.time(), True              # only future times: unknown, so recent (as before)
    return newest or None, True


def tree_size(top: pathlib.Path, limit=SIZE_LIMIT):
    total, seen, stack = 0, 0, [str(top)]
    while stack:
        d = stack.pop()
        try:
            with os.scandir(d) as it:
                for e in it:
                    seen += 1
                    if seen > limit:
                        return total, False
                    try:
                        if e.is_dir(follow_symlinks=False) and not is_link(e.path):
                            stack.append(e.path)
                        else:
                            total += e.stat(follow_symlinks=False).st_size
                    except OSError:
                        continue
        except OSError:
            continue
    return total, True


def _isjunction(path) -> bool:
    f = getattr(os.path, "isjunction", None)            # Python 3.12+
    return bool(f and f(path))


def is_link(path) -> bool:
    try:
        return os.path.islink(path) or _isjunction(path)
    except OSError:
        return False


def human(n) -> str:
    for unit in ("B", "KB", "MB", "GB"):
        if n < 1024 or unit == "GB":
            return f"{n:.0f} {unit}" if unit == "B" else f"{n:.1f} {unit}"
        n /= 1024
    return str(n)


def rm_tree(top: pathlib.Path) -> None:
    """Delete a folder, clearing read-only attributes; links and junctions are removed, never
    followed."""
    def onexc(func, path, _exc):
        # Retried once with the owner's rights back, never by calling `func` again: on POSIX
        # rmtree reports a folder it could not open with `os.open`, which takes flags (2026-12-07).
        if func is os.open:                        # a POSIX folder it could not open
            os.chmod(path, stat.S_IRWXU)
            shutil.rmtree(path)
        else:
            os.chmod(path, stat.S_IWRITE)
            func(path)
    for link in links_inside(top):
        unlink(link)
        if os.path.lexists(link):
            raise OSError(f"the link {link} could not be removed; nothing else was deleted")
    if sys.version_info >= (3, 12):
        shutil.rmtree(top, onexc=onexc)
    else:
        shutil.rmtree(top, onerror=onexc)


def unlink(path) -> None:
    if _isjunction(path) or (os.name == "nt" and os.path.islink(path) and os.path.isdir(path)):
        os.rmdir(path)
    else:
        os.unlink(path)


def links_inside(top: pathlib.Path, depth=6, limit=200000) -> list[str]:
    """Junctions and links within `depth` levels (node_modules junctions live at depth 3).
    `git worktree remove` FOLLOWS a junction and deletes what it points at (lesson
    2026-11-10), so every link found is unlinked, and verified gone, before a removal."""
    out, level, seen = [], [str(top)], 0
    for _ in range(depth):
        nxt = []
        for d in level:
            try:
                with os.scandir(d) as it:
                    for e in it:
                        seen += 1
                        if is_link(e.path):
                            out.append(e.path)
                        elif e.is_dir(follow_symlinks=False) and e.name != ".git" and seen < limit:
                            nxt.append(e.path)
            except OSError:
                continue
        level = nxt
    return sorted(out)


def link_target(path) -> str | None:
    try:
        target = os.readlink(path)
    except OSError:
        return None
    for prefix in ("\\\\?\\", "\\??\\"):
        target = target.removeprefix(prefix)
    return os.path.abspath(os.path.join(os.path.dirname(path), target))


def processes() -> list[dict] | None:
    """[{pid, name, exe, cmd, cwd}] of running processes (prune_generated.proc_table: one Windows
    query, /proc elsewhere); None when the scan failed."""
    return pg.proc_table()


def users_of(path, procs) -> list[str]:
    """Processes whose executable or working folder is inside `path` or whose command line names it."""
    if procs is None:
        return []
    p = norm(path)
    pat = re.compile(re.escape(p).replace(r"\\", r"[\\/]") + r"(?:[\\/\"' ]|$)", re.I)
    out = []
    for pr in procs:
        exe, cwd = pr.get("exe") or "", pr.get("cwd") or ""
        if (exe and under(exe, p)) or (cwd and under(cwd, p)) \
                or pat.search(os.path.normcase(pr.get("cmd") or "")):
            out.append(f"{pr.get('name')} (pid {pr.get('pid')})")
    return sorted(set(out))


# -- the repositories -------------------------------------------------------------------

class Repo:
    """What is read once per repository: worktrees, stashes, integrated refs, owners."""

    def __init__(self, path, integrated):
        self.path = pathlib.Path(path)
        rc, out, err = git(self.path, "rev-parse", "--path-format=absolute", "--git-common-dir")
        if rc:
            raise me.Refused(f"{path} is not a git repository: {err}")
        self.common = pathlib.Path(out)
        self.name = self.path.name
        self.integrated = [r for r in integrated
                           if git(self.path, "rev-parse", "--verify", "-q", r + "^{commit}")[0] == 0]
        self.origin_url = git(self.path, "remote", "get-url", "origin")[1]
        self.worktrees = self._worktrees()
        self.stashes = stashes(self.path)
        self.owners = read_owners(self.common)

    def _worktrees(self, strict=False) -> list[dict] | None:
        """`strict`: None when git cannot list them (callers that delete then refuse)."""
        out, cur = [], None
        rc, listing, _ = git(self.path, "worktree", "list", "--porcelain")
        if rc and strict:
            return None
        for line in listing.splitlines():
            if line.startswith("worktree "):
                cur = {"path": line[9:], "branch": None, "head": None, "locked": None,
                       "prunable": None}
                out.append(cur)
            elif cur is None:
                continue
            elif line.startswith("HEAD "):
                cur["head"] = line[5:]
            elif line.startswith("branch "):
                cur["branch"] = line[7:].removeprefix("refs/heads/")
            elif line.startswith("locked"):
                cur["locked"] = line[7:] or "locked"
            elif line.startswith("prunable"):
                cur["prunable"] = line[9:] or "prunable"
        if out:
            out[0]["primary"] = True
        return out

    def has(self, sha) -> bool:
        return bool(sha) and git(self.path, "cat-file", "-e", sha + "^{commit}")[0] == 0

    def contained_in(self, sha) -> list[str]:
        return [r for r in self.integrated
                if git(self.path, "merge-base", "--is-ancestor", sha, r)[0] == 0]

    def unpushed(self, sha) -> int | None:
        rc, out, _ = git(self.path, "rev-list", "--count", sha, "--not", "--remotes")
        return int(out) if rc == 0 and out.isdigit() else None


def stashes(cwd) -> list[dict]:
    rc, out, _ = git(cwd, "log", "-g", "--format=%gd%x09%P%x09%gs", "refs/stash")
    rows = []
    if rc == 0:
        for line in out.splitlines():
            parts = line.split("\t")
            if len(parts) == 3:
                m = re.match(r"(?:WIP on|On) (.+?):", parts[2])
                rows.append({"ref": parts[0], "parent": (parts[1].split() or [""])[0],
                             "branch": m.group(1) if m else None, "subject": parts[2]})
    return rows


def stashes_for(rows, branch, head) -> list[str]:
    return [s["ref"] for s in rows if (branch and s["branch"] == branch) or (head and s["parent"] == head)]


def read_owners(common) -> dict:
    """{normalized path: the latest ownership record} from <common>/mentis-owners.jsonl."""
    out = {}
    try:
        lines = (pathlib.Path(common) / OWNERS_FILE).read_text(encoding="utf-8").splitlines()
    except OSError:
        return out
    for line in lines:
        try:
            rec = json.loads(line)
            out[norm(rec["path"])] = rec
        except (ValueError, KeyError, TypeError):
            continue
    return out


# -- classifying ------------------------------------------------------------------------

class Context:
    def __init__(self, repos, roots, integrated=DEFAULT_INTEGRATED, *, grace_days=2.0, procs=None,
                 max_idle_days=None,
                 config=None, retain=5, never_served_days=7.0, now=None):
        self.repos = [Repo(r, integrated) for r in repos]
        self.roots = [pathlib.Path(r) for r in roots]
        self.integrated = integrated
        self.grace_s = grace_days * 86400
        #: None keeps the old classification (tests); the command line passes MAX_IDLE_DAYS
        self.max_idle_s = max_idle_days * 86400 if max_idle_days else None
        self.procs = processes() if procs is None else procs     # None: the scan failed
        self.cfg = config
        self.retain = retain
        self.never_served_s = never_served_days * 86400
        self.now = now or time.time()
        self.here = norm(os.getcwd())
        self.registered = {}  # normalized path -> (repo, worktree entry)
        for repo in self.repos:
            for w in repo.worktrees:
                self.registered.setdefault(norm(w["path"]), (repo, w))
        self._linked_into = None
        self._lock = threading.Lock()

    def linked_into(self) -> dict:
        """{normalized checkout path: [links elsewhere that point into it]}."""
        with self._lock:
            if self._linked_into is None:
                found = {}
                tops = self.checkout_paths()
                with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
                    # node_modules junctions sit at depth 1-3; removal itself scans deeper
                    for top, links in zip(tops, pool.map(
                            lambda t: links_inside(pathlib.Path(t), depth=4, limit=20000), tops)):
                        for link in links:
                            tgt = link_target(link)
                            if tgt and not under(tgt, top):
                                found.setdefault(norm(tgt), []).append(link)
                self._linked_into = found
        return self._linked_into

    def checkout_paths(self) -> list[str]:
        """Every registered worktree and every folder directly under a root, once each, in
        native spelling."""
        paths = {}
        for repo in self.repos:
            for w in repo.worktrees:
                paths.setdefault(norm(w["path"]), os.path.normpath(w["path"]))
        for root in self.roots:
            try:
                for e in os.scandir(root):
                    if e.is_dir(follow_symlinks=False):
                        paths.setdefault(norm(e.path), os.path.normpath(e.path))
            except OSError:
                pass
        return [paths[k] for k in sorted(paths)]

    def repo_for(self, path, common, origin_url) -> Repo:
        for repo in self.repos:
            if norm(repo.common) == norm(common):
                return repo
        for repo in self.repos:
            if origin_url and (origin_url == repo.origin_url or norm(origin_url) == norm(repo.path)):
                return repo
        return self.repos[0]

    def owner(self, path) -> dict | None:
        for repo in self.repos:
            rec = repo.owners.get(norm(path))
            if rec:
                return rec
        return None


def item(kind, ident, cls=None, **facts) -> dict:
    return {"kind": kind, "id": ident, "class": cls, "reasons": [], "facts": facts, "action": None}


def permanent_mark(path) -> str | None:
    """'<marker file>: <its first line>' when `path` or a folder above it is marked permanent."""
    p = pathlib.Path(os.path.abspath(path))
    for d in (p, *p.parents):
        mark = d / PERMANENT_MARK
        try:
            if mark.is_file():
                first = (mark.read_text(encoding="utf-8", errors="replace").splitlines() or [""])[0]
                return f"{mark}: {first.strip() or 'permanent'}"
        except OSError:
            return f"{mark}: present but unreadable (treated as permanent)"
    return None


def classify_path(ctx: Context, path) -> dict:
    path = pathlib.Path(path)
    key = norm(path)
    reg = ctx.registered.get(key)
    mark = permanent_mark(path)
    if mark:
        kind = "worktree" if reg else ("clone" if (path / ".git").exists() else "dir")
        it = item(kind, str(path), "keep", permanent=mark)
        it["reasons"].append(f"permanent shared infrastructure ({mark}): never expired or reclaimed")
        return it
    if reg and reg[1].get("prunable"):
        it = item("worktree", str(path), "unknown", repo=reg[0].name)
        it["reasons"].append(f"registered but its folder is gone ({reg[1]['prunable']}); "
                             f"`git worktree prune` in {reg[0].path} clears it")
        return it
    dotgit = path / ".git"
    if not dotgit.exists():
        return classify_plain_dir(ctx, path)
    return classify_checkout(ctx, path, reg)


def classify_plain_dir(ctx, path) -> dict:
    try:
        names = sorted(os.listdir(path))
    except OSError as exc:
        it = item("dir", str(path), "unknown")
        if isinstance(exc, PermissionError):
            it["facts"]["needs_elevation"] = [str(path)]
        it["reasons"].append(f"cannot be listed: {exc}")
        return it
    denied = []
    newest, complete = newest_mtime(path, denied=denied)
    it = item("dir", str(path), entries=names[:12], last_file_mtime=ts(newest),
              last_file_mtime_complete=complete)
    if denied:
        # A CODEX SANDBOX'S FOLDERS (2026-12-07): removal would fail on every sweep; say so instead.
        it["class"] = "unknown"
        it["facts"]["needs_elevation"] = denied[:20]
        it["reasons"].append(f"{len(denied)} folder(s) inside cannot be read without elevated rights "
                             f"(e.g. {denied[0]}); listed under the sweep's needs_elevation")
        return it
    if all(n in THROWAWAY for n in names):
        it["kind"] = "leftover"
        if newest and ctx.now - newest < ctx.grace_s:
            it["class"] = "keep"
            it["reasons"].append("only test temp / build output, but touched within the grace period")
        else:
            it["class"] = "leftover"
            it["reasons"].append("no .git; only test temp / build output left "
                                 f"({', '.join(names) or 'empty'}): the rest of a removed worktree")
            it["action"] = f"delete folder {path}"
        return it
    it["class"] = "unknown"
    it["reasons"].append("not a git checkout and holds more than test temp / build output")
    return it


def classify_checkout(ctx: Context, path: pathlib.Path, reg) -> dict:
    rc, common, err = git(path, "rev-parse", "--path-format=absolute", "--git-common-dir")
    if rc:
        it = item("checkout", str(path), "unknown")
        it["reasons"].append(f"git cannot read it: {err[-300:]}")
        return it
    own_gitdir = (path / ".git").is_dir()
    origin = git(path, "remote", "get-url", "origin")[1] if own_gitdir else ""
    repo = reg[0] if reg else ctx.repo_for(path, common, origin)
    if reg:
        kind = "worktree"
    elif own_gitdir:
        kind = "clone"
    elif any(norm(common) == norm(r.common) for r in ctx.repos):
        kind = "worktree"
    else:
        kind = "foreign-worktree"
    wt = reg[1] if reg else {}
    head = git(path, "rev-parse", "HEAD")[1] or None
    branch = git(path, "symbolic-ref", "-q", "--short", "HEAD")[1] or None
    it = item(kind, str(path), repo=repo.name, branch=branch or "(detached)",
              head=(head or "")[:9], common_dir=common)
    reasons, R = it["reasons"], it["reasons"].append
    f = it["facts"]

    # what is unfinished in the tree
    rc, out, err = git(path, "status", "--porcelain=v1", "--untracked-files=normal", "--ignore-submodules=none")
    if rc:
        it["class"] = "unknown"
        R(f"git status failed: {err[-300:]}")
        return it
    lines = [ln for ln in out.splitlines() if ln.strip()]
    # GITIGNORED IS NOT DISPOSABLE (review F M2): .gitignore also keeps evidence out of commits
    # (brains/, scratch/, .preview/, reports). Only build and test output counts as throw-away.
    rc_i, out_i, _ = git(path, "status", "--porcelain=v1", "--ignored=matching", "--untracked-files=normal")
    if rc_i:
        it["class"] = "unknown"
        R("git status --ignored failed")
        return it
    ignored = [ln[3:].strip().strip('"') for ln in out_i.splitlines() if ln.startswith("!!")]
    kept_ignored = [x for x in ignored if not set(re.split(r"[\\/]", x.rstrip("/"))) & (THROWAWAY | {"dist", ".venv"})
                    and not re.search(r"\.(pyc|pyo)$", x)]
    tracked = [ln for ln in lines if not ln.startswith("??")]
    untracked = [ln[3:].strip().strip('"') for ln in lines if ln.startswith("??")]
    throwaway = [u for u in untracked if set(re.split(r"[\\/]", u.rstrip("/"))) & THROWAWAY]
    real_untracked = [u for u in untracked if u not in throwaway]
    f.update(tracked_changes=len(tracked), untracked=len(untracked), untracked_throwaway=throwaway)

    rows = stashes(common) if kind != "worktree" else repo.stashes
    st = stashes_for(rows, branch, head)
    f["stashes"] = st
    contained = repo.contained_in(head) if head and repo.has(head) else []
    f["head_known_to_repo"] = bool(head and repo.has(head))
    f["contained_in"] = contained[0] if contained else "none"
    f["unpushed"] = repo.unpushed(head) if f["head_known_to_repo"] else None
    f["last_commit"] = git(path, "log", "-1", "--format=%cd", "--date=format-local:%Y-%m-%d %H:%M")[1] or None
    newest, complete = newest_mtime(path)
    f["last_file_mtime"], f["last_file_mtime_complete"] = ts(newest), complete
    owner = ctx.owner(path)
    if owner:
        f["owner"] = owner.get("creator")
        f["owner_created_at"] = owner.get("created_at")
        made = parse_time(owner.get("created_at"))
        f["owner_age_days"] = round((ctx.now - made) / 86400, 1) if made else None

    in_use, keep = [], []
    if wt.get("primary"):
        in_use.append(f"the primary checkout of {repo.name}")
    if ctx.here == norm(path) or under(ctx.here, path):
        in_use.append("this tool is running in it")
    users = users_of(path, ctx.procs)
    if users:
        in_use.append("used by running process(es): " + ", ".join(users[:5]))
    links = [ln for tgt, lns in ctx.linked_into().items() if under(tgt, path) for ln in lns
             if not under(ln, path)]
    if links:
        in_use.append("linked into from elsewhere: " + ", ".join(sorted(links)[:3]))
    if tracked:
        keep.append(f"{len(tracked)} tracked change(s)")
    if kept_ignored:
        keep.append(f"{len(kept_ignored)} ignored file(s)/folder(s) that are not build output "
                    f"(may be evidence): " + ", ".join(kept_ignored[:5]))
    if ctx.procs is None:
        in_use.append("the process scan failed, so whether a process uses it is not known")
    live = getattr(ctx, "live", [])
    if live is None:
        in_use.append("open agent runs could not be read, so whether one works here is not known")
    elif any(under(w, path) for w in live):
        in_use.append("an open agent run works in it")
    if real_untracked:
        keep.append(f"{len(real_untracked)} untracked file(s)/folder(s) (may be evidence): "
                    + ", ".join(real_untracked[:3]))
    if st:
        keep.append("stash entries reference it: " + ", ".join(st))
    if not head:
        keep.append("no commit checked out")
    elif not f["head_known_to_repo"]:
        keep.append(f"its HEAD is not in {repo.path} (commits that exist only here)")
    elif not contained:
        keep.append(f"commits not contained in {' or '.join(repo.integrated) or 'any integrated ref'}"
                    + (f" ({f['unpushed']} not on any remote branch)" if f["unpushed"] else ""))
    if branch in INTEGRATION_BRANCHES and kind != "clone":
        keep.append(f"the {branch} worktree (an integration branch's checkout)")
    if wt.get("locked"):
        keep.append(f"locked: {wt['locked']}")
    if kind == "clone":
        for b, tip in local_branches(path):
            if b != branch and not (repo.has(tip) and repo.contained_in(tip)):
                keep.append(f"its branch {b} has commits not contained in an integrated ref of {repo.name}")
                break
        others = [w for w in Repo._worktrees(_Shim(path))[1:]]
        if others:
            keep.append(f"it has {len(others)} linked worktree(s) of its own, e.g. {others[0]['path']}")
    if kind == "worktree" and not reg:
        keep.append("a worktree of a known repo that the repo no longer lists")
    recent = max([t for t in (newest, parse_time(owner.get("created_at")) if owner else None) if t] or [0])
    if recent and ctx.now - recent < ctx.grace_s:
        keep.append(f"touched within the grace period ({ts(recent)})")

    idle_s = ctx.now - recent if recent else None
    # a repository other worktrees depend on, or a path a permanent resource names (environment
    # config, launch files, scheduled tasks, junctions), is never expired (2026-11-28 lesson)
    named_by = _depended_on(path, _refs(ctx))
    if named_by:
        keep.append(f"depended on: {named_by} names it")
    depended_on = bool(named_by) or any("linked worktree" in k for k in keep)
    if (not in_use and keep and ctx.max_idle_s and idle_s is not None and idle_s > ctx.max_idle_s
            and not wt.get("primary") and not depended_on):
        it["class"] = "reclaimable"
        it["facts"]["expired"] = True
        R(f"inactive {idle_s / 86400:.0f} days, past the {ctx.max_idle_s / 86400:.0f}-day retention limit "
          f"(it held: {'; '.join(keep)})")
        if kind == "clone":
            it["action"] = f"delete clone folder {path}"
        else:
            it["action"] = (f"git worktree remove --force {path}"
                            + (f"; delete branch {branch} at its tip" if branch else ""))
        return it
    if in_use:
        it["class"] = "in-use"
        reasons += in_use + keep
    elif keep:
        it["class"] = "keep"
        reasons += keep
    else:
        it["class"] = "reclaimable"
        R(f"clean; HEAD contained in {f['contained_in']}; nothing untracked but throw-away output")
        if kind == "clone":
            it["action"] = f"delete clone folder {path}"
        else:
            it["action"] = (f"git worktree remove {path}"
                            + (f"; delete branch {branch} at its verified tip" if branch else ""))
    return it


class _Shim:
    def __init__(self, path):
        self.path = path


def _tip_time(repo, tip) -> float:
    rc, out, _ = git(repo.path, "log", "-1", "--format=%ct", tip)
    try:
        return float(out.strip()) if rc == 0 else time.time()
    except ValueError:
        return time.time()


def local_branches(cwd) -> list[tuple[str, str]]:
    out = git(cwd, "for-each-ref", "--format=%(refname:short)%09%(objectname)", "refs/heads")[1]
    return [tuple(ln.split("\t", 1)) for ln in out.splitlines() if "\t" in ln]


def classify_branches(ctx: Context, repo: Repo, only=None) -> list[dict]:
    checked = {}
    for w in repo.worktrees:
        if w.get("branch"):
            checked[w["branch"]] = w["path"]
    ahead = {}
    for ref in repo.integrated:
        out = git(repo.path, "for-each-ref", f"--format=%(refname:short)%09%(ahead-behind:{ref})",
                  "refs/heads")[1]
        for ln in out.splitlines():
            name, _, ab = ln.partition("\t")
            if ab:
                ahead.setdefault(name, {})[ref] = int(ab.split()[0])
    items = []
    for name, tip in local_branches(repo.path):
        if only is not None and name != only:
            continue
        it = item("branch", f"{repo.name}:{name}", repo=repo.name, branch=name, head=tip[:9],
                  tip=tip, ahead=ahead.get(name, {}))
        a = ahead.get(name, {})
        contained = [r for r in repo.integrated if a.get(r) == 0]
        it["facts"]["contained_in"] = contained[0] if contained else "none"
        st = stashes_for(repo.stashes, name, None)
        if name in checked:
            it["class"] = "in-use"
            it["reasons"].append(f"checked out at {checked[name]}")
        elif name in INTEGRATION_BRANCHES:
            it["class"] = "keep"
            it["reasons"].append("an integration branch")
        elif st and not (ctx.max_idle_s and ctx.now - _tip_time(repo, tip) > ctx.max_idle_s):
            it["class"] = "keep"
            it["reasons"].append("stash entries reference it: " + ", ".join(st))
        elif not contained and not (ctx.max_idle_s and ctx.now - _tip_time(repo, tip) > ctx.max_idle_s):
            it["class"] = "keep"
            it["reasons"].append("commits not contained in an integrated ref: "
                                 + ", ".join(f"{a.get(r, '?')} ahead of {r}" for r in repo.integrated)
                                 if repo.integrated else "the repo has no integrated ref to compare with")
        elif (ctx.max_idle_s and ctx.now - _tip_time(repo, tip) > ctx.max_idle_s):
            it["class"] = "reclaimable"
            it["facts"]["expired"] = True
            it["reasons"].append(f"its tip is older than the {ctx.max_idle_s / 86400:.0f}-day retention limit"
                                 + ("" if contained else "; its unpushed commits go with it"))
            it["action"] = f"git update-ref -d refs/heads/{name} {tip}  (in {repo.path})"
        elif ctx.now - _tip_time(repo, tip) < ctx.grace_s:
            it["class"] = "keep"
            it["reasons"].append("its tip is newer than the grace period")
        else:
            it["class"] = "reclaimable"
            it["reasons"].append(f"contained in {contained[0]}")
            it["action"] = f"git update-ref -d refs/heads/{name} {tip}  (in {repo.path})"
        items.append(it)
    return items


# -- releases ---------------------------------------------------------------------------

def environments(cfg) -> dict:
    """{env name: serving doc} for every configured environment and any other state folder
    under the root that has a serving.json (an older environment such as `candidate`)."""
    out = {name: cfg.serving(name) for name in cfg.envs}
    try:
        for d in sorted(cfg.root.iterdir()):
            if d.name not in out and (d / "serving.json").is_file():
                out[d.name] = me.read_json(d / "serving.json", {}) or {}
    except OSError:
        pass
    return out


def release_retention(cfg, retain) -> tuple[dict, dict, dict]:
    """(in_use {rid: [why]}, retained {rid: [why]}, served {rid: [env]})."""
    in_use, retained, served = {}, {}, {}
    for env, doc in environments(cfg).items():
        cur = doc.get("current") or {}
        order = [h.get("release") for h in doc.get("history") or [] if h.get("release")]
        if cur.get("release"):
            order.append(cur["release"])
            in_use.setdefault(cur["release"], []).append(f"serving {env}")
        if cur.get("previous"):
            in_use.setdefault(cur["previous"], []).append(f"rollback target of {env}")
        for rid in order:
            served.setdefault(rid, [])
            if env not in served[rid]:
                served[rid].append(env)
        last = []
        for rid in reversed(order):
            if rid not in last:
                last.append(rid)
            if len(last) == retain:
                break
        for rid in last:
            retained.setdefault(rid, []).append(f"one of the last {retain} served on {env}")
    return in_use, retained, served


def classify_releases(ctx: Context, only=None) -> list[dict]:
    cfg = ctx.cfg
    if cfg is None or not cfg.releases.is_dir():
        return []
    in_use, retained, served = release_retention(cfg, ctx.retain)
    items = []
    for d in sorted(cfg.releases.iterdir()):
        if not d.is_dir() or d.name.startswith(".") or (only is not None and d.name != only):
            continue
        doc = me.read_json(d / "RELEASE.json")
        created = parse_time((doc or {}).get("created_at"))
        size, complete = tree_size(d)
        it = item("release", d.name, path=str(d), created_at=(doc or {}).get("created_at"),
                  age_days=round((ctx.now - created) / 86400, 1) if created else None,
                  size=human(size) + ("" if complete else "+"), served_on=served.get(d.name, []))
        R = it["reasons"].append
        users = users_of(d, ctx.procs)
        if not doc or doc.get("id") != d.name:
            it["class"] = "unknown"
            R("no RELEASE.json naming this folder")
        elif d.name in in_use or users:
            it["class"] = "in-use"
            for why in in_use.get(d.name, []) + (["used by " + ", ".join(users[:3])] if users else []):
                R(why)
        elif d.name in retained:
            it["class"] = "keep"
            for why in retained[d.name]:
                R(why)
        elif d.name in served:
            it["class"] = "reclaimable"
            R(f"served on {', '.join(served[d.name])}, outside the retention set")
        elif created and ctx.now - created > ctx.never_served_s:
            it["class"] = "reclaimable"
            R(f"never served; built {it['facts']['age_days']} days ago")
        else:
            it["class"] = "keep"
            R("never served, but recent (may be about to be deployed)" if created
              else "never served, and its age is unreadable")
        if it["class"] == "reclaimable":
            it["action"] = f"delete release folder {d}"
        items.append(it)
    return items


# -- the report -------------------------------------------------------------------------

def report(ctx: Context) -> dict:
    paths = ctx.checkout_paths()
    with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
        checkouts = list(pool.map(lambda p: classify_path(ctx, p), paths))
    branches = [b for repo in ctx.repos for b in classify_branches(ctx, repo)]
    releases = classify_releases(ctx)
    order = {c: i for i, c in enumerate(CLASSES)}
    for group in (checkouts, branches, releases):
        group.sort(key=lambda x: (order.get(x["class"], 9), norm(x["id"]) if x["kind"] != "release"
                                  else x["id"]))
    counts = {}
    for name, group in (("checkouts", checkouts), ("branches", branches), ("releases", releases)):
        counts[name] = {c: sum(1 for x in group if x["class"] == c) for c in CLASSES}
    return {"generated_at": ts(ctx.now), "repos": [str(r.path) for r in ctx.repos],
            "roots": [str(r) for r in ctx.roots],
            "integrated": {r.name: r.integrated for r in ctx.repos},
            "grace_days": ctx.grace_s / 86400, "retain": ctx.retain,
            "process_scan": bool(ctx.procs), "counts": counts,
            "checkouts": checkouts, "branches": branches, "releases": releases}


def print_report(doc: dict, out=sys.stdout) -> None:
    w = out.write
    w(f"reclaim report  {doc['generated_at']}  (read-only: nothing was changed or fetched)\n")
    w(f"repos: {', '.join(doc['repos'])}\nroots: {', '.join(doc['roots'])}\n")
    w("integrated refs: " + "; ".join(f"{k}: {', '.join(v) or 'none'}" for k, v in doc["integrated"].items()))
    w(f"\ngrace: {doc['grace_days']:g} days   release retention: last {doc['retain']} served per environment"
      f"   process scan: {'yes' if doc['process_scan'] else 'no'}\n\n")
    w("COUNTS          " + "  ".join(f"{c:>11}" for c in CLASSES) + "\n")
    for name, c in doc["counts"].items():
        w(f"  {name:<13} " + "  ".join(f"{c[k]:>11}" for k in CLASSES) + "\n")
    for name in ("checkouts", "branches", "releases"):
        w(f"\n== {name.upper()} ({len(doc[name])})\n")
        for it in doc[name]:
            f = it["facts"]
            if it["kind"] == "release":
                bits = [f"built {f.get('created_at')}", f"size {f.get('size')}",
                        f"served on {', '.join(f['served_on']) or 'none'}"]
            elif it["kind"] == "branch":
                bits = [f"head {f['head']}", f"contained {f['contained_in']}"]
            elif it["kind"] in ("dir", "leftover"):
                bits = [f"entries {', '.join(f.get('entries') or []) or '(empty)'}",
                        f"mtime {f.get('last_file_mtime')}"]
            else:
                bits = [it["kind"], f"repo {f.get('repo')}", f"branch {f.get('branch')}",
                        f"head {f.get('head')}"]
                if "contained_in" in f:
                    bits += [f"contained {f['contained_in']}",
                             f"dirty {f.get('tracked_changes')}/{f.get('untracked')}",
                             f"commit {f.get('last_commit')}",
                             f"mtime {f.get('last_file_mtime')}{'' if f.get('last_file_mtime_complete') else '+'}"]
                if f.get("owner"):
                    bits.append(f"owner {json.dumps(f['owner'], sort_keys=True)} since "
                                f"{f.get('owner_created_at')}")
            w(f"{it['class']:<12} {it['id']}\n             {'; '.join(str(b) for b in bits)}\n")
            for r in it["reasons"]:
                w(f"             - {r}\n")


# -- reclaiming -------------------------------------------------------------------------

def log_action(log, rec) -> None:
    path = pathlib.Path(log)
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("a", encoding="utf-8") as fh:
        fh.write(json.dumps({"at": dt.datetime.now().strftime("%Y-%m-%dT%H:%M:%S"),
                             "by": {v: os.environ[v] for v in CREATOR_VARS if os.environ.get(v)},
                             **rec}, sort_keys=True) + "\n")


def resolve(ctx: Context, target: str) -> dict:
    """The item `target` names, classified now."""
    if ctx.cfg is not None and (ctx.cfg.releases / target).is_dir() and os.sep not in target \
            and "/" not in target:
        got = classify_releases(ctx, only=target)
        if got:
            return got[0]
    p = pathlib.Path(target)
    if p.is_absolute() or os.path.exists(target):
        if ctx.cfg is not None and norm(p.parent) == norm(ctx.cfg.releases):
            got = classify_releases(ctx, only=p.name)
            if got:
                return got[0]
        if norm(p) in ctx.registered or p.is_dir():
            return classify_path(ctx, p)
    name = target.removeprefix("branch:")
    repo_name, _, bname = name.partition(":") if ":" in name and not re.match(r"^[A-Za-z]:", name) \
        else ("", "", name)
    hits = []
    for repo in ctx.repos:
        if repo_name and repo.name.lower() != repo_name.lower():
            continue
        hits += classify_branches(ctx, repo, only=bname)
    if len(hits) == 1:
        return hits[0]
    it = item("unknown", target, "unknown")
    it["reasons"].append("names no checkout, release or branch" if not hits
                         else "names a branch in more than one repo; say <repo>:<branch>")
    return it


def remove_item(ctx: Context, it: dict, log) -> tuple[bool, str]:
    kind, ident = it["kind"], it["id"]
    try:
        if kind == "release":
            rm_tree(ctx.cfg.releases / ident)
            # ITS REGISTRATION GOES WITH IT: an index entry for a release that is not there
            # would still be listed and found (owner, 2026-11-28).
            index_path = ctx.cfg.releases / "INDEX.json"
            try:
                index = json.loads(index_path.read_text(encoding="utf-8"))
                if index.pop(ident, None) is not None:
                    tmp = index_path.with_suffix(".json.tmp")
                    tmp.write_text(json.dumps(index, indent=1, sort_keys=True), encoding="utf-8")
                    os.replace(tmp, index_path)
            except (OSError, ValueError):
                pass
            return True, "release folder and its index entry deleted"
        if kind == "leftover":
            rm_tree(pathlib.Path(ident))
            return True, "leftover folder deleted"
        if kind == "branch":
            return remove_branch(ctx, it)
        path = pathlib.Path(ident)
        for t in it["facts"].get("untracked_throwaway") or []:
            p = path / t
            if p.is_dir():
                rm_tree(p)
            elif p.exists():
                os.chmod(p, stat.S_IWRITE)
                p.unlink()
        for link in links_inside(path):
            unlink(link)
            if os.path.lexists(link):
                return False, f"the link {link} could not be removed; nothing else was done"
        if kind == "clone":
            rm_tree(path)
            return True, "clone folder deleted"
        common = it["facts"]["common_dir"]
        force = ["--force", "--force"] if it["facts"].get("expired") else []
        rc, out, err = git(common, "worktree", "remove", *force, str(path), gitdir=True)
        if rc and it["facts"].get("expired"):
            rm_tree(path)                       # what git would not remove, the limit removes
            git(common, "worktree", "prune", gitdir=True)
            rc = 0 if not path.exists() else rc
        if rc:
            if re.search(r"Permission denied|Access is denied", err or out or ""):
                _needs_elevation(ctx, str(path))
            return False, err or out
        msg = "worktree removed"
        branch = it["facts"].get("branch")
        if branch and branch != "(detached)":
            for repo in ctx.repos:
                if norm(repo.common) == norm(common):
                    repo.worktrees = repo._worktrees()
                    b = classify_branches(ctx, repo, only=branch)
                    if b and it["facts"].get("expired") and b[0]["class"] != "in-use" \
                            and branch not in INTEGRATION_BRANCHES:
                        b[0]["facts"]["expired"] = True
                        b[0]["class"] = "reclaimable"
                    if b and b[0]["class"] == "reclaimable":
                        ok, said = remove_item(ctx, b[0], log)
                        log_action(log, {"target": b[0]["id"], "kind": "branch", "action": b[0]["action"],
                                         "result": "done" if ok else "refused", "detail": said})
                        msg += f"; branch {branch}: {'deleted' if ok else 'kept: ' + said}"
                    elif b:
                        msg += f"; branch {branch} kept ({b[0]['class']}: {'; '.join(b[0]['reasons'])})"
        return True, msg
    except OSError as exc:
        # A SHARING VIOLATION IS "IN USE", not a rights problem (review D4): an owner told
        # "needs elevated rights" might force-delete what a running process holds open.
        if getattr(exc, "winerror", None) in pg.IN_USE_WINERRORS:
            _note(ctx, "skipped_in_use", ident)
            return False, f"in use, retry later: {exc}"
        if isinstance(exc, PermissionError) or getattr(exc, "winerror", None) == 5:
            _needs_elevation(ctx, ident)
        return False, f"{type(exc).__name__}: {exc}"


def _note(ctx, attr, ident) -> None:
    lst = getattr(ctx, attr, None)
    if lst is None:
        lst = []
        setattr(ctx, attr, lst)
    if ident not in lst:
        lst.append(ident)


def _needs_elevation(ctx, ident) -> None:
    _note(ctx, "needs_elevation", ident)


def remove_branch(ctx: Context, it: dict) -> tuple[bool, str]:
    """Delete exactly the tip that was classified: `git update-ref -d` refuses if the branch moved.
    Never a branch checked out in any worktree (read again now, not from the classification)."""
    repo = next(r for r in ctx.repos if r.name == it["facts"]["repo"])
    name, tip = it["facts"]["branch"], it["facts"].get("tip")
    if not tip or not re.fullmatch(r"[0-9a-f]{40}([0-9a-f]{24})?", tip):
        return False, "no verified tip to delete at"
    listed = repo._worktrees(strict=True)
    if listed is None:
        # `update-ref -d` would not refuse a checked-out branch (review A1): unknown means no
        return False, "the worktree list could not be read; not deleted"
    repo.worktrees = listed
    held = [w["path"] for w in repo.worktrees if w.get("branch") == name]
    if held:
        return False, f"checked out at {held[0]}; not deleted"
    rc, out, err = git(repo.path, "update-ref", "-d", f"refs/heads/{name}", tip)
    if rc:
        return False, err or out or f"update-ref exit {rc}"
    git(repo.path, "config", "--remove-section", f"branch.{name}")   # its upstream settings, if any
    return True, f"deleted branch {name} (was {tip[:9]})"


def cmd_reclaim(ctx: Context, targets, yes, log, out=sys.stdout) -> int:
    rc = 0
    for target in targets:
        it = resolve(ctx, target)
        if it["class"] not in ("reclaimable", "leftover"):
            out.write(f"refused  {target}: {it['class']} - {'; '.join(it['reasons'])}\n")
            if yes:
                log_action(log, {"target": target, "kind": it["kind"], "class": it["class"],
                                 "result": "refused", "detail": it["reasons"]})
            rc = rc or 2
            continue
        if not yes:
            out.write(f"would    {it['action']}   ({it['class']}: {'; '.join(it['reasons'])})\n")
            continue
        ok, said = remove_item(ctx, it, log)
        log_action(log, {"target": target, "kind": it["kind"], "class": it["class"],
                         "action": it["action"], "facts": it["facts"],
                         "result": "done" if ok else "failed", "detail": said})
        out.write(f"{'done' if ok else 'FAILED'}     {it['action']}: {said}\n")
        if not ok:
            rc = 1
    if not yes and rc != 2:
        out.write("(nothing was changed; add --yes to do it)\n")
    return rc


def free_bytes(paths) -> int:
    """Free space on the volumes these paths are on, summed once per volume."""
    seen, total = set(), 0
    for p in paths:
        drive = os.path.splitdrive(os.path.abspath(str(p)))[0] or str(p)
        if drive in seen:
            continue
        seen.add(drive)
        try:
            total += shutil.disk_usage(str(p)).free
        except OSError:
            pass
    return total


def _owner_path_exists(line) -> bool:
    try:
        return pathlib.Path(json.loads(line)["path"]).exists()
    except (ValueError, KeyError, TypeError, OSError):
        return False


def cmd_sweep(ctx: Context, yes, log, out=sys.stdout) -> dict:
    """RECLAIM EVERYTHING CLASSIFIED RECLAIMABLE OR LEFTOVER NOW, and nothing else: each item is
    classified again at the moment it is removed (`cmd_reclaim`), removed without forcing, and
    logged. Branches go after the checkouts that held them. Returns what was done and the free
    space gained, measured on the disks themselves. This is what the release tool runs after
    every successful switch, so reclaiming never depends on anyone remembering it."""
    _pg = pg
    if yes:
        held = _pg.switching()
        if held:
            out.write(f"sweep: a switch is in progress ({held}); nothing done\n")
            return {"candidates": 0, "done": 0, "not_done": 0, "free_before": 0, "free_after": 0,
                    "recovered": 0, "skipped": held}
        lock = pathlib.Path(log).with_name("sweep.lock")
        try:
            fd = os.open(lock, os.O_CREAT | os.O_EXCL | os.O_WRONLY)
            os.write(fd, str(os.getpid()).encode())
            os.close(fd)
        except FileExistsError:
            try:
                other = int(lock.read_text().strip() or 0)
            except (OSError, ValueError):
                other = 0
            if other and _pid_alive(other):
                out.write(f"sweep: another sweep is running (pid {other}); nothing done\n")
                return {"candidates": 0, "done": 0, "not_done": 0, "free_before": 0,
                        "free_after": 0, "recovered": 0, "skipped": "another sweep"}
            lock.write_text(str(os.getpid()))
        try:
            return _sweep(ctx, yes, log, out, _pg)
        finally:
            lock.unlink(missing_ok=True)
    return _sweep(ctx, yes, log, out, _pg)


def _pid_alive(pid) -> bool:
    if os.name == "nt":
        r = subprocess.run(["tasklist", "/FI", f"PID eq {pid}", "/NH"], capture_output=True, text=True)
        return str(pid) in r.stdout
    try:
        os.kill(pid, 0)
        return True
    except OSError:
        return False


def _sweep(ctx, yes, log, out, _pg) -> dict:
    ctx.live = _pg.live_workspaces() if getattr(ctx, "prune_roots", None) else []
    doc = report(ctx)
    picked = [x for group in ("checkouts", "releases", "branches") for x in doc[group]
              if x["class"] in ("reclaimable", "leftover")]
    where = [*(r.path for r in ctx.repos), *ctx.roots,
             *([ctx.cfg.releases] if ctx.cfg is not None else [])]
    before = free_bytes(where)
    done = failed = 0
    for x in picked:
        rc = cmd_reclaim(ctx, [x["id"]], yes, log, out)
        done += rc == 0
        failed += rc != 0
    # REPRODUCIBLE OUTPUT TOO (owner, 2026-11-28): Brain copies, Cargo targets, node_modules,
    # venvs and test temp in idle scratch folders, which no checkout classification sees.
    # BUILD OUTPUT idle a day goes even from an active unit, and leaked test temp from the user's
    # temp folder (2026-12-07): see prune_generated.
    pruned = {}
    roots = getattr(ctx, "prune_roots", None)      # set by the command line only, never by tests
    temp_roots = getattr(ctx, "temp_roots", None) or []
    if roots or temp_roots:
        try:
            procs = _pg.processes()
            rows = _pg.plan(roots or [], 3.0, procs, live=ctx.live,
                            refs=_pg.dependency_refs(roots or []),
                            build_idle_hours=getattr(ctx, "build_idle_hours", _pg.BUILD_IDLE_HOURS))
            rows += _pg.plan_temp(temp_roots, procs, live=ctx.live)
            pruned = _pg.prune(rows, yes, log, out)
        except Exception as exc:                          # noqa: BLE001
            out.write(f"prune did not run: {exc}\n")
    # STALE REGISTRATIONS GO WITH THEIR RESOURCES: worktrees git still lists but that are gone,
    # and ownership records for folders that no longer exist.
    if yes:
        for repo in ctx.repos:
            git(repo.path, "worktree", "prune")
            owners = pathlib.Path(repo.common) / OWNERS_FILE
            try:
                lines = owners.read_text(encoding="utf-8").splitlines()
                kept = [ln for ln in lines if _owner_path_exists(ln)]
                if len(kept) != len(lines):
                    owners.write_text("".join(ln + "\n" for ln in kept), encoding="utf-8")
            except OSError:
                pass
    after = free_bytes(where)
    elevation = [*(getattr(ctx, "needs_elevation", None) or []), *pruned.get("elevated", [])]
    elevation += [x["id"] for x in doc["checkouts"] if x["facts"].get("needs_elevation")
                  and x["id"] not in elevation]
    summary = {"candidates": len(picked), "done": done if yes else 0, "not_done": failed,
               "pruned_bytes": pruned.get("freed", 0), "needs_elevation": elevation,
               "skipped_in_use": [*(getattr(ctx, "skipped_in_use", None) or []),
                                  *pruned.get("in_use", [])],
               "free_before": before, "free_after": after,
               "recovered": (after - before) if yes else 0}
    out.write(f"sweep: {len(picked)} reclaimable; {summary['done']} removed, {failed} not; "
              f"disk free {human(before)} -> {human(after)} ({human(max(0, after - before))} recovered)"
              + (f"; {len(elevation)} need elevated rights" if elevation else "") + "\n")
    for e in elevation[:50]:
        out.write(f"  needs elevation: {e}\n")
    if yes:
        log_action(log, {"sweep": summary})
    return summary


# -- the ownership hook -----------------------------------------------------------------

HOOK = r"""#!/bin/sh
HOOK_MARK
# Installed by tools/reclaim.py install-hook. When git creates a worktree (the previous HEAD it
# passes is all zeros) it appends who made it to <git-common-dir>/OWNERS_FILE. It never fails
# the checkout. A post-checkout hook that was here before runs first, as post-checkout.chained.
here=$(dirname "$0")
rc=0
if [ -f "$here/post-checkout.chained" ]; then "$here/post-checkout.chained" "$@"; rc=$?; fi
case "$1" in *[!0]*) exit $rc ;; esac
[ -n "$1" ] || exit $rc
esc() { printf '%s' "$1" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' | tr -d '\000-\037'; }
(
  top=$(git rev-parse --show-toplevel 2>/dev/null) || exit 0
  common=$(git rev-parse --path-format=absolute --git-common-dir 2>/dev/null) || exit 0
  branch=$(git symbolic-ref -q --short HEAD 2>/dev/null || echo "(detached)")
  head=$(git rev-parse HEAD 2>/dev/null)
  creator=""
  for v in CREATOR_VARS; do
    eval "val=\${$v-}"
    if [ -n "$val" ]; then
      [ -n "$creator" ] && creator="$creator,"
      creator="$creator\"$v\":\"$(esc "$val")\""
    fi
  done
  printf '{"path":"%s","branch":"%s","head":"%s","created_at":"%s","creator":{%s}}\n' \
    "$(esc "$top")" "$(esc "$branch")" "$head" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$creator" \
    >> "$common/OWNERS_FILE"
) 2>/dev/null || true
exit $rc
""".replace("HOOK_MARK", HOOK_MARK).replace("OWNERS_FILE", OWNERS_FILE) \
   .replace("CREATOR_VARS", " ".join(CREATOR_VARS))


def install_hook(repo, out=sys.stdout) -> int:
    rc, hooks, err = git(repo, "rev-parse", "--path-format=absolute", "--git-path", "hooks")
    if rc:
        raise me.Refused(f"{repo} is not a git repository: {err}")
    hooks = pathlib.Path(hooks)
    hooks.mkdir(parents=True, exist_ok=True)
    hook, chained = hooks / "post-checkout", hooks / "post-checkout.chained"
    if hook.exists():
        text = hook.read_text(encoding="utf-8", errors="replace")
        if HOOK_MARK not in text:
            if chained.exists():
                raise me.Refused(f"{hook} exists and {chained} too; nothing was changed")
            hook.rename(chained)
            out.write(f"kept the existing hook as {chained}; it still runs first\n")
    hook.write_text(HOOK, encoding="utf-8", newline="\n")
    os.chmod(hook, 0o755)
    out.write(f"installed {hook}: new worktrees are recorded in "
              f"{git(repo, 'rev-parse', '--path-format=absolute', '--git-common-dir')[1]}/{OWNERS_FILE}\n")
    return 0


# -- the command line -------------------------------------------------------------------

def load_config(path):
    try:
        return me.Config(pathlib.Path(path))
    except (me.Refused, OSError, KeyError, TypeError) as exc:
        print(f"note: releases not read ({exc})", file=sys.stderr)
        return None


def main(argv=None, out=sys.stdout) -> int:
    ap = argparse.ArgumentParser(prog="reclaim", description=__doc__.split("\n\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)

    def scope(p):
        p.add_argument("--repo", action="append", help="repeatable; default C:\\Work\\Mentis")
        p.add_argument("--root", action="append", help="repeatable; default Mentis-wt, "
                                                       "Mentis-workspace\\day-to-day, MARS-wt")
        p.add_argument("--integrated", action="append",
                       help="refs that count as integrated; default origin/main, origin/test/integration")
        p.add_argument("--config", default=str(HERE / "env" / "environments.json"))
        p.add_argument("--no-releases", action="store_true")
        p.add_argument("--no-process-scan", action="store_true")
        p.add_argument("--grace-days", type=float, default=2.0)
        p.add_argument("--max-idle-days", type=float, default=MAX_IDLE_DAYS,
                       help="the retention limit for inactive temporary resources (0: off)")
        p.add_argument("--retain", type=int, default=1,
                       help="served releases kept per environment beyond serving and rollback")
        p.add_argument("--never-served-days", type=float, default=7.0)

    r = sub.add_parser("report")
    scope(r)
    r.add_argument("--json", action="store_true")
    c = sub.add_parser("reclaim")
    scope(c)
    c.add_argument("targets", nargs="+")
    c.add_argument("--yes", action="store_true")
    c.add_argument("--log", default=DEFAULT_LOG)
    sw = sub.add_parser("sweep", help="reclaim everything classified reclaimable or leftover")
    scope(sw)
    sw.add_argument("--yes", action="store_true")
    sw.add_argument("--no-prune", action="store_true",
                    help="skip pruning reproducible output (tools/prune_generated.py)")
    sw.add_argument("--log", default=DEFAULT_LOG)
    sw.add_argument("--prune-root", action="append",
                    help="repeatable; scratch roots for prune_generated (default: R11's)")
    sw.add_argument("--temp-root", action="append",
                    help="repeatable; temp folders holding leaked test temp (default: the user's)")
    sw.add_argument("--build-idle-hours", type=float, default=pg.BUILD_IDLE_HOURS)
    h = sub.add_parser("install-hook")
    h.add_argument("--repo", required=True)
    a = ap.parse_args(argv)
    try:
        if a.cmd == "install-hook":
            return install_hook(a.repo, out)
        ctx = Context(a.repo or DEFAULT_REPOS, a.root or DEFAULT_ROOTS, a.integrated or DEFAULT_INTEGRATED,
                      grace_days=a.grace_days, procs=[] if a.no_process_scan else None,
                      max_idle_days=a.max_idle_days or None,
                      config=None if a.no_releases else load_config(a.config), retain=a.retain,
                      never_served_days=a.never_served_days)
        if a.cmd == "report":
            doc = report(ctx)
            if a.json:
                out.write(json.dumps(doc, indent=1, sort_keys=True) + "\n")
            else:
                print_report(doc, out)
            return 0
        if a.cmd == "sweep":
            if not getattr(a, "no_prune", False):
                ctx.prune_roots = a.prune_root or pg.DEFAULT_ROOTS
                ctx.temp_roots = a.temp_root or [tempfile.gettempdir()]
                ctx.build_idle_hours = a.build_idle_hours
            got = cmd_sweep(ctx, a.yes, a.log, out)
            return 0 if not got["not_done"] else 1
        return cmd_reclaim(ctx, a.targets, a.yes, a.log, out)
    except me.Refused as exc:
        print(f"refused: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())

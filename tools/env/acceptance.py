"""Acceptance is a mechanical precondition of integration and deployment (owner, 2026-12-04).

    python tools/env/acceptance.py record --head SHA --lane LANE --reviewer REV --verdict ACCEPT|"CHANGES NEEDED" \
        --evidence PATH [--note TEXT] [--supersedes SHA]        a reviewer's verdict, appended to the record
    python tools/env/acceptance.py check COMMIT [--exclude REF]...   is COMMIT covered by current ACCEPTs? (exit 0/2)
    python tools/env/acceptance.py verdicts [--head SHA]              the current verdict per head
    python tools/env/acceptance.py install-hook                       install the fixed pre-push hook
    python tools/env/acceptance.py pre-push REMOTE URL < refs         what the installed hook runs

Every command takes `--config` (default: environments.json beside this file); its `acceptance`
section says where the record is:

    "acceptance": {"verdicts": "...verdicts.jsonl", "overrides": "...acceptance-overrides.jsonl",
                   "reviewers": {"*": ["rev2"]}, "baseline": "<sha>",
                   "protected_refs": ["refs/heads/test/integration", "refs/heads/main", ...]}

THE RECORD. `verdicts.jsonl` is append-only, one JSON object per line: time, head (the full
sha), lane (whose work), reviewer, verdict (ACCEPT or CHANGES NEEDED), supersedes, evidence,
note. The LAST verdict for a head is its current verdict: a later CHANGES NEEDED withdraws an
earlier ACCEPT. A STATUS line alone does not count. Only a reviewer assigned to the lane
(`reviewers`, "*" for every lane) counts, and never a lane reviewing itself.

WHAT "COVERED" MEANS for a commit C, with the commits already accepted excluded (the remote's
old head on a push; the configured `baseline` always — the line as it stood when this gate was
installed, one commit per repository: Mentis and MARS are both gated, a repository with no
baseline commit is refused):
  1. every commit in C's history that is not excluded is an ancestor-or-equal of a head whose
     current verdict is ACCEPT (an accepted lane head covers its branch; a batch head accepted
     as a whole covers the batch), OR is a clean merge: two parents, and re-merging them gives
     exactly its tree with no conflict (the integration's own `git merge --no-ff`). A resolved
     conflict, an amended merge or a fix commit made during integration is NOT clean: it needs a
     verdict on it or on a head containing it.
  2. no commit anywhere in C's history (excluded or not) has a current CHANGES NEEDED, unless a
     LATER ACCEPT was recorded for a head that contains it and is in C's history, by the same
     lane or naming the rejected head in --supersedes (the correction, reviewed as such).
Unknown or unreadable means refused.

WHERE IT IS ENFORCED. The pre-push hook (installed into the repository's common hooks folder,
so every worktree of that repository has it) refuses a push to a protected ref unless the
pushed commit is covered AT THE MOMENT OF THE PUSH; it runs an installed copy of this file, not
the candidate's. `mentis_env.py deploy` (test) and `promote`/`production` refuse a release
whose commit is not covered. The integration scripts check before they merge and again before
they push. The only exception is the owner's override: `MENTIS_ACCEPTANCE_OVERRIDE="<the
owner's words>"` for a push, `--acceptance-override "<the owner's words>"` for the release
tool, each appended to the overrides record before anything happens; when it cannot be
recorded, nothing happens. `git push --no-verify` skips any client hook: the release tool's
own check still refuses to deploy what the hook would have refused.

Standard library only.
"""

from __future__ import annotations

import argparse
import datetime
import json
import os
import pathlib
import shutil
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
VERDICTS = ("ACCEPT", "CHANGES NEEDED")
ZERO = "0" * 40
HOOK_MARK = "mentis-acceptance"


class NotCovered(Exception):
    """The commit is not covered by current acceptance; the words say why."""


def now() -> str:
    return datetime.datetime.now().astimezone().isoformat(timespec="seconds")


# -- configuration ------------------------------------------------------------------------

class Settings:
    def __init__(self, doc: dict, source: str = "?"):
        if not isinstance(doc, dict) or not doc.get("verdicts"):
            raise NotCovered(f"{source}: the acceptance section names no verdict record")
        self.source = source
        self.verdicts = pathlib.Path(doc["verdicts"])
        self.overrides = pathlib.Path(doc.get("overrides") or self.verdicts.with_name("acceptance-overrides.jsonl"))
        rv = doc.get("reviewers") or {}
        self.reviewers = {"*": list(rv)} if isinstance(rv, list) else {k: list(v) for k, v in rv.items()}
        if not any(self.reviewers.values()):
            raise NotCovered(f"{source}: the acceptance section names no reviewer")
        self.baseline = [b for b in ([doc["baseline"]] if isinstance(doc.get("baseline"), str)
                                     else doc.get("baseline") or []) if b]
        self.protected = list(doc.get("protected_refs") or ["refs/heads/test/integration", "refs/heads/main"])
        self.doc = doc

    def assigned(self, lane: str) -> list:
        return self.reviewers.get(lane) or self.reviewers.get("*") or []


def settings_from_config(path) -> "Settings | None":
    """The acceptance section of an environments file, or None when it has none."""
    doc = json.loads(pathlib.Path(path).read_text("utf-8"))
    sec = doc.get("acceptance")
    return Settings(sec, str(path)) if sec is not None else None


# -- git ----------------------------------------------------------------------------------

def _git(repo, *args, timeout=120) -> subprocess.CompletedProcess:
    env = {k: v for k, v in os.environ.items() if k not in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE")}
    return subprocess.run(["git", "-C", str(repo), *args], capture_output=True, text=True,
                          timeout=timeout, env=env)


def _resolve(repo, ref: str) -> "str | None":
    r = _git(repo, "rev-parse", "--verify", "--quiet", f"{ref}^{{commit}}")
    return r.stdout.strip() if r.returncode == 0 and r.stdout.strip() else None


def _ancestor(repo, a: str, b: str) -> bool:
    return _git(repo, "merge-base", "--is-ancestor", a, b).returncode == 0


def _clean_merge(repo, sha: str) -> bool:
    parents = _git(repo, "rev-list", "--parents", "-n", "1", sha).stdout.split()[1:]
    if len(parents) != 2:
        return False
    r = _git(repo, "merge-tree", "--write-tree", "--no-messages", parents[0], parents[1])
    if r.returncode != 0:
        return False
    tree = (r.stdout.split() or [""])[0]
    return tree == _git(repo, "rev-parse", f"{sha}^{{tree}}").stdout.strip()


# -- the record ---------------------------------------------------------------------------

def read_verdicts(s: Settings) -> list:
    """Every recorded verdict, in the order written. An unreadable line refuses everything:
    a damaged record cannot say what is accepted."""
    if not s.verdicts.exists():
        return []
    out = []
    for n, line in enumerate(s.verdicts.read_text("utf-8").splitlines(), 1):
        if not line.strip():
            continue
        try:
            v = json.loads(line)
        except ValueError:
            raise NotCovered(f"{s.verdicts} line {n} is not JSON: the record cannot be read")
        if not isinstance(v, dict) or v.get("verdict") not in VERDICTS or len(str(v.get("head", ""))) != 40:
            raise NotCovered(f"{s.verdicts} line {n} is not a verdict (head, verdict): the record cannot be read")
        v["_n"] = n
        out.append(v)
    return out


def current(s: Settings, verdicts: list) -> dict:
    """{head: its current verdict}: the last one written by a reviewer assigned to that lane.
    Verdicts by anyone else (or by the lane itself) do not count either way."""
    cur = {}
    for v in verdicts:
        rev, lane = str(v.get("reviewer", "")), str(v.get("lane", ""))
        if rev and rev != lane and rev in s.assigned(lane):
            cur[v["head"]] = v
    return cur


def record(s: Settings, repo, head: str, lane: str, reviewer: str, verdict: str, evidence: str,
           note: str = "", supersedes: "str | None" = None) -> dict:
    if verdict not in VERDICTS:
        raise NotCovered(f"verdict is ACCEPT or CHANGES NEEDED, not {verdict!r}")
    if not lane.strip() or not reviewer.strip():
        raise NotCovered("a verdict names the lane reviewed and the reviewer")
    if reviewer == lane:
        raise NotCovered("a lane does not review itself")
    if reviewer not in s.assigned(lane):
        raise NotCovered(f"{reviewer} is not a reviewer assigned to {lane} ({s.assigned(lane)}) in {s.source}")
    if not evidence.strip():
        raise NotCovered("a verdict names its evidence")
    full = _resolve(repo, head)
    if not full:
        raise NotCovered(f"{head} is not a commit in {repo} (fetch it first)")
    prior = current(s, read_verdicts(s)).get(full)
    top = _git(repo, "rev-parse", "--show-toplevel").stdout.strip()
    doc = {"time": now(), "head": full, "repo": os.path.basename(top) or str(repo),
           "lane": lane, "reviewer": reviewer, "verdict": verdict,
           "supersedes": supersedes or (f"{prior['verdict']} of {prior['time']}" if prior else None),
           "evidence": evidence, "note": note}
    s.verdicts.parent.mkdir(parents=True, exist_ok=True)
    with open(s.verdicts, "a", encoding="utf-8", newline="\n") as f:
        f.write(json.dumps(doc, ensure_ascii=False) + "\n")
        f.flush()
        os.fsync(f.fileno())
    return doc


def record_override(s: Settings, what: str, commit: str, words: str, blocked: str) -> dict:
    """The owner's override, on the record BEFORE it is used; failing to record refuses."""
    if not (words or "").strip():
        raise NotCovered("an override carries the owner's own words")
    doc = {"time": now(), "what": what, "commit": commit, "owner_words": words.strip(),
           "would_have_refused": blocked, "user": os.environ.get("USERNAME") or os.environ.get("USER")}
    try:
        s.overrides.parent.mkdir(parents=True, exist_ok=True)
        with open(s.overrides, "a", encoding="utf-8", newline="\n") as f:
            f.write(json.dumps(doc, ensure_ascii=False) + "\n")
            f.flush()
            os.fsync(f.fileno())
    except OSError as exc:
        raise NotCovered(f"the owner's override could not be recorded ({exc}): nothing done")
    return doc


# -- the check ----------------------------------------------------------------------------

def uncovered(s: Settings, repo, commit: str, exclude=()) -> list:
    """Why `commit` is not covered by current acceptance, in words; [] when it is."""
    tip = _resolve(repo, commit)
    if not tip:
        return [f"{commit} is not a commit in {repo}"]
    try:
        verdicts = read_verdicts(s)
    except NotCovered as exc:
        return [str(exc)]
    cur = current(s, verdicts)
    # `baseline` may name one commit per repository (Mentis, MARS): this repository's are those it has
    bases = [x for x in (_resolve(repo, b) for b in s.baseline) if x]
    if s.baseline and not bases:
        return [f"no acceptance baseline of {repo} is configured (the baseline names none of its commits; "
                f"fetch, or add this repository's): nothing can be checked"]
    known = [x for x in (_resolve(repo, e) for e in exclude if e and e != ZERO) if x] + bases
    out = []
    # 2. a current CHANGES NEEDED anywhere in the history, not answered by a later ACCEPT of a
    #    head that contains it and is itself in this history
    accepted = [v for v in cur.values() if v["verdict"] == "ACCEPT"]
    for v in cur.values():
        if v["verdict"] != "CHANGES NEEDED" or not _resolve(repo, v["head"]):
            continue
        if not _ancestor(repo, v["head"], tip):
            continue
        # the answer is the CORRECTION reviewed as such: the same lane's later accepted head, or
        # one whose verdict names the rejected head; another lane that merely branched later
        # does not launder a rejection it was never reviewed against
        answered = [a for a in accepted if a["_n"] > v["_n"] and _resolve(repo, a["head"])
                    and (a.get("lane") == v.get("lane") or v["head"][:12] in str(a.get("supersedes") or ""))
                    and _ancestor(repo, v["head"], a["head"]) and _ancestor(repo, a["head"], tip)]
        if not answered:
            out.append(f"{v['head'][:12]} ({v.get('lane')}) has a current CHANGES NEEDED from "
                       f"{v.get('reviewer')} ({v.get('time')}) and no later ACCEPT of a head containing it")
    # 1. every new commit lies under an accepted head, or is a clean merge
    r = _git(repo, "rev-list", tip, *[f"^{k}" for k in known], timeout=300)
    if r.returncode != 0:
        return out + [f"the history of {tip[:12]} could not be listed: {r.stderr.strip()[-200:]}"]
    new = r.stdout.split()
    covered: set = set()
    for a in accepted:
        if a["head"] in new and a["head"] not in covered:
            covered.update(_git(repo, "rev-list", a["head"], *[f"^{k}" for k in known]).stdout.split())
    for c in new:
        if c not in covered and not _clean_merge(repo, c):
            subject = _git(repo, "log", "-1", "--format=%s", c).stdout.strip()[:80]
            out.append(f"{c[:12]} \"{subject}\" has no current ACCEPT (on it or a head containing it) "
                       f"and is not a clean merge")
    return out


# -- the hook -----------------------------------------------------------------------------

HOOK = """#!/bin/sh
# {mark}: installed by tools/env/acceptance.py install-hook ({time}). Refuses a push to a
# protected ref unless the pushed commit is covered by current reviewer ACCEPTs. Do not edit;
# reinstall instead. Owner override only: MENTIS_ACCEPTANCE_OVERRIDE="<the owner's words>".
exec "{python}" "{script}" --settings "{settings}" pre-push "$@"
"""


def install_hook(s: Settings, repo, python: str) -> pathlib.Path:
    common = _git(repo, "rev-parse", "--path-format=absolute", "--git-common-dir").stdout.strip()
    if not common:
        raise NotCovered(f"{repo} is not a git repository")
    hooks_path = _git(repo, "config", "core.hooksPath").stdout.strip()
    if hooks_path:
        raise NotCovered(f"{repo} sets core.hooksPath={hooks_path}: the hook would not run from the common hooks folder")
    hooks = pathlib.Path(common) / "hooks"
    home = hooks / HOOK_MARK
    home.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(__file__, home / "acceptance.py")
    (home / "settings.json").write_text(json.dumps(s.doc, indent=1), "utf-8")
    hook = hooks / "pre-push"
    if hook.exists() and HOOK_MARK not in hook.read_text("utf-8", "replace"):
        raise NotCovered(f"{hook} exists and is not this gate's: merge them by hand")
    fwd = lambda p: str(p).replace("\\", "/")
    hook.write_text(HOOK.format(mark=HOOK_MARK, time=now(), python=fwd(python),
                                script=fwd(home / "acceptance.py"), settings=fwd(home / "settings.json")),
                    "utf-8", newline="\n")
    try:
        hook.chmod(0o755)
    except OSError:
        pass
    return hook


def hook_installed(repo) -> "str | None":
    """Why the gate's hook is not in force for `repo`, or None."""
    common = _git(repo, "rev-parse", "--path-format=absolute", "--git-common-dir").stdout.strip()
    if not common:
        return f"{repo} is not a git repository"
    if _git(repo, "config", "core.hooksPath").stdout.strip():
        return "core.hooksPath is set: the common hooks folder is not used"
    hook = pathlib.Path(common) / "hooks" / "pre-push"
    home = pathlib.Path(common) / "hooks" / HOOK_MARK
    if not hook.exists() or HOOK_MARK not in hook.read_text("utf-8", "replace"):
        return f"{hook} is not the acceptance gate"
    if not (home / "acceptance.py").exists() or not (home / "settings.json").exists():
        return f"{home} is incomplete"
    return None


def pre_push(s: Settings, repo, lines) -> int:
    refused = []
    for line in lines:
        parts = line.split()
        if len(parts) != 4:
            continue
        _lref, lsha, rref, rsha = parts
        if rref not in s.protected:
            continue
        if lsha == ZERO:
            refused.append((rref, lsha, [f"deleting {rref} is not an accepted change"]))
            continue
        why = uncovered(s, repo, lsha, exclude=[rsha] if rsha != ZERO and _resolve(repo, rsha) else [])
        if why:
            refused.append((rref, lsha, why))
    if not refused:
        return 0
    words = os.environ.get("MENTIS_ACCEPTANCE_OVERRIDE", "").strip()
    text = "; ".join(f"{ref} <- {sha[:12]}: " + " | ".join(w) for ref, sha, w in refused)
    if words:
        try:
            for ref, sha, w in refused:
                record_override(s, f"push {ref}", sha, words, " | ".join(w))
        except NotCovered as exc:
            print(f"ACCEPTANCE GATE: {exc}", file=sys.stderr)
            return 1
        print(f"ACCEPTANCE GATE OVERRIDDEN by the owner's recorded words ({s.overrides}): {text}", file=sys.stderr)
        return 0
    print("ACCEPTANCE GATE: push refused, nothing was pushed. " + text
          + f". Each head needs a current ACCEPT by its assigned reviewer in {s.verdicts}"
          + " (tools/env/acceptance.py record). Owner override only: MENTIS_ACCEPTANCE_OVERRIDE.", file=sys.stderr)
    return 1


# -- command line -------------------------------------------------------------------------

def main(argv=None) -> int:
    ap = argparse.ArgumentParser(prog="acceptance", description=__doc__.split("\n\n")[0])
    ap.add_argument("--config", default=str(HERE / "environments.json"))
    ap.add_argument("--settings", help="an acceptance section on its own (what the installed hook reads)")
    ap.add_argument("--repo", default=".")
    sub = ap.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("record")
    r.add_argument("--head", required=True)
    r.add_argument("--lane", required=True)
    r.add_argument("--reviewer", required=True)
    r.add_argument("--verdict", required=True, choices=VERDICTS)
    r.add_argument("--evidence", required=True)
    r.add_argument("--note", default="")
    r.add_argument("--supersedes")
    c = sub.add_parser("check")
    c.add_argument("commit")
    c.add_argument("--exclude", action="append", default=[])
    v = sub.add_parser("verdicts")
    v.add_argument("--head")
    i = sub.add_parser("install-hook")
    i.add_argument("--python", default=sys.executable)
    sub.add_parser("hook-status")
    p = sub.add_parser("pre-push")
    p.add_argument("remote", nargs="?")
    p.add_argument("url", nargs="?")
    a = ap.parse_args(argv)
    repo = a.repo
    try:
        if a.settings:
            s = Settings(json.loads(pathlib.Path(a.settings).read_text("utf-8")), a.settings)
        else:
            s = settings_from_config(a.config)
            if s is None:
                raise NotCovered(f"{a.config} has no acceptance section")
        if a.cmd == "pre-push":
            return pre_push(s, os.getcwd(), sys.stdin.read().splitlines())
        if a.cmd == "record":
            print(json.dumps(record(s, repo, a.head, a.lane, a.reviewer, a.verdict, a.evidence,
                                    a.note, a.supersedes)))
            return 0
        if a.cmd == "check":
            why = uncovered(s, repo, a.commit, a.exclude)
            for w in why:
                print(w)
            print(("NOT COVERED: " if why else "covered: ") + a.commit)
            return 2 if why else 0
        if a.cmd == "verdicts":
            for head, v in current(s, read_verdicts(s)).items():
                if not a.head or head.startswith(a.head):
                    print(f"{head[:12]} {v['verdict']:<15} {v.get('lane')} by {v.get('reviewer')} {v.get('time')}")
            return 0
        if a.cmd == "install-hook":
            print(f"installed {install_hook(s, repo, a.python)}")
            return 0
        if a.cmd == "hook-status":
            why = hook_installed(repo)
            print(why or "installed")
            return 2 if why else 0
    except NotCovered as exc:
        print(f"refused: {exc}", file=sys.stderr)
        return 2
    return 2


if __name__ == "__main__":
    raise SystemExit(main())

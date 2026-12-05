"""Acceptance is a mechanical precondition of integration and deployment (owner, 2026-12-04).

    python tools/env/acceptance.py record --head SHA --lane LANE --reviewer REV --verdict ACCEPT|"CHANGES NEEDED" \
        --evidence PATH [--note TEXT] [--supersedes SHA]        a reviewer's verdict, appended to the record
    python tools/env/acceptance.py check COMMIT [--exclude REF]... [--ci]   is COMMIT covered by current ACCEPTs? (exit 0/2)
    python tools/env/acceptance.py ci COMMIT                          its local CI results; do they satisfy the gate?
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

LOCAL CI (owner, 2026-12-04: no GitHub-hosted compute, no other CI service; coverage preserved,
never waived). The `ci` section names, per repository, the platforms whose local CI result is
REQUIRED and the steps a pass must contain:

    "ci": {"records": "...ci-records.jsonl",
           "repos": [{"name": "MARS", "has": "<a commit only MARS has>", "required": ["x86_64-pc-windows-msvc"],
                      "steps": ["toolchain", "build", ...], "how": "<the command that produces a record>"}]}

The record is what the repository's own script appends (MARS: `ci/local_ci.py`): one JSON object
per run with commit, platform, result, clean, steps [{name, exit, log}]. The LAST record for
(commit, platform) is current. A push of a protected ref, and a release's component built from
that repository, needs a current "passed" record, clean, with every named step exit 0, for the
EXACT commit on every required platform. Readiness platforms are shown (`ci COMMIT`), not
required; "not run: no machine" is never a pass. The same owner override applies, recorded.

MENTIS'S OWN REVIEWS (demonstration E, E-7, 2026-12-05). With `"mentis_reviews": {"environment":
"<name>"}` in the acceptance section, the review verdicts Mentis records (`record_review_verdict`:
a `review-verdict` act with `verdict` pass|block|incomplete and the reviewed `commit`) in the Brain
that environment serves (`environments[<name>].brain`, opened READ-ONLY) count beside the verdicts
file, under the same rules (the last verdict for a head is current; a block is answered only by a
later pass of a head containing it in the same Work), and ONLY WHERE `reviewers` ASSIGNS "mentis"
(the assignable name of Mentis's reviews; the lane looked up is `mentis:<the enclosing Work>`, so
"*" or a `mentis:<Work>` key). Never wider than the file's own assignment (rev2 run 61):
  - a head the verdicts file attributes to a lane (any verdict on it names the lane) whose
    assignment does not include "mentis" is decided by that lane's reviewers alone: a Mentis pass or
    incomplete of it does not count (a Mentis block still withdraws, it only refuses);
  - a CHANGES NEEDED is never superseded by a Mentis verdict of another lane: an assigned reviewer's
    rejection in the file is answered by that reviewer's later verdict or by the correction reviewed
    as such, a Mentis block by a later verdict in the same Work;
  - the commit is bound to the reviewed Work: a pass counts only when the checkout the review request
    declares (`repository.path`, a checkout of this repository) holds the commit in its history
    (full id or short). A block or incomplete with a full id counts without that (it only refuses).
"mentis" (or "mentis:<anything>") is never a verdicts-file reviewer: `record` refuses it and a
hand-written line does not count; Mentis's reviews count only as Brain acts (rev2 run 62 H2).
A re-install of the hook never drops, narrows or widens an installed lane's assignment, nor
removes a reviewer from "*", without the owner's recorded words (`install-hook --owner-words`;
rev2 run 62 H1): the owner's per-lane lines live in the tracked environments.json.
Only a verdict by the assigned Reviewer of
that Work counts: it was recorded in a run carrying a review request that declares the Work it
reviews (`repository.review_of`), by the participant that request was asked of, and neither that
participant nor the verdict's runtime is the Work's author (the reviewed Work's and its enclosing
Work's assignees, claimants and runs; the runtimes the reviewed Work ran on). pass = ACCEPT,
block = CHANGES NEEDED, incomplete = no acceptance (withdraws an earlier pass of that head). The
lane of such a verdict is `mentis:<the enclosing Work>`, its reviewer `mentis:<participant>`. A
configured Brain that cannot be read refuses everything, as a damaged verdicts file does: a block
recorded there could not be seen. The verdicts file keeps working beside it (transition).

Standard library only.
"""

from __future__ import annotations

import argparse
import datetime
import json
import os
import pathlib
import shutil
import sqlite3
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
        mr = doc.get("mentis_reviews")
        if mr is not None and not (isinstance(mr, dict) and mr.get("brain")):
            raise NotCovered(f"{source}: mentis_reviews names no Brain (resolve_section fills it from the "
                             f"environment it names)")
        self.brain = pathlib.Path(mr["brain"]) if mr else None
        self.doc = doc

    def assigned(self, lane: str) -> list:
        return self.reviewers.get(lane) or self.reviewers.get("*") or []


def resolve_section(doc: dict) -> "dict | None":
    """The acceptance section of a whole environments document, with `mentis_reviews.brain` filled
    in from the environment it names (`environments[<name>].brain`): what Settings, the installed
    hook's settings.json and the release tool read. None when there is no section."""
    sec = doc.get("acceptance")
    if not isinstance(sec, dict):
        return sec
    mr = sec.get("mentis_reviews")
    if isinstance(mr, dict) and mr.get("environment") and not mr.get("brain"):
        env = (doc.get("environments") or {}).get(mr["environment"]) or {}
        if env.get("brain"):
            sec = {**sec, "mentis_reviews": {**mr, "brain": env["brain"]}}
    return sec


def settings_from_config(path) -> "Settings | None":
    """The acceptance section of an environments file, or None when it has none."""
    doc = json.loads(pathlib.Path(path).read_text("utf-8"))
    sec = resolve_section(doc)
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


def _resolve_many(repo, names) -> dict:
    """{name: full commit id} for the names that resolve to a commit in `repo` (one git call)."""
    names = list(dict.fromkeys(n for n in names if n))
    if not names:
        return {}
    env = {k: v for k, v in os.environ.items() if k not in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE")}
    r = subprocess.run(["git", "-C", str(repo), "cat-file", "--batch-check=%(objectname) %(objecttype)"],
                       input="".join(f"{n}^{{commit}}\n" for n in names), capture_output=True, text=True,
                       timeout=120, env=env)
    out = {}
    lines = r.stdout.splitlines() if r.returncode == 0 else []
    for n, line in zip(names, lines):
        parts = line.split()
        if len(parts) == 2 and parts[1] == "commit" and len(parts[0]) == 40:
            out[n] = parts[0]
    return out


def _history(repo, revs) -> set:
    """Every commit reachable from `revs` in `repo` (one git call); empty when none resolve."""
    revs = [r for r in revs if r]
    if not revs:
        return set()
    r = _git(repo, "rev-list", *revs, timeout=300)
    return set(r.stdout.split()) if r.returncode == 0 else set()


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
        v.pop(BRAIN_MARK, None)          # only read_brain_verdicts makes a Brain verdict
        v["_n"] = n
        out.append(v)
    return out


#: Marks a verdict read from the Brain (never kept in, nor taken from, the verdicts file).
BRAIN_MARK = "_mentis"
#: A Brain review verdict's word -> the gate's. `incomplete` accepts nothing and rejects nothing.
BRAIN_WORDS = {"pass": "ACCEPT", "block": "CHANGES NEEDED", "incomplete": "INCOMPLETE"}


def _brain(path: pathlib.Path) -> sqlite3.Connection:
    db = path / "corpus.db" if path.is_dir() else path
    if not db.is_file():
        raise NotCovered(f"the Brain whose reviews count ({path}) has no database: its verdicts cannot be read")
    try:
        con = sqlite3.connect(f"{db.resolve().as_uri()}?mode=ro", uri=True, timeout=30)
        con.execute("PRAGMA query_only = 1")
    except sqlite3.Error as exc:
        raise NotCovered(f"the Brain whose reviews count ({db}) cannot be opened read-only: {exc}")
    return con


def _jd(text) -> dict:
    try:
        d = json.loads(text or "{}")
    except ValueError:
        return {}
    return d if isinstance(d, dict) else {}


def _jl(text) -> list:
    try:
        d = json.loads(text or "[]")
    except ValueError:
        return []
    return [x for x in d if isinstance(x, str)] if isinstance(d, list) else []


def read_brain_verdicts(s: Settings) -> list:
    """The review verdicts the configured Brain holds that the gate counts, each as a verdict
    record (head = the commit as written, maybe short; resolved per repository by
    `verdicts_for`). [] when no Brain is configured. Unreadable refuses (NotCovered)."""
    if s.brain is None:
        return []
    con = _brain(s.brain)
    try:
        return _brain_verdicts(con)
    except sqlite3.Error as exc:
        raise NotCovered(f"the Brain whose reviews count ({s.brain}) could not be read: {exc}")
    finally:
        con.close()


def _brain_verdicts(con: sqlite3.Connection) -> list:
    act = {}

    def one(i):
        if i not in act:
            act[i] = con.execute("SELECT id, act, actor, execution, runtime, caused_by, about, detail "
                                 "FROM operational WHERE id = ?", (i,)).fetchone() if i else None
        return act[i]

    def expectation(i):
        r = one(i)
        return r if r and r[1] == "expectation-recorded" else None

    def enclosing(r):
        seen, cur = set(), r[5]
        while cur and cur not in seen and len(seen) < 64:
            seen.add(cur)
            up = one(cur)
            if up is None:
                return None
            if up[1] == "expectation-recorded":
                return up
            cur = up[5]
        return None

    def authors(work):
        """(participants, executions, runtimes) of a Work's authorship: its assignees, the runs
        that carried it (and their runtimes), and whoever claimed or met it."""
        people, runs, runtimes = set(_jl(work[6])), set(), set()
        named = (_jd(work[7]).get("constraints") or {}).get("runtime")
        if isinstance(named, str) and named:
            runtimes.add(named)
        for a, actor, execution, runtime in con.execute(
                "SELECT act, actor, execution, runtime FROM operational WHERE caused_by = ?", (work[0],)):
            if a in ("execution-started", "outcome-claimed", "expectation-met"):
                people.add(actor)
                if execution:
                    runs.add(execution)
                if runtime and a == "execution-started":
                    runtimes.add(runtime)
        return people, runs, runtimes

    out = []
    for seq, vid, at, actor, execution, runtime, caused_by, about, detail in con.execute(
            "SELECT seq, id, at, actor, execution, runtime, caused_by, about, detail FROM operational "
            "WHERE act = 'review-verdict' ORDER BY seq"):
        d = _jd(detail)
        word = BRAIN_WORDS.get(str(d.get("verdict") or "").lower())
        commit = str(d.get("commit") or "").strip().lower()
        if not word or not (7 <= len(commit) <= 40) or any(c not in "0123456789abcdef" for c in commit):
            continue                     # says nothing about a commit
        request = expectation((_jl(about) or [None])[0]) or expectation(caused_by)
        if request is None or request[0] != caused_by:
            continue                     # not recorded in a run carrying its review request
        reviewed = str(((_jd(request[7]).get("repository") or {}).get("review_of")) or "")
        work = expectation(reviewed)
        if work is None:
            continue                     # not a declared review of a Work
        if actor not in _jl(request[6]):
            continue                     # not the participant the review was asked of
        outer = enclosing(request) or work
        people, runs, runtimes = authors(work)
        if outer[0] != work[0]:
            p2, r2, _ = authors(outer)
            people |= p2
            runs |= r2
        rt = runtime or d.get("runtime")
        if actor in people or (execution and execution in runs) or (rt and rt in runtimes):
            continue                     # the author reviewing itself (participant, run or runtime)
        out.append({"time": datetime.datetime.fromtimestamp(float(at)).astimezone().isoformat(timespec="seconds"),
                    "at": float(at), "head": commit, "lane": f"mentis:{outer[0]}",
                    "reviewer": f"mentis:{actor}", "verdict": word, "supersedes": None,
                    "evidence": f"review-verdict {vid} (Work {work[0]}, review request {request[0]}, run "
                                f"{execution}, runtime {rt})", "note": str(d.get("summary") or "")[:200],
                    BRAIN_MARK: vid,
                    "_checkout": str(((_jd(request[7]).get("repository") or {}).get("path")) or "")})
    return out


def _same_repository(s: Settings, path: str, repo, seen: dict) -> bool:
    """Whether `path` (a review request's declared checkout) is a checkout of the same repository
    as `repo`: it holds the configured baseline commit `repo` holds. A Brain holds reviews of many
    repositories; a SHORT commit is taken as this repository's only when its review says so."""
    if not path:
        return False
    if path not in seen:
        bases = [b for b in s.baseline if _resolve(repo, b)]
        seen[path] = bool(bases) and pathlib.Path(path).is_dir() and all(_resolve(path, b) for b in bases)
    return seen[path]


def _when(v: dict) -> float:
    if isinstance(v.get("at"), (int, float)):
        return float(v["at"])
    try:
        return datetime.datetime.fromisoformat(str(v.get("time"))).timestamp()
    except ValueError:
        raise NotCovered(f"verdict line {v.get('_n')} has no readable time, so it cannot be ordered "
                         f"against Mentis's own reviews: the record cannot be read")


def verdicts_for(s: Settings, repo) -> list:
    """Every verdict that may count for `repo`, oldest first: the verdicts file's and (configured)
    the Brain's whose commit is a commit of `repo`, resolved to its full id. `_n` is the order."""
    out = read_verdicts(s)
    brain = read_brain_verdicts(s)
    if not brain:
        return out
    seen: dict = {}
    held: dict = {}                      # checkout -> its HEAD's history
    full_ids = _resolve_many(repo, [v["head"] for v in brain])
    # the line as it stood when the gate was installed is accepted by definition: Mentis's reviews
    # of commits already in it (its history before the gate counted them) decide nothing now
    line = _history(repo, [b for b in s.baseline if _resolve(repo, b)])
    for v in brain:
        checkout = v.pop("_checkout", "")
        full = full_ids.get(v["head"])
        if not full or full in line:
            continue
        # bound to the reviewed Work: the review's declared checkout (this repository's) holds the
        # commit in its history. Required for a pass, and for any short id (another repository's
        # prefix could land here); a full-id block/incomplete only refuses, so it counts unbound.
        bound = False
        if _same_repository(s, checkout, repo, seen):
            if checkout not in held:
                held[checkout] = _history(checkout, ["HEAD"])
            bound = full in held[checkout]
        if not bound and (v["verdict"] == "ACCEPT" or len(v["head"]) < 40):
            continue
        out.append({**v, "head": full})
    keyed = sorted(((_when(v), i, v) for i, v in enumerate(out)), key=lambda t: (t[0], t[1]))
    merged = []
    for n, (_t, _i, v) in enumerate(keyed, 1):
        merged.append({**v, "_n": n})
    return merged


#: The name `reviewers` assigns to let Mentis's own (Brain) review verdicts count for a lane.
MENTIS_REVIEWER = "mentis"


def is_mentis_name(reviewer) -> bool:
    """"mentis" or "mentis:<anything>" (any case/spacing): Mentis's reviews, which count only as the
    Brain's review-verdict acts, never as a verdicts-file line (rev2 run 62 H2)."""
    r = str(reviewer or "").strip().lower()
    return r == MENTIS_REVIEWER or r.startswith(MENTIS_REVIEWER + ":")


def current(s: Settings, verdicts: list) -> dict:
    """{head: its current verdict}: the last one written by a reviewer assigned to that lane.
    Verdicts by anyone else (or by the lane itself) do not count either way. A Brain verdict counts
    only where the lane's assignment names "mentis", never decides a head the file attributes to a
    lane not assigned to mentis (except to refuse), and never supersedes another lane's CHANGES
    NEEDED (module docstring, rev2 run 61)."""
    return counting(s, verdicts)[0]


def counting(s: Settings, verdicts: list) -> tuple:
    """(current, counted): `current` as above, and every verdict that counted when it was recorded
    (became its head's current verdict), oldest first."""
    claimed: dict = {}                   # head -> lanes the verdicts file names for it
    counted = []
    for v in verdicts:
        if not v.get(BRAIN_MARK):
            claimed.setdefault(v["head"], set()).add(str(v.get("lane", "")))
    cur = {}
    for v in verdicts:
        rev, lane, head = str(v.get("reviewer", "")), str(v.get("lane", "")), v["head"]
        if not v.get(BRAIN_MARK):
            if rev and rev != lane and not is_mentis_name(rev) and rev in s.assigned(lane):
                cur[head] = v
                counted.append(v)
            continue
        if MENTIS_REVIEWER not in s.assigned(lane):
            continue                     # the owner's assignment does not let Mentis review here
        refuses = v["verdict"] == "CHANGES NEEDED"
        if not refuses and any(MENTIS_REVIEWER not in s.assigned(x) for x in claimed.get(head, ())):
            continue                     # another lane's head, assigned to its named reviewers
        prior = cur.get(head)
        if prior is not None and prior["verdict"] == "CHANGES NEEDED" and str(prior.get("lane", "")) != lane:
            continue                     # a rejection answered only by its own lane (a block of
                                         # another lane does not replace it: its pass would answer it)
        cur[head] = v
        counted.append(v)
    return cur, counted


def record(s: Settings, repo, head: str, lane: str, reviewer: str, verdict: str, evidence: str,
           note: str = "", supersedes: "str | None" = None) -> dict:
    if verdict not in VERDICTS:
        raise NotCovered(f"verdict is ACCEPT or CHANGES NEEDED, not {verdict!r}")
    if not lane.strip() or not reviewer.strip():
        raise NotCovered("a verdict names the lane reviewed and the reviewer")
    if reviewer == lane:
        raise NotCovered("a lane does not review itself")
    if is_mentis_name(reviewer):
        raise NotCovered(f"{reviewer!r} is not a file reviewer: Mentis's reviews count only as the Brain's "
                         f"review-verdict acts of the reviewed Work's assigned Reviewer")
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
        verdicts = verdicts_for(s, repo)
    except NotCovered as exc:
        return [str(exc)]
    cur, counted = counting(s, verdicts)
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
    history = _history(repo, [tip])
    # the answering ACCEPTs: any ACCEPT that counted, of a head whose current verdict is ACCEPT
    # (a later verdict of another assigned reviewer of that same head does not erase the answer)
    answers = [a for a in counted if a["verdict"] == "ACCEPT" and a["head"] in history
               and cur.get(a["head"], {}).get("verdict") == "ACCEPT"]
    for v in cur.values():
        if v["verdict"] != "CHANGES NEEDED" or v["head"] not in history:
            continue
        # the answer is the CORRECTION reviewed as such: the same lane's later accepted head, or
        # one whose verdict names the rejected head; another lane that merely branched later
        # does not launder a rejection it was never reviewed against
        answered = [a for a in answers if a["_n"] > v["_n"]
                    and (a.get("lane") == v.get("lane") or v["head"][:12] in str(a.get("supersedes") or ""))
                    and _ancestor(repo, v["head"], a["head"])]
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


# -- local CI records (owner, 2026-12-04: no hosted CI; coverage preserved, never waived) ---

def ci_rules(s: Settings, repo) -> list:
    """The `ci` entries that apply to `repo` (an entry names a commit only that repository has)."""
    sec = s.doc.get("ci") or {}
    return [r for r in (sec.get("repos") or []) if r.get("has") and _resolve(repo, r["has"])]


def read_ci_records(s: Settings) -> list:
    path = pathlib.Path((s.doc.get("ci") or {}).get("records") or s.verdicts.with_name("ci-records.jsonl"))
    if not path.exists():
        return []
    out = []
    for n, line in enumerate(path.read_text("utf-8").splitlines(), 1):
        if not line.strip():
            continue
        try:
            r = json.loads(line)
        except ValueError:
            raise NotCovered(f"{path} line {n} is not JSON: the CI record cannot be read")
        if not isinstance(r, dict) or len(str(r.get("commit", ""))) != 40:
            raise NotCovered(f"{path} line {n} is not a CI result (commit): the CI record cannot be read")
        if r.get("platform"):            # a run that failed before it knew its platform counts for none
            out.append(r)
    return out


def ci_status(s: Settings, repo, commit: str) -> dict:
    """{platform: its last CI record for exactly `commit`} (any platform recorded)."""
    full = _resolve(repo, commit) or commit
    last = {}
    for r in read_ci_records(s):
        if r["commit"] == full:
            last[r["platform"]] = r
    return last


def accepted_scripts(s: Settings, repo, path: str) -> dict:
    """{sha256 of `path` as it is at a head with a current ACCEPT in this repository: that head}.
    The CI script that judges a commit must be one a reviewer accepted, never the candidate's own
    (rev2 r33 F2): a commit that edits the script to skip a step gets no passing record from it."""
    import hashlib
    out = {}
    for head, v in current(s, verdicts_for(s, repo)).items():
        if v["verdict"] != "ACCEPT" or not _resolve(repo, head):
            continue
        r = subprocess.run(["git", "-C", str(repo), "show", f"{head}:{path}"], capture_output=True)
        if r.returncode == 0:
            # LF line endings, as the runner hashes it (a Windows checkout may have CRLF)
            out.setdefault(hashlib.sha256(r.stdout.replace(b"\r\n", b"\n")).hexdigest(), head)
    return out


def ci_blockers(s: Settings, repo, commit: str) -> list:
    """Why `commit` lacks a passing local CI result on a required platform, in words; [] when it
    has one (or no CI is configured for this repository). The LAST record for (commit, platform)
    is the current one: a later failure withdraws an earlier pass. A pass is: result "passed", a
    clean tree, and every step the configuration names present with exit 0. "not run" never
    passes."""
    rules = ci_rules(s, repo)
    if not rules:
        return []
    full = _resolve(repo, commit)
    if not full:
        return [f"{commit} is not a commit in {repo}"]
    try:
        last = ci_status(s, repo, full)
    except NotCovered as exc:
        return [str(exc)]
    out = []
    for rule in rules:
        name = rule.get("name") or "this repository"
        needed = list(rule.get("steps") or [])
        how = rule.get("how") or "run its local CI and append the record"
        for plat in rule.get("required") or []:
            r = last.get(plat)
            if r is None:
                out.append(f"{full[:12]} has no local CI result on required platform {plat} ({name}: {how})")
                continue
            steps = {st.get("name"): st for st in r.get("steps") or []}
            bad = [n for n in needed if n not in steps or steps[n].get("exit") != 0]
            if r.get("result") != "passed" or r.get("clean") is not True or bad:
                why = r.get("reason") or (f"steps not passed: {', '.join(bad)}" if bad else
                                          "tree not clean" if r.get("clean") is not True else "")
                out.append(f"{full[:12]}'s current local CI result on required platform {plat} is "
                           f"{r.get('result')!r} ({why}; {r.get('finished') or r.get('time')}, "
                           f"{r.get('run_dir') or '-'})")
                continue
            if rule.get("script"):
                try:
                    judges = accepted_scripts(s, repo, rule["script"])
                except NotCovered as exc:
                    out.append(str(exc))
                    continue
                if r.get("script_sha256") not in judges:
                    out.append(f"{full[:12]}'s local CI pass on {plat} was produced by a {rule['script']} "
                               f"(sha256 {str(r.get('script_sha256'))[:12]}) that is not the script of any head "
                               f"with a current reviewer ACCEPT: the commit under test never supplies its own "
                               f"judge; run the installed, accepted runner")
    return out


# -- the hook -----------------------------------------------------------------------------

HOOK = """#!/bin/sh
# {mark}: installed by tools/env/acceptance.py install-hook ({time}). Refuses a push to a
# protected ref unless the pushed commit is covered by current reviewer ACCEPTs. Do not edit;
# reinstall instead. Owner override only: MENTIS_ACCEPTANCE_OVERRIDE="<the owner's words>".
exec "{python}" "{script}" --settings "{settings}" pre-push "$@"
"""


def _assignments(doc) -> dict:
    rv = (doc or {}).get("reviewers") or {}
    return {"*": list(rv)} if isinstance(rv, list) else {k: list(v or []) for k, v in rv.items()}


def reviewer_assignment_changes(installed: dict, new: dict) -> list:
    """How `new` would change the reviewer assignments of the `installed` settings, as reasons; [] when
    it keeps them. Every installed lane keeps exactly its reviewers (the owner's per-lane assignment
    is neither dropped, narrowed nor widened); "*" keeps every installed reviewer and may gain one
    (a reviewed config line). New lanes may be added (rev2 run 62 H1)."""
    old, cur = _assignments(installed), _assignments(new)
    out = []
    for lane, names in sorted(old.items()):
        if lane not in cur:
            out.append(f"lane {lane!r} ({names}) is not in the new settings: its reviewers would become "
                       f"{cur.get('*', [])}")
        elif lane == "*":
            lost = [n for n in names if n not in cur[lane]]
            if lost:
                out.append(f"the default reviewers lose {lost} ({names} -> {cur[lane]})")
        elif sorted(cur[lane]) != sorted(names):
            out.append(f"lane {lane!r} changes {names} -> {cur[lane]}")
    return out


def install_hook(s: Settings, repo, python: str, owner_words: "str | None" = None) -> pathlib.Path:
    """Install (or re-install) the gate's pre-push hook with `s` as its settings. A re-install never
    changes an installed reviewer assignment (`reviewer_assignment_changes`) unless `owner_words`
    carry the owner's own words, which are recorded first."""
    common = _git(repo, "rev-parse", "--path-format=absolute", "--git-common-dir").stdout.strip()
    if not common:
        raise NotCovered(f"{repo} is not a git repository")
    hooks_path = _git(repo, "config", "core.hooksPath").stdout.strip()
    if hooks_path:
        raise NotCovered(f"{repo} sets core.hooksPath={hooks_path}: the hook would not run from the common hooks folder")
    hooks = pathlib.Path(common) / "hooks"
    home = hooks / HOOK_MARK
    if (home / "settings.json").exists():
        try:
            installed = json.loads((home / "settings.json").read_text("utf-8"))
        except ValueError:
            installed = None
        if installed is None or not isinstance(installed, dict):
            changes = [f"{home / 'settings.json'} cannot be read, so its reviewer assignment cannot be kept"]
        else:
            changes = reviewer_assignment_changes(installed, s.doc)
        if changes and not (owner_words or "").strip():
            raise NotCovered("re-installing would change the installed reviewer assignment (the owner's): "
                             + "; ".join(changes) + f". Carry it in {s.source}, or pass the owner's words")
        if changes:
            record_override(s, "install-hook reviewers", str(repo), owner_words, "; ".join(changes))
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
        why += ci_blockers(s, repo, lsha)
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
          + " (tools/env/acceptance.py record), and a repository with local CI configured needs a passing"
          + " required-platform CI result for the pushed commit (tools/env/acceptance.py ci COMMIT)."
          + " Owner override only: MENTIS_ACCEPTANCE_OVERRIDE.", file=sys.stderr)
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
    c.add_argument("--ci", action="store_true", help="also require the local CI result (what a protected push requires)")
    ci = sub.add_parser("ci", help="the local CI results recorded for COMMIT, and whether they satisfy the gate")
    ci.add_argument("commit")
    v = sub.add_parser("verdicts")
    v.add_argument("--head")
    i = sub.add_parser("install-hook")
    i.add_argument("--python", default=sys.executable)
    i.add_argument("--owner-words", help="the owner's own words, recorded, for a change to the installed reviewer assignment")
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
            why = uncovered(s, repo, a.commit, a.exclude) + (ci_blockers(s, repo, a.commit) if a.ci else [])
            for w in why:
                print(w)
            print(("NOT COVERED: " if why else "covered: ") + a.commit)
            return 2 if why else 0
        if a.cmd == "ci":
            for plat, r in sorted(ci_status(s, repo, a.commit).items()):
                print(f"{plat:<28} {r.get('result'):<8} {r.get('gate', '?'):<10} {r.get('finished') or r.get('time')} "
                      f"{r.get('reason') or r.get('run_dir') or ''}")
            why = ci_blockers(s, repo, a.commit)
            for w in why:
                print(w)
            print(("CI NOT SATISFIED: " if why else "CI satisfied: ") + a.commit
                  + ("" if ci_rules(s, repo) else " (no local CI configured for this repository)"))
            return 2 if why else 0
        if a.cmd == "verdicts":
            for head, v in current(s, verdicts_for(s, repo)).items():
                if not a.head or head.startswith(a.head):
                    print(f"{head[:12]} {v['verdict']:<15} {v.get('lane')} by {v.get('reviewer')} {v.get('time')}")
            return 0
        if a.cmd == "install-hook":
            print(f"installed {install_hook(s, repo, a.python, a.owner_words)}")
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

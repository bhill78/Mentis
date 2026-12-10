"""Acceptance is a mechanical precondition of integration and deployment (owner, 2026-12-04).

    python tools/env/acceptance.py record --head SHA --lane LANE --reviewer REV --verdict ACCEPT|"CHANGES NEEDED" \
        --evidence PATH [--note TEXT] [--supersedes SHA] [--scope SLICE] [--needs-slice SLICE]...
                                                                a reviewer's verdict, appended to the record
    python tools/env/acceptance.py request-slice --head SHA --lane LANE --scope SLICE [--by WHO] [--note TEXT]
                                                                declare a required slice review for SHA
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
note, and optional `scope` (a slice name) or `needs_slices` (slices required alongside a lane
verdict). Slice requests (`request-slice`) append `verdict: "REQUESTED"` with `lane` and `scope`.
The LAST verdict for a head (lane verdict, no scope) is its current lane verdict: a later CHANGES
NEEDED withdraws an earlier ACCEPT. Slice verdicts (`--scope`/`--slice`, or `<lane>-slice` as a
shorthand for scope `"slice"` on `<lane>`) are tracked separately per `(head, lane, scope)`: a slice
verdict NEVER supersedes the lane reviewer's verdict, a lane verdict NEVER supersedes a slice
verdict, and two different slice scopes never supersede each other. A STATUS line alone does not
count. Only a reviewer assigned to the lane (`reviewers`, "*" for every lane) counts, and never a
lane reviewing itself.

WHAT "COVERED" MEANS for a commit C, with the commits already accepted excluded (the remote's
old head on a push; the configured `baseline` always — the line as it stood when this gate was
installed, one commit per repository: Mentis and MARS are both gated, a repository with no
baseline commit is refused). A head counts as accepted ONLY when its current lane verdict is ACCEPT
AND every requested or recorded slice verdict on that head is ACCEPT (a slice ACCEPT alone never
covers a head):
  1. every commit in C's history that is not excluded is an ancestor-or-equal of a head that is
     currently accepted (lane ACCEPT + all its requested/recorded slices ACCEPT; an accepted lane
     head covers its branch; a batch head accepted as a whole covers the batch), OR is a clean
     merge: two parents, and re-merging them gives exactly its tree with no conflict (the
     integration's own `git merge --no-ff`). A resolved conflict, an amended merge or a fix commit
     made during integration is NOT clean: it needs a verdict on it or on a head containing it.
  2. no commit anywhere in C's history (excluded or not) has a current lane CHANGES NEEDED, a
     current slice CHANGES NEEDED, or an unanswered requested slice, unless answered by a LATER
     accepted head containing it in C's history (lane ACCEPT for a lane rejection; slice ACCEPT of
     the SAME scope for a slice rejection or requested slice — same lane, or naming the head in
     --supersedes by a reviewer assigned to the slice's lane).
Unknown or unreadable means refused.

WHAT AN ACCEPT COVERS (maintenance 2026-12-06: acceptance is bound to the changes reviewed, so
unrelated, unaccepted or rejected work cannot inherit it through integration). A verdicts-file
ACCEPT recorded with `--base B` covers `B..head` only (and answers a rejection only inside that
range); `record` refuses an ACCEPT of a merge commit unless it says what the review covered:
`--base <the commit below everything it covered>`, or `--whole-history` when the review covered
everything below it not already accepted. Other ACCEPTs, a Mentis review pass included, cover
their head's history (a Work reviewed once as a whole, its delegated parts merged in). A commit
an owner's override WAIVED is the exception: the override record lists every commit it let
through (`waived`), and such a commit is covered only by evidence that states it: a verdict on
it, a `--base` range or `--whole-history` that holds it, or a Mentis pass of the very candidate
that was overridden (or a commit below it) whose first-parent line holds it (the Work reviewed,
then let through before its review could be read). A review of anything built on top of an
overridden candidate, such as a later Work branched from the line it reached, never does.

WHERE IT IS ENFORCED. The pre-push hook (installed into the repository's common hooks folder,
so every worktree of that repository has it) refuses a push to a protected ref unless the
pushed commit is covered AT THE MOMENT OF THE PUSH; it runs an installed copy of this file, not
the candidate's. `mentis_env.py deploy` (test) and `promote`/`production` refuse a release
whose commit is not covered. The integration scripts check before they merge and again before
they push. The only exception is the owner's override: `MENTIS_ACCEPTANCE_OVERRIDE="<the
owner's words>"` for a push, `--acceptance-override "<the owner's words>"` for the release
tool, each appended to the overrides record before anything happens; when it cannot be
recorded, nothing happens. An override waives exactly what the owner names: the words must name,
by an id of at least 7 characters, the commit they override (or the release, whose id carries
it) and EVERY commit the refusal names, rejected or merely unaccepted, in any repository; the
refusal lists the ids to name. Otherwise the override is neither recorded nor applied
(maintenance 2026-12-06: an override for one candidate also waived a commit reported as rejected
that the words never named). The record lists every commit it waived (`waived`; see WHAT AN
ACCEPT COVERS). A refusal that names no commit (a Brain or record that cannot be read) is waived
by naming the candidate, and waives nothing by id. `git push --no-verify` skips any client hook: the release
tool's own check still refuses to deploy what the hook would have refused. A hook records the
installed gate and environments file it was copied from (`installed_from`); when that gate's
code or resolved settings have changed since, or a hook does not say (installed before
2026-12-06), it refuses every protected push, override or not, until re-installed
(`install-hook`), and `hook-status` / `integrate-test` say it is not in force.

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
    A review placed on another node (demoE E2-3: its declared checkout is not on this machine, or it
    declares none) is bound by the reviewed commit itself: a pass naming the FULL commit id of a
    commit of this repository counts; a short id still needs a checkout here. A declared checkout
    that IS on this machine keeps the binding above.
  - a refusal names every Mentis review verdict of an uncovered commit that was not counted, and why
    (demoE E2-4); a `review_of` naming the `work-delegated` act is read as the Work it handed out.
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
SEVERAL BRAINS (maintenance 2026-12-06): `"mentis_reviews": {"environments": ["test",
"day-to-day"]}` reads each named environment's Brain, read-only, so Work coordinated in
DAY-TO-DAY deploys to TEST on the review recorded where it was coordinated, with no second review
or Work record. Nothing is copied between Brains: each verdict's request, Work, reviewer and
author are looked up only in the Brain that holds it, and the evidence names that Brain. The lane
is the Work's id, so a Brain and its copy (TEST's began as one) share a Work's lane, and an act
both hold counts once. A named environment without a Brain refuses. THE AUTHOR'S RUNTIME: a
verdict on a runtime the reviewed Work ran on counts only when the dispatcher's own
execution-started act for that review run records it was asked to avoid that runtime, selected it
anyway with the caller naming neither a runtime nor a model, and disclosed that the review is
not independent by runtime because nothing else could take it (the
Workflow's exception: review runs on another runtime when a capable one exists). The participant
and run rules are unchanged.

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
SLICE_REQUEST = "REQUESTED"
SLICE_SUFFIX = "-slice"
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
        #: the environment roles whose deploys need FULL acceptance (every new commit under a current
        #: ACCEPT) and the local CI results; absent: every role, as before. A recorded rejection
        #: refuses in every role whatever this says (owner, 2026-12-04: a rejected candidate is
        #: never deployed). Which roles is governance's to say (owner brief 2026-12-10: review and
        #: full regression are not prerequisites for TEST, Workflow ent-55a49d75d857).
        #: An explicit [] means no role (review B2); only an ABSENT key keeps the earlier behaviour.
        #: (`protected_refs` keeps its older fallback: an empty list there still protects the
        #: defaults, so a blank setting never drops push protection silently.)
        self.required_for = (["test", "production"] if doc.get("required_for") is None
                             else list(doc["required_for"]))
        mr = doc.get("mentis_reviews")
        if mr is not None and not (isinstance(mr, dict) and (mr.get("brain") or mr.get("brains"))):
            raise NotCovered(f"{source}: mentis_reviews names no Brain (resolve_section fills it from the "
                             f"environment it names)")
        #: [(environment, Brain folder)]: every Brain whose reviews count (maintenance 2026-12-06:
        #: Work coordinated in DAY-TO-DAY is reviewed in DAY-TO-DAY's Brain, so the gate reads each
        #: named environment's Brain, read-only; a verdict is judged only against its own Brain)
        self.brains = []
        if mr:
            listed = mr.get("brains") or [{"environment": mr.get("environment") or "", "brain": mr["brain"]}]
            for b in listed:
                if not (isinstance(b, dict) and b.get("brain")):
                    raise NotCovered(f"{source}: mentis_reviews.brains has an entry naming no Brain: {b!r}")
                self.brains.append((str(b.get("environment") or ""), pathlib.Path(b["brain"])))
        self.brain = self.brains[0][1] if self.brains else None
        self.doc = doc

    def assigned(self, lane: str) -> list:
        return self.reviewers.get(lane) or self.reviewers.get("*") or []

    def requires(self, role: str) -> bool:
        """Whether a deploy to an environment of `role` needs full acceptance and local CI."""
        return role in self.required_for


def resolve_section(doc: dict) -> "dict | None":
    """The acceptance section of a whole environments document, with `mentis_reviews.brain` filled
    in from the environment it names (`environments[<name>].brain`): what Settings, the installed
    hook's settings.json and the release tool read. None when there is no section."""
    sec = doc.get("acceptance")
    if not isinstance(sec, dict):
        return sec
    mr = sec.get("mentis_reviews")
    if isinstance(mr, dict) and mr.get("environments") and not mr.get("brains"):
        # several environments: each one's Brain. A named environment without a Brain fills in
        # none, so Settings refuses: a block recorded there could not be seen
        envs = doc.get("environments") or {}
        brains = [{"environment": n, "brain": (envs.get(n) or {}).get("brain")} for n in mr["environments"]]
        if all(b["brain"] for b in brains):
            sec = {**sec, "mentis_reviews": {**mr, "brains": brains}}
    elif isinstance(mr, dict) and mr.get("environment") and not mr.get("brain"):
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

def _lane_scope(lane, scope) -> tuple:
    """Normalize `(lane, scope)`. Non-empty `scope` is a slice verdict on `lane`; a lane ending in
    `-slice` (e.g. `nodejobs-slice`) normalizes to `(base, scope or 'slice')`, so it keeps the base
    lane's reviewer assignment and never acts as a whole-head lane verdict."""
    ln = str(lane or "").strip()
    sc = None if scope is None else str(scope).strip()
    if sc == "":
        sc = None
    if ln.endswith(SLICE_SUFFIX) and len(ln) > len(SLICE_SUFFIX):
        ln = ln[:-len(SLICE_SUFFIX)]
        if sc is None:
            sc = "slice"
    return ln, sc


def read_verdicts(s: Settings) -> list:
    """Every recorded verdict (and slice request), in the order written. An unreadable line refuses
    everything: a damaged record cannot say what is accepted."""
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
        if not isinstance(v, dict) or len(str(v.get("head", ""))) != 40:
            raise NotCovered(f"{s.verdicts} line {n} is not a verdict (head, verdict): the record cannot be read")
        if v.get("base") is not None and len(str(v["base"])) != 40:
            raise NotCovered(f"{s.verdicts} line {n} has a base that is not a full commit id: the record cannot be read")
        if "scope" in v and v["scope"] is not None and not isinstance(v["scope"], str):
            raise NotCovered(f"{s.verdicts} line {n} has a non-string scope: the record cannot be read")
        if "needs_slices" in v and v["needs_slices"] is not None:
            ns = v["needs_slices"]
            if not isinstance(ns, list) or not all(isinstance(x, str) and x.strip() for x in ns):
                raise NotCovered(f"{s.verdicts} line {n} has an invalid needs_slices list: the record cannot be read")
        verdict = v.get("verdict")
        if verdict == SLICE_REQUEST:
            ln, sc = _lane_scope(v.get("lane"), v.get("scope"))
            if not ln or not sc:
                raise NotCovered(f"{s.verdicts} line {n} is a slice request without lane and scope: the record cannot be read")
        elif verdict not in VERDICTS:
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


def read_brain_verdicts(s: Settings, skipped: "list | None" = None) -> list:
    """The review verdicts the configured Brain holds that the gate counts, each as a verdict
    record (head = the commit as written, maybe short; resolved per repository by
    `verdicts_for`). [] when no Brain is configured. Unreadable refuses (NotCovered).
    `skipped` (given) receives each review verdict naming a commit that is NOT counted, and why."""
    out, seen = [], set()
    for env, path in s.brains:
        con = _brain(path)
        try:
            for v in _brain_verdicts(con, skipped, env):
                # TEST's Brain began as a copy of DAY-TO-DAY's: an act both hold is one verdict
                # (the lane is the Work's id, shared by a Brain and its copy)
                if v[BRAIN_MARK] not in seen:
                    seen.add(v[BRAIN_MARK])
                    out.append(v)
        except sqlite3.Error as exc:
            raise NotCovered(f"the Brain whose reviews count ({path}) could not be read: {exc}")
        finally:
            con.close()
    return out


def _brain_verdicts(con: sqlite3.Connection, skipped: "list | None" = None, env: str = "") -> list:
    act = {}
    where = f" in {env}'s Brain" if env else ""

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

    def reviewed_work(i):
        """The Work a review request's `review_of` names: its request (expectation), or the
        `work-delegated` act that handed it out, read as the Work it delegated (demoE E2-4:
        `delegate` resolves it the same way). (work, None) or (None, why not)."""
        if not i:
            return None, "its review request declares no review_of (the Work it reviews)"
        w = expectation(i)
        if w is not None:
            return w, None
        r = one(i)
        if r is None:
            return None, f"its review request's review_of {i} is not in this Brain"
        if r[1] == "work-delegated":
            w = expectation((_jl(r[6]) or [None])[0])
            if w is not None:
                return w, None
            return None, f"its review request's review_of {i} is a work-delegated act that names no Work"
        return None, (f"its review request's review_of {i} is a {r[1]} act, not a Work's request "
                      f"(expectation) or the work-delegated act that handed one out")

    def unavoidable(request_id, execution, rt):
        """The id of the dispatcher's execution-started act for this review run when it records
        that the author's runtime `rt` was to be avoided and was selected anyway, the caller having
        named no runtime (`mars.chooser`: "independence by runtime was not achievable"); else None."""
        if not execution:
            return None
        for i, detail in con.execute("SELECT id, detail FROM operational WHERE act = 'execution-started' "
                                     "AND caused_by = ? AND execution = ?", (request_id, execution)):
            dd = _jd(detail)
            si = dd.get("selection_inputs") if isinstance(dd.get("selection_inputs"), dict) else {}
            # the caller named neither the runtime nor a model (a model only one runtime offers
            # narrows the choice before the dispatcher avoids anything), and the dispatcher said
            # this review is not independent by runtime (not some other disclosure)
            said = [str(x) for x in (si.get("disclosed") or []) if isinstance(x, str)]
            if (si.get("avoid") == rt and dd.get("selected_runtime") == rt
                    and dd.get("runtime_chosen_by_caller") is False and not dd.get("requested_runtime")
                    and dd.get("model_chosen_by_caller") is False and not dd.get("requested_model")
                    and any(f"runs on {rt}," in x and "not independent by runtime" in x for x in said)):
                return i
        return None

    def skip(vid, commit, word, actor, why):
        if skipped is not None:
            skipped.append({"id": vid, "head": commit, "verdict": word, "reviewer": f"mentis:{actor}",
                            "why": why + (f" ({env}'s Brain)" if env else "")})

    out = []
    for seq, vid, at, actor, execution, runtime, caused_by, about, detail in con.execute(
            "SELECT seq, id, at, actor, execution, runtime, caused_by, about, detail FROM operational "
            "WHERE act = 'review-verdict' ORDER BY seq"):
        d = _jd(detail)
        word = BRAIN_WORDS.get(str(d.get("verdict") or "").lower())
        commit = str(d.get("commit") or "").strip().lower()
        if not (7 <= len(commit) <= 40) or any(c not in "0123456789abcdef" for c in commit):
            continue                     # says nothing about a commit
        if not word:
            skip(vid, commit, str(d.get("verdict")), actor,
                 f"its verdict {d.get('verdict')!r} is not pass, block or incomplete")
            continue
        request = expectation((_jl(about) or [None])[0]) or expectation(caused_by)
        if request is None or request[0] != caused_by:
            skip(vid, commit, word, actor, "it was not recorded in a run carrying its review request "
                 f"(caused_by {caused_by})")
            continue                     # not recorded in a run carrying its review request
        reviewed = str(((_jd(request[7]).get("repository") or {}).get("review_of")) or "")
        work, why = reviewed_work(reviewed)
        if work is None:
            skip(vid, commit, word, actor, f"{why} (review request {request[0]})")
            continue                     # not a declared review of a Work
        if actor not in _jl(request[6]):
            skip(vid, commit, word, actor, f"{actor} is not the participant review request {request[0]} "
                 f"was asked of ({', '.join(_jl(request[6])) or 'nobody'})")
            continue                     # not the participant the review was asked of
        outer = enclosing(request) or work
        people, runs, runtimes = authors(work)
        if outer[0] != work[0]:
            p2, r2, _ = authors(outer)
            people |= p2
            runs |= r2
        rt = runtime or d.get("runtime")
        shared = None
        if rt and rt in runtimes and actor not in people and not (execution and execution in runs):
            # the Workflow's exception (review "runs on a runtime other than the work's author when
            # a capable one exists; when none does, that is said"): the DISPATCHER's own record of
            # this review run shows it was asked to avoid the author's runtime and nothing else
            # could take the review. A runtime the caller named, or one the reviewer merely says
            # it had to use, is not that record.
            shared = unavoidable(request[0], execution, rt)
        if actor in people or (execution and execution in runs) or (rt and rt in runtimes and not shared):
            which = ("participant " + actor if actor in people else
                     "run " + str(execution) if execution and execution in runs else "runtime " + str(rt))
            skip(vid, commit, word, actor, f"the reviewer is the author of Work {work[0]} ({which})")
            continue                     # the author reviewing itself (participant, run or runtime)
        out.append({"time": datetime.datetime.fromtimestamp(float(at)).astimezone().isoformat(timespec="seconds"),
                    "at": float(at), "head": commit, "lane": f"mentis:{outer[0]}",
                    "reviewer": f"mentis:{actor}", "verdict": word, "supersedes": None,
                    "evidence": f"review-verdict {vid}{where} (Work {work[0]}, review request {request[0]}, run "
                                f"{execution}, runtime {rt}"
                                + (f"; the author's runtime: no other could take the review, by the "
                                   f"dispatcher's record {shared}" if shared else "") + ")",
                    "note": str(d.get("summary") or "")[:200],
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


def verdicts_for(s: Settings, repo, skipped: "list | None" = None) -> list:
    """Every verdict that may count for `repo`, oldest first: the verdicts file's and (configured)
    the Brain's whose commit is a commit of `repo`, resolved to its full id. `_n` is the order.
    `skipped` (given) receives each Mentis review verdict that is not counted, and why (E2-4)."""
    out = read_verdicts(s)
    brain = read_brain_verdicts(s, skipped)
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
        # demoE E2-3: a review placed on another node (its checkout is not on this machine, or it
        # declares none) is bound by the reviewed commit itself: its FULL id, a commit of this
        # repository. A checkout that IS here keeps the binding above; a short id still needs it.
        bound = False
        here = bool(checkout) and pathlib.Path(checkout).is_dir()
        if _same_repository(s, checkout, repo, seen):
            if checkout not in held:
                held[checkout] = _history(checkout, ["HEAD"])
            bound = full in held[checkout]
        elif not here and len(v["head"]) == 40:
            bound = True
            v = {**v, "evidence": f"{v['evidence']}; bound by its full commit id (the review's checkout "
                                  f"{checkout or '(none declared)'} is not on this machine)"}
        if not bound and (v["verdict"] == "ACCEPT" or len(v["head"]) < 40):
            if skipped is not None:
                where = (f"its review request's declared checkout {checkout!r} does not hold it"
                         if _same_repository(s, checkout, repo, seen) else
                         f"its review request's declared checkout {checkout!r} is not a checkout of this "
                         f"repository" if here else
                         f"the commit is written short ({v['head']}) and its review's checkout "
                         f"({checkout or 'none declared'}) is not on this machine: name the full commit id")
                skipped.append({"id": v[BRAIN_MARK], "head": full, "verdict": v["verdict"],
                                "reviewer": v["reviewer"],
                                "why": f"the commit is not bound to the reviewed Work: {where}"})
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
    """{head: its current lane verdict}: the last whole-head verdict written by a reviewer assigned
    to that lane. Slice verdicts are tracked separately (`current_slices`) and never supersede the
    lane verdict. Verdicts by anyone else (or by the lane itself) do not count either way. A Brain
    verdict counts only where the lane's assignment names "mentis", never decides a head the file
    attributes to a lane not assigned to mentis (except to refuse), and never supersedes another
    lane's CHANGES NEEDED (module docstring, rev2 run 61)."""
    return scoped_counting(s, verdicts)[0]


def current_slices(s: Settings, verdicts: list) -> dict:
    """{(head, lane, scope): its current slice verdict}: the last slice verdict written by a
    reviewer assigned to `lane` for that `scope`."""
    return scoped_counting(s, verdicts)[1]


def counting(s: Settings, verdicts: list) -> tuple:
    """(current, counted): `current` lane verdicts as above, and every lane or slice verdict that
    counted when it was recorded, oldest first."""
    lane_cur, _, _, counted = scoped_counting(s, verdicts)
    return lane_cur, counted


def scoped_counting(s: Settings, verdicts: list, skipped: "list | None" = None) -> tuple:
    """(lane_cur, slice_cur, requested, counted):
      - `lane_cur`: `{head: current lane verdict}` (scope is None);
      - `slice_cur`: `{(head, lane, scope): current slice verdict}` (scope is non-empty);
      - `requested`: `{(head, lane, scope): request record}` from `REQUESTED` lines;
      - `counted`: every lane or slice verdict that counted when recorded, oldest first.
    `skipped` (given) receives each Mentis (Brain) verdict that does not count here, and why."""

    def skip(v, why):
        if skipped is not None:
            skipped.append({"id": v.get(BRAIN_MARK), "head": v["head"], "verdict": v["verdict"],
                            "reviewer": v.get("reviewer"), "why": why})

    claimed: dict = {}                   # head -> base lanes the verdicts file names for it
    counted = []
    for v in verdicts:
        if not v.get(BRAIN_MARK):
            ln, _ = _lane_scope(v.get("lane"), v.get("scope"))
            if ln:
                claimed.setdefault(v["head"], set()).add(ln)
    lane_cur = {}
    slice_cur = {}
    requested = {}
    for v in verdicts:
        head = v["head"]
        if not v.get(BRAIN_MARK):
            raw_lane = str(v.get("lane", "")).strip()
            lane, scope = _lane_scope(raw_lane, v.get("scope"))
            if v.get("verdict") == SLICE_REQUEST:
                if lane and scope:
                    requested[(head, lane, scope)] = {**v, "lane": lane, "scope": scope}
                continue
            rev = str(v.get("reviewer", "")).strip()
            if rev and rev != lane and rev != raw_lane and not is_mentis_name(rev) and rev in s.assigned(lane):
                nv = {**v, "lane": lane, "scope": scope} if (lane != raw_lane or v.get("scope") != scope) else v
                if scope is None:
                    lane_cur[head] = nv
                else:
                    slice_cur[(head, lane, scope)] = nv
                counted.append(nv)
            continue
        lane = str(v.get("lane", ""))
        if MENTIS_REVIEWER not in s.assigned(lane):
            skip(v, f"the reviewer assignment does not name \"mentis\" for {lane}")
            continue                     # the owner's assignment does not let Mentis review here
        refuses = v["verdict"] == "CHANGES NEEDED"
        if not refuses and any(MENTIS_REVIEWER not in s.assigned(x) for x in claimed.get(head, ())):
            skip(v, "the verdicts file attributes this head to "
                 + ", ".join(sorted(x for x in claimed.get(head, ()) if MENTIS_REVIEWER not in s.assigned(x)))
                 + ", whose reviewers are named and do not include \"mentis\"")
            continue                     # another lane's head, assigned to its named reviewers
        prior = lane_cur.get(head)
        if prior is not None and prior["verdict"] == "CHANGES NEEDED" and str(prior.get("lane", "")) != lane:
            skip(v, f"{prior.get('reviewer')}'s CHANGES NEEDED ({prior.get('lane')}) is answered only by "
                 f"its own lane")
            continue                     # a rejection answered only by its own lane (a block of
                                         # another lane does not replace it: its pass would answer it)
        lane_cur[head] = v
        counted.append(v)
    return lane_cur, slice_cur, requested, counted


def _required_slices(lane_cur: dict, requested: dict) -> dict:
    """{(head, lane, scope): request info} from explicit `request-slice` records AND `needs_slices`
    declared on each head's current lane verdict."""
    out = dict(requested)
    for head, v in lane_cur.items():
        lane = str(v.get("lane", ""))
        for raw_sc in v.get("needs_slices") or ():
            sc = raw_sc.strip()
            if sc:
                out.setdefault((head, lane, sc), {
                    "head": head, "lane": lane, "scope": sc, "by": v.get("reviewer"),
                    "time": v.get("time"), "_n": v.get("_n", 0),
                })
    return out


def _head_accepted(head: str, lane_cur: dict, slice_cur: dict, req_all: dict) -> bool:
    """A head counts as accepted only when its current lane verdict is ACCEPT AND every requested or
    recorded slice verdict on that head is ACCEPT."""
    lv = lane_cur.get(head)
    if not lv or lv["verdict"] != "ACCEPT":
        return False
    for (h, lane, sc) in req_all:
        if h == head and slice_cur.get((h, lane, sc), {}).get("verdict") != "ACCEPT":
            return False
    for (h, _lane, _sc), sv in slice_cur.items():
        if h == head and sv["verdict"] != "ACCEPT":
            return False
    return True


def record(s: Settings, repo, head: str, lane: str, reviewer: str, verdict: str, evidence: str,
           note: str = "", supersedes: "str | None" = None, scope: "str | None" = None,
           needs_slices=(), base: "str | None" = None, whole: bool = False) -> dict:
    if verdict not in VERDICTS:
        raise NotCovered(f"verdict is ACCEPT or CHANGES NEEDED, not {verdict!r}")
    raw_lane, rev = str(lane or "").strip(), str(reviewer or "").strip()
    if not raw_lane or not rev:
        raise NotCovered("a verdict names the lane reviewed and the reviewer")
    if raw_lane == SLICE_SUFFIX:
        raise NotCovered("a slice lane names the lane it slices (use --lane <lane> --scope <slice>)")
    if scope is not None and not str(scope).strip():
        raise NotCovered("a slice scope cannot be blank")
    norm_lane, norm_scope = _lane_scope(raw_lane, scope)
    req_slices = []
    for raw_sc in needs_slices or ():
        sc = str(raw_sc or "").strip()
        if not sc:
            raise NotCovered("a requested slice name cannot be blank")
        if sc not in req_slices:
            req_slices.append(sc)
    if req_slices and norm_scope is not None:
        raise NotCovered("--needs-slice belongs on a lane verdict (not a slice verdict); use request-slice to request another slice")
    if rev == norm_lane or rev == raw_lane:
        raise NotCovered("a lane does not review itself")
    if is_mentis_name(rev):
        raise NotCovered(f"{reviewer!r} is not a file reviewer: Mentis's reviews count only as the Brain's "
                         f"review-verdict acts of the reviewed Work's assigned Reviewer")
    if rev not in s.assigned(norm_lane):
        raise NotCovered(f"{rev} is not a reviewer assigned to {norm_lane} ({s.assigned(norm_lane)}) in {s.source}")
    if not evidence.strip():
        raise NotCovered("a verdict names its evidence")
    full = _resolve(repo, head)
    if not full:
        raise NotCovered(f"{head} is not a commit in {repo} (fetch it first)")
    base_full = None
    if base:
        base_full = _resolve(repo, base)
        if not base_full or base_full == full or not _ancestor(repo, base_full, full):
            raise NotCovered(f"--base {base} is not a commit below {full[:12]} in {repo}")
        if whole:
            raise NotCovered("--base and --whole-history say different things: name one")
    parents = _git(repo, "rev-list", "--parents", "-n", "1", full).stdout.split()[1:]
    if verdict == "ACCEPT" and norm_scope is None and len(parents) > 1 and not base_full and not whole:
        # an ACCEPT of a merge would otherwise cover everything merged in, reviewed or not (a slice
        # ACCEPT never covers a head on its own)
        raise NotCovered(f"{full[:12]} is a merge: say what the review covered, --base <the commit it "
                         f"was reviewed against> (it then covers only base..head), or --whole-history "
                         f"when the review covered everything below it not already accepted")
    lane_cur, slice_cur, _, _ = scoped_counting(s, read_verdicts(s))
    prior = lane_cur.get(full) if norm_scope is None else slice_cur.get((full, norm_lane, norm_scope))
    top = _git(repo, "rev-parse", "--show-toplevel").stdout.strip()
    doc = {"time": now(), "head": full, "repo": os.path.basename(top) or str(repo),
           "lane": norm_lane, "reviewer": rev, "verdict": verdict,
           "supersedes": supersedes or (f"{prior['verdict']} of {prior['time']}" if prior else None),
           "evidence": evidence, "note": note}
    if base_full:
        doc["base"] = base_full
    if whole:
        doc["whole"] = True
    if norm_scope is not None:
        doc["scope"] = norm_scope
    if req_slices:
        doc["needs_slices"] = req_slices
    s.verdicts.parent.mkdir(parents=True, exist_ok=True)
    with open(s.verdicts, "a", encoding="utf-8", newline="\n") as f:
        f.write(json.dumps(doc, ensure_ascii=False) + "\n")
        f.flush()
        os.fsync(f.fileno())
    return doc


def request_slice(s: Settings, repo, head: str, lane: str, scope: str, by: str = "", note: str = "") -> dict:
    """Append a slice-review request for `(head, lane, scope)`. Requesting a slice never grants
    acceptance and never displaces an existing verdict; `head` (and its descendants) cannot pass the
    gate until `(head, lane, scope)` — or an accepted descendant for that scope — has a current
    slice ACCEPT."""
    raw_lane = str(lane or "").strip()
    sc_in = str(scope or "").strip()
    if not raw_lane or raw_lane == SLICE_SUFFIX:
        raise NotCovered("a slice request names the lane")
    if not sc_in:
        raise NotCovered("a slice request names a non-empty scope")
    norm_lane, norm_scope = _lane_scope(raw_lane, sc_in)
    full = _resolve(repo, head)
    if not full:
        raise NotCovered(f"{head} is not a commit in {repo} (fetch it first)")
    top = _git(repo, "rev-parse", "--show-toplevel").stdout.strip()
    who = str(by or "").strip() or os.environ.get("USERNAME") or os.environ.get("USER") or "coordinator"
    doc = {"time": now(), "head": full, "repo": os.path.basename(top) or str(repo),
           "lane": norm_lane, "scope": norm_scope, "verdict": SLICE_REQUEST, "by": who, "note": note}
    s.verdicts.parent.mkdir(parents=True, exist_ok=True)
    with open(s.verdicts, "a", encoding="utf-8", newline="\n") as f:
        f.write(json.dumps(doc, ensure_ascii=False) + "\n")
        f.flush()
        os.fsync(f.fileno())
    return doc


#: How a refusal line names a REJECTED commit (a current CHANGES NEEDED or an unanswered requested
#: slice), as `uncovered` writes it: its 12-character id first, then the lane in parentheses.
_REJECTION_MARKS = ("has a current CHANGES NEEDED", "which has no current ACCEPT")


def _named(words: str, commit: str) -> bool:
    """Whether the owner's words name `commit` by an id of at least 7 characters (a release id such
    as 20261206-dda7c03-... names its commit too)."""
    import re
    low = (words or "").lower()
    return any(len(tok) >= 7 and commit.lower().startswith(tok)
               for tok in re.findall(r"[0-9a-f]{7,40}", low))


def refused_commits(why: list) -> list:
    """[(12-character commit id, rejected?)] for every commit a refusal names, in order, once each,
    as `uncovered` and `ci_blockers` write them (a line starting with the commit id), also behind
    the release tool's `acceptance (<src> <commit>): ` / `local CI (...): ` prefixes."""
    import re
    out: dict = {}
    for line in why:
        text = re.sub(r"^(acceptance|local CI) \([^)]*\): ", "", str(line).strip())
        m = re.match(r"([0-9a-f]{12})[ \"(']", text + " ")
        if m:
            out[m.group(1)] = out.get(m.group(1), False) or any(k in text for k in _REJECTION_MARKS)
    return list(out.items())


def override_unmet(words: str, commit: str, why: list) -> list:
    """Why the owner's words cannot override refusal `why` for `commit`, or [] (maintenance
    2026-12-06: an override of the SVG candidate also waived, unnamed, a commit the push hook
    reported as rejected). An override waives exactly what the owner names: the candidate (its id,
    or its release, whose id carries it) and EVERY commit the refusal names, rejected or merely
    unaccepted, each by an id of at least 7 characters. Nothing rides along unnamed."""
    out = []
    if not _named(words, commit):
        out.append(f"the owner's words do not name the commit they override ({commit[:12]}): name it, "
                   f"or its release")
    missing = [(c, rejected) for c, rejected in refused_commits(why) if not _named(words, c)]
    for c, rejected in missing:
        out.append(f"{c} is {'rejected' if rejected else 'not accepted'}: an override waives it only "
                   f"when the owner's words name that commit")
    if missing:
        out.append("to override, the owner's words name each of: "
                   + " ".join(sorted({c[:9] for c, _ in missing})))
    return out


def record_override(s: Settings, what: str, commit: str, words: str, blocked: str,
                    waived=()) -> dict:
    """The owner's override, on the record BEFORE it is used; failing to record refuses. `waived`:
    the commits it lets through unaccepted (`refused_commits`), which no later ACCEPT of a head
    merely containing them covers (`_span`)."""
    if not (words or "").strip():
        raise NotCovered("an override carries the owner's own words")
    doc = {"time": now(), "what": what, "commit": commit, "owner_words": words.strip(),
           "would_have_refused": blocked, "waived": sorted(set(waived)),
           "user": os.environ.get("USERNAME") or os.environ.get("USER")}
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

def uncovered(s: Settings, repo, commit: str, exclude=(), rejections_only: bool = False) -> list:
    """Why `commit` is not covered by current acceptance, in words; [] when it is.
    `rejections_only`: only rule 2's rejections (a current CHANGES NEEDED not answered), for an
    environment that does not require acceptance: a missing or pending review is not a refusal."""
    tip = _resolve(repo, commit)
    if not tip:
        return [f"{commit} is not a commit in {repo}"]
    skipped: list = []
    try:
        verdicts = verdicts_for(s, repo, skipped)
        waived = waived_commits(s, repo)
    except NotCovered as exc:
        return [str(exc)]
    lane_cur, slice_cur, requested, counted = scoped_counting(s, verdicts, skipped)
    req_all = _required_slices(lane_cur, requested)
    # `baseline` may name one commit per repository (Mentis, MARS): this repository's are those it has
    bases = [x for x in (_resolve(repo, b) for b in s.baseline) if x]
    if s.baseline and not bases:
        return [f"no acceptance baseline of {repo} is configured (the baseline names none of its commits; "
                f"fetch, or add this repository's): nothing can be checked"]
    known = [x for x in (_resolve(repo, e) for e in exclude if e and e != ZERO) if x] + bases
    out = []
    # 2. a current lane CHANGES NEEDED, slice CHANGES NEEDED, or unanswered requested slice anywhere
    #    in the history, not answered by a later accepted head containing it in this history
    accepted_heads = {h for h in lane_cur if _head_accepted(h, lane_cur, slice_cur, req_all)}
    history = _history(repo, [tip])
    spans: dict = {}

    def within(a: dict, c: str) -> bool:
        """Whether ACCEPT `a` (of a head containing or equal to `c`) covers `c`: the changes it was
        reviewed as covering (maintenance 2026-12-06), never what merely sits below its head."""
        return c in _span(repo, a, spans, waived)
    # the answering lane ACCEPTs: any lane ACCEPT that counted, of a head currently fully accepted
    # (a later verdict of another assigned reviewer of that same head does not erase the answer)
    lane_answers = [a for a in counted if a["verdict"] == "ACCEPT" and a.get("scope") is None
                    and a["head"] in history and a["head"] in accepted_heads]
    # the answering slice ACCEPTs: any slice ACCEPT that counted, of a fully-accepted head whose
    # current verdict for that (head, lane, scope) is still ACCEPT
    slice_answers = [a for a in counted if a["verdict"] == "ACCEPT" and a.get("scope") is not None
                     and a["head"] in history and a["head"] in accepted_heads
                     and slice_cur.get((a["head"], a.get("lane"), a.get("scope")), {}).get("verdict") == "ACCEPT"]
    for v in lane_cur.values():
        if v["verdict"] != "CHANGES NEEDED" or v["head"] not in history:
            continue
        # the answer is the CORRECTION reviewed as such: the same lane's later accepted head, or
        # one whose verdict names the rejected head; another lane that merely branched later
        # does not launder a rejection it was never reviewed against
        answered = [a for a in lane_answers if a["_n"] > v["_n"]
                    and (a.get("lane") == v.get("lane") or v["head"][:12] in str(a.get("supersedes") or ""))
                    and within(a, v["head"])]
        if not answered:
            out.append(f"{v['head'][:12]} ({v.get('lane')}) has a current CHANGES NEEDED from "
                       f"{v.get('reviewer')} ({v.get('time')}) and no later ACCEPT of a head containing it")
    for (h, lane, sc), v in slice_cur.items():
        if v["verdict"] != "CHANGES NEEDED" or h not in history:
            continue
        answered = [a for a in slice_answers if a["_n"] > v["_n"]
                    and a.get("scope") == sc
                    and (a.get("lane") == lane
                         or (h[:12] in str(a.get("supersedes") or "") and a.get("reviewer") in s.assigned(lane)))
                    and within(a, h)]
        if not answered:
            out.append(f"{h[:12]} ({lane}, slice {sc!r}) has a current CHANGES NEEDED from "
                       f"{v.get('reviewer')} ({v.get('time')}) and no later slice ACCEPT of a head containing it")
    if rejections_only:
        return out
    for (h, lane, sc) in req_all:
        if h not in history:
            continue
        sv = slice_cur.get((h, lane, sc))
        if sv is not None and sv["verdict"] in VERDICTS:
            # ACCEPT satisfies it; CHANGES NEEDED is already reported above
            continue
        answered = [a for a in slice_answers
                    if a.get("scope") == sc
                    and (a.get("lane") == lane
                         or (h[:12] in str(a.get("supersedes") or "") and a.get("reviewer") in s.assigned(lane)))
                    and within(a, h)]
        if not answered:
            out.append(f"{h[:12]} ({lane}) requires slice {sc!r}, which has no current ACCEPT")
    # 1. every new commit lies under an accepted head, or is a clean merge
    r = _git(repo, "rev-list", tip, *[f"^{k}" for k in known], timeout=300)
    if r.returncode != 0:
        return out + [f"the history of {tip[:12]} could not be listed: {r.stderr.strip()[-200:]}"]
    new = r.stdout.split()
    covered: set = set()
    newset = set(new)
    for h in accepted_heads:
        if h in newset and h not in covered:
            covered.update(c for c in _span(repo, lane_cur[h], spans, waived) if c in newset)
    for c in new:
        if c not in covered and not _clean_merge(repo, c):
            subject = _git(repo, "log", "-1", "--format=%s", c).stdout.strip()[:80]
            slices_only = sorted({sc for (h, _l, sc), sv in slice_cur.items() if h == c and sv["verdict"] == "ACCEPT"})
            extra = (f" (only slice ACCEPT: {', '.join(slices_only)}; lane verdict required)"
                     if slices_only and c not in lane_cur else "")
            out.append(f"{c[:12]} \"{subject}\" has no current ACCEPT{extra} (on it or a head containing it) "
                       f"and is not a clean merge")
            out.extend(_skipped_words(c, skipped))
    return out


def _revs(repo, cache: dict, *args) -> set:
    if args not in cache:
        r = _git(repo, "rev-list", *args, timeout=300)
        cache[args] = set(r.stdout.split()) if r.returncode == 0 else set()
    return cache[args]


def _span(repo, a: dict, cache: dict, waived: "dict | None" = None) -> set:
    """The commits an ACCEPT `a` covers (maintenance 2026-12-06: acceptance is bound to the changes
    reviewed, so unrelated, unaccepted or rejected work cannot inherit it through integration):
      - a verdict recorded with `base`: the commits between `base` and its head (`base..head`);
      - any other verdict, a Mentis review pass included: its head's history (a lane head, or a
        Work or batch reviewed as a whole, its delegated parts merged in);
      - EXCEPT a commit an owner's override WAIVED (`waived`: {commit: the candidates whose
        overrides waived it}). The owner let it through once; nobody accepted it. It is covered
        only by evidence that states it: a verdict on it, a `base..head` range or `--whole-history`
        that holds it, or a Mentis pass of the very candidate that was overridden (or of a commit
        below it) whose first-parent line holds it: the Work reviewed, then let through ahead of
        its review being readable. A review of anything built on top of an overridden candidate
        (a later Work branched from the line it reached) never covers it."""
    head = a["head"]
    full = _revs(repo, cache, head, f"^{a['base']}") if a.get("base") else _revs(repo, cache, head)
    if not waived or a.get("base") or a.get("whole"):
        return full
    hidden = {c for c in waived if c in full and c != head}
    if hidden and a.get(BRAIN_MARK):
        line = _revs(repo, cache, "--first-parent", head)
        # the review is of an overridden candidate (or below one) AND it holds no other candidate
        # that waived the commit: a Work branched after an override holds that override's
        # candidate, so a later re-waiver whose candidate merged that Work does not make it one
        hidden = {c for c in hidden
                  if not (c in line
                          and any(cand == head or _ancestor(repo, head, cand) for cand in waived[c])
                          and not any(cand and cand != head and _ancestor(repo, cand, head)
                                      for cand in waived[c]))}
    return full - hidden if hidden else full


def waived_commits(s: Settings, repo) -> dict:
    """{commit: the candidate commits whose recorded overrides waived it} (`waived` and `commit` in
    the overrides record), resolved in `repo` (another repository's ids resolve to nothing here).
    Older records, made before overrides listed what they waived, list nothing. An unreadable
    record refuses."""
    if not s.overrides.exists():
        return {}
    rows = []
    for n, line in enumerate(s.overrides.read_text("utf-8").splitlines(), 1):
        if not line.strip():
            continue
        try:
            row = json.loads(line)
        except ValueError:
            raise NotCovered(f"{s.overrides} line {n} is not JSON: what the owner waived cannot be read")
        ids = [str(x) for x in (row.get("waived") or []) if isinstance(x, str)]
        if ids:
            rows.append((str(row.get("commit") or ""), ids))
    if not rows:
        return {}
    full = _resolve_many(repo, [c for cand, ids in rows for c in [cand, *ids]])
    out: dict = {}
    for cand, ids in rows:
        for i in ids:
            if full.get(i):
                out.setdefault(full[i], set()).add(full.get(cand) or "")
    return out


def _skipped_words(commit: str, skipped: list) -> list:
    """The Mentis review verdicts of `commit` (full id or a prefix of it) the gate did not count,
    each with its reason (demoE E2-4: the refusal never said which verdict was skipped or why)."""
    out, seen = [], set()
    for k in skipped:
        head = str(k.get("head") or "")
        if not head or not commit.startswith(head) or (k.get("id"), k.get("why")) in seen:
            continue
        seen.add((k.get("id"), k.get("why")))
        out.append(f"  Mentis review-verdict {k.get('id')} ({k.get('verdict')} of {head[:12]} by "
                   f"{k.get('reviewer')}) was not counted: {k.get('why')}")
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
    The CI script that judges a commit must be one a reviewer accepted (lane ACCEPT + all requested
    and recorded slices ACCEPT), never the candidate's own (rev2 r33 F2): a commit that edits the
    script to skip a step gets no passing record from it."""
    import hashlib
    out = {}
    lane_cur, slice_cur, requested, _ = scoped_counting(s, verdicts_for(s, repo))
    req_all = _required_slices(lane_cur, requested)
    for head in lane_cur:
        if not _head_accepted(head, lane_cur, slice_cur, req_all) or not _resolve(repo, head):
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
    # where this copy came from, so the hook can tell when the installed gate has moved on
    # (maintenance 2026-12-06: a clone's two-day-old copy judged a push by superseded rules)
    origin = {"tool": str(pathlib.Path(__file__).resolve()), "config": _environments_file(s.source)}
    (home / "settings.json").write_text(json.dumps({**s.doc, INSTALLED_FROM: origin}, indent=1), "utf-8")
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


#: The settings key naming the installed tool and environments file a hook was installed from.
INSTALLED_FROM = "installed_from"


def _digest(path) -> str:
    import hashlib
    return hashlib.sha256(pathlib.Path(path).read_bytes().replace(b"\r\n", b"\n")).hexdigest()


def hook_stale(home) -> "str | None":
    """Why the hook installed in `home` no longer judges by the installed gate, or None: it names no
    source, its copy differs from the tool it was installed from, or that tool's environments file
    now resolves to different acceptance settings. A stale hook refuses every protected push (the
    owner's override does not apply: re-install it)."""
    home = pathlib.Path(home)
    try:
        doc = json.loads((home / "settings.json").read_text("utf-8"))
    except (OSError, ValueError):
        return f"{home / 'settings.json'} cannot be read"
    origin = doc.get(INSTALLED_FROM) if isinstance(doc, dict) else None
    if not isinstance(origin, dict) or not origin.get("tool"):
        return (f"the hook in {home} does not say which installed gate it was copied from (installed "
                f"before 2026-12-06): re-install it with tools/env/acceptance.py install-hook")
    tool = pathlib.Path(origin["tool"])
    if not tool.is_file():
        return (f"the installed gate the hook in {home} was copied from ({tool}) is gone, so the hook "
                f"cannot be shown current: re-install it from the installed gate")
    if _digest(tool) != _digest(home / "acceptance.py"):
        return (f"the hook in {home} is older than the installed gate {tool}: re-install it with "
                f"{tool} install-hook --repo <this repository>")
    cfg = pathlib.Path(origin["config"]) if origin.get("config") else None
    if cfg is not None and not cfg.is_file():
        return (f"the environments file the hook in {home} was installed from ({cfg}) is gone: "
                f"re-install it from the installed gate")
    if cfg is not None:
        try:
            now_sec = resolve_section(json.loads(cfg.read_text("utf-8")))
        except (OSError, ValueError):
            return f"{cfg} (the environments file this hook was installed from) cannot be read"
        mine = {k: v for k, v in doc.items() if k != INSTALLED_FROM}
        if now_sec != mine:
            return (f"the acceptance settings in {cfg} changed since the hook in {home} was installed: "
                    f"re-install it with {tool} install-hook --repo <this repository>")
    return None


def _environments_file(source) -> "str | None":
    """`source` resolved, when it is a whole environments file (it has an `acceptance` section): the
    file a hook re-reads to tell whether its settings are still current. A bare acceptance section
    (`--settings`, the hook's own settings.json) is not one."""
    try:
        path = pathlib.Path(str(source))
        doc = json.loads(path.read_text("utf-8")) if path.is_file() else None
    except (OSError, ValueError):
        return None
    return str(path.resolve()) if isinstance(doc, dict) and isinstance(doc.get("acceptance"), dict) else None


def hook_installed(repo) -> "str | None":
    """Why the gate's hook is not in force for `repo`, or None (a stale hook is not in force)."""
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
    return hook_stale(home)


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
        unmet = [f"{ref} <- {sha[:12]}: {u}" for ref, sha, w in refused
                 for u in override_unmet(words, sha, w)]
        if unmet:
            print("ACCEPTANCE GATE: the owner's override does not cover this push, nothing was pushed: "
                  + "; ".join(unmet) + ". Refused: " + text, file=sys.stderr)
            return 1
        try:
            for ref, sha, w in refused:
                record_override(s, f"push {ref}", sha, words, " | ".join(w),
                                [c for c, _ in refused_commits(w)])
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
    r.add_argument("--scope", "--slice", dest="scope", default=None,
                   help="record a slice verdict for this scope (never supersedes the lane verdict)")
    r.add_argument("--needs-slice", "--require-slice", dest="needs_slices", action="append", default=[],
                   help="declare a required slice scope on this head alongside a lane verdict (repeatable)")
    r.add_argument("--base", help="the commit below everything the review covered (for a merge, the line it lands "
                                  "on): the ACCEPT covers only base..head. A correction of a rejected head "
                                  "names a base BELOW that head, or the rejection stays unanswered")
    r.add_argument("--whole-history", dest="whole", action="store_true",
                   help="the review covered everything below the head not already accepted, INCLUDING any commit an "
                        "owner's override waived (a merge needs this or --base)")
    rs = sub.add_parser("request-slice", help="declare a required slice review for a head")
    rs.add_argument("--head", required=True)
    rs.add_argument("--lane", required=True)
    rs.add_argument("--scope", "--slice", dest="scope", required=True)
    rs.add_argument("--by", default="")
    rs.add_argument("--note", default="")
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
            stale = hook_stale(pathlib.Path(a.settings).parent) if a.settings else None
            if stale:
                print(f"ACCEPTANCE GATE: push refused, nothing was pushed: {stale}", file=sys.stderr)
                return 1
            return pre_push(s, os.getcwd(), sys.stdin.read().splitlines())
        if a.cmd == "record":
            print(json.dumps(record(s, repo, a.head, a.lane, a.reviewer, a.verdict, a.evidence,
                                    a.note, a.supersedes, scope=a.scope, needs_slices=a.needs_slices,
                                    base=a.base, whole=a.whole)))
            return 0
        if a.cmd == "request-slice":
            print(json.dumps(request_slice(s, repo, a.head, a.lane, a.scope, by=a.by, note=a.note)))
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
            lane_cur, slice_cur, requested, _ = scoped_counting(s, verdicts_for(s, repo))
            req_all = _required_slices(lane_cur, requested)
            heads = list(dict.fromkeys(
                list(lane_cur.keys())
                + [h for (h, _l, _sc) in slice_cur]
                + [h for (h, _l, _sc) in req_all]
            ))
            for head in heads:
                if a.head and not head.startswith(a.head):
                    continue
                if head in lane_cur:
                    v = lane_cur[head]
                    print(f"{head[:12]} {v['verdict']:<15} {v.get('lane')} by {v.get('reviewer')} {v.get('time')}")
                shown = set()
                for (h, lane, sc), sv in slice_cur.items():
                    if h == head:
                        shown.add((lane, sc))
                        print(f"{head[:12]} {sv['verdict']:<15} {lane} [slice:{sc}] by {sv.get('reviewer')} {sv.get('time')}")
                for (h, lane, sc), req in req_all.items():
                    if h == head and (lane, sc) not in shown:
                        print(f"{head[:12]} {SLICE_REQUEST:<15} {lane} [slice:{sc}] by {req.get('by') or '-'} {req.get('time')}")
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

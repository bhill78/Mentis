"""A local CI result that ran as a node job, into the records file the acceptance gate reads.

A verification can run as a bounded job on a linked node (`docs/node-jobs.md`, "A verification as a
job"): the node checks out the commit, runs the repository's local CI script, and carries its
result record back whole (text + SHA-256) in the job's report. That report is a `detached-reported`
act on the Work, written by the Mentis server itself (`reported_by: mentis-job`; no token can
write one). The acceptance gate (`tools/env/acceptance.py`, `acceptance.ci.records` in
environments.json) reads a JSONL file on the release machine. This tool joins the two:

    python tools/env/ci_from_job.py --brain <Brain dir> [--records FILE] [--operation OP ...]
                                    [--record-path .local-ci/ci-record.jsonl] [--dry-run]
                                    [--judge-repo NAME=DIR] [--config environments.json]

It opens the Brain READ-ONLY (`mode=ro`), finds each job report (the named operations, or the
newest 500 job reports when none is named), and appends the record it carried to --records
(default: environments.json `acceptance.ci.records`) only when ALL of these hold:

- the report was written by the server for a job (`reported_by: mentis-job`) and its operation is a
  job armed on this Brain (`detached-armed` with `detail.job`);
- the carried record's text has the size and SHA-256 the node reported, and is exactly one JSON
  object with repo, a 40-hex commit and a platform;
- that commit is the commit the job asked to check out (`workspace.commit`, a prefix of it), and
  its repo is the job's repository (case aside);
- the job asked for a platform and the record's platform is that platform's target triple (a
  Windows x64 record from a Windows x64 node, never from elsewhere);
- the commit under test was NOT its own judge (rev2 r33 F2, the same rule as the runner's): the
  job's steps are exactly the PINNED-JUDGE form

      git worktree add --detach ${MENTIS_JOB_CACHE}/judge/${MENTIS_JOB_ID} <J>
      python ${MENTIS_JOB_CACHE}/judge/${MENTIS_JOB_ID}/<script> run --tree .           --work ${MENTIS_JOB_CACHE}/local-ci --target-dir ${CARGO_TARGET_DIR} --records <record-path>

  word for word (rev2 r33b F1: the script's argparse takes abbreviations and a --python, so no
  other word is let through): J a 40-hex commit, `python` a bare interpreter name the node finds on
  its own PATH (python, python3, python3.12, py, with or without .exe) or `py -3.12`, both steps in
  the checkout (cwd .), the job's env only the quiet settings judged.rs lets through unasked, and
  the candidate commit (which must be in the local clone) tracking no file at the record path (a
  committed file there survives `git clean -fdx`); the script at J, read here from a
  local clone of the repository (--judge-repo, or `acceptance.ci.repos[<repo>].judge_repo`), has
  the SHA-256 the record names (`script_sha256`, over LF line endings), and that script is the
  repository's CI script (`acceptance.ci.repos[<repo>].script`) as it is at a head with a CURRENT
  reviewer ACCEPT (`acceptance.accepted_scripts`, the very judge the gate applies to an R11-run
  record: withdrawing the ACCEPT withdraws the script). With no CI script named for the repository,
  or no accepted head holding it, nothing is imported: a record the candidate's own script wrote
  never counts.

It never makes a result better than the job: a record saying "passed" from a job that did not
succeed is appended as "failed" (with why). Each appended line keeps the record as the script
wrote it plus `via` (operation, report act, node, job result, record SHA-256), and an operation
already imported is skipped, so running it again appends nothing new. Anything refused is printed
with why and exits 1 (0 when everything found was imported or already there).
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import os
import pathlib
import re
import sqlite3
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
REPORTED_BY = "mentis-job"
DEFAULT_RECORD_PATH = ".local-ci/ci-record.jsonl"
RECENT_REPORTS = 500
JUDGE_DIR = "${MENTIS_JOB_CACHE}/judge/${MENTIS_JOB_ID}"
# The judge step's interpreter: a bare name the node resolves on its own PATH (no path, so never a
# program from the checkout under test), or the Windows launcher asked for 3.12.
INTERPRETERS = {(name,) for name in ("python", "python3", "python3.12", "py", "python.exe", "python3.exe",
                                     "py.exe")} | {("py", "-3.12"), ("py.exe", "-3.12")}
# A job's env may only carry what judged.rs lets a step set without asking (QUIET_ENV there).
QUIET_ENV = {"CI", "NO_COLOR", "TERM", "LANG", "LC_ALL", "TZ", "RUST_BACKTRACE", "RUST_LOG", "RUST_TEST_THREADS",
             "RUST_MIN_STACK", "CARGO_TERM_COLOR", "CARGO_INCREMENTAL", "CARGO_BUILD_JOBS", "PYTHONUNBUFFERED",
             "PYTHONDONTWRITEBYTECODE", "PYTHONIOENCODING", "PYTHONUTF8"}


def judge_flags(record_path: str) -> list:
    """What follows the judge's script in the pinned-judge form, word for word."""
    return ["run", "--tree", ".", "--work", "${MENTIS_JOB_CACHE}/local-ci", "--target-dir",
            "${CARGO_TARGET_DIR}", "--records", record_path]

# A node's declared platform (`<os>-<arch>` of its build) -> the Rust target triple CI names.
TRIPLES = {
    "windows-x86_64": "x86_64-pc-windows-msvc",
    "windows-aarch64": "aarch64-pc-windows-msvc",
    "linux-x86_64": "x86_64-unknown-linux-gnu",
    "linux-aarch64": "aarch64-unknown-linux-gnu",
    "macos-x86_64": "x86_64-apple-darwin",
    "macos-aarch64": "aarch64-apple-darwin",
}


class Refused(Exception):
    pass


def _acceptance():
    """tools/env/acceptance.py beside this file (also under `python -I`, which drops the script's dir)."""
    if str(HERE) not in sys.path:
        sys.path.insert(0, str(HERE))
    import acceptance
    return acceptance


def open_brain(brain: pathlib.Path) -> sqlite3.Connection:
    db = brain / "corpus.db" if brain.is_dir() else brain
    if not db.exists():
        raise SystemExit(f"ci_from_job: no Brain database at {db}")
    con = sqlite3.connect(f"{db.resolve().as_uri()}?mode=ro", uri=True, timeout=30)
    con.execute("PRAGMA query_only = 1")
    return con


def detail(text) -> dict:
    try:
        doc = json.loads(text or "{}")
    except ValueError:
        return {}
    return doc if isinstance(doc, dict) else {}


def job_reports(con: sqlite3.Connection, operations: list) -> list:
    """[(report act id, seq, detail)] of the server's job reports: the named operations', or the newest."""
    rows = con.execute(
        "SELECT id, seq, detail FROM operational WHERE act = 'detached-reported' "
        "ORDER BY seq DESC LIMIT ?", (RECENT_REPORTS if not operations else 1_000_000,)).fetchall()
    out = []
    for act_id, seq, text in rows:
        d = detail(text)
        if d.get("reported_by") != REPORTED_BY or not isinstance(d.get("job"), dict):
            continue
        if operations and d.get("operation") not in operations:
            continue
        out.append((act_id, seq, d))
    out.reverse()
    return out


def armed_job(con: sqlite3.Connection, operation: str) -> dict:
    row = con.execute("SELECT detail FROM operational WHERE id = ? AND act = 'detached-armed'",
                      (operation,)).fetchone()
    job = detail(row[0]).get("job") if row else None
    if not isinstance(job, dict):
        raise Refused(f"{operation} is not a job armed on this Brain")
    return job


def carried_record(report: dict, record_path: str):
    """The carried record named `record_path` in a job report, or None if the job declared none."""
    placed = (report.get("job") or {}).get("placed") or {}
    for r in placed.get("records") or []:
        if isinstance(r, dict) and r.get("path") == record_path:
            return r
    return None


class Judge:
    """What decides whether a record came from an accepted CI script (not the candidate's own):
    the gate's own judge, `acceptance.accepted_scripts` over the verdict record."""

    def __init__(self, repos: dict, scripts: dict, settings, why_none: str = ""):
        self.repos = repos          # repo name (casefolded) -> local clone that has the judge commit
        self.scripts = scripts      # repo name (casefolded) -> its CI script's path (ci.repos[].script)
        self.settings = settings    # acceptance.Settings, or None (why_none says why)
        self.why_none = why_none
        self._accepted = {}

    def script(self, repo: str):
        return self.scripts.get(repo.casefold())

    def clone(self, repo: str):
        return self.repos.get(repo.casefold())

    def accepted(self, repo: str) -> dict:
        """{sha256 of the CI script at a head with a current reviewer ACCEPT: that head}."""
        key = repo.casefold()
        if key not in self._accepted:
            acceptance = _acceptance()
            try:
                self._accepted[key] = acceptance.accepted_scripts(self.settings, self.clone(repo),
                                                                  self.script(repo))
            except acceptance.NotCovered as exc:
                raise Refused(f"the verdict record cannot say which {self.script(repo)} is accepted: {exc}")
        return self._accepted[key]

    def tracks(self, repo: str, commit: str, record_path: str):
        """Why the candidate cannot be shown NOT to commit a file at the record path (a tracked file
        there survives `git clean -fdx` and `.gitignore`, so the carried file could be the
        candidate's own), or None."""
        clone = self.clone(repo)
        git = lambda *a: subprocess.run(["git", "-C", str(clone), *a], capture_output=True)  # noqa: E731
        if git("cat-file", "-e", f"{commit}^{{commit}}").returncode != 0:
            return (f"the candidate commit {commit[:12]} is not in the local clone of {repo}, so it "
                    f"cannot be shown not to commit its own {record_path}")
        if git("cat-file", "-e", f"{commit}:{record_path}").returncode == 0:
            return f"the candidate commit {commit[:12]} tracks {record_path} itself"
        return None

    def script_sha256(self, repo: str, commit: str, script: str):
        clone = self.clone(repo)
        if not clone:
            return None
        out = subprocess.run(["git", "-C", str(clone), "cat-file", "blob", f"{commit}:{script}"],
                             capture_output=True)
        # LF line endings, as the runner and the gate hash it
        return hashlib.sha256(out.stdout.replace(b"\r\n", b"\n")).hexdigest() if out.returncode == 0 else None


def judged_by_accepted_script(op: str, job: dict, record: dict, record_path: str, judge: Judge) -> tuple:
    """(judge commit, the accepted head whose script it is) when the job ran an accepted, pinned
    copy of the CI script on the checkout; Refused otherwise (rev2 r33 F2: the commit under test
    never supplies its own judge)."""
    repo = str(record.get("repo") or "")
    script = judge.script(repo)
    if judge.settings is None:
        raise Refused(f"{op}: no verdict record to judge the CI script by ({judge.why_none}), so the "
                      f"record's script cannot be told from the candidate's own")
    if not script:
        raise Refused(f"{op}: no CI script is named for {repo} (acceptance.ci.repos[].script), so the "
                      f"record's script cannot be told from the candidate's own")
    if str(record.get("script") or script) != script:
        raise Refused(f"{op}: the record was written by {record.get('script')}, {repo}'s CI script is {script}")
    if not judge.clone(repo):
        raise Refused(f"{op}: no local clone of {repo} to read the judge from "
                      f"(--judge-repo / acceptance.ci.repos[].judge_repo)")
    steps = job.get("steps")
    argvs = [s.get("argv") if isinstance(s, dict) else None for s in steps] if isinstance(steps, list) else []
    if len(argvs) != 2 or not all(isinstance(a, list) and all(isinstance(w, str) for w in a) for a in argvs):
        raise Refused(f"{op}: the job is not the pinned-judge form (exactly: git worktree add of the "
                      f"judge, then the judge's script); a script from the checkout under test is its own judge")
    if any(str(s.get("cwd", ".")) != "." for s in steps):
        raise Refused(f"{op}: a pinned-judge step runs somewhere other than the job's checkout (cwd .)")
    env = job.get("env") or {}
    steering = sorted(k for k in env if str(k).upper() not in QUIET_ENV) if isinstance(env, dict) else ["env"]
    if steering:
        raise Refused(f"{op}: the job sets {', '.join(steering)} for the judge (only {', '.join(sorted(QUIET_ENV))})")
    add, run_ = argvs
    if (add[:4] != ["git", "worktree", "add", "--detach"] or len(add) != 6 or add[4] != JUDGE_DIR
            or not re.fullmatch(r"[0-9a-f]{40}", add[5])):
        raise Refused(f"{op}: the job's first step is not `git worktree add --detach {JUDGE_DIR} <40-hex>`")
    judge_commit = add[5]
    # The judge's command line EXACTLY (rev2 r33b F1): local_ci.py's argparse takes abbreviations
    # (`--rec`, `--allow-d`) and a `--python`, and a "python" with a path may be the checkout's own
    # program, so nothing but this form counts: a bare interpreter name (resolved on the node's own
    # PATH, never a file in the checkout) or the Windows launcher's `py -3.12`, then the script and
    # each flag once, in this order, with nothing else.
    expected = [f"{JUDGE_DIR}/{script}", *judge_flags(record_path)]
    interpreter = next((run_[:n] for n in (1, 2) if run_[n:] == expected), None)
    if interpreter is None or tuple(w.lower() for w in interpreter) not in INTERPRETERS:
        raise Refused(f"{op}: the job's CI step is not exactly `python {' '.join(expected)}` "
                      f"(python: one of {', '.join(' '.join(i) for i in sorted(INTERPRETERS))})")
    tracked = judge.tracks(repo, str(record["commit"]), record_path)
    if tracked:
        raise Refused(f"{op}: {tracked}")
    named = str(record.get("script_sha256") or "")
    real = judge.script_sha256(repo, judge_commit, script)
    if real is None:
        raise Refused(f"{op}: {script} at the judge commit {judge_commit[:12]} cannot be read here "
                      f"(--judge-repo for {repo} missing, or it lacks that commit)")
    if real != named:
        raise Refused(f"{op}: the record names script {named[:12] or 'nothing'}, the judge commit's "
                      f"{script} is {real[:12]}")
    accepted = judge.accepted(repo)
    if real not in accepted:
        raise Refused(f"{op}: the judge commit's {script} ({real[:12]}) is not {script} at any {repo} head "
                      f"with a current reviewer ACCEPT")
    return judge_commit, accepted[real]


def checked(report_act: str, report: dict, job: dict, carried: dict,
            record_path: str, judge: Judge) -> dict:
    """The record to append, or Refused with why."""
    op = report.get("operation")
    text = carried.get("text")
    if not isinstance(text, str):
        raise Refused(f"{op}: the node did not carry {carried.get('path')} back "
                      f"({carried.get('why') or carried.get('error') or 'no text'})")
    raw = text.encode("utf-8")
    digest = hashlib.sha256(raw).hexdigest()
    if carried.get("sha256") != digest or carried.get("bytes") not in (None, len(raw)):
        raise Refused(f"{op}: the record's text does not match the size/SHA-256 the node reported")
    lines = [line for line in text.splitlines() if line.strip()]
    if len(lines) != 1:
        raise Refused(f"{op}: the record file holds {len(lines)} records; a job's holds exactly one")
    try:
        record = json.loads(lines[0])
    except ValueError:
        raise Refused(f"{op}: the record is not JSON")
    if not isinstance(record, dict):
        raise Refused(f"{op}: the record is not a JSON object")
    commit = str(record.get("commit") or "")
    if not re.fullmatch(r"[0-9a-f]{40}", commit) or not record.get("platform") or not record.get("repo"):
        raise Refused(f"{op}: the record names no repo, 40-hex commit and platform")
    workspace = job.get("workspace") or {}
    asked = str(workspace.get("commit") or "").lower()
    if not asked or not commit.startswith(asked):
        raise Refused(f"{op}: the record is for {commit[:12]}, the job checked out {asked or 'nothing'}")
    if str(workspace.get("repo") or "").casefold() != str(record["repo"]).casefold():
        raise Refused(f"{op}: the record is for {record['repo']}, the job's repository is {workspace.get('repo')}")
    platform = job.get("platform")
    if not platform:
        raise Refused(f"{op}: the job asked for no platform, so nothing says where it ran")
    if TRIPLES.get(platform) != record["platform"]:
        raise Refused(f"{op}: the record says {record['platform']}, the job was placed only on a "
                      f"{platform} node")
    judge_commit, accepted_head = judged_by_accepted_script(op, job, record, record_path, judge)
    result = (report.get("result") or "").lower()
    via = {"kind": REPORTED_BY, "operation": op, "report_act": report_act,
           "node": (report.get("job") or {}).get("node"), "job_result": result,
           "record_sha256": digest, "judge_commit": judge_commit, "accepted_head": accepted_head,
           "imported": datetime.datetime.now().astimezone().isoformat(timespec="seconds")}
    if record.get("result") == "passed" and result != "succeeded":
        record["result"] = "failed"
        via["note"] = f"the record said passed but the job {result or 'did not report success'}"
    record["via"] = via
    return record


def imported_operations(records: pathlib.Path) -> set:
    done = set()
    if records.exists():
        for line in records.read_text("utf-8").splitlines():
            try:
                via = json.loads(line).get("via") or {}
            except (ValueError, AttributeError):
                continue
            if via.get("kind") == REPORTED_BY and via.get("operation"):
                done.add(via["operation"])
    return done


def append(records: pathlib.Path, doc: dict) -> None:
    records.parent.mkdir(parents=True, exist_ok=True)
    with open(records, "a", encoding="utf-8") as f:
        f.write(json.dumps(doc, sort_keys=False) + "\n")
        f.flush()
        os.fsync(f.fileno())


def default_records(config):
    try:
        doc = json.loads(pathlib.Path(config).read_text("utf-8"))
    except (OSError, ValueError):
        return None
    path = (((doc.get("acceptance") or {}).get("ci")) or {}).get("records")
    return pathlib.Path(path) if path else None


def judge_from(a) -> Judge:
    """The acceptance section of --config (default environments.json): its verdict record and
    `ci.repos` entries (`script`, `judge_repo`); --judge-repo NAME=DIR names a clone."""
    acceptance = _acceptance()
    repos, scripts, settings, why = {}, {}, None, ""
    try:
        settings = acceptance.settings_from_config(a.config)
        if settings is None:
            why = f"{a.config} has no acceptance section"
    except (OSError, ValueError, acceptance.NotCovered) as exc:
        why = str(exc)
    config = (settings.doc.get("ci") or {}) if settings else {}
    for entry in config.get("repos") or []:
        if not isinstance(entry, dict) or not entry.get("name"):
            continue
        name = str(entry["name"]).casefold()
        if entry.get("judge_repo"):
            repos[name] = pathlib.Path(entry["judge_repo"])
        if entry.get("script"):
            scripts[name] = str(entry["script"])
    for given in a.judge_repo:
        name, _, path = given.partition("=")
        if not path:
            raise SystemExit("ci_from_job: --judge-repo takes NAME=DIR")
        repos[name.casefold()] = pathlib.Path(path)
    return Judge(repos, scripts, settings, why)


def main(argv=None) -> int:
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--brain", required=True, help="the Brain directory (its corpus.db), opened read-only")
    p.add_argument("--records", help="the gate's CI records file (default: environments.json acceptance.ci.records)")
    p.add_argument("--operation", action="append", default=[], help="a job's operation id (repeatable)")
    p.add_argument("--record-path", default=DEFAULT_RECORD_PATH,
                   help=f"the relative path the job declared in `records` (default {DEFAULT_RECORD_PATH})")
    p.add_argument("--dry-run", action="store_true", help="say what would be appended; append nothing")
    p.add_argument("--judge-repo", action="append", default=[], metavar="NAME=DIR",
                   help="a local clone of repository NAME holding the judge commits (default: ci.repos[].judge_repo)")
    p.add_argument("--config", default=str(HERE / "environments.json"),
                   help="the environments file whose acceptance section judges (default: environments.json)")
    a = p.parse_args(argv)
    records = pathlib.Path(a.records) if a.records else default_records(a.config)
    if records is None:
        print(f"ci_from_job: no --records and {a.config} names no acceptance.ci.records", file=sys.stderr)
        return 2
    judge = judge_from(a)
    con = open_brain(pathlib.Path(a.brain))
    try:
        reports = job_reports(con, a.operation)
        done = imported_operations(records)
        refused = 0
        seen = set()
        for act_id, _seq, report in reports:
            op = report.get("operation")
            seen.add(op)
            carried = carried_record(report, a.record_path)
            if carried is None:
                if a.operation:
                    print(f"ci_from_job: {op}: the job carried no {a.record_path}", file=sys.stderr)
                    refused += 1
                continue
            if op in done:
                print(f"ci_from_job: {op}: already in {records}")
                continue
            try:
                doc = checked(act_id, report, armed_job(con, op), carried, a.record_path, judge)
            except Refused as why:
                print(f"ci_from_job: REFUSED {why}", file=sys.stderr)
                refused += 1
                continue
            if a.dry_run:
                print(f"ci_from_job: would append {doc['result']} {doc['commit'][:12]} {doc['platform']} ({op})")
            else:
                append(records, doc)
                done.add(op)
                print(f"ci_from_job: appended {doc['result']} {doc['commit'][:12]} {doc['platform']} ({op}) "
                      f"to {records}")
        for op in a.operation:
            if op not in seen:
                print(f"ci_from_job: {op}: no job report for it on this Brain (not ended yet?)", file=sys.stderr)
                refused += 1
    finally:
        con.close()
    return 1 if refused else 0


if __name__ == "__main__":
    sys.exit(main())

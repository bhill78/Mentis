"""A local CI result that ran as a node job, into the records file the acceptance gate reads.

A verification can run as a bounded job on a linked node (`docs/node-jobs.md`, "A verification as a
job"): the node checks out the commit, runs the repository's local CI script, and carries its
result record back whole (text + SHA-256) in the job's report. That report is a `detached-reported`
act on the Work, written by the Mentis server itself (`reported_by: mentis-job`; no token can
write one). The acceptance gate (`tools/env/acceptance.py`, `acceptance.ci.records` in
environments.json) reads a JSONL file on the release machine. This tool joins the two:

    python tools/env/ci_from_job.py --brain <Brain dir> [--records FILE] [--operation OP ...]
                                    [--record-path .local-ci/ci-record.jsonl] [--dry-run]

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
  Windows x64 record from a Windows x64 node, never from elsewhere).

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
import sys

HERE = pathlib.Path(__file__).resolve().parent
REPORTED_BY = "mentis-job"
DEFAULT_RECORD_PATH = ".local-ci/ci-record.jsonl"
RECENT_REPORTS = 500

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


def checked(report_act: str, report: dict, job: dict, carried: dict) -> dict:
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
    result = (report.get("result") or "").lower()
    via = {"kind": REPORTED_BY, "operation": op, "report_act": report_act,
           "node": (report.get("job") or {}).get("node"), "job_result": result,
           "record_sha256": digest,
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


def default_records():
    try:
        doc = json.loads((HERE / "environments.json").read_text("utf-8"))
    except (OSError, ValueError):
        return None
    path = ((doc.get("acceptance") or {}).get("ci") or {}).get("records")
    return pathlib.Path(path) if path else None


def main(argv=None) -> int:
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--brain", required=True, help="the Brain directory (its corpus.db), opened read-only")
    p.add_argument("--records", help="the gate's CI records file (default: environments.json acceptance.ci.records)")
    p.add_argument("--operation", action="append", default=[], help="a job's operation id (repeatable)")
    p.add_argument("--record-path", default=DEFAULT_RECORD_PATH,
                   help=f"the relative path the job declared in `records` (default {DEFAULT_RECORD_PATH})")
    p.add_argument("--dry-run", action="store_true", help="say what would be appended; append nothing")
    a = p.parse_args(argv)
    records = pathlib.Path(a.records) if a.records else default_records()
    if records is None:
        print("ci_from_job: no --records and environments.json names no acceptance.ci.records", file=sys.stderr)
        return 2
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
                doc = checked(act_id, report, armed_job(con, op), carried)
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

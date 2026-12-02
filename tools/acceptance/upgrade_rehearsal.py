"""Rehearses a Brain's upgrade to this release's schema on ONE disposable copy, interrupted once.

    python tools/acceptance/upgrade_rehearsal.py --source <brain> --work <new dir> --out <report.json>
        [--migrator python|rust] [--code <release code>] [--mentis <mentis binary>]
        [--credential <owner-auth.json>] [--expect-from 2] [--expect-to 6]
        [--interrupt-after <seconds>] [--interrupt-wal-mb <MB>]

1. Copies the source READ-ONLY: `corpus.db` through SQLite's backup API from a `mode=ro`
   connection (one consistent moment, safe beside a live server), `artifacts/` with robocopy
   (rsync-free copy elsewhere), and the files beside them. The source is never opened for writing.
2. Reads what the copy holds: schema ledger, every record row (a digest per table), the files.
3. Starts the migration and kills it part way. The Brain must be exactly where it was.
4. Runs the migration again to completion, then checks: the schema, integrity, foreign keys and
   the hash chain; every earlier record row unchanged and what the upgrade appended; the files and
   the owner credential unchanged; and the erasure guarantees (`remediate-erasure --verify-only`).
5. Deletes the copy, whatever happened. One copy at a time: a second run on the same work folder's
   parent refuses while a copy is there.

Exit 0 only when every check passed. A kill that lands after the commit proves nothing about
interruption and fails that check: choose an earlier `--interrupt-after`.

Run it with the Python that serves the release (3.12). The coordinator runs it on the production
Brain; it was prepared on a fixture (`tools/acceptance/upgrade_fixture.py`).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import sqlite3
import stat
import subprocess
import sys
import time
from pathlib import Path

DB = "corpus.db"
MARKER = ".upgrade-rehearsal-copy"
RECORD_TABLES = ("entry", "operational", "delivery", "erasure")
#: what is the database's own, or a process's: compared through the record, not as files
NOT_FILES = (DB, DB + "-wal", DB + "-shm", MARKER)
SIDE_FOLDERS = ("presentation", "derived", "instances")


class Failed(Exception):
    pass


def say(line: str) -> None:
    print(f"[{time.strftime('%H:%M:%S')}] {line}", flush=True)


def read_only(db: Path) -> sqlite3.Connection:
    return sqlite3.connect(f"file:{db.resolve().as_posix()}?mode=ro", uri=True, timeout=60)


# -- the copy --------------------------------------------------------------------------------

def tree_bytes(root: Path) -> int:
    return sum(p.stat().st_size for p in root.rglob("*") if p.is_file())


def copy_tree(source: Path, target: Path) -> None:
    """A read of `source` only. robocopy on Windows (long paths, many small files)."""
    if os.name == "nt":
        done = subprocess.run(
            ["robocopy", str(source), str(target), "/E", "/MT:16", "/R:1", "/W:1",
             "/NFL", "/NDL", "/NJH", "/NP"], capture_output=True, text=True)
        if done.returncode >= 8:
            raise Failed(f"robocopy {source} -> {target} failed ({done.returncode}): "
                         f"{done.stdout[-800:]}")
    else:
        shutil.copytree(source, target, dirs_exist_ok=True)


def make_copy(source: Path, work: Path) -> Path:
    if not (source / DB).is_file():
        raise Failed(f"no Brain at {source}")
    source, work = source.resolve(), work.resolve()
    if work == source or source in work.parents or work in source.parents:
        raise Failed("the work folder must be outside the source Brain")
    if work.exists():
        raise Failed(f"{work} exists: the copy goes to a new folder")
    work.parent.mkdir(parents=True, exist_ok=True)
    held = sorted(str(p.parent) for p in work.parent.glob(f"*/{MARKER}"))
    if held:
        raise Failed(f"one copy at a time: a rehearsal copy is already at {held}")
    # the copy, its migration (the index is built beside the record) and the verification
    need = 5 * (source / DB).stat().st_size + tree_bytes(source / "artifacts")
    free = shutil.disk_usage(work.parent).free
    if free < need:
        raise Failed(f"{free} bytes free at {work.parent}; the rehearsal needs {need}")
    brain = work / "brain"
    brain.mkdir(parents=True)
    (work / MARKER).write_text(str(source), encoding="utf-8")
    for entry in source.iterdir():
        # the database comes through the backup API; locks and logs belong to the server
        if entry.name.startswith(DB) or entry.name.startswith(".mentis."):
            continue
        if entry.is_dir():
            if entry.name == "artifacts" or entry.name in SIDE_FOLDERS:
                copy_tree(entry, brain / entry.name)
        else:
            shutil.copy2(entry, brain / entry.name)
    say("copying corpus.db through the backup API from a read-only connection")
    reading = read_only(source / DB)
    writing = sqlite3.connect(brain / DB)
    try:
        reading.backup(writing)
        writing.execute("PRAGMA journal_mode=WAL")
    finally:
        writing.close()
        reading.close()
    for path in brain.rglob("*"):
        if path.is_file():
            os.chmod(path, path.stat().st_mode | stat.S_IWRITE)
    return brain


def remove_copy(work: Path) -> None:
    if not (work / MARKER).is_file():
        return

    def writable(function, path, _):
        os.chmod(path, stat.S_IWRITE)
        function(path)

    # the marker goes last, so a removal cut short still reads as a copy that is there
    for entry in work.iterdir():
        if entry.name == MARKER:
            continue
        if entry.is_dir():
            shutil.rmtree(entry, onerror=writable)
        else:
            os.chmod(entry, stat.S_IWRITE)
            entry.unlink()
    (work / MARKER).unlink()
    work.rmdir()


# -- what the Brain holds ---------------------------------------------------------------------

def schema(brain: Path) -> list[str]:
    db = read_only(brain / DB)
    try:
        return [i for (i,) in db.execute("SELECT id FROM schema_migration ORDER BY seq")]
    finally:
        db.close()


def record(brain: Path, bounds: dict | None = None) -> dict:
    """Per record table: its columns, rows up to the bound and their digest, and the last seq."""
    db = read_only(brain / DB)
    out = {}
    try:
        present = {n for (n,) in db.execute("SELECT name FROM sqlite_master WHERE type='table'")}
        for table in RECORD_TABLES:
            if table not in present:
                continue
            columns = [r[1] for r in db.execute(f"PRAGMA table_info({table})")]
            if bounds and table in bounds:
                columns = bounds[table]["columns"]
            order = "seq" if "seq" in columns else "rowid"
            query = f"SELECT {order}, {', '.join(columns)} FROM {table}"
            args: tuple = ()
            if bounds and table in bounds:
                query += f" WHERE {order} <= ?"
                args = (bounds[table]["last"],)
            digest, count, last = hashlib.sha256(), 0, 0
            for row in db.execute(query + f" ORDER BY {order}", args):
                digest.update(repr(row[1:]).encode("utf-8", "surrogatepass"))
                count, last = count + 1, row[0]
            total = db.execute(f"SELECT COUNT(*) FROM {table}").fetchone()[0]
            out[table] = {"columns": columns, "rows": count, "total": total, "last": last,
                          "sha256": digest.hexdigest()}
    finally:
        db.close()
    return out


def counts(brain: Path) -> dict:
    """What a person would count: Conversations, posts, Participants, permanent deletions."""
    db = read_only(brain / DB)
    try:
        kinds = dict(db.execute(
            "SELECT def_name, COUNT(*) FROM entry WHERE family = 'entry' AND link_relation IS NULL "
            "AND def_name IN ('conversation', 'contribution', 'participant') GROUP BY def_name"))
        kinds["admissions"] = db.execute(
            "SELECT COUNT(*) FROM entry WHERE family = 'admission'").fetchone()[0]
        kinds["permanent_deletions"] = db.execute(
            "SELECT COUNT(*) FROM operational WHERE act = 'conversation-deleted'").fetchone()[0]
    finally:
        db.close()
    return kinds


def files(brain: Path) -> dict:
    """Every file beside the database: stored files by name and size (they are named by their
    digest), the rest by content."""
    out = {}
    for path in sorted(brain.rglob("*")):
        relative = path.relative_to(brain).as_posix()
        if not path.is_file() or path.name.startswith(".mentis.") or relative in NOT_FILES \
                or relative.startswith("instances/" + DB):
            continue
        if relative.startswith("artifacts/"):
            out[relative] = path.stat().st_size
        else:
            out[relative] = hashlib.sha256(path.read_bytes()).hexdigest()
    return out


def file_digest(path: Path | None) -> str | None:
    return None if path is None else hashlib.sha256(path.read_bytes()).hexdigest()


# -- the release's own tools ------------------------------------------------------------------

def release_python(a, script: str, *args: str) -> dict:
    """`script` under the release's code, its last line of output as JSON."""
    done = subprocess.run(
        [sys.executable, "-B", "-X", "utf8", "-c", script, *args], cwd=a.code,
        capture_output=True, text=True, encoding="utf-8",
        env={**os.environ, "PYTHONPATH": str(a.code), "PYTHONDONTWRITEBYTECODE": "1"})
    if done.returncode:
        raise Failed(f"release check failed: {done.stderr.strip()[-1500:]}")
    return json.loads(done.stdout.strip().splitlines()[-1])


VERIFY = ("import json, sys\nfrom mentis.spine import migrations as M\n"
          "print(json.dumps(M.verify(sys.argv[1]), default=str))")
PLAN = ("import json, sys\nfrom mentis.spine import migrations as M\n"
        "st = M.status_of(sys.argv[1])\n"
        "print(json.dumps({'state': st.state, 'version': st.version}))")
ERASURE = ("import json, sys\nfrom mentis.spine import remediation as R\n"
           "print(json.dumps(R.remediate(sys.argv[1], verify_only=True, scratch=sys.argv[2]), "
           "default=str))")


def migration(a, brain: Path) -> list[str]:
    if a.migrator == "rust":
        return [str(a.mentis), "brain", "migrate", "--brain", str(brain)]
    # what the release tool runs (`mentis_env.switch`)
    return [sys.executable, "-B", "-X", "utf8", "-m", "mentis.migrate", str(brain), "--apply",
            "--allow-breaking"]


def run_migration(a, brain: Path, log: Path, interrupt: bool) -> dict:
    wal = brain / (DB + "-wal")
    started = time.monotonic()
    killed = None
    with open(log, "wb") as output:
        process = subprocess.Popen(
            migration(a, brain), cwd=a.code if a.migrator == "python" else None,
            stdout=output, stderr=subprocess.STDOUT,
            env={**os.environ, "PYTHONPATH": str(a.code), "PYTHONDONTWRITEBYTECODE": "1"})
        while process.poll() is None:
            elapsed = time.monotonic() - started
            try:
                size = wal.stat().st_size
            except OSError:
                size = 0
            if interrupt and killed is None:
                if a.interrupt_after is not None and elapsed >= a.interrupt_after:
                    killed = f"after {elapsed:.2f} s"
                elif a.interrupt_wal_mb and size >= a.interrupt_wal_mb * 1_000_000:
                    killed = f"with the write-ahead log at {size} bytes, after {elapsed:.2f} s"
                if killed:
                    process.kill()
            if elapsed > a.timeout:
                process.kill()
                raise Failed(f"the migration ran longer than {a.timeout} s")
            time.sleep(0.01)
    return {"seconds": round(time.monotonic() - started, 2), "exit": process.returncode,
            "killed": killed, "output": log.read_text(encoding="utf-8", errors="replace")[-2000:]}


# -- the rehearsal ----------------------------------------------------------------------------

def rehearse(a) -> dict:
    report: dict = {"source": str(a.source), "migrator": a.migrator, "code": str(a.code),
                    "checks": {}, "started": time.strftime("%Y-%m-%dT%H:%M:%S%z")}
    checks = report["checks"]

    def check(name: str, ok: bool, found=None) -> None:
        checks[name] = {"ok": bool(ok), "found": found}
        say(f"{'ok  ' if ok else 'FAIL'} {name}")

    credential = file_digest(a.credential)
    try:
        brain = make_copy(a.source, a.work)
        report["copy_bytes"] = tree_bytes(brain)
        before_schema, before_files, held = schema(brain), files(brain), counts(brain)
        before = record(brain)
        report.update(schema_before=before_schema, counts_before=held,
                      files=len(before_files), record_before=before)
        check("the copy starts at the expected schema", len(before_schema) == a.expect_from,
              before_schema)
        if len(before_schema) >= a.expect_to:
            raise Failed("the copy is already at the target schema: nothing to rehearse")
        verified = release_python(a, VERIFY, str(brain))
        report["verify_before"] = verified
        check("the copy is sound before the upgrade",
              (verified.get("chain") or {}).get("intact") is True, verified.get("problems"))

        say("migrating, to be killed part way")
        cut = run_migration(a, brain, a.work / "interrupted.log", interrupt=True)
        report["interrupted"] = cut
        left = schema(brain)
        check("the kill fell before the commit",
              cut["killed"] is not None and left == before_schema,
              {"killed": cut["killed"], "schema": left, "seconds": cut["seconds"]})
        check("the interrupted Brain holds every row as before",
              record(brain, before) == {t: {**v} for t, v in before.items()}
              and counts(brain) == held, None)
        check("the interrupted Brain's files are unchanged", files(brain) == before_files, None)

        say("migrating again, to completion")
        done = run_migration(a, brain, a.work / "completed.log", interrupt=False)
        report["completed"] = done
        check("the second run completes", done["exit"] == 0, done["output"][-600:])
        after_schema = schema(brain)
        report["schema_after"] = after_schema
        check("the Brain is at the target schema", len(after_schema) == a.expect_to,
              after_schema)
        status = release_python(a, PLAN, str(brain))
        check("the release opens it", str(status.get("state", "")).startswith("open"), status)
        verified = release_python(a, VERIFY, str(brain))
        report["verify_after"] = verified
        check("integrity, foreign keys, chain and triggers",
              (verified.get("chain") or {}).get("intact") is True and not verified.get("problems"),
              verified.get("problems"))
        again = record(brain, before)
        unchanged = {t: (again[t]["sha256"], again[t]["rows"])
                     == (before[t]["sha256"], before[t]["rows"]) for t in before}
        check("every earlier record row is unchanged", all(unchanged.values()), unchanged)
        now = record(brain)
        report["appended"] = {t: now[t]["total"] - before.get(t, {}).get("total", 0)
                              for t in now}
        report["counts_after"] = counts(brain)
        check("counts are unchanged", report["counts_after"] == held,
              {"before": held, "after": report["counts_after"]})
        after_files = files(brain)
        changed = sorted(k for k in set(before_files) | set(after_files)
                         if before_files.get(k) != after_files.get(k))
        check("stored files and the files beside the database are unchanged", not changed,
              changed[:20])
        say("erasure verification")
        scratch = a.work / "scratch"
        scratch.mkdir()
        erasure = release_python(a, ERASURE, str(brain), str(scratch))
        report["erasure"] = erasure
        failing = sorted(k for k, v in (erasure.get("checks") or {}).items() if not v.get("ok"))
        check("erasure guarantees hold on the upgraded Brain",
              bool(erasure.get("checks")) and not failing, failing)
        check("the migration finished again is a no-op",
              run_migration(a, brain, a.work / "again.log", interrupt=False)["exit"] == 0
              and record(brain) == now, None)
        source_now = schema(a.source)
        check("the source still holds its own schema", source_now == before_schema, source_now)
    except Failed as why:
        check("the rehearsal ran to its end", False, str(why))
    finally:
        if a.credential is not None:
            check("the owner credential file is unchanged",
                  file_digest(a.credential) == credential, str(a.credential))
        remove_copy(a.work)
        check("the copy is deleted", not a.work.exists(), str(a.work))
    report["passed"] = all(c["ok"] for c in checks.values())
    report["ended"] = time.strftime("%Y-%m-%dT%H:%M:%S%z")
    return report


def main(argv=None) -> int:
    here = Path(__file__).resolve().parents[2]
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--source", type=Path, required=True, help="the Brain to copy (read only)")
    ap.add_argument("--work", type=Path, required=True, help="a new folder for the one copy")
    ap.add_argument("--out", type=Path, required=True, help="the report (JSON)")
    ap.add_argument("--code", type=Path, default=here, help="the release's code folder")
    ap.add_argument("--migrator", choices=("python", "rust"), default="python")
    ap.add_argument("--mentis", type=Path, help="the release's mentis binary (--migrator rust)")
    ap.add_argument("--credential", type=Path, help="the owner credential file to leave alone")
    ap.add_argument("--expect-from", type=int, default=2)
    ap.add_argument("--expect-to", type=int, default=6)
    ap.add_argument("--interrupt-after", type=float, help="kill after this many seconds")
    ap.add_argument("--interrupt-wal-mb", type=float, default=20.0,
                    help="kill once the write-ahead log holds this many MB (0: only by time)")
    ap.add_argument("--timeout", type=float, default=1800.0)
    a = ap.parse_args(argv)
    if a.migrator == "rust" and not (a.mentis and a.mentis.is_file()):
        ap.error("--migrator rust needs --mentis <the mentis binary>")
    a.code = a.code.resolve()
    report = rehearse(a)
    a.out.parent.mkdir(parents=True, exist_ok=True)
    a.out.write_text(json.dumps(report, indent=1, default=str) + "\n", encoding="utf-8")
    passed = sum(c["ok"] for c in report["checks"].values())
    say(f"{'PASSED' if report['passed'] else 'FAILED'}: {passed}/{len(report['checks'])} checks; "
        f"report {a.out}")
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())

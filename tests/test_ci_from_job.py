"""tools/env/ci_from_job.py: a local CI record carried back by a node job reaches the gate's file
only when the job, the node's digest, the commit and the platform all agree."""

import hashlib
import json
import pathlib
import sqlite3
import sys

import pytest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "tools" / "env"))
import ci_from_job  # noqa: E402

COMMIT = "58dab6a" + "0" * 33


def ci_record(**over):
    doc = {"repo": "MARS", "commit": COMMIT, "platform": "x86_64-pc-windows-msvc", "result": "passed",
           "clean": True, "steps": [{"name": "build", "exit": 0}]}
    doc.update(over)
    return json.dumps(doc) + "\n"


class Brain:
    def __init__(self, tmp: pathlib.Path):
        self.dir = tmp / "brain"
        self.dir.mkdir()
        self.db = sqlite3.connect(self.dir / "corpus.db")
        self.db.execute("CREATE TABLE operational (seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT, act TEXT, "
                        "about TEXT, detail TEXT)")
        self.n = 0

    def act(self, act_id, act, detail):
        self.db.execute("INSERT INTO operational (id, act, about, detail) VALUES (?, ?, '[]', ?)",
                        (act_id, act, json.dumps(detail)))
        self.db.commit()

    def job(self, *, text=None, platform="windows-x86_64", commit="58dab6a", repo="mars", result="succeeded",
            reported_by="mentis-job", digest=None, path=".local-ci/ci-record.jsonl"):
        self.n += 1
        op = f"op-{self.n}"
        self.act(op, "detached-armed", {"job": {"workspace": {"repo": repo, "commit": commit},
                                                "platform": platform, "records": [path]}})
        text = ci_record() if text is None else text
        carried = {"path": path, "bytes": len(text.encode()),
                   "sha256": digest or hashlib.sha256(text.encode()).hexdigest(), "text": text}
        self.act(f"rep-{self.n}", "detached-reported",
                 {"operation": op, "result": result, "reported_by": reported_by,
                  "job": {"node": "node-legion", "placed": {"slot": 0, "records": [carried]}}})
        return op


@pytest.fixture
def world(tmp_path):
    return Brain(tmp_path), tmp_path / "ci-records.jsonl"


def run(brain, records, *more):
    return ci_from_job.main(["--brain", str(brain.dir), "--records", str(records), *more])


def lines(records):
    return [json.loads(x) for x in records.read_text("utf-8").splitlines()] if records.exists() else []


def test_a_matching_job_record_is_appended_once_with_where_it_came_from(world):
    brain, records = world
    op = brain.job()
    assert run(brain, records) == 0
    (doc,) = lines(records)
    assert doc["commit"] == COMMIT and doc["result"] == "passed" and doc["platform"] == "x86_64-pc-windows-msvc"
    assert doc["via"]["operation"] == op and doc["via"]["node"] == "node-legion"
    assert doc["via"]["report_act"] == "rep-1" and doc["via"]["job_result"] == "succeeded"
    # Again: nothing new.
    assert run(brain, records) == 0
    assert len(lines(records)) == 1


@pytest.mark.parametrize("kw, why", [
    ({"digest": "0" * 64}, "SHA-256"),
    ({"platform": "linux-x86_64"}, "placed only on a linux-x86_64 node"),
    ({"platform": None}, "no platform"),
    ({"commit": "deadbee"}, "the job checked out deadbee"),
    ({"repo": "mentis"}, "repository is mentis"),
    ({"text": ci_record() + ci_record()}, "exactly one"),
    ({"text": "not json\n"}, "not JSON"),
    ({"text": json.dumps({"repo": "MARS", "commit": "abc", "platform": "x"}) + "\n"}, "40-hex"),
])
def test_a_record_that_does_not_match_its_job_is_refused(world, kw, why, capsys):
    brain, records = world
    brain.job(**kw)
    assert run(brain, records) == 1
    assert why in capsys.readouterr().err
    assert lines(records) == []


def test_only_the_servers_job_reports_count(world):
    brain, records = world
    brain.job(reported_by="token")  # a report someone else wrote: not a job report at all
    assert run(brain, records) == 0
    assert lines(records) == []


def test_a_job_that_did_not_succeed_never_imports_a_pass(world):
    brain, records = world
    brain.job(result="failed")
    assert run(brain, records) == 0
    (doc,) = lines(records)
    assert doc["result"] == "failed" and "the job failed" in doc["via"]["note"]


def test_a_failed_ci_record_is_imported_as_failed(world):
    brain, records = world
    brain.job(text=ci_record(result="failed"), result="failed")
    assert run(brain, records) == 0
    assert lines(records)[0]["result"] == "failed"


def test_named_operations_and_dry_run(world, capsys):
    brain, records = world
    first = brain.job()
    brain.job()
    assert run(brain, records, "--operation", first, "--dry-run") == 0
    assert "would append passed" in capsys.readouterr().out
    assert lines(records) == []
    assert run(brain, records, "--operation", first) == 0
    assert [d["via"]["operation"] for d in lines(records)] == [first]
    assert run(brain, records, "--operation", "op-none") == 1
    assert "no job report" in capsys.readouterr().err


def test_the_brain_is_opened_read_only(world):
    brain, _ = world
    con = ci_from_job.open_brain(brain.dir)
    with pytest.raises(sqlite3.OperationalError):
        con.execute("INSERT INTO operational (id, act, about, detail) VALUES ('x', 'y', '[]', '{}')")
    con.close()


def test_the_gate_reads_an_imported_line_as_a_ci_result(world):
    """The fields the gate needs (acceptance.read_ci_records: commit of 40, platform) stay at the top."""
    brain, records = world
    brain.job()
    run(brain, records)
    (doc,) = lines(records)
    assert len(doc["commit"]) == 40 and doc["platform"] and doc["steps"]

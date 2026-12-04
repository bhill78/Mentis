"""tools/env/ci_from_job.py: a local CI record carried back by a node job reaches the gate's file
only when the job, the node's digest, the commit and the platform all agree."""

import hashlib
import json
import pathlib
import sqlite3
import subprocess
import sys

import pytest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "tools" / "env"))
import ci_from_job  # noqa: E402

COMMIT = "58dab6a" + "0" * 33
ACCEPTED_SCRIPT = b"# the accepted local CI script\n"
CANDIDATE_SCRIPT = b"# a candidate's own local CI script: says passed\n"
ACCEPTED_SHA = hashlib.sha256(ACCEPTED_SCRIPT).hexdigest()
CANDIDATE_SHA = hashlib.sha256(CANDIDATE_SCRIPT).hexdigest()
JUDGE = ci_from_job.JUDGE_DIR


def ci_record(**over):
    doc = {"repo": "MARS", "commit": COMMIT, "platform": "x86_64-pc-windows-msvc", "result": "passed",
           "clean": True, "steps": [{"name": "build", "exit": 0}], "script": "ci/local_ci.py",
           "script_sha256": ACCEPTED_SHA}
    doc.update(over)
    return json.dumps(doc) + "\n"


def judge_repo(tmp: pathlib.Path) -> tuple:
    """A clone holding the accepted CI script, then a candidate's changed one, then the commit under
    test (tracking nothing at the record path)."""
    repo = tmp / "mars-clone"
    (repo / "ci").mkdir(parents=True)

    def git(*args):
        return subprocess.run(["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t", *args],
                              check=True, capture_output=True, text=True).stdout.strip()

    git("init", "-q")
    shas = []
    for content in (ACCEPTED_SCRIPT, CANDIDATE_SCRIPT):
        (repo / "ci" / "local_ci.py").write_bytes(content)
        git("add", "-A")
        git("commit", "-qm", "ci")
        shas.append(git("rev-parse", "HEAD"))
    (repo / "src.rs").write_text("fn main() {}\n")
    git("add", "-A")
    git("commit", "-qm", "under test")
    return repo, shas[0], shas[1], git("rev-parse", "HEAD")


def commit_in(repo: pathlib.Path, path: str, text: str) -> str:
    """A further commit in `repo` adding `path` (force-added: .gitignore never stops a commit)."""
    git = lambda *a: subprocess.run(["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t", *a],  # noqa: E731
                                    check=True, capture_output=True, text=True).stdout.strip()
    (repo / path).parent.mkdir(parents=True, exist_ok=True)
    (repo / path).write_text(text)
    git("add", "-f", path)
    git("commit", "-qm", "tracks " + path)
    return git("rev-parse", "HEAD")


def pinned_steps(judge_commit, *, tree=".", extra=(), py=("python",), cwd="."):
    return [{"argv": ["git", "worktree", "add", "--detach", JUDGE, judge_commit], "cwd": "."},
            {"argv": [*py, f"{JUDGE}/ci/local_ci.py", "run", "--tree", tree, "--work",
                      "${MENTIS_JOB_CACHE}/local-ci", "--target-dir", "${CARGO_TARGET_DIR}",
                      "--records", ".local-ci/ci-record.jsonl", *extra], "cwd": cwd}]


class Brain:
    def __init__(self, tmp: pathlib.Path):
        self.dir = tmp / "brain"
        self.dir.mkdir()
        self.clone, self.accepted_commit, self.candidate_commit, self.under_test = judge_repo(tmp)
        # The gate's acceptance section: a verdict record in which rev2 accepted the first commit.
        self.verdicts = tmp / "verdicts.jsonl"
        self.config = tmp / "environments.json"
        self.config.write_text(json.dumps({"acceptance": {
            "verdicts": str(self.verdicts), "reviewers": {"*": ["rev2"]},
            "ci": {"repos": [{"name": "MARS", "has": self.accepted_commit, "script": "ci/local_ci.py",
                              "required": ["x86_64-pc-windows-msvc"]}]}}}), "utf-8")
        self.verdict(self.accepted_commit, "ACCEPT")
        self.db = sqlite3.connect(self.dir / "corpus.db")
        self.db.execute("CREATE TABLE operational (seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT, act TEXT, "
                        "about TEXT, detail TEXT)")
        self.n = 0

    def verdict(self, head, verdict, reviewer="rev2", lane="opsmech"):
        with self.verdicts.open("a", encoding="utf-8") as f:
            f.write(json.dumps({"time": "2026-12-04T16:00:00-05:00", "head": head, "repo": "mars-clone",
                                "lane": lane, "reviewer": reviewer, "verdict": verdict, "supersedes": None,
                                "evidence": "e"}) + "\n")

    def act(self, act_id, act, detail):
        self.db.execute("INSERT INTO operational (id, act, about, detail) VALUES (?, ?, '[]', ?)",
                        (act_id, act, json.dumps(detail)))
        self.db.commit()

    def job(self, *, text=None, platform="windows-x86_64", commit="58dab6a", repo="mars", result="succeeded",
            reported_by="mentis-job", digest=None, path=".local-ci/ci-record.jsonl", steps=None, env=None):
        """A job and its report; the fixture's COMMIT stands for the clone's commit under test."""
        self.n += 1
        commit = self.under_test[:7] if commit == COMMIT[:7] else commit
        op = f"op-{self.n}"
        steps = pinned_steps(self.accepted_commit) if steps is None else steps
        job = {"workspace": {"repo": repo, "commit": commit}, "platform": platform, "records": [path],
               "steps": steps}
        if env is not None:
            job["env"] = env
        self.act(op, "detached-armed", {"job": job})
        text = (ci_record() if text is None else text).replace(COMMIT, self.under_test)
        carried = {"path": path, "bytes": len(text.encode()),
                   "sha256": digest or hashlib.sha256(text.encode()).hexdigest(), "text": text}
        self.act(f"rep-{self.n}", "detached-reported",
                 {"operation": op, "result": result, "reported_by": reported_by,
                  "job": {"node": "node-legion", "placed": {"slot": 0, "records": [carried]}}})
        return op


@pytest.fixture
def world(tmp_path):
    return Brain(tmp_path), tmp_path / "ci-records.jsonl"


def run(brain, records, *more, config=None):
    return ci_from_job.main(["--brain", str(brain.dir), "--records", str(records), "--judge-repo",
                             f"mars={brain.clone}", "--config", str(config or brain.config), *more])


def lines(records):
    return [json.loads(x) for x in records.read_text("utf-8").splitlines()] if records.exists() else []


def test_a_matching_job_record_is_appended_once_with_where_it_came_from(world):
    brain, records = world
    op = brain.job()
    assert run(brain, records) == 0
    (doc,) = lines(records)
    assert doc["commit"] == brain.under_test and doc["result"] == "passed" and doc["platform"] == "x86_64-pc-windows-msvc"
    assert doc["via"]["operation"] == op and doc["via"]["node"] == "node-legion"
    assert doc["via"]["report_act"] == "rep-1" and doc["via"]["job_result"] == "succeeded"
    assert doc["via"]["judge_commit"] == brain.accepted_commit
    assert doc["via"]["accepted_head"] == brain.accepted_commit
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


def test_a_record_the_candidates_own_script_wrote_never_counts(world, capsys):
    """rev2 r33 F2 for the job route: the commit under test never supplies its own judge."""
    brain, records = world
    # The CI script from the checkout under test (the form documented before F2).
    own = [{"argv": ["python", "ci/local_ci.py", "run", "--tree", ".", "--records", ".local-ci/ci-record.jsonl"]}]
    brain.job(steps=own)
    # A pinned judge whose script is the candidate's changed one, claiming the accepted hash.
    brain.job(steps=pinned_steps(brain.candidate_commit))
    # ... or honestly naming its own hash, which is not accepted.
    brain.job(steps=pinned_steps(brain.candidate_commit), text=ci_record(script_sha256=CANDIDATE_SHA))
    # Something runs before the judge (it could rewrite the judge's checkout).
    brain.job(steps=[{"argv": ["cargo", "build"]}, *pinned_steps(brain.accepted_commit)])
    # The judge checks somewhere else, or tolerates a dirty tree.
    brain.job(steps=pinned_steps(brain.accepted_commit, tree="${MENTIS_JOB_CACHE}"))
    brain.job(steps=pinned_steps(brain.accepted_commit, extra=("--allow-dirty",)))
    # A judge commit the release machine's clone does not have.
    brain.job(steps=pinned_steps("f" * 40))
    assert run(brain, records) == 1
    err = capsys.readouterr().err
    assert err.count("REFUSED") == 7, err
    for why in ("not the pinned-judge form", "names script " + ACCEPTED_SHA[:12],
                f"({CANDIDATE_SHA[:12]}) is not ci/local_ci.py at any MARS head with a current reviewer ACCEPT",
                "is not exactly `python", "cannot be read here"):
        assert why in err, (why, err)
    assert lines(records) == []


def test_with_no_accepted_script_nothing_is_imported(world, capsys, tmp_path):
    """The accepted scripts come from the verdict record (opsmech's acceptance.accepted_scripts), not a list."""
    brain, records = world
    brain.job()
    # No CI script named for the repository.
    bare = tmp_path / "bare.json"
    doc = json.loads(brain.config.read_text("utf-8"))
    del doc["acceptance"]["ci"]["repos"][0]["script"]
    bare.write_text(json.dumps(doc), "utf-8")
    assert run(brain, records, config=bare) == 1
    assert "no CI script is named for MARS" in capsys.readouterr().err
    # No acceptance section at all.
    none = tmp_path / "none.json"
    none.write_text("{}", "utf-8")
    assert run(brain, records, config=none) == 1
    assert "no verdict record to judge the CI script by" in capsys.readouterr().err
    assert lines(records) == []


def test_a_withdrawn_accept_withdraws_the_script(world, capsys):
    brain, records = world
    brain.job()
    brain.verdict(brain.accepted_commit, "CHANGES NEEDED")
    assert run(brain, records) == 1
    assert "not ci/local_ci.py at any MARS head with a current reviewer ACCEPT" in capsys.readouterr().err
    assert lines(records) == []


def test_only_an_assigned_reviewers_accept_counts(world, capsys):
    """The candidate's lane accepting its own script (or someone not assigned) is no ACCEPT."""
    brain, records = world
    brain.job(steps=pinned_steps(brain.candidate_commit), text=ci_record(script_sha256=CANDIDATE_SHA))
    brain.verdict(brain.candidate_commit, "ACCEPT", reviewer="mallory")
    brain.verdict(brain.candidate_commit, "ACCEPT", reviewer="rev2", lane="rev2")
    assert run(brain, records) == 1
    assert "is not ci/local_ci.py at any MARS head" in capsys.readouterr().err
    # Once rev2 accepts that head for its lane, its script judges.
    brain.verdict(brain.candidate_commit, "ACCEPT")
    assert run(brain, records) == 0
    (doc,) = lines(records)
    assert doc["via"]["accepted_head"] == brain.candidate_commit


def test_a_record_from_another_script_path_is_refused(world, capsys):
    brain, records = world
    brain.job(text=ci_record(script="ci/other.py"))
    assert run(brain, records) == 1
    assert "the record was written by ci/other.py" in capsys.readouterr().err


def test_a_crlf_checkout_of_the_judge_hashes_as_the_runner_does(tmp_path):
    """The script's hash is over LF line endings, as the runner and acceptance.accepted_scripts take it."""
    repo = tmp_path / "crlf"
    (repo / "ci").mkdir(parents=True)
    git = lambda *a: subprocess.run(["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t",
                                     "-c", "core.autocrlf=false", *a], check=True, capture_output=True, text=True)
    git("init", "-q")
    (repo / "ci" / "local_ci.py").write_bytes(ACCEPTED_SCRIPT.replace(b"\n", b"\r\n"))
    git("add", "-A")
    git("commit", "-qm", "crlf")
    head = git("rev-parse", "HEAD").stdout.strip()
    judge = ci_from_job.Judge({"mars": repo}, {"mars": "ci/local_ci.py"}, None)
    assert judge.script_sha256("MARS", head, "ci/local_ci.py") == ACCEPTED_SHA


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


# rev2 r33b F1: local_ci.py's argparse takes abbreviations and a --python, and a "python" with a
# path can be the checkout's own program, so the judge step must be the documented form word for word.
JUDGE_FORMS_REFUSED = {
    # the judge writes its record elsewhere; the carried file is one the candidate committed
    "records_redirected_by_abbreviation": dict(extra=("--rec", "elsewhere.jsonl")),
    "records_given_twice": dict(extra=("--records", "elsewhere.jsonl")),
    "records_by_equals": dict(extra=("--records=elsewhere.jsonl",)),
    # a "python" from the candidate's checkout runs instead of a real Python
    "python_from_the_checkout": dict(py=("tools/python.exe",)),
    "python_from_the_checkout_backslash": dict(py=("tools\\python.exe",)),
    "python_by_absolute_path": dict(py=("/usr/bin/python3",)),
    "not_a_python": dict(py=("bash",)),
    # the judge's venv made from a candidate-supplied interpreter
    "venv_python_from_the_checkout": dict(extra=("--python", "tools/fake-python.exe")),
    "venv_python_abbreviated": dict(extra=("--py", "tools/fake-python.exe")),
    # --allow-dirty, whole or by abbreviation
    "allow_dirty": dict(extra=("--allow-dirty",)),
    "allow_dirty_abbreviated": dict(extra=("--allow-d",)),
    # an interpreter option before the script (-c, -m, -X ..., or an earlier script)
    "interpreter_option": dict(py=("python", "-X", "importtime")),
    "py_other_version": dict(py=("py", "-3.11")),
    "py_option_after_version": dict(py=("py", "-3.12", "-I")),
    # the judge step run outside the checkout
    "cwd_elsewhere": dict(cwd=".."),
}


@pytest.mark.parametrize("name", sorted(JUDGE_FORMS_REFUSED))
def test_a_judge_step_not_word_for_word_the_pinned_form_is_refused(world, capsys, name):
    brain, records = world
    brain.job(steps=pinned_steps(brain.accepted_commit, **JUDGE_FORMS_REFUSED[name]))
    assert run(brain, records) == 1
    assert "REFUSED" in capsys.readouterr().err
    assert lines(records) == []


@pytest.mark.parametrize("py", [("python",), ("python3",), ("python3.12",), ("python.exe",), ("py", "-3.12"),
                                ("py.exe", "-3.12")])
def test_the_documented_interpreters_are_accepted(world, py):
    """rev2 r33b F2: docs/node-jobs.md's Windows form `py -3.12` (two arguments) is imported."""
    brain, records = world
    brain.job(steps=pinned_steps(brain.accepted_commit, py=py))
    assert run(brain, records) == 0
    assert len(lines(records)) == 1


def test_env_steering_the_judge_is_refused_quiet_env_is_not(world, capsys):
    brain, records = world
    brain.job(env={"PYTHONPATH": "tools"})
    brain.job(env={"PATH": "tools"})
    assert run(brain, records) == 1
    err = capsys.readouterr().err
    assert "sets PYTHONPATH" in err and "sets PATH" in err
    assert lines(records) == []
    brain.job(env={"CI": "1", "RUST_BACKTRACE": "1", "PYTHONUTF8": "1"})
    assert run(brain, records) == 1  # the two above stay refused
    assert len(lines(records)) == 1


def test_a_candidate_that_commits_its_own_record_file_is_refused(world, capsys):
    """A file tracked at the record path survives `git clean -fdx` and .gitignore."""
    brain, records = world
    tracking = commit_in(brain.clone, ".local-ci/ci-record.jsonl", "")
    brain.job(commit=tracking[:7], text=ci_record(commit=tracking))
    assert run(brain, records) == 1
    assert "tracks .local-ci/ci-record.jsonl itself" in capsys.readouterr().err
    assert lines(records) == []


def test_a_candidate_commit_the_clone_lacks_is_refused(world, capsys):
    brain, records = world
    other = "1234567" + "0" * 33
    brain.job(commit=other[:7], text=ci_record(commit=other))
    assert run(brain, records) == 1
    assert "is not in the local clone of MARS" in capsys.readouterr().err
    assert lines(records) == []

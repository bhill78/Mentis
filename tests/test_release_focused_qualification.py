"""demoE E2-5 (12-06): the release tool's qualification accepted only the configured full-suite job,
word for word; Mentis's focused node job (the changed crate's tests, on this exact tree) was refused
and the coordinator had to compose the evidence-reuse record by hand.

The focused form (`qualification.focused` configured): a passing Mentis node job on THIS tree whose
steps cover every path changed since the nearest first-parent ancestor whose tree has a passing
qualification record qualifies the tree, recorded with both references (the job, and the base
tree's record). A change the job does not cover is refused, naming the paths.
"""

from __future__ import annotations

import hashlib
import json
import pathlib
import sys

import pytest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "tools" / "env"))
import mentis_env as me  # noqa: E402

from tests.test_acceptance_gate import _git, world  # noqa: E402,F401
from tests.test_release_from_run import GATE, rt  # noqa: E402,F401

FOCUSED = {"requires": [], "how": "test"}


def _focused(rt, focused=FOCUSED):
    doc = json.loads(rt.config.read_text("utf-8"))
    if focused is None:
        doc["qualification"].pop("focused", None)
    else:
        doc["qualification"]["focused"] = focused
    rt.config.write_text(json.dumps(doc), "utf-8")
    rt.cfg = me.Config(rt.config)


def _integrate(rt, name, files: dict):
    _git(rt.repo, "checkout", "-q", "-B", name, "test/integration")
    for rel, text in files.items():
        p = rt.repo / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text)
    _git(rt.repo, "add", "-A")
    _git(rt.repo, "commit", "-qm", f"{name} work")
    head = _git(rt.repo, "rev-parse", "HEAD").stdout.strip()
    _git(rt.repo, "checkout", "-q", "test/integration")
    rt.verdict(head, "ACCEPT", lane=name)
    _git(rt.repo, "merge", "--no-ff", "-q", head, "-m", f"integrate {name}")
    r = rt.push()
    assert r.returncode == 0, r.stderr
    return _git(rt.repo, "rev-parse", "HEAD").stdout.strip()


def _tree(rt, c):
    return _git(rt.repo, "rev-parse", f"{c}^{{tree}}").stdout.strip()


def _qualify_by_hand(rt, commit):
    """A passing per-tree record of `commit`'s tree, as the integration scripts write it."""
    tree = _tree(rt, commit)
    top = pathlib.Path(rt.cfg.qualification_doc["records"])
    (top / "logs").mkdir(parents=True, exist_ok=True)
    kept = top / "logs" / f"{tree}-gate-pass.log"
    body = f"== gate log tree {tree}\nall passed\n".encode()
    kept.write_bytes(body)
    with open(top / f"{tree}.jsonl", "a", encoding="utf-8") as f:
        f.write(json.dumps({"at": "2026-12-06T01:00:00", "release": "r-base", "commit": commit, "tree": tree,
                            "result": "pass", "by": "the full gate", "evidence": str(kept),
                            "evidence_sha256": hashlib.sha256(body).hexdigest()}) + "\n")
    return tree


CRATES = {
    "Cargo.toml": '[workspace]\nmembers = ["crates/*"]\n',
    "crates/alpha/Cargo.toml": '[package]\nname = "alpha"\nversion = "0.1.0"\n',
    "crates/alpha/src/lib.rs": "pub fn a() {}\n",
    "crates/beta/Cargo.toml": '[package]\nname = "beta-core"\nversion = "0.1.0"\n',
    "crates/beta/src/lib.rs": "pub fn b() {}\n",
    "tests/test_x.py": "def test_x():\n    pass\n",
    "tools/x.py": "X = 1\n",
}


@pytest.fixture
def fq(rt):
    _focused(rt)
    c0 = _integrate(rt, "crates", CRATES)
    rt.base_tree = _qualify_by_hand(rt, c0)
    rt.c0 = c0
    return rt


def _steps(*argvs):
    return [{"name": f"step {n}", "argv": list(a)} for n, a in enumerate(argvs)]


def test_a_focused_job_covering_the_changed_crate_qualifies_with_both_references(fq, capsys):
    c = _integrate(fq, "fix-alpha", {"crates/alpha/src/lib.rs": "pub fn a() { /* fixed */ }\n"})
    fq.job("opr-focus-1", c, steps=_steps(["cargo", "test", "-p", "alpha", "--locked", "--lib"]), requires=())
    assert fq.release_test(c, "opr-focus-1") == 0, capsys.readouterr().err
    out = json.loads(capsys.readouterr().out)
    assert out["qualified"] is True
    rec = me.qualification_records(fq.cfg, _tree(fq, c))[-1]
    assert rec["result"] == "pass"
    basis = rec["basis"]
    assert basis["form"] == "focused" and basis["job"] == "opr-focus-1"
    assert basis["base"]["tree"] == fq.base_tree and basis["base"]["commit"] == fq.c0
    assert basis["base"]["evidence"] and basis["changed"] == ["crates/alpha/src/lib.rs"]
    kept = pathlib.Path(rec["evidence"]).read_text("utf-8")
    assert _tree(fq, c) in kept and fq.base_tree in kept and "opr-focus-1" in kept
    assert "crates/alpha/src/lib.rs" in kept and "focused" in kept


def test_a_package_is_found_by_its_name_not_its_directory(fq, capsys):
    c = _integrate(fq, "fix-beta", {"crates/beta/src/lib.rs": "pub fn b() { /* fixed */ }\n"})
    fq.job("opr-focus-b", c, steps=_steps(["cargo", "test", "--package=beta-core"]), requires=())
    assert fq.release_test(c, "opr-focus-b") == 0, capsys.readouterr().err


def test_a_change_the_job_did_not_cover_is_refused_and_named(fq, capsys):
    c = _integrate(fq, "fix-both", {"crates/alpha/src/lib.rs": "pub fn a() { 1; }\n",
                                    "crates/beta/src/lib.rs": "pub fn b() { 2; }\n"})
    fq.job("opr-focus-2", c, steps=_steps(["cargo", "test", "-p", "alpha"]), requires=())
    assert fq.release_test(c, "opr-focus-2") == 2
    err = capsys.readouterr().err
    assert "crates/beta/src/lib.rs" in err and "not covered" in err, err
    assert "crates/alpha/src/lib.rs" not in err.split("not covered")[1], err
    assert me.qualification_records(fq.cfg, _tree(fq, c)) == []


def test_a_pytest_step_covers_the_paths_it_names_only(fq, capsys):
    c = _integrate(fq, "fix-py", {"tests/test_x.py": "def test_x():\n    assert 1\n"})
    fq.job("opr-py-1", c, steps=_steps(["python", "-m", "pytest", "-q", "tests/test_x.py::test_x"]), requires=())
    assert fq.release_test(c, "opr-py-1") == 0, capsys.readouterr().err
    c2 = _integrate(fq, "fix-tool", {"tools/x.py": "X = 2\n", "tests/test_x.py": "def test_x():\n    assert 2\n"})
    fq.job("opr-py-2", c2, steps=_steps(["python", "-m", "pytest", "tests/test_x.py"]), requires=())
    assert fq.release_test(c2, "opr-py-2") == 2
    assert "tools/x.py" in capsys.readouterr().err


def test_a_path_named_by_a_step_that_runs_no_tests_covers_nothing(fq, capsys):
    c = _integrate(fq, "fix-cat", {"tools/x.py": "X = 3\n"})
    fq.job("opr-cat", c, steps=_steps(["cat", "tools/x.py"], ["cargo", "build", "-p", "alpha"]), requires=())
    assert fq.release_test(c, "opr-cat") == 2
    assert "tools/x.py" in capsys.readouterr().err


def test_a_cargo_build_or_check_of_the_changed_crate_covers_nothing(fq, capsys):
    c = _integrate(fq, "build-only", {"crates/alpha/src/lib.rs": "pub fn a() { 8; }\n"})
    fq.job("opr-build", c, steps=_steps(["cargo", "build", "-p", "alpha"], ["cargo", "check", "-p", "alpha"]),
           requires=())
    assert fq.release_test(c, "opr-build") == 2
    err = capsys.readouterr().err
    assert "crates/alpha/src/lib.rs" in err and "runs no tests" in err, err


def test_the_workspace_lock_file_is_covered_only_by_a_workspace_run(fq, capsys):
    c = _integrate(fq, "lock", {"Cargo.toml": '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n'})
    fq.job("opr-lock-1", c, steps=_steps(["cargo", "test", "-p", "alpha", "-p", "beta-core"]), requires=())
    assert fq.release_test(c, "opr-lock-1") == 2
    assert "Cargo.toml" in capsys.readouterr().err


def test_without_a_qualified_ancestor_the_focused_form_says_so(rt, capsys):
    _focused(rt)
    c = _integrate(rt, "crates", CRATES)
    rt.job("opr-focus-n", c, steps=_steps(["cargo", "test", "-p", "alpha"]), requires=())
    assert rt.release_test(c, "opr-focus-n") == 2
    err = capsys.readouterr().err
    assert "not the configured qualification gate" in err and "no ancestor" in err, err


def test_a_failed_focused_job_records_a_failure(fq, capsys):
    c = _integrate(fq, "fix-alpha", {"crates/alpha/src/lib.rs": "pub fn a() { 3; }\n"})
    fq.job("opr-focus-f", c, steps=_steps(["cargo", "test", "-p", "alpha"]), requires=(), result="failed",
           exits=(101,))
    assert fq.release_test(c, "opr-focus-f") == 3
    assert me.qualification_records(fq.cfg, _tree(fq, c))[-1]["result"] == "fail"


def test_a_focused_job_on_another_tree_is_refused(fq, capsys):
    c = _integrate(fq, "fix-alpha", {"crates/alpha/src/lib.rs": "pub fn a() { 4; }\n"})
    fq.job("opr-focus-t", fq.c0, steps=_steps(["cargo", "test", "-p", "alpha"]), requires=())
    assert fq.release_test(c, "opr-focus-t") == 2
    assert "evidence only for the tree it ran on" in capsys.readouterr().err


def test_focused_requires_named_by_the_configuration_are_enforced(rt, capsys):
    _focused(rt, {"requires": ["os:linux"]})
    c0 = _integrate(rt, "crates", CRATES)
    _qualify_by_hand(rt, c0)
    c = _integrate(rt, "fix-alpha", {"crates/alpha/src/lib.rs": "pub fn a() { 5; }\n"})
    rt.job("opr-focus-r", c, steps=_steps(["cargo", "test", "-p", "alpha"]), requires=())
    assert rt.release_test(c, "opr-focus-r") == 2
    assert "does not require os:linux" in capsys.readouterr().err


def test_without_the_focused_configuration_only_the_full_gate_qualifies(fq, capsys):
    _focused(fq, None)
    c = _integrate(fq, "fix-alpha", {"crates/alpha/src/lib.rs": "pub fn a() { 6; }\n"})
    fq.job("opr-focus-0", c, steps=_steps(["cargo", "test", "-p", "alpha"]), requires=())
    assert fq.release_test(c, "opr-focus-0") == 2
    assert "not the configured qualification gate" in capsys.readouterr().err


def test_the_full_gate_without_its_requires_is_still_refused_when_focused_is_configured(fq, capsys):
    """B7a stands: the configured gate's own steps on a node without its fixtures do not become a
    focused qualification."""
    c = _integrate(fq, "fix-alpha", {"crates/alpha/src/lib.rs": "pub fn a() { 7; }\n"})
    fq.job("opr-gate-nr", c, steps=GATE, requires=("os:linux",))
    assert fq.release_test(c, "opr-gate-nr") == 2
    assert "does not require fixtures:brain-data" in capsys.readouterr().err


def test_the_real_configuration_enables_the_focused_form():
    cfg = me.Config(pathlib.Path(me.__file__).parent / "environments.json")
    assert isinstance(cfg.qualification_doc.get("focused"), dict)


# -- rev2 run 75 (F1/F2): words that run no test of the change must not cover it ----------------------

def _probe(fq, capsys, name, argvs, change=None):
    c = _integrate(fq, name, change or {"crates/alpha/src/lib.rs": f"pub fn a() {{ /* {name} */ }}\n"})
    fq.job(f"opr-{name}", c, steps=_steps(*argvs), requires=())
    code = fq.release_test(c, f"opr-{name}")
    err = capsys.readouterr().err
    return code, err, me.qualification_records(fq.cfg, _tree(fq, c))


def test_p1_cargo_test_no_run_compiles_only(fq, capsys):
    code, err, recs = _probe(fq, capsys, "norun", [["cargo", "test", "-p", "alpha", "--no-run"]])
    assert code == 2 and recs == [] and "crates/alpha/src/lib.rs" in err and "--no-run" in err, err


def test_p2_cargo_test_list_runs_no_test(fq, capsys):
    for n, harness in enumerate((["--list"], ["--ignored"], ["--exact", "--list"])):
        code, err, recs = _probe(fq, capsys, f"list{n}", [["cargo", "test", "-p", "alpha", "--", *harness]])
        assert code == 2 and recs == [] and "runs no tests" in err, (harness, err)


def test_p3_workspace_exclude_does_not_cover_the_excluded(fq, capsys):
    code, err, recs = _probe(fq, capsys, "exclude", [["cargo", "test", "--workspace", "--exclude", "alpha"]])
    assert code == 2 and recs == [] and "crates/alpha/src/lib.rs" in err, err
    code, err, _ = _probe(fq, capsys, "exclude-eq", [["cargo", "test", "--workspace", "--exclude=alpha"]])
    assert code == 2 and "crates/alpha/src/lib.rs" in err, err


def test_p7_p9_exclude_glob_or_spec_fails_closed(fq, capsys):
    # real cargo excludes by glob and by name@version spec (exit 0, the package not run)
    for i, argv in enumerate([
            ["cargo", "test", "--workspace", "--exclude", "al*"],
            ["cargo", "test", "--workspace", "--exclude=alpha@0.1.0"],
            ["cargo", "test", "--all", "--exclude", "a?pha"],
            ["cargo", "test", "--workspace", "--exclude", "al[p]ha"],
            ["cargo", "test", "--workspace", "--exclude", "no-such-pkg"]]):
        code, err, recs = _probe(fq, capsys, f"exodd{i}", [argv])
        assert code == 2 and recs == [] and "not exactly a package name" in err, (argv, err)


def test_an_exclusion_keeps_the_other_packages_but_not_the_workspace_files(fq, capsys):
    code, err, _ = _probe(fq, capsys, "excl-other", [["cargo", "test", "--workspace", "--exclude", "beta-core"]])
    assert code == 0, err
    code, err, _ = _probe(fq, capsys, "excl-lock", [["cargo", "test", "--workspace", "--exclude", "beta-core"]],
                          change={"Cargo.toml": '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n'})
    assert code == 2 and "Cargo.toml" in err, err


def test_a_cargo_test_filter_still_runs_the_package_tests(fq, capsys):
    code, err, _ = _probe(fq, capsys, "filter", [["cargo", "test", "-p", "alpha", "--", "some_test", "--exact"]])
    assert code == 0, err


def test_p4_pytest_naming_a_rust_crate_does_not_cover_it(fq, capsys):
    code, err, recs = _probe(fq, capsys, "pyrust", [["python", "-m", "pytest", "tests/test_x.py", "crates/alpha/"]])
    assert code == 2 and recs == [] and "crates/alpha/src/lib.rs" in err, err


def test_p5_pytest_naming_a_source_file_runs_no_test_of_it(fq, capsys):
    code, err, recs = _probe(fq, capsys, "pysrc", [["python", "-m", "pytest", "tests/test_x.py", "tools/x.py"]],
                             change={"tools/x.py": "X = 99\n"})
    assert code == 2 and recs == [] and "tools/x.py" in err, err


def test_a_pytest_directory_covers_the_test_files_and_conftest_beneath_it(fq, capsys):
    change = {"tests/test_y.py": "def test_y():\n    pass\n", "tests/conftest.py": "X = 1\n"}
    code, err, _ = _probe(fq, capsys, "pydir", [["pytest", "-q", "tests"]], change=change)
    assert code == 0, err
    code, err, _ = _probe(fq, capsys, "pydir-data", [["pytest", "tests/"]],
                          change={"tests/fixtures/data.json": "{}\n"})
    assert code == 2 and "tests/fixtures/data.json" in err, err


def test_pytest_ignore_deselect_and_option_values_cover_nothing(fq, capsys):
    for n, argv in enumerate((["pytest", "tests", "--ignore", "tests/test_x.py"],
                              ["pytest", "tests", "--ignore=tests/test_x.py"],
                              ["pytest", "tests/test_x.py", "--deselect", "tests/test_x.py::test_x"],
                              ["pytest", "-k", "tests/test_x.py", "tools"],
                              ["pytest", "--collect-only", "tests/test_x.py"],
                              ["pytest", "--pyargs", "tests.test_x"])):
        change = {"tests/test_x.py": f"def test_x():\n    assert {n + 3}\n"}
        code, err, recs = _probe(fq, capsys, f"pyopt{n}", [argv], change=change)
        assert code == 2 and recs == [] and "tests/test_x.py" in err, (argv, err)

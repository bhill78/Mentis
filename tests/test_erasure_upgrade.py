"""RELEASE GATE (owner, 2026-11-30, release-blocking): upgrading to `0006-entry-fts-upkeep` from
the schemas production runs (ledger 0001-0002 or 0001-0003) and from the one TEST ran
(0001-0005, without 0006), interrupted at any point and recovered; and the remediation of a Brain the defect left
words in (`python -m mentis.brain remediate-erasure`), also interrupted and run again.

Every Brain here is a pytest fixture Brain shaped like the real ones; no real Brain is touched.
The Rust migration's interruption is `crates/mentis-install/tests/migrate_interrupted.rs`.
"""
from __future__ import annotations

import json
import os
import sqlite3
import subprocess
import sys

import pytest

from tests import _erasure_world as world
from mentis.spine import brainlock
from mentis.spine import migrations as M
from mentis.spine import remediation as R

pytestmark = pytest.mark.skipif(
    os.environ.get("MENTIS_WRITE_DOOR") == "rust",
    reason="makes older schemas and kills Python's migration and remediation")

STEPS_FROM_3 = ["before-begin", "began", "after:0004-entry-fts", "after:0005-entry-fts-plan",
                "after:0006-entry-fts-upkeep", "after:0007-recall-index",
                "after:0008-find-grams", "after:0009-find-grams-split",
                "after:0010-delivery-conversation-index", "checked",
                "before-commit", "after-commit"]
PRODUCTION = [(2, step) for step in STEPS_FROM_3[:2] + ["after:0003-operational-act-index"]
              + STEPS_FROM_3[2:]] + [(3, step) for step in STEPS_FROM_3]
IDS = [m.id for m in M.MIGRATIONS]
STEPS_FROM_5 = ["before-begin", "began", "after:0006-entry-fts-upkeep",
                "after:0007-recall-index", "after:0008-find-grams", "after:0009-find-grams-split",
                "after:0010-delivery-conversation-index", "checked", "before-commit", "after-commit"]


def _present(root, needles):
    return set().union(*world.found_in_files(root, needles).values() or [set()])


def _kept_rows(before, after):
    """Every record row of `before` is still there, byte for byte."""
    changed = [k for k, v in before.items() if after.get(k) != v]
    assert changed == [], changed[:5]


@pytest.fixture(scope="module")
def production_shaped(tmp_path_factory):
    """`production_shaped(count)`: a Brain at ledger 0001-000`count`, as DAY-TO-DAY: content,
    one Conversation already deleted there."""
    made = {}

    def shaped(count):
        if count not in made:
            root = str(tmp_path_factory.mktemp(f"prod{count}") / "brain")
            with world.at_schema(count):
                ids = world.build(root, extra_posts=40)
                with world.World(root) as w:
                    world.delete(w, ids["later"]["id"], ids["me"])
            assert [r["id"] for r in M.status_of(root).ledger] == IDS[:count]
            made[count] = ids
        return made[count]
    return shaped


@pytest.fixture(scope="module")
def test_shaped(tmp_path_factory):
    """Ledger 0001-0005 without 0006, as TEST ran it: a deletion made by the defective
    erasure, and writes since that left rewritten index rows and freed space."""
    root = str(tmp_path_factory.mktemp("test-shaped") / "brain")
    with world.at_schema(5):
        ids = world.build(root, extra_posts=200)
        # the Brain as it was before the deletion: the evidence an earlier backup gives
        ids["evidence"] = world.copy(root, str(tmp_path_factory.mktemp("evidence") / "brain"))
        with world.World(root) as w:
            with world.unrepaired_erasure(w.corpus._store):
                world.delete(w, ids["doomed"]["id"], ids["me"])
    return ids


@pytest.mark.parametrize("count,step", PRODUCTION)
def test_upgrade_from_production_schema_killed_at_every_step(production_shaped, tmp_path, count,
                                                             step):
    ids = production_shaped(count)
    root = world.copy(ids["root"], str(tmp_path / "brain"))
    before = world.records(root)
    world.kill_at("migrate", root, step, temp=str(tmp_path / "sqlite-temp"))
    st = M.status_of(root)
    if step == "after-commit":
        assert (st.state, st.version) == (M.OPEN, len(IDS)), st.problems
    else:
        # one transaction: exactly where it was
        assert (st.state, st.version) == (M.NEEDS_MIGRATE, count), (st.state, st.problems)
        assert world.records(root) == before
        assert M.apply(root)["applied"] == IDS[count:]
    _kept_rows(before, world.records(root))
    world.sound(root)
    gone = world.seeded_words()
    assert _present(root, gone) == gone
    with world.World(root) as w:
        got = world.delete(w, ids["doomed"]["id"], ids["me"])
        assert got["physical_cleanup"]["status"] == "completed"
    later = world.seeded_words(ids["later_seeds"])
    world.assert_gone(root, gone | later | set(ids["doomed"]["many"]),
                      also=[str(tmp_path / "sqlite-temp")])
    world.sound(root)


@pytest.mark.parametrize("step", STEPS_FROM_5)
def test_upgrade_from_test_schema_killed_at_every_step_then_remediated(test_shaped, tmp_path,
                                                                      step):
    ids = test_shaped
    root = world.copy(ids["root"], str(tmp_path / "brain"))
    gone = world.seeded_words() | set(ids["doomed"]["many"])
    before = world.records(root)
    world.kill_at("migrate", root, step, temp=str(tmp_path / "sqlite-temp"))
    st = M.status_of(root)
    if step == "after-commit":
        assert (st.state, st.version) == (M.OPEN, len(IDS)), st.problems
    else:
        assert (st.state, st.version) == (M.NEEDS_MIGRATE, 5), (st.state, st.problems)
        assert world.records(root) == before
        assert M.apply(root)["applied"] == IDS[5:]
    _kept_rows(before, world.records(root))
    world.sound(root)
    report = R.remediate(root)
    assert report["ok"], json.dumps(report["checks"], indent=1)
    world.assert_gone(root, gone, also=[str(tmp_path / "sqlite-temp")])
    _kept_rows(before, world.records(root))
    world.sound(root)


def test_the_unrepaired_shape_holds_the_deleted_words(test_shaped):
    """The defect is reproduced, so what follows removes something."""
    gone = world.seeded_words() | set(test_shaped["doomed"]["many"])
    assert _present(test_shaped["root"], gone), "the fixture reproduces nothing"


def test_an_unrepaired_brain_is_not_opened_for_writing_and_names_the_repair(test_shaped,
                                                                           tmp_path):
    root = world.copy(test_shaped["root"], str(tmp_path / "brain"))
    with pytest.raises(M.BrainNotWritable) as refused:
        world.World(root).open()
    said = str(refused.value)
    assert "0006-entry-fts-upkeep" in said and "not opened for writing" in said
    assert "remediate-erasure" in said and "--apply" in said


def test_remediation_applies_0006_removes_the_words_and_verifies(test_shaped, tmp_path):
    ids = test_shaped
    root = world.copy(ids["root"], str(tmp_path / "brain"))
    gone = world.seeded_words() | set(ids["doomed"]["many"])
    held = _present(root, gone)
    assert held
    before = world.records(root)
    # looked at only: it says what is wrong and writes no record
    looked = R.remediate(root, verify_only=True, evidence_backups=[ids["evidence"]])
    assert not looked["ok"]
    for name in ("no index segment holds a term live content does not",
                 "no erased row's words, as an earlier backup holds them, in a database file"):
        assert not looked["checks"][name]["ok"], looked["checks"]
    assert world.records(root) == before
    assert M.status_of(root).version == 5
    owner = root + ".owner-auth.json"
    with open(owner, "w", encoding="utf-8") as fh:
        fh.write('{"credential": "kept", "sessions": ["one"]}')
    report = R.remediate(root, evidence_backups=[ids["evidence"]])
    assert report["ok"], json.dumps(report["checks"], indent=1)
    assert report["migrations_applied"] == IDS[5:]
    assert report["checks"]["the recall index is live content"]["ok"]
    assert report["erased_words_from_evidence_backups"] > 0
    assert report["before"]["words_live_content_does_not_account_for"] > 0
    assert report["before"]["erased_words_of_an_evidence_backup_in_database_files"] > 0
    assert report["checks"]["no word in a database file that live content does not account for"]
    assert report["found_in_other_files"]["files"] == {}, report["found_in_other_files"]
    assert report["checks"]["files, credentials and sessions unchanged"]["found"]["compared"]
    world.assert_gone(root, gone)
    _kept_rows(before, world.records(root))
    world.sound(root)
    # a second run does the same work and reports the same
    again = R.remediate(root, evidence_backups=[ids["evidence"]])
    assert again["ok"] and again["migrations_applied"] == []
    # what is live is still found, by both indexes
    kept = sorted(world.words(world.KEPT))[0]
    conn = sqlite3.connect(os.path.join(root, "corpus.db"))
    try:
        for table in ("entry_fts", "entry_fts_trigram"):
            assert conn.execute(f"SELECT COUNT(*) FROM {table} WHERE {table} MATCH ?",
                                (f'"{kept}"',)).fetchone()[0]
    finally:
        conn.close()
    # and the Brain is used as before: written, and a later deletion leaves nothing
    with world.World(root) as w:
        w.cv.say(ids["kept"], ids["me"], [{"type": "text", "text": "after remediation"}])
        got = world.delete(w, ids["later"]["id"], ids["me"])
        assert got["physical_cleanup"]["status"] == "completed"
    world.assert_gone(root, gone | world.seeded_words(ids["later_seeds"]))
    world.sound(root)


@pytest.mark.parametrize("step", ["measured", "migrated", "rebuilt:entry_fts", "before-commit",
                                  "rebuilt", "checkpointed", "vacuumed"])
def test_a_killed_remediation_is_run_again(test_shaped, tmp_path, step):
    ids = test_shaped
    root = world.copy(ids["root"], str(tmp_path / "brain"))
    gone = world.seeded_words() | set(ids["doomed"]["many"])
    before = world.records(root)
    world.kill_at("remediate", root, step, temp=str(tmp_path / "sqlite-temp"))
    world.sound(root)
    report = R.remediate(root)
    assert report["ok"], json.dumps(report["checks"], indent=1)
    world.assert_gone(root, gone, also=[str(tmp_path / "sqlite-temp")])
    _kept_rows(before, world.records(root))


def test_remediation_refuses_what_it_must_not_touch(tmp_path, production_shaped, test_shaped):
    old = world.copy(production_shaped(3)["root"], str(tmp_path / "old" / "brain"))
    before = world.records(old)
    with pytest.raises(R.Refused, match="never ran 0004"):
        R.remediate(old)
    assert world.records(old) == before and M.status_of(old).version == 3
    held = world.copy(test_shaped["root"], str(tmp_path / "held" / "brain"))
    lock = brainlock.shared(held)           # a server, a worker: anything has it open
    try:
        with pytest.raises(brainlock.BrainBusy):
            R.remediate(held)
    finally:
        lock.release()
    assert M.status_of(held).version == 5


def test_the_check_finds_content_planted_in_the_index(tmp_path):
    """`--verify-only` passes a sound Brain and fails one whose index says what no record
    says."""
    built = str(tmp_path / "built" / "brain")
    world.build(built)
    root = world.copy(built, str(tmp_path / "copy" / "brain"))   # no process holds this one
    sound = R.remediate(root, verify_only=True)
    assert sound["ok"], json.dumps(sound["checks"], indent=1)
    conn = sqlite3.connect(os.path.join(root, "corpus.db"))
    conn.execute("UPDATE entry_fts SET text = 'zqplantedword' WHERE rowid = "
                 "(SELECT MAX(rowid) FROM entry_fts)")
    conn.commit()
    conn.close()
    report = R.remediate(root, verify_only=True)
    assert not report["ok"]
    assert not report["checks"]["every index row is live content"]["ok"]
    assert R.remediate(root)["ok"]
    world.assert_gone(root, {"zqplantedword"})


def test_live_values_read_together_are_accounted_for_and_a_removed_word_is_not():
    """What a real Brain's bytes read as where a row's values meet (seen on a copy of
    TEST's), against a word no live value holds."""
    live = {"82553996484e", "produced", "9fa02248ed80", "e7bd9e1aaf32", "cobblestone"}
    for read in ("82553996484eproducedly", "9fa02248ed80ag", "e7bd9e1aaf32produced9z",
                 "kproducedcobblestone"):
        assert R._read_as_live(read, live), read
    for gone in ("sonderling", "producedsonderling", "sonderling82553996484e",
                 "zqposta1x4", "cobblestonesonderling"):
        assert not R._read_as_live(gone, live), gone


def test_a_long_run_is_accounted_for_only_as_one_live_run(tmp_path):
    """Encoded bytes run to thousands of characters: such a run is explained only whole, less
    the header bytes at its ends, and looking never grows with the square of its length."""
    conn = sqlite3.connect(":memory:")
    run = "a1b2c3d4" * 2000
    stale = "e5f6a7b8" * 2000
    assert R._unaccounted(conn, {"xy" + run + "z", stale}, {run}) == {stale}
    conn.close()


def test_the_command_writes_its_report_and_says_how_it_went(test_shaped, tmp_path):
    root = world.copy(test_shaped["root"], str(tmp_path / "brain"))
    report = tmp_path / "report.json"
    run = [sys.executable, "-m", "mentis.brain", "remediate-erasure", root]
    env = dict(os.environ, PYTHONPATH=str(world.REPO))
    looked = subprocess.run([*run, "--verify-only"], cwd=world.REPO, env=env,
                            capture_output=True, text=True, timeout=600)
    assert looked.returncode == 1, looked.stderr
    inside = subprocess.run([*run, "--report", os.path.join(root, "r.json")], cwd=world.REPO,
                            env=env, capture_output=True, text=True, timeout=600)
    assert inside.returncode == 2 and "outside the Brain" in inside.stderr
    done = subprocess.run([*run, "--report", str(report), "--evidence-backup",
                           test_shaped["evidence"]], cwd=world.REPO, env=env,
                          capture_output=True, text=True, timeout=600)
    assert done.returncode == 0, done.stdout[-4000:] + done.stderr[-2000:]
    doc = json.loads(report.read_text("utf-8"))
    assert doc["ok"] and doc["ledger_after"] == IDS

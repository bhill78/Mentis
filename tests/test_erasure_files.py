"""RELEASE GATE (owner, 2026-11-30, release-blocking): permanent deletion removes content from
the database FILES, not only from queries -- the main database, its write-ahead log and shared
memory, SQLite's temporary files, free pages, and FTS5's own storage and vocabulary -- in normal
operation, across a restart and through a crash in the middle of a deletion.

Migration is `test_erasure_upgrade.py`; the Rust writer's own erasure is
`crates/mentis-record/tests/erasure_files.rs`.
"""
from __future__ import annotations

import os

import pytest

from tests import _erasure_world as world
from mentis.conversation import erasure as ER
from mentis.spine import erasure as SE
from mentis.spine import migrations as M

DOOR_RAW = pytest.mark.skipif(
    os.environ.get("MENTIS_WRITE_DOOR") == "rust",
    reason="kills and patches Python's own transaction; the Rust writer's erasure is "
           "crates/mentis-record/tests/erasure_files.rs")


def _present(root, needles):
    return set().union(*world.found_in_files(root, needles).values() or [set()])


def test_deleted_content_is_in_no_file_after_deletion_use_and_restart(tmp_path):
    root = str(tmp_path / "brain")
    ids = world.build(root)
    seeded = world.seeded_words()
    later = world.seeded_words(ids["later_seeds"])
    # the check has something to find: every seeded word is in the files before
    assert _present(root, seeded) == seeded
    with world.World(root) as w:
        got = world.delete(w, ids["doomed"]["id"], ids["me"])
        assert got["physical_cleanup"]["status"] == "completed", got["physical_cleanup"]
        # while the Brain is still open, its log truncated
        assert os.path.getsize(os.path.join(root, "corpus.db-wal")) == 0
        world.assert_gone(root, seeded)
        # ordinary use afterwards brings nothing back, and a second deletion too
        for i in range(40):
            w.cv.say(ids["kept"], ids["me"], [{"type": "text", "text": f"later use {i}"}])
        w.cv.rename_conversation(ids["kept"], "kept " + world.KEPT + " renamed", by=ids["me"])
        world.assert_gone(root, seeded)
    world.assert_gone(root, seeded)
    with world.World(root) as w:
        got = world.delete(w, ids["later"]["id"], ids["me"])
        assert got["physical_cleanup"]["status"] == "completed", got["physical_cleanup"]
    world.assert_gone(root, seeded | later)
    assert _present(root, world.words(world.KEPT)) == world.words(world.KEPT)
    world.sound(root)


def test_a_large_deletion_among_other_content_leaves_no_word(tmp_path):
    """Enough rows that index segments merge and table pages split and rebalance."""
    root = str(tmp_path / "brain")
    ids = world.build(root, extra_posts=600)
    with world.World(root) as w:
        for i in range(300):
            w.cv.say(ids["kept"], ids["me"],
                     [{"type": "text", "text": f"between {i} " + "stays " * (i % 31)}])
        got = world.delete(w, ids["doomed"]["id"], ids["me"])
        assert got["physical_cleanup"]["status"] == "completed"
    gone = world.seeded_words() | set(ids["doomed"]["many"])
    world.assert_gone(root, gone)
    world.sound(root)


def test_the_writer_zeroes_what_it_frees_and_journals_in_memory(tmp_path):
    root = str(tmp_path / "brain")
    world.build(root)
    with world.World(root) as w:
        conn = w.corpus._store._conn
        if os.environ.get("MENTIS_WRITE_DOOR") != "rust":
            assert conn.execute("PRAGMA secure_delete").fetchone()[0] == 1
            # 2: MEMORY. A statement journal holds the rows as they were.
            assert conn.execute("PRAGMA temp_store").fetchone()[0] == 2
            assert conn.execute("PRAGMA journal_mode").fetchone()[0] == "wal"


@DOOR_RAW
@pytest.mark.parametrize("point", ["inside-transaction", "after-ledger-before-commit",
                                   "after-commit-before-cleanup", "before-checkpoint"])
def test_a_deletion_killed_part_way_is_recovered_and_leaves_nothing(tmp_path, point):
    root = str(tmp_path / "brain")
    temp = str(tmp_path / "sqlite-temp")
    ids = world.build(root, extra_posts=120)
    doomed, me = ids["doomed"]["id"], ids["me"]
    gone = world.seeded_words() | set(ids["doomed"]["many"])
    world.kill_at("delete", root, doomed, me, point, temp=temp)
    # nothing of the content is in a temporary file the process left
    assert world.found_in_files(str(tmp_path / "sqlite-temp"), gone) == {}
    if point == "after-ledger-before-commit":
        # the ledger lists a deletion that did not commit: the Brain is refused until the
        # owner re-applies it, which completes it
        with pytest.raises(M.BrainNotWritable):
            world.World(root).open()
        with SE.ledger_unchecked():
            ER.reapply(root, by=me)
    with world.World(root) as w:
        state = w.cv.conversation_state(doomed)
        if point == "inside-transaction":
            assert state == "trashed", state       # rolled back whole
            got = world.delete(w, doomed, me, trashed=True)
            assert got["physical_cleanup"]["status"] == "completed"
        else:
            assert state == "deleted", state
            # what a server starting to serve the Brain does once (`web`: retry_pending)
            ER.retry_pending(w.cv)
            assert ER.cleanup_status(w.cv, doomed)["status"] == "completed"
    world.assert_gone(root, gone, also=[temp])
    world.sound(root)

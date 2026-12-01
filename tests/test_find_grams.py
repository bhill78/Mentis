"""`0008-find-grams` is a derived index of what live entries say, so it must hold exactly that: the
rows the triggers keep (an append, a superseded entry's successor, an erasure) equal the rows the
migration's backfill makes from live content, and permanent deletion leaves none of an erased
entry's, even under a writer that predates the index (it runs the trigger all the same)."""
from __future__ import annotations

import os
import sqlite3

import pytest

from tests import _erasure_world as world
from mentis.spine import migrations as M
from mentis.spine import remediation as R

pytestmark = pytest.mark.skipif(
    os.environ.get("MENTIS_WRITE_DOOR") == "rust",
    reason="patches Python's own erasure writer")

ERASED = "ZQXVKWORDS thistledown"
KEPT = "ZKVQXKEPT bramblewick"


def _db(root):
    return sqlite3.connect(os.path.join(root, "corpus.db"))


def _grams(root, text_like):
    db = _db(root)
    try:
        seqs = [r[0] for r in db.execute(
            "SELECT rowid FROM entry_fts_trigram WHERE text LIKE ? OR title LIKE ?",
            (text_like, text_like))]
        found = {}
        for seq in seqs:
            found[seq] = {g for (g,) in db.execute(
                "SELECT gram FROM entry_gram WHERE seq = ?", (seq,))}
        return found, R.gram_findings(db)
    finally:
        db.close()


def test_the_index_is_declared_with_its_triggers(tmp_path):
    root = str(tmp_path / "brain")
    M.create_brain(root)
    st = M.status_of(root)
    assert st.state == M.OPEN and st.min_reader == 2
    assert {"entry_gram_insert", "entry_gram_supersede",
            "entry_gram_erasure"} <= set(M.required_triggers(st.ledger))
    assert M.verify(root)["ok"]


@pytest.mark.parametrize("merging_writer", [True, False])
def test_an_erased_entry_leaves_the_gram_index(tmp_path, merging_writer):
    root = str(tmp_path / "brain")
    ids = world.build(root)
    me, doomed = ids["me"], ids["doomed"]
    with world.World(root) as w:
        w.cv.say(ids["kept"], me, [{"type": "text", "text": KEPT + " more words"}])
    held, findings = _grams(root, "%thistledown%")
    kept, _ = _grams(root, "%bramblewick%")
    # trigger rows equal the rows a rebuild from live content makes, for appends
    assert not any(findings.values()), findings
    assert kept and all("z" in grams and "zk" in grams for grams in kept.values())
    with world.World(root) as w:
        if merging_writer:
            world.delete(w, doomed["id"], me)
        else:
            with world.unrepaired_erasure(w.corpus._store):
                world.delete(w, doomed["id"], me)
    db = _db(root)
    try:
        # every row of every entry the deletion erased is gone, and the rest equal a rebuild
        erased = [r[0] for r in db.execute(
            "SELECT seq FROM entry WHERE json_extract(body, '$.erased') IS NOT NULL")]
        assert erased
        left = db.execute(
            "SELECT COUNT(*) FROM entry_gram WHERE seq IN (%s)" % ",".join("?" * len(erased)),
            erased).fetchone()[0]
        assert left == 0
        assert not any(R.gram_findings(db).values())
    finally:
        db.close()
    assert _grams(root, "%bramblewick%")[0].keys() == kept.keys()


def test_a_superseding_version_has_its_predecessors_grams(tmp_path):
    from mentis.conversation import versions
    root = str(tmp_path / "brain")
    ids = world.build(root)
    me = ids["me"]
    with world.World(root) as w:
        post = w.cv.say(ids["kept"], me, [{"type": "text", "text": "first wording qq"}])
        versions.edit(w.cv, post, by=me, text="second wording zz")
    db = _db(root)
    try:
        assert not any(R.gram_findings(db).values())
        grams = {g for (g,) in db.execute(
            "SELECT gram FROM entry_gram g JOIN entry_fts_trigram f ON f.rowid = g.seq "
            "WHERE f.text LIKE '%second wording zz%'")}
        assert "zz" in grams and "qq" not in grams
    finally:
        db.close()

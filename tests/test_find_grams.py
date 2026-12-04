"""`0008-find-grams` is a derived index of what live entries say, so it must hold exactly that: the
rows the triggers keep (an append, a superseded entry's successor, an erasure) equal the rows the
migration's backfill makes from live content, and permanent deletion leaves none of an erased
entry's, even under a writer that predates the index (it runs the trigger all the same)."""
from __future__ import annotations

import gc
import os
import random
import sqlite3
import time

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


def _odd_texts():
    """Texts whose cutting could go wrong: lengths around the chunk and its multiples, characters of
    one to four bytes, the two Python lowers to ASCII, NULs, and values that are not text."""
    r = random.Random(9)
    alphabet = ["a", "b", " ", "'", "é", "İ", "K", "Σ", "ß", "\U0001F600"] \
        + [chr(0x100 + i) for i in range(200)]
    lengths = [0, 1, 2, 3, 126, 127, 128, 129, 130, 254, 255, 256, 257, 258, 383, 384, 385,
               511, 512, 513, 1000, 4096, 4097]
    for length in lengths:
        for letters in (alphabet, alphabet[:2], alphabet[3:10]):
            yield "".join(r.choice(letters) for _ in range(length))
        # every position's pair is its own: a pair lost at any cut shows
        yield "".join(chr(0x4E00 + i) for i in range(length))
    yield from (None, 5, -3, 1.5, "\0", "ab\0cd", "x" * 127 + "\0y" * 200,
                "q" * 600 + "\0tail" + "r" * 600)


def test_a_text_cut_by_halves_has_the_grams_0008_cut_it_into():
    db = sqlite3.connect(":memory:")
    for stmt in M._GRAM_TABLES:
        db.execute(stmt)
    db.execute("CREATE TABLE said(seq INTEGER PRIMARY KEY, v)")
    db.executemany("INSERT INTO said(v) VALUES (?)", [(v,) for v in _odd_texts()])
    rows = []
    for select in (M._gram_select, M._gram_split_select):
        db.execute("DELETE FROM entry_gram")
        db.execute(select("SELECT seq, v FROM said", 0))
        rows.append(db.execute(
            "SELECT gram, seq, title FROM entry_gram ORDER BY gram, seq").fetchall())
    assert len(rows[0]) > 10000
    assert rows[1] == rows[0]


def test_a_brain_upgraded_to_the_split_keeps_its_grams_and_cuts_by_halves(tmp_path):
    root = str(tmp_path / "brain")
    with world.at_schema(8):
        ids = world.build(root)
        with world.World(root) as w:
            w.cv.say(ids["kept"], ids["me"], [{"type": "text", "text": "long " + "abcdefg " * 300}])
    db = _db(root)
    before = db.execute("SELECT gram, seq, title FROM entry_gram ORDER BY gram, seq").fetchall()
    db.close()
    # the fixture's builder leaves its handle to the collector, and a migration needs the Brain alone
    gc.collect()
    assert M.apply(root)["applied"] == ["0009-find-grams-split",
                                         "0010-delivery-conversation-index"]
    db = _db(root)
    try:
        after = db.execute("SELECT gram, seq, title FROM entry_gram ORDER BY gram, seq").fetchall()
        made = dict(db.execute(
            "SELECT name, sql FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'entry_gram%'"))
        assert after == before
        assert not any(R.gram_findings(db).values())
    finally:
        db.close()
    assert "own / 2" in made["entry_gram_insert"] and "own / 2" in made["entry_gram_erasure"]
    assert M.verify(root)["ok"]
    with world.World(root) as w:
        w.cv.say(ids["kept"], ids["me"], [{"type": "text", "text": "after " + "hijklmn " * 300}])
        world.delete(w, ids["doomed"]["id"], ids["me"])
    db = _db(root)
    try:
        assert not any(R.gram_findings(db).values())
    finally:
        db.close()


def test_a_long_turn_costs_about_its_length_to_write(tmp_path):
    """Eight times the text must not cost the square of that: under 0008's cut a 128 KiB Turn took
    1 s and a 1 MiB Turn 55 s."""
    root = str(tmp_path / "brain")
    ids = world.build(root)
    spent = []
    with world.World(root) as w:
        for size in (1 << 17, 1 << 20):
            began = time.process_time()
            w.cv.say(ids["kept"], ids["me"], [{"type": "text", "text": "x" * size}])
            spent.append(time.process_time() - began)
    assert spent[1] < 24 * max(spent[0], 0.1), spent

"""`0007-recall-index` holds words, so permanent deletion must take them out of it: of its rows,
its length counts and the bytes of its index, even under a writer that merges nothing itself (a
release that predates the index erases without knowing it is there)."""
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

#: a statement a deletion erases: nowhere else in the Brain
ERASED = "ZQXVKWORDS thistledown"
KEPT = "ZKVQXKEPT bramblewick"


def _index(root):
    db = sqlite3.connect(os.path.join(root, "corpus.db"))
    try:
        return {
            "words": [r[0] for r in db.execute("SELECT words FROM recall_words")],
            "terms": R.segment_terms(db, "recall_words"),
            "findings": R.recall_findings(db),
        }
    finally:
        db.close()


@pytest.mark.parametrize("merging_writer", [True, False])
def test_an_erased_statement_leaves_the_recall_index(tmp_path, merging_writer):
    root = str(tmp_path / "brain")
    ids = world.build(root)
    me, doomed = ids["me"], ids["doomed"]
    with world.World(root) as w:
        # a person's own words under a block are a node entry with `text`, erased with the post
        own = w.corpus.write(kind="own-words", attributed_to=me,
                             body={"set": doomed["posts"][0], "text": ERASED})
        w.corpus.write(body={}, attributed_to=me,
                       link={"from": own, "to": doomed["posts"][0], "relation": "anchors-in"})
        w.corpus.write(kind="note", attributed_to=me, body={"text": KEPT})
    held = _index(root)
    assert ERASED.lower() + " " in held["words"] and "zqx" in held["terms"]
    assert not any(held["findings"].values()), held["findings"]
    with world.World(root) as w:
        if merging_writer:
            world.delete(w, doomed["id"], me)
        else:
            with world.unrepaired_erasure(w.corpus._store):
                world.delete(w, doomed["id"], me)
    after = _index(root)
    assert ERASED.lower() + " " not in after["words"]
    assert KEPT.lower() + " " in after["words"]
    assert not {"zqx", "qxv", "kwo"} & after["terms"], "an erased word's terms stay in a segment"
    assert not any(after["findings"].values()), after["findings"]
    if merging_writer:
        world.assert_gone(root, world.words(ERASED))


def test_the_index_is_declared_with_its_triggers(tmp_path):
    root = str(tmp_path / "brain")
    M.create_brain(root)
    st = M.status_of(root)
    assert st.state == M.OPEN and st.min_reader == 2
    assert {"recall_insert", "recall_erasure"} <= set(M.required_triggers(st.ledger))
    assert M.verify(root)["ok"]

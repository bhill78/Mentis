"""A reader opens a Brain a later release migrated, when every migration it doesn't know says a
reader of its version may (`min_reader`), and refuses it otherwise. So a release can be rolled
back to across an additive migration (an index): the condition for shipping 0003 ahead of its
readers. The Rust reader is held to the same Brains (`crates/mentis-record/tests/additive_ledger.rs`).
"""
from __future__ import annotations

from mentis.api import open_corpus
from mentis.spine import migrations as M
from tests._later_migration import make


def test_a_later_additive_migration_a_reader_may_use_opens(tmp_path):
    root = str(tmp_path / "brain")
    make(root, M.target())
    st = M.status_of(root)
    assert st.version == M.target() + 1 and st.state == M.OPEN, st.problems
    corpus = open_corpus(root)
    corpus.record_operational(actor="@A", act="note")
    corpus.close()


def test_a_later_migration_needing_a_newer_reader_is_refused(tmp_path):
    root = str(tmp_path / "brain")
    make(root, M.target() + 1)
    assert M.status_of(root).state == M.NEEDS_NEWER

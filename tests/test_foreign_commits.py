"""A commit another process makes moves `Corpus.writes` (M3: the Rust writer beside Python).

Python's memos (`Conversations._recall` and its kind) are keyed by `Corpus.writes`, which counted
only this process's appends and commits. Once the Rust writer commits beside it, an answer kept
by that count would outlive the commit. `Store.foreign` -- the `data_version` of a connection that
never writes -- is folded in, so any other connection's commit moves it.
"""

from __future__ import annotations

from mentis.api import create_corpus, open_corpus
from mentis.conversation import Conversations


def test_another_connection_s_commit_moves_writes_and_steady(tmp_path):
    root = str(tmp_path / "brain")
    create_corpus(root).close()
    mine, other = open_corpus(root), open_corpus(root)
    try:
        before, steady = mine.writes, mine.steady
        assert mine.writes == before, "asking twice moves nothing"
        other.record_operational(actor="@Other", act="note", detail={"n": 1})
        assert mine.writes != before
        assert mine.steady is not None and mine.steady != steady
    finally:
        other.close()
        mine.close()


def test_a_kept_answer_is_not_reused_after_a_foreign_commit(tmp_path):
    """Inside a `reading()` block `cv.history(caused_by=...)` is kept (`_recall`) while
    `steady` stands still: a commit by another connection must end that."""
    root = str(tmp_path / "brain")
    create_corpus(root).close()
    mine, other = open_corpus(root), open_corpus(root)
    try:
        cv = Conversations(mine)
        parent = other.record_operational(actor="@Other", act="note")
        with cv.reading():
            seen = len(cv.history(caused_by=parent))
            assert len(cv.history(caused_by=parent)) == seen
            other.record_operational(actor="@Other", act="note", caused_by=parent)
            assert len(cv.history(caused_by=parent)) == seen + 1
    finally:
        other.close()
        mine.close()

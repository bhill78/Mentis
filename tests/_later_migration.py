"""A Brain made by a LATER release: this one's migrations plus one more, `0099-later-index`.

    python tests/_later_migration.py <brain dir> <min_reader>

Used by `tests/test_reader_additive_migrations.py` and the Rust reader's
`crates/mentis-record/tests/additive_ledger.rs`, so both readers meet the same Brain.
"""
from __future__ import annotations

import dataclasses
import sys


def make(root: str, min_reader: int) -> None:
    from mentis.api import create_corpus
    from mentis.spine import migrations as M
    last = M.MIGRATIONS[-1]
    stmts = ("CREATE INDEX IF NOT EXISTS idx_later_at ON operational(at)",)

    def apply(ctx):
        for s in stmts:
            ctx.execute(s)
    later = M.Migration(id="0099-later-index", from_version=last.to_version,
                        to_version=last.to_version + 1, kind="additive",
                        min_reader=min_reader, statements=stmts,
                        procedure="create idx_later_at", apply=apply)
    held = M.MIGRATIONS
    M.MIGRATIONS = held + (later,)
    try:
        create_corpus(root).close()
    finally:
        M.MIGRATIONS = held
    _ = dataclasses


if __name__ == "__main__":
    make(sys.argv[1], int(sys.argv[2]))

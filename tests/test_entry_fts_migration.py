"""M5's broad-retrieval index is additive, complete, and transactionally maintained."""

from __future__ import annotations

import sqlite3

from mentis.spine import migrations as M
from mentis.spine.store import Store


def _entry(ref: str, words: str) -> dict:
    return {
        "id": ref,
        "family": "entry",
        "definition": {"name": "contribution", "version": 1},
        "body": {"parts": [{"type": "text", "text": words}]},
        "attributed_to": "owner",
        "written_by": "test",
        "recorded_at": 1.0,
    }


def _matches(root, query: str, table: str = "entry_fts") -> list[tuple]:
    assert table in {"entry_fts", "entry_fts_trigram"}
    db = sqlite3.connect(f"file:{root / 'corpus.db'}?mode=ro", uri=True)
    try:
        return db.execute(
            f"SELECT ref, conversation FROM {table} "
            f"WHERE {table} MATCH ? ORDER BY rowid",
            (query,),
        ).fetchall()
    finally:
        db.close()


def test_backfill_and_later_appends_are_in_the_same_index(tmp_path):
    root = tmp_path / "brain"
    M.create_brain(str(root), ms=(M.ADOPT, M.ERASURE, M.ACT_INDEX))
    # This is the shape a rollback writer sees before 0004. Maintenance mode
    # is used only to exercise that older schema without this release's open
    # gate asking us to migrate it first.
    store = Store(str(root), access="write", _maintenance=True)
    store.append_entry(_entry("ent-000000000001", "before migration"))
    store.close()

    assert M.apply(str(root))["applied"] == [
        "0004-entry-fts", "0005-entry-fts-plan", "0006-entry-fts-upkeep",
        "0007-recall-index", "0008-find-grams",
        "0009-find-grams-split", "0010-delivery-conversation-index"
    ]
    assert _matches(root, '"before migration"') == [("ent-000000000001", None)]

    # The link follows the Turn, as it does in one writer job. Both triggers
    # therefore run within that same transaction and the indexed scope is set.
    store = Store(str(root), access="write")
    with store.write():
        store.append_entry(_entry("ent-000000000002", "after migration"))
        store.append_entry({
            "id": "ent-000000000003",
            "family": "link",
            "definition": {"name": "in-conversation", "version": 1},
            "body": {},
            "attributed_to": "owner",
            "written_by": "test",
            "recorded_at": 2.0,
            "link": {
                "from": "ent-000000000002",
                "to": "ent-000000000004",
                "relation": "in-conversation",
                "relation_version": 1,
            },
        })
    store.close()
    assert _matches(root, '"after migration"') == [
        ("ent-000000000002", "ent-000000000004")
    ]
    # Python's find is a substring search, including the middle of a token.
    # The companion trigram index preserves that answer without a scan.
    assert _matches(root, '"fter migr"', "entry_fts_trigram") == [
        ("ent-000000000002", "ent-000000000004")
    ]


def test_json_member_names_are_not_searchable_content(tmp_path):
    root = tmp_path / "brain"
    M.create_brain(str(root))
    store = Store(str(root), access="write")
    store.append_entry(_entry("ent-000000000001", "ordinary words"))
    store.close()
    assert _matches(root, "ordinary")
    assert _matches(root, "parts") == []
    assert _matches(root, "parts", "entry_fts_trigram") == []


def test_missing_fts_or_maintenance_trigger_is_not_open(tmp_path):
    root = tmp_path / "brain"
    M.create_brain(str(root))
    db = sqlite3.connect(root / "corpus.db")
    db.execute("DROP TRIGGER entry_fts_insert")
    db.commit()
    db.close()
    st = M.status_of(str(root))
    assert st.state == M.NEEDS_ATTENTION
    assert any("entry_fts_insert" in problem for problem in st.problems)


def test_corrective_migration_keeps_fts_and_removes_the_bad_reader_plan(tmp_path):
    original = tmp_path / "original"
    M.create_brain(str(original), ms=(M.ADOPT, M.ERASURE, M.ACT_INDEX, M.ENTRY_FTS))
    store = Store(str(original), access="write", _maintenance=True)
    store.append_entry(_entry("ent-000000000001", "indexed before correction"))
    store.close()

    # A migrated Brain copy, rather than a Brain born at the corrected target.
    copied = tmp_path / "copied"
    copied.mkdir()
    src = sqlite3.connect(f"file:{original / 'corpus.db'}?mode=ro", uri=True)
    dst = sqlite3.connect(copied / "corpus.db")
    try:
        src.backup(dst)
    finally:
        dst.close()
        src.close()
    assert M.apply(str(copied))["applied"] == [
        "0005-entry-fts-plan", "0006-entry-fts-upkeep", "0007-recall-index",
        "0008-find-grams", "0009-find-grams-split",
        "0010-delivery-conversation-index"]
    db = sqlite3.connect(f"file:{copied / 'corpus.db'}?mode=ro", uri=True)
    try:
        indexes = {row[0] for row in db.execute(
            "SELECT name FROM sqlite_master WHERE type='index'")}
        tables = {row[0] for row in db.execute(
            "SELECT name FROM sqlite_master WHERE type='table'")}
        triggers = {row[0] for row in db.execute(
            "SELECT name FROM sqlite_master WHERE type='trigger'")}
    finally:
        db.close()
    assert "idx_entry_link_relation" not in indexes
    assert {"idx_entry_link_to", "idx_entry_link_from"} <= indexes
    assert {"entry_fts", "entry_fts_trigram"} <= tables
    assert {"entry_fts_insert", "entry_fts_erasure"} <= triggers
    assert _matches(copied, '"indexed before correction"') == [
        ("ent-000000000001", None)
    ]

    store = Store(str(copied), access="write")
    store.append_entry(_entry("ent-000000000002", "indexed after correction"))
    store.close()
    assert _matches(copied, '"indexed after correction"') == [
        ("ent-000000000002", None)
    ]


def test_upkeep_addresses_index_rows_by_rowid_and_keeps_what_they_say(tmp_path):
    root = tmp_path / "brain"
    M.create_brain(str(root), ms=(M.ADOPT, M.ERASURE, M.ACT_INDEX,
                                  M.ENTRY_FTS, M.ENTRY_FTS_PLAN))

    def link(ref, source, target, relation):
        return {"id": ref, "family": "link",
                "definition": {"name": relation, "version": 1}, "body": {},
                "attributed_to": "owner", "written_by": "test",
                "recorded_at": 2.0,
                "link": {"from": source, "to": target, "relation": relation,
                         "relation_version": 1}}

    store = Store(str(root), access="write", _maintenance=True)
    with store.write():
        store.append_entry({
            "id": "ent-000000000000", "family": "definition",
            "definition": {"name": "supersedes", "version": 1},
            "body": {"substrate_role": "supersedes", "relation": "supersedes"},
            "attributed_to": "owner", "written_by": "test",
            "recorded_at": 0.5})
        store.append_entry(_entry("ent-000000000001", "firstwording"))
    store.close()

    assert M.apply(str(root))["applied"] == ["0006-entry-fts-upkeep",
                                             "0007-recall-index",
                                             "0008-find-grams",
                                             "0009-find-grams-split",
                                             "0010-delivery-conversation-index"]
    store = Store(str(root), access="write")
    with store.write():
        store.append_entry(link("ent-000000000002", "ent-000000000001",
                                "ent-000000000009", "in-conversation"))
        store.append_entry(_entry("ent-000000000003", "secondwording"))
        store.append_entry(link("ent-000000000004", "ent-000000000003",
                                "ent-000000000001", "supersedes"))
    store.close()
    for table in ("entry_fts", "entry_fts_trigram"):
        # the first row is placed in its Conversation, and then says what the
        # version that supersedes it says, as 0004's trigger had it
        assert ("ent-000000000001", "ent-000000000009") in _matches(
            root, "secondwording", table)
        assert _matches(root, "firstwording", table) == []
    db = sqlite3.connect(f"file:{root / 'corpus.db'}?mode=ro", uri=True)
    try:
        trigger = db.execute(
            "SELECT sql FROM sqlite_master WHERE name='entry_fts_insert'"
        ).fetchone()[0]
        plan = [r[3] for r in db.execute(
            "EXPLAIN QUERY PLAN UPDATE entry_fts SET conversation = 'x' "
            "WHERE rowid = (SELECT seq FROM entry WHERE id = 'y')")]
    finally:
        db.close()
    assert "ref = NEW" not in trigger
    assert any("VIRTUAL TABLE INDEX 0:=" in line for line in plan), plan

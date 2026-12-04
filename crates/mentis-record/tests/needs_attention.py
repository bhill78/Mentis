"""The oracle of `needs_attention.rs`: seeded Brains, one doctored copy per check of
`migrations.inspect`, and what Python says of each.

    python needs_attention.py <scratch dir>

Prints one JSON list. Each case: its name and root, Python's state, problems, warnings and
words, and what a server's open (`access="write"`) and `migrations.apply` raise.
"""
from __future__ import annotations

import json
import os
import shutil
import sqlite3
import sys

from mentis.api import create_corpus, open_corpus
from mentis.spine import migrations as M


def sql(root, *statements, keep=()):
    """Run `statements` on the Brain with the triggers named in `keep` lifted and put back, so a
    case breaks one thing only."""
    conn = sqlite3.connect(os.path.join(root, M.DB), isolation_level=None)
    try:
        conn.execute("PRAGMA writable_schema=OFF")
        made = {}
        for name in keep:
            made[name] = conn.execute(
                "SELECT sql FROM sqlite_master WHERE type='trigger' AND name=?",
                (name,)).fetchone()[0]
            conn.execute(f"DROP TRIGGER {name}")
        for statement in statements:
            conn.execute(statement)
        for text in made.values():
            conn.execute(text)
    finally:
        conn.close()


LEDGER = ("schema_migration_no_update", "schema_migration_no_delete")
ACTS = ("operational_no_update", "operational_no_delete")
EVIDENCE = ("(SELECT operational_ref FROM schema_migration WHERE seq=3)")
ORPHAN = ("INSERT INTO operational (seq, id, at, actor, act, about, detail, prev_hash, hash) "
          "SELECT MAX(seq)+{n}, '{oid}', 1.0, 'mentis', 'schema-migrated', '[]', '{{}}', 'x', 'x' "
          "FROM operational")


def cases():
    yield "healthy", []
    yield "mirror-behind", [("PRAGMA user_version=1000008",)]
    yield "mirror-zero", [("PRAGMA user_version=0",)]
    yield "legacy-open-harmful", [("PRAGMA user_version=1",)]
    yield "legacy-open-harmless", [
        ("UPDATE schema_migration SET min_reader=1", "PRAGMA user_version=1", LEDGER)]
    yield "trigger-protected", [("DROP TRIGGER entry_no_delete",)]
    yield "trigger-ledger", [("DROP TRIGGER schema_migration_no_replace",)]
    yield "triggers-several", [("DROP TRIGGER recall_insert",), ("DROP TRIGGER erasure_attested",),
                               ("DROP TRIGGER entry_gram_supersede",),
                               ("DROP TRIGGER corpus_no_update",)]
    yield "trigger-fts", [("DROP TRIGGER entry_fts_insert",)]
    yield "fts-table", [("DROP TABLE entry_fts_trigram",)]
    yield "evidence-missing", [
        ("UPDATE schema_migration SET operational_ref='opr-ffffffffffff' WHERE seq=3", LEDGER)]
    yield "evidence-deleted", [(f"DELETE FROM operational WHERE id={EVIDENCE}", ACTS)]
    yield "evidence-migration", [(
        f"UPDATE operational SET detail=json_set(detail,'$.migration','x') WHERE id={EVIDENCE}",
        ACTS)]
    yield "evidence-seq", [(
        f"UPDATE operational SET detail=json_set(detail,'$.ledger_seq',4) WHERE id={EVIDENCE}",
        ACTS)]
    yield "evidence-seq-float", [(
        f"UPDATE operational SET detail=json_set(detail,'$.ledger_seq',3.0) WHERE id={EVIDENCE}",
        ACTS)]
    yield "evidence-checksum", [(
        f"UPDATE operational SET detail=json_set(detail,'$.checksum','x') WHERE id={EVIDENCE}",
        ACTS)]
    yield "evidence-unparsable", [(
        f"UPDATE operational SET detail='not json' WHERE id={EVIDENCE}", ACTS)]
    yield "evidence-null", [(f"UPDATE operational SET detail='null' WHERE id={EVIDENCE}", ACTS)]
    yield "evidence-other-act", [(
        f"UPDATE operational SET act='probe' WHERE id={EVIDENCE}", ACTS)]
    yield "evidence-orphans", [(ORPHAN.format(n=1, oid="opr-zzzzzzzzzzzz"),),
                               (ORPHAN.format(n=1, oid="opr-000000000000"),)]
    yield "no-operational", [("DROP TABLE operational",)]
    # the last row's seq one past its place (whatever the last migration is)
    yield "ledger-seq", [("UPDATE schema_migration SET seq=seq+1 "
                          "WHERE seq=(SELECT MAX(seq) FROM schema_migration)", LEDGER)]
    yield "ledger-versions", [(
        "UPDATE schema_migration SET from_version=3 WHERE seq=5", LEDGER)]
    yield "ledger-kind", [("PRAGMA ignore_check_constraints=1",
                           "UPDATE schema_migration SET kind='odd' WHERE seq=3", LEDGER)]
    yield "several", [("PRAGMA user_version=7",), ("DROP TRIGGER entry_no_update",),
                      (ORPHAN.format(n=1, oid="opr-zzzzzzzzzzzz"),),
                      ("DROP TABLE entry_fts",)]
    # refused by the ledger check that stood already; Python's words are compared by `inspect`
    yield "ledger-checksum", [(
        "UPDATE schema_migration SET checksum='abcdefabcdefabcdef' WHERE seq=3", LEDGER)]
    yield "ledger-id", [("UPDATE schema_migration SET id='0003-other' WHERE seq=3", LEDGER)]
    yield "ledger-empty", [("DELETE FROM schema_migration", LEDGER)]
    yield "ledger-gone-new-mirror", [("DROP TABLE schema_migration",)]
    yield "ledger-gone-unadopted", [("DROP TABLE schema_migration",), ("PRAGMA user_version=1",)]


def said(act):
    try:
        out = act()
    except Exception as exc:                                  # noqa: BLE001
        return f"{type(exc).__name__}: {exc}"
    if hasattr(out, "close"):
        out.close()
    return None


def report(name, root, apply=True):
    st = M.status_of(root)
    out = {"name": name, "root": root, "state": st.state, "version": st.version,
           "min_reader": st.min_reader, "user_version": st.user_version,
           "legacy_open": st.legacy_open, "problems": st.problems,
           "warnings": st.warnings, "explain": st.explain(root),
           "server": said(lambda: open_corpus(root, access="write")),
           "read": said(lambda: open_corpus(root, access="read"))}
    if apply:
        spare = root + "-apply"
        shutil.copytree(root, spare)
        out["apply_root"] = spare
        text = said(lambda: M.apply(spare))
        # the same words, of the root Rust is given
        out["apply"] = text
        shutil.rmtree(spare)
        shutil.copytree(root, spare)
    return out


def main(scratch):
    healthy = os.path.join(scratch, "seed")
    create_corpus(healthy).close()
    out = []
    for name, steps in cases():
        root = os.path.join(scratch, name)
        shutil.copytree(healthy, root)
        for step in steps:
            keep = ()
            if len(step) > 1 and isinstance(step[-1], tuple):
                *step, keep = step
            sql(root, *step, keep=keep)
        out.append(report(name, root))
    # an older Brain this build still writes, whole and with its mirror broken
    for name, broken in (("older", False), ("older-mirror", True)):
        root = os.path.join(scratch, name)
        M.create_brain(root, ms=M.MIGRATIONS[:3])
        if broken:
            sql(root, "PRAGMA user_version=1000009")
        out.append(report(name, root, apply=False))
    print(json.dumps(out))


if __name__ == "__main__":
    main(sys.argv[1])

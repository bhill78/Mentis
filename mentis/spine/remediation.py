"""Remediation of a Brain that ran `0004-entry-fts` before permanent deletion
removed its words from the database files (owner, 2026-11-30: release-blocking).

    python -m mentis.brain remediate-erasure <brain> [--report FILE]
        [--evidence-backup DIR]... [--verify-only]

WHAT WAS WRONG. From 0004 until 0006 and the erasure fixes, the search index
kept a rewritten row's old words in its segments, and writers did not zero what
they freed, so words an erasure removed could stay in `corpus.db` (in index
segments, in free pages) and in its write-ahead log.

WHAT THIS DOES, in order, holding the Brain's EXCLUSIVE lock (it refuses while
anything has the Brain open):

  1. reads what the files hold now that live content does not (the words that
     must be gone afterwards);
  2. applies the pending migrations, `0006-entry-fts-upkeep` among them;
  3. drops both search indexes and builds them again from live content, in one
     transaction, then merges each into one segment;
  4. truncates the write-ahead log, VACUUMs with `secure_delete` (the file is
     written again from live pages only) and truncates the log again;
  5. VERIFIES, and trusts nothing it did: no free page, an empty log, both
     index vocabularies equal to vocabularies built again from live content, no
     index row saying what no live record says, none of the removed words in
     any database file, erased files' bytes gone, `integrity_check`, the record
     chain, and every other row and file byte for byte as before.

Only the search indexes (derived) and the ledger's migration rows change. A
second run does the same work and reports the same. `--verify-only` runs step 5
against the Brain as it is and changes nothing.

WHAT IT CANNOT REACH is said in the report: copies made while the Brain was
affected (backups, snapshots, exports, test copies) keep what they held.

Exit status: 0 every check passed, 1 a check failed, 2 refused (nothing
changed), 3 failed part way (every step is its own transaction; run it again).
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import sqlite3
import tempfile
import time
import uuid

from mentis.spine import brainlock, migrations

DB = migrations.DB
#: the two search indexes and the files SQLite keeps beside the database
INDEXES = ("entry_fts", "entry_fts_trigram")
DB_FILES = (DB, DB + "-wal", DB + "-shm", DB + "-journal")
#: shortest word searched for in raw bytes: shorter ones occur by chance
WORD_LEAST = 6
_WORD = re.compile(rb"[a-z0-9]{%d,}" % WORD_LEAST)
_ASCII_WORD = re.compile(r"[a-z0-9]{%d,}\Z" % WORD_LEAST)
_CHUNK = 1 << 22
#: how many findings a report names; every one is counted
NAMED = 40


class Refused(Exception):
    """Nothing was changed."""


# -- what live content says ------------------------------------------------------

def _erased(alias: str) -> str:
    return (f"(CASE WHEN json_valid({alias}.body) THEN "
            f"json_extract({alias}.body, '$.erased') IS NOT NULL ELSE 0 END)")


def _title(alias: str) -> str:
    return (f"(CASE WHEN {_erased(alias)} THEN '' ELSE "
            f"{migrations._FTS_TITLE.format(body=alias + '.body')} END)")


def _text(alias: str) -> str:
    return (f"(CASE WHEN {_erased(alias)} THEN '' ELSE "
            f"{migrations._FTS_VALUES.format(body=alias + '.body')} END)")


def _supersedes(conn):
    got = conn.execute(
        "SELECT json_extract(body, '$.relation') FROM entry WHERE "
        "family = 'definition' AND json_extract(body, '$.substrate_role') = "
        "'supersedes' ORDER BY seq LIMIT 1").fetchone()
    return got[0] if got else None


def _valid(table: str) -> str:
    """The rowids of `table` whose words a live record says: the entry's own,
    or those of a version that superseded it (0004's trigger copies them), and
    none at all once the entry is erased."""
    return f"""SELECT f.rowid FROM main.{table} f JOIN entry e ON e.seq = f.rowid
    WHERE f.ref IS e.id AND (
      (f.title IS {_title('e')} AND f.text IS {_text('e')})
      OR (NOT {_erased('e')} AND EXISTS (
           SELECT 1 FROM entry l JOIN entry s ON s.id = l.link_from
           WHERE l.link_to = e.id AND l.link_relation = :supersedes
             AND NOT {_erased('s')}
             AND f.title IS {_title('s')} AND f.text IS {_text('s')})))"""


def _tables(conn) -> set:
    return {r[0] for r in conn.execute(
        "SELECT name FROM sqlite_master WHERE type = 'table'")}


def index_findings(conn) -> dict:
    """Per index: rows no live record accounts for, and entries with no row."""
    out = {}
    sup = _supersedes(conn)
    for table in INDEXES:
        bad = conn.execute(
            f"SELECT COUNT(*) FROM main.{table} WHERE rowid NOT IN "
            f"({_valid(table)})", {"supersedes": sup}).fetchone()[0]
        missing = conn.execute(
            f"SELECT COUNT(*) FROM entry e WHERE NOT EXISTS (SELECT 1 FROM "
            f"main.{table} f WHERE f.rowid = e.seq)").fetchone()[0]
        out[table] = {"rows_not_live": bad, "entries_without_row": missing}
    return out


def _create_sql(conn, table: str) -> str:
    got = conn.execute("SELECT sql FROM sqlite_master WHERE type = 'table' "
                       "AND name = ?", (table,)).fetchone()
    if got is None:
        raise Refused(f"the Brain has no {table} index: it never ran 0004-entry-fts")
    return got[0]


class _Scratch:
    """A database of its own beside the connection, for indexes built again
    from live content; removed afterwards. It holds live content only."""

    def __init__(self, conn, where):
        self.conn = conn
        self.dir = tempfile.mkdtemp(prefix="mentis-remediation-", dir=where)

    def __enter__(self):
        self.conn.execute("ATTACH DATABASE ? AS live",
                          (os.path.join(self.dir, "live.db"),))
        self.conn.execute("PRAGMA live.secure_delete=ON")
        return self

    def __exit__(self, *_):
        for name in [r[0] for r in self.conn.execute(
                "SELECT name FROM temp.sqlite_master WHERE name LIKE 'vocab_%'")]:
            self.conn.execute(f"DROP TABLE temp.{name}")
        self.conn.execute("DETACH DATABASE live")
        shutil.rmtree(self.dir, ignore_errors=True)


def _vocab(conn, schema: str, table: str) -> str:
    name = f"vocab_{schema}_{table}"
    conn.execute(f"CREATE VIRTUAL TABLE IF NOT EXISTS temp.{name} USING "
                 f"fts5vocab('{schema}', '{table}', 'row')")
    return "temp." + name


def _live_index(conn, table: str) -> None:
    """`live.<table>`: the index as live content alone would build it. A row
    keeps the words the Brain's own row has where a live record says them, and
    its entry's own words otherwise."""
    sql = re.sub(r"(?i)(VIRTUAL\s+TABLE\s+)[\"`\[]?" + table + r"[\"`\]]?",
                 r"\g<1>live." + table, _create_sql(conn, table), count=1)
    conn.execute(sql)
    sup = _supersedes(conn)
    columns = "rowid, ref, family, kind, conversation, title, text"
    conn.execute(
        f"INSERT INTO live.{table} ({columns}) SELECT {columns} FROM "
        f"main.{table} WHERE rowid IN ({_valid(table)})", {"supersedes": sup})
    scope = ("(SELECT h.link_to FROM entry h WHERE h.link_from = e.id AND "
             "h.link_relation IN ('in-conversation', 'topic-of') "
             "ORDER BY h.seq LIMIT 1)")
    conn.execute(
        f"INSERT INTO live.{table} ({columns}) "
        f"SELECT e.seq, e.id, e.family, COALESCE(e.def_name, ''), {scope}, "
        f"{_title('e')}, {_text('e')} FROM entry e WHERE e.seq NOT IN "
        f"(SELECT rowid FROM live.{table})")
    conn.execute(f"INSERT INTO live.{table}({table}) VALUES('optimize')")


def vocabulary_findings(conn, table: str) -> dict:
    """The Brain's index vocabulary against the live one (`live.<table>`, built
    by `_live_index`): terms, and how many rows and times each occurs."""
    main = _vocab(conn, "main", table)
    live = _vocab(conn, "live", table)
    extra = conn.execute(
        f"SELECT COUNT(*) FROM (SELECT term, doc, cnt FROM {main} EXCEPT "
        f"SELECT term, doc, cnt FROM {live})").fetchone()[0]
    lacking = conn.execute(
        f"SELECT COUNT(*) FROM (SELECT term, doc, cnt FROM {live} EXCEPT "
        f"SELECT term, doc, cnt FROM {main})").fetchone()[0]
    stray = conn.execute(
        f"SELECT COUNT(*) FROM (SELECT term FROM {main} EXCEPT "
        f"SELECT term FROM {live})").fetchone()[0]
    return {"differs_from_live": extra, "live_not_held": lacking,
            "terms_no_live_content_has": stray,
            "terms": conn.execute(f"SELECT COUNT(*) FROM {main}").fetchone()[0]}


def _record_tables(conn) -> list:
    """Every ordinary table: not a virtual table, not one of its shadows."""
    rows = conn.execute("SELECT name, sql FROM sqlite_master WHERE type = "
                        "'table'").fetchall()
    virtual = [n for n, s in rows if (s or "").upper().startswith(
        "CREATE VIRTUAL TABLE")]
    shadows = {v + suffix for v in virtual for suffix in (
        "_data", "_idx", "_content", "_docsize", "_config")}
    return sorted(n for n, _ in rows if n not in virtual and n not in shadows
                  and not n.startswith("sqlite_stat"))


def _live_words(conn) -> set:
    """Every word any record row holds, as the unicode61 index splits it."""
    conn.execute("CREATE VIRTUAL TABLE live.every USING fts5(words, "
                 "content = '', tokenize = 'unicode61 remove_diacritics 2')")
    for table in _record_tables(conn):
        columns = [r[1] for r in conn.execute(f"PRAGMA table_info({table})")]
        for column in columns:
            conn.execute(
                f"INSERT INTO live.every (words) SELECT \"{column}\" FROM "
                f"main.\"{table}\" WHERE typeof(\"{column}\") = 'text'")
    for table in INDEXES:
        conn.execute(f"INSERT INTO live.every (words) SELECT COALESCE(title, '')"
                     f" || ' ' || COALESCE(text, '') FROM live.{table}")
    for (sql,) in conn.execute("SELECT sql FROM main.sqlite_master WHERE sql "
                               "IS NOT NULL").fetchall():
        conn.execute("INSERT INTO live.every (words) VALUES (?)", (sql,))
    # the database file's own header says these
    conn.execute("INSERT INTO live.every (words) VALUES ('SQLite format')")
    vocab = _vocab(conn, "live", "every")
    return {r[0] for r in conn.execute(f"SELECT term FROM {vocab}")
            if isinstance(r[0], str)}


def _words_of(text: str) -> set:
    return set(re.findall(r"[a-z0-9]{%d,}" % WORD_LEAST, text.lower()))


def _from_backups(conn, backups) -> set:
    """The words of every erased row as an earlier backup still holds it."""
    out: set = set()
    for where in backups or ():
        path = where if os.path.isfile(where) else os.path.join(where, DB)
        if not os.path.isfile(path):
            raise Refused(f"no {DB} in the evidence backup {where}")
        uri = "file:" + path.replace("\\", "/").replace("?", "%3f").replace(
            "#", "%23") + "?mode=ro"
        old = sqlite3.connect(uri, uri=True)
        try:
            for table, columns in (("entry", ("body",)),
                                   ("operational", ("detail", "because")),
                                   ("delivery", ("material",))):
                for (rid,) in conn.execute(
                        "SELECT row_id FROM erasure WHERE tbl = ?", (table,)):
                    got = old.execute(
                        f"SELECT {', '.join(columns)} FROM {table} WHERE id = ?",
                        (rid,)).fetchone()
                    for value in got or ():
                        if isinstance(value, str) and not value.startswith(
                                '{"erased":'):
                            out |= _words_of(value)
        finally:
            old.close()
    return out


# -- files -----------------------------------------------------------------------

def _files(root: str) -> list:
    """Every file of the Brain: its folder's, and its siblings' (`<brain>.*`:
    the deletion ledger, owner credentials and sessions, source bindings)."""
    out = []
    root = os.path.abspath(root)
    for top, _dirs, names in os.walk(root):
        out.extend(os.path.join(top, n) for n in names)
    parent, name = os.path.split(root)
    for sibling in sorted(os.listdir(parent)):
        if not sibling.startswith(name + ".") or ".quarantine-" in sibling:
            continue
        path = os.path.join(parent, sibling)
        if os.path.isfile(path):
            out.append(path)
        else:
            for top, _dirs, names in os.walk(path):
                out.extend(os.path.join(top, n) for n in names)
    return sorted(out)


def _is_db(root: str, path: str) -> bool:
    return (os.path.dirname(os.path.abspath(path)) == os.path.abspath(root)
            and os.path.basename(path) in DB_FILES)


def _words_in(path: str, words: set) -> set:
    """Which of `words` the file's bytes hold, case folded, as whole words."""
    found: set = set()
    if not words:
        return found
    wanted = {w.encode() for w in words}
    carry = b""
    try:
        with open(path, "rb") as fh:
            while True:
                block = fh.read(_CHUNK)
                data = carry + block.lower()
                if block:
                    # a word cut by the block's end is read with the next one
                    cut = len(data)
                    while cut and (data[cut - 1:cut].isalnum()) \
                            and len(data) - cut < 4096:
                        cut -= 1
                    data, carry = data[:cut], data[cut:]
                found |= wanted.intersection(_WORD.findall(data))
                if not block:
                    break
    except FileNotFoundError:
        return set()
    return {w.decode() for w in found}


def _scan(root: str, words: set) -> dict:
    database, elsewhere = {}, {}
    for path in _files(root):
        if os.path.basename(path) in brainlock.LOCK_FILES:
            continue
        got = _words_in(path, words)
        if got:
            (database if _is_db(root, path) else elsewhere)[path] = sorted(got)
    return {"database": database, "elsewhere": elsewhere}


def _file_digests(root: str) -> dict:
    out = {}
    for path in _files(root):
        if _is_db(root, path) or os.path.basename(path) in brainlock.LOCK_FILES:
            continue
        h = hashlib.sha256()
        with open(path, "rb") as fh:
            for block in iter(lambda: fh.read(_CHUNK), b""):
                h.update(block)
        out[path] = h.hexdigest()
    return out


def _table_digests(conn, upto: dict) -> dict:
    """Each record table's rows, hashed in a stable order. `upto` bounds the
    tables a migration appends to by the greatest `seq` they had."""
    out = {}
    for table in _record_tables(conn):
        if table in ("sqlite_sequence", "ref_index_mark"):
            continue           # the counters a migration's own rows move
        info = list(conn.execute(f"PRAGMA table_info(\"{table}\")"))
        columns = [f"\"{r[1]}\"" for r in info]
        where, args = "", ()
        if table in upto:
            where, args = " WHERE seq <= ?", (upto[table],)
        key = [f"\"{r[1]}\"" for r in sorted(info, key=lambda r: r[5]) if r[5]]
        order = ", ".join(key or columns)
        h, count = hashlib.sha256(), 0
        for row in conn.execute(f"SELECT {', '.join(columns)} FROM \"{table}\""
                                f"{where} ORDER BY {order}", args):
            h.update(repr(tuple(row)).encode("utf-8", "surrogatepass"))
            count += 1
        out[table] = {"rows": count, "sha256": h.hexdigest()}
    return out


def _appended_upto(conn) -> dict:
    out = {}
    for table in ("entry", "operational", "delivery", "schema_migration",
                  "erasure"):
        if table in _tables(conn):
            out[table] = conn.execute(
                f"SELECT COALESCE(MAX(seq), 0) FROM {table}").fetchone()[0]
    return out


def _index_bytes(conn) -> set:
    """The words the bytes of the indexes' own blocks and keys read as."""
    out: set = set()
    for table in INDEXES:
        for sql in (f"SELECT block FROM main.{table}_data",
                    f"SELECT term FROM main.{table}_idx"):
            for (value,) in conn.execute(sql):
                if isinstance(value, str):
                    value = value.encode("utf-8", "replace")
                if isinstance(value, bytes):
                    out |= {w.decode() for w in _WORD.findall(value.lower())}
    return out


# -- the checks --------------------------------------------------------------------

def _erased_files(conn, root: str) -> list:
    """Bytes of files a deletion removed that are still held, though no live
    admission names them."""
    from mentis.spine import held
    gone = set()
    for (detail,) in conn.execute("SELECT detail FROM operational WHERE act = "
                                  "'conversation-deleted'"):
        try:
            files = json.loads(detail).get("files") or []
        except (TypeError, ValueError, AttributeError):
            continue
        gone |= {f["digest"] for f in files if f.get("digest")}
    if not gone:
        return []
    live = set()
    for aid, locator in conn.execute(
            "SELECT id, json_extract(body, '$.locator') FROM entry WHERE "
            "family = 'admission' AND json_extract(body, '$.content') = 'held'"):
        if conn.execute("SELECT 1 FROM entry WHERE link_relation = 'purged' AND "
                        "link_to = ? LIMIT 1", (aid,)).fetchone() is None:
            live |= {d for d in gone if d in str(locator)}
    return sorted(d for d in gone - live if held.path(root, d).exists())


def _checks(store, root: str, where: str, words: set) -> dict:
    """Step 5, on the Brain as it is. Reads only (its own scratch aside)."""
    conn = store._conn
    checks = {}

    def check(name, ok, found):
        checks[name] = {"ok": bool(ok), "found": found}

    free = conn.execute("PRAGMA freelist_count").fetchone()[0]
    check("no free page", free == 0, {"freelist_count": free})
    wal = os.path.join(root, DB + "-wal")
    size = os.path.getsize(wal) if os.path.exists(wal) else 0
    check("write-ahead log empty", size == 0, {"wal_bytes": size})
    rows = index_findings(conn)
    check("every index row is live content",
          all(not any(v.values()) for v in rows.values()), rows)
    with _Scratch(conn, where):
        vocab = {}
        for table in INDEXES:
            _live_index(conn, table)
            vocab[table] = vocabulary_findings(conn, table)
    same = all(not (v["differs_from_live"] or v["live_not_held"]
                    or v["terms_no_live_content_has"]) for v in vocab.values())
    check("index vocabulary is the live vocabulary", same, vocab)
    if same:
        # The index's own blocks hold live terms only (just proved), packed
        # with shared prefixes: bytes there that read as a removed word are a
        # coincidence of that packing, not the word
        words = words - _index_bytes(conn)
    integrity = [r[0] for r in conn.execute("PRAGMA integrity_check")]
    check("integrity_check", integrity == ["ok"], integrity[:NAMED])
    chain = store.verify_chain()
    check("record chain", chain["intact"], {
        "intact": chain["intact"], "erasures": chain.get("erasures"),
        "streams": chain.get("streams")})
    files = _erased_files(conn, root)
    check("erased files' bytes are gone", not files, files[:NAMED])
    scan = _scan(root, words)
    check("no removed word in a database file", not scan["database"], {
        "searched": len(words),
        "files": {p: {"count": len(w), "words": w[:NAMED]}
                  for p, w in scan["database"].items()}})
    return {"checks": checks, "elsewhere": scan["elsewhere"]}


# -- the run -------------------------------------------------------------------------

def _checkpoint(conn) -> list:
    got = list(conn.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone())
    if got[0] != 0:
        raise Refused(f"the write-ahead log could not be truncated ({got}): "
                      "something else has the database open")
    return got


def _rebuild(store, where: str, stop) -> dict:
    conn = store._conn
    counts = {}
    with _Scratch(conn, where):
        for table in INDEXES:
            _live_index(conn, table)
        create = {t: _create_sql(conn, t) for t in INDEXES}
        columns = "rowid, ref, family, kind, conversation, title, text"
        with store.write():
            for table in INDEXES:
                conn.execute(f"DROP TABLE main.{table}")
                conn.execute(create[table])
                conn.execute(
                    f"INSERT INTO main.{table} ({columns}) SELECT {columns} "
                    f"FROM live.{table} ORDER BY rowid")
                conn.execute(
                    f"INSERT INTO main.{table}({table}) VALUES('optimize')")
                counts[table] = conn.execute(
                    f"SELECT COUNT(*) FROM main.{table}").fetchone()[0]
                stop(f"rebuilt:{table}")
            entries = conn.execute("SELECT COUNT(*) FROM entry").fetchone()[0]
            if any(n != entries for n in counts.values()):
                raise migrations.MigrationFailed(
                    f"the indexes hold {counts} rows for {entries} entries")
            # FTS5's own check of each index against its content
            for table in INDEXES:
                conn.execute(f"INSERT INTO main.{table}({table}, rank) "
                             "VALUES('integrity-check', 1)")
            stop("before-commit")
    return counts


def remediate(root: str, *, evidence_backups=(), verify_only: bool = False,
              scratch: str | None = None, hook=None) -> dict:
    """Remediate (or, with `verify_only`, only check) the Brain at `root`.
    `hook(label)` is called between steps, for interruption tests."""
    root = os.path.abspath(root)
    stop = hook or (lambda label: None)
    if not os.path.isfile(os.path.join(root, DB)):
        raise Refused(f"no Brain at {root}")
    brainlock.refuse_if_restoring(root)
    need = 3 * migrations.free_space_needed(root)
    free = shutil.disk_usage(root).free
    if not verify_only and free < need:
        raise Refused(f"{free} bytes free; remediation needs {need}")
    lock, store = migrations._maintenance(root, purpose="remediate-erasure")
    started = time.time()
    # the scratch indexes sit beside the Brain, on its volume, never in it
    where = scratch or os.path.dirname(root)
    try:
        conn = store._conn
        conn.execute("PRAGMA secure_delete=ON")
        st = migrations.inspect(conn)
        if st.state not in (migrations.OPEN, migrations.OPEN_WARNING,
                            migrations.NEEDS_MIGRATE) or st.legacy_open:
            raise Refused(st.explain(root))
        if not any(r["id"] == migrations.ENTRY_FTS.id for r in st.ledger):
            raise Refused(
                f"the Brain at {root} is at schema version {st.version} and "
                "never ran 0004-entry-fts: it is not affected, and nothing "
                "was changed")
        report = {
            "brain": root, "verify_only": verify_only,
            "started_at": time.strftime("%Y-%m-%dT%H:%M:%SZ",
                                        time.gmtime(started)),
            "ledger_before": [r["id"] for r in st.ledger],
            "bytes_before": os.path.getsize(os.path.join(root, DB)),
            "free_pages_before": conn.execute(
                "PRAGMA freelist_count").fetchone()[0],
            "erased_rows": conn.execute(
                "SELECT COUNT(*) FROM erasure").fetchone()[0],
            "evidence_backups": [os.path.abspath(b) for b in evidence_backups],
        }
        # 1. WHAT MUST BE GONE: words the indexes hold, or an earlier backup
        # shows an erased row held, that no live row says
        with _Scratch(conn, where):
            for table in INDEXES:
                _live_index(conn, table)
            held_words = set()
            for table in INDEXES[:1]:
                main = _vocab(conn, "main", table)
                held_words = {r[0] for r in conn.execute(
                    f"SELECT term FROM {main}")
                    if isinstance(r[0], str) and _ASCII_WORD.match(r[0])}
            recovered = _from_backups(conn, evidence_backups)
            live = _live_words(conn)
        words = (held_words | recovered) - live
        before = _scan(root, words)
        report["removed_words"] = {
            "from_the_index": len(held_words - live),
            "from_evidence_backups": len(recovered - live),
            "in_database_files_before": {
                p: len(w) for p, w in before["database"].items()}}
        files_before = _file_digests(root)
        upto = _appended_upto(conn)
        tables_before = _table_digests(conn, upto)
        if not verify_only:
            # 2. the pending migrations, 0006 among them
            if st.state == migrations.NEEDS_MIGRATE:
                done = migrations._run(
                    store, st, ms=migrations.migrations(),
                    upgrade_id=f"upg-{uuid.uuid4().hex[:12]}",
                    allow_breaking=False, hook=None)
                report["migrations_applied"] = done["applied"]
            else:
                report["migrations_applied"] = []
            stop("migrated")
            # 3. the indexes, from live content
            report["indexes_rebuilt"] = _rebuild(store, where, stop)
            stop("rebuilt")
            # 4. the log, the file, the log
            _checkpoint(conn)
            stop("checkpointed")
            t = time.perf_counter()
            conn.execute("PRAGMA secure_delete=ON")
            conn.execute("VACUUM")
            report["vacuum_seconds"] = round(time.perf_counter() - t, 1)
            stop("vacuumed")
            _checkpoint(conn)
        # 5. verify
        verified = _checks(store, root, where, words)
        checks = verified["checks"]
        tables_after = _table_digests(conn, upto)
        changed = sorted(t for t in set(tables_before) | set(tables_after)
                         if tables_before.get(t) != tables_after.get(t))
        checks["unrelated records unchanged"] = {
            "ok": not changed,
            "found": {"changed_tables": changed, "compared": {
                t: v["rows"] for t, v in tables_before.items()}}}
        files_after = _file_digests(root)
        moved = sorted(p for p in set(files_before) | set(files_after)
                       if files_before.get(p) != files_after.get(p))
        checks["files, credentials and sessions unchanged"] = {
            "ok": not moved, "found": {"changed": moved[:NAMED],
                                       "compared": len(files_before)}}
        if not verify_only:
            # the checks opened scratch tables, never wrote the Brain: the log
            # they read through is truncated and measured last
            _checkpoint(conn)
        report["ledger_after"] = [r["id"] for r in
                                  migrations.inspect(conn).ledger]
        report["bytes_after"] = os.path.getsize(os.path.join(root, DB))
    finally:
        store.close()
        lock.release()
    wal = os.path.join(root, DB + "-wal")
    size = os.path.getsize(wal) if os.path.exists(wal) else 0
    checks["write-ahead log empty after close"] = {
        "ok": size == 0, "found": {"wal_bytes": size}}
    report["checks"] = checks
    report["found_in_other_files"] = {
        "meaning": "removed words found in files that are not the database: "
                   "live held files may say the same words; review each",
        "files": {p: {"count": len(w), "words": w[:NAMED]}
                  for p, w in verified["elsewhere"].items()}}
    report["not_covered"] = (
        "copies made while the Brain was affected -- backups, snapshots, "
        "exports, copies for tests -- keep what they held when taken; list and "
        "expire or replace them")
    report["seconds"] = round(time.time() - started, 1)
    report["ok"] = all(c["ok"] for c in checks.values())
    return report

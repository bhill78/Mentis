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

  1. counts what the database files say now that live content does not account
     for (the stale words that must be gone afterwards);
  2. applies the pending migrations, `0006-entry-fts-upkeep` among them;
  3. drops both search indexes and builds them again from live content, in one
     transaction, each merged into one segment;
  4. truncates the write-ahead log, VACUUMs with `secure_delete` (the file is
     written again from live pages only) and truncates the log again;
  5. VERIFIES, and trusts nothing it did: no free page, an empty log, no index
     row saying what no live record says, both index vocabularies equal to
     vocabularies built again from live content, no term in any index segment
     (read from its pages) that no live record says, no word in a database file
     that a reference holding only live content does not account for, no erased
     row's words (as an earlier backup holds them) there, erased files' bytes
     gone, `integrity_check`, the record chain, and every other row and file byte
     for byte as before.

Only the search indexes (derived) and the ledger's migration rows change. A
second run does the same work and reports the same. `--verify-only` runs step 5
against the Brain as it is and changes no row: in place of no free page it asks
that every free page be zero, and it leaves out the account of every byte, which
holds only right after a rebuild.

WHAT IT CANNOT REACH is said in the report: copies made while the Brain was
affected (backups, snapshots, exports, test copies) keep what they held.

Its scratch databases hold live content only, are made beside the Brain (never
in it) and are removed. Exit status: 0 every check passed, 1 a check failed, 2
refused (nothing changed), 3 failed part way (every step is its own
transaction; run it again).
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
#: tables 0007 derives from live content (its index `recall_words` with them):
#: no record, so not compared as one; checked against live content instead
DERIVED = ("recall_entry", "recall_length", "entry_gram")
DB_FILES = (DB, DB + "-wal", DB + "-shm", DB + "-journal")
#: shortest word looked for in raw bytes: shorter ones occur by chance
WORD_LEAST = 6
#: the most header bytes read as part of a word at either end of it
STRAY = 3
#: the longest run read as several values: every piece of a run is looked up, so
#: that grows with the square of its length (encoded bytes run to thousands)
JOINED_MOST = 200
_WORD = re.compile(rb"[a-z0-9]{%d,}" % WORD_LEAST)
_CHUNK = 1 << 22
_COLUMNS = "rowid, ref, family, kind, conversation, title, text"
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
        "SELECT json_extract(body, '$.relation') FROM main.entry WHERE "
        "family = 'definition' AND json_extract(body, '$.substrate_role') = "
        "'supersedes' ORDER BY seq LIMIT 1").fetchone()
    return got[0] if got else None


def _valid(table: str) -> str:
    """The rowids of `table` whose words a live record says: the entry's own,
    or those of a version that superseded it (0004's trigger copies them), and
    none at all once the entry is erased."""
    return f"""SELECT f.rowid FROM main.{table} f JOIN main.entry e
    ON e.seq = f.rowid
    WHERE f.ref IS e.id AND (
      (f.title IS {_title('e')} AND f.text IS {_text('e')})
      OR (NOT {_erased('e')} AND EXISTS (
           SELECT 1 FROM main.entry l JOIN main.entry s ON s.id = l.link_from
           WHERE l.link_to = e.id AND l.link_relation = :supersedes
             AND NOT {_erased('s')}
             AND f.title IS {_title('s')} AND f.text IS {_text('s')})))"""


def _tables(conn) -> set:
    return {r[0] for r in conn.execute(
        "SELECT name FROM main.sqlite_master WHERE type = 'table'")}


def index_findings(conn) -> dict:
    """Per index: rows no live record accounts for, and entries with no row."""
    out = {}
    sup = _supersedes(conn)
    for table in INDEXES:
        bad = conn.execute(
            f"SELECT COUNT(*) FROM main.{table} WHERE rowid NOT IN "
            f"({_valid(table)})", {"supersedes": sup}).fetchone()[0]
        missing = conn.execute(
            f"SELECT COUNT(*) FROM main.entry e WHERE NOT EXISTS (SELECT 1 "
            f"FROM main.{table} f WHERE f.rowid = e.seq)").fetchone()[0]
        out[table] = {"rows_not_live": bad, "entries_without_row": missing}
    return out


def recall_findings(conn) -> dict:
    """What 0007's recall index says that live content does not, and what live
    content says that it lacks; nothing where the Brain has no such index."""
    if "recall_words" not in _tables(conn):
        return {}
    node = migrations._RECALL_NODE.format(row="e")
    words = (f"SELECT e.seq, {migrations._RECALL_WORDS.format(row='e')} FROM "
             f"main.entry e WHERE {node} AND "
             f"{migrations._RECALL_STATES.format(row='e')}")
    held = "SELECT rowid, words FROM main.recall_words"
    entries = ("SELECT w.rowid, e.def_name, length(w.words) FROM "
               "main.recall_words w JOIN main.entry e ON e.seq = w.rowid "
               "UNION ALL SELECT e.seq, e.def_name, NULL FROM main.entry e "
               f"WHERE {node} AND {migrations._RECALL_ODD.format(row='e')}")
    counted = "SELECT seq, kind, length FROM main.recall_entry"
    lengths = ("SELECT kind, length, COUNT(*) FROM main.recall_entry WHERE "
               "length IS NOT NULL GROUP BY kind, length")
    histogram = "SELECT kind, length, entries FROM main.recall_length"

    def differs(one, other):
        return conn.execute(
            f"SELECT (SELECT COUNT(*) FROM (SELECT * FROM ({one}) EXCEPT "
            f"SELECT * FROM ({other}))) + (SELECT COUNT(*) FROM (SELECT * "
            f"FROM ({other}) EXCEPT SELECT * FROM ({one})))").fetchone()[0]

    return {"words": differs(held, words), "entries": differs(counted, entries),
            "lengths": differs(histogram, lengths)}


def gram_findings(conn) -> dict:
    """What 0008's gram index says that live content does not, and what live
    content says that it lacks (grams are rebuilt from the search index of live
    content into a scratch table and compared); nothing where the Brain has no
    such index."""
    if "entry_gram" not in _tables(conn):
        return {}
    conn.execute("DROP TABLE IF EXISTS temp.entry_gram_reference")
    conn.execute("CREATE TEMP TABLE entry_gram_reference (gram TEXT NOT NULL, "
                 "seq INTEGER NOT NULL, title INTEGER NOT NULL, "
                 "PRIMARY KEY (gram, seq)) WITHOUT ROWID")
    try:
        for stmt in migrations._GRAM_REFERENCE:
            conn.execute(stmt.replace("INTO entry_gram(",
                                      "INTO temp.entry_gram_reference(", 1))
        one = "SELECT gram, seq, title FROM main.entry_gram"
        other = "SELECT gram, seq, title FROM temp.entry_gram_reference"
        return {"grams": conn.execute(
            f"SELECT (SELECT COUNT(*) FROM (SELECT * FROM ({one}) EXCEPT "
            f"SELECT * FROM ({other}))) + (SELECT COUNT(*) FROM (SELECT * "
            f"FROM ({other}) EXCEPT SELECT * FROM ({one})))").fetchone()[0]}
    finally:
        conn.execute("DROP TABLE IF EXISTS temp.entry_gram_reference")


def _create_sql(conn, table: str) -> str:
    got = conn.execute("SELECT sql FROM main.sqlite_master WHERE type = "
                       "'table' AND name = ?", (table,)).fetchone()
    if got is None:
        raise Refused(f"the Brain has no {table} index: it never ran "
                      "0004-entry-fts")
    return got[0]


class _Scratch:
    """A database of its own beside the connection (`live`), for indexes built
    again from live content; removed afterwards. It holds live content only."""

    def __init__(self, conn, where):
        self.conn = conn
        self.where = where

    def __enter__(self):
        self.dir = tempfile.mkdtemp(prefix="mentis-remediation-",
                                    dir=self.where)
        self.conn.execute("ATTACH DATABASE ? AS live",
                          (os.path.join(self.dir, "live.db"),))
        return self

    def __exit__(self, *_):
        try:
            for (name,) in self.conn.execute(
                    "SELECT name FROM temp.sqlite_master WHERE name LIKE "
                    "'vocab_%'").fetchall():
                self.conn.execute(f"DROP TABLE temp.{name}")
            self.conn.execute("DETACH DATABASE live")
        finally:
            shutil.rmtree(self.dir, ignore_errors=True)


def _vocab(conn, schema: str, table: str) -> str:
    name = f"vocab_{schema}_{table}"
    conn.execute(f"CREATE VIRTUAL TABLE IF NOT EXISTS temp.{name} USING "
                 f"fts5vocab('{schema}', '{table}', 'row')")
    return "temp." + name


def _scratch_table(conn, table: str, name: str) -> None:
    """`live.<name>`: an empty index made as `table` is (its tokenizer)."""
    conn.execute(re.sub(
        r"(?i)(VIRTUAL\s+TABLE\s+)[\"`\[]?" + table + r"\b[\"`\]]?",
        r"\g<1>live." + name, _create_sql(conn, table), count=1))


def _record_terms(conn, table: str) -> set:
    """Every term `table`'s tokenizer makes of any live entry's own words,
    superseded versions' too: what a segment of a healthy index may still
    hold, a row having been rewritten since it was last merged."""
    name = "own_" + table
    _scratch_table(conn, table, name)
    conn.execute(
        f"INSERT INTO live.{name} ({_COLUMNS}) SELECT e.seq, e.id, e.family, "
        f"COALESCE(e.def_name, ''), NULL, {_title('e')}, {_text('e')} FROM "
        "main.entry e")
    vocab = _vocab(conn, "live", name)
    return {r[0] for r in conn.execute(f"SELECT term FROM {vocab}")}


def _live_index(conn, table: str) -> None:
    """`live.<table>`: the index as live content alone would build it. A row
    keeps the words the Brain's own row has where a live record says them, and
    its entry's own words otherwise."""
    _scratch_table(conn, table, table)
    sup = _supersedes(conn)
    scope = ("(SELECT h.link_to FROM main.entry h WHERE h.link_from = e.id AND "
             "h.link_relation IN ('in-conversation', 'topic-of') "
             "ORDER BY h.seq LIMIT 1)")
    conn.execute(
        f"INSERT INTO live.{table} ({_COLUMNS}) "
        f"WITH kept AS MATERIALIZED (SELECT {_COLUMNS} FROM main.{table} "
        f"WHERE rowid IN ({_valid(table)})) "
        f"SELECT * FROM (SELECT * FROM kept UNION ALL "
        f"SELECT e.seq, e.id, e.family, COALESCE(e.def_name, ''), {scope}, "
        f"{_title('e')}, {_text('e')} FROM main.entry e WHERE e.seq NOT IN "
        f"(SELECT rowid FROM kept)) ORDER BY 1", {"supersedes": sup})
    conn.execute(f"INSERT INTO live.{table}({table}) VALUES('optimize')")


def _replace_index(conn, table: str, create: str) -> None:
    """Inside a transaction: `main.<table>` dropped and made again from
    `live.<table>`, in one segment."""
    conn.execute(f"DROP TABLE main.{table}")
    conn.execute(create)
    conn.execute(f"INSERT INTO main.{table} ({_COLUMNS}) SELECT {_COLUMNS} "
                 f"FROM live.{table} ORDER BY rowid")
    conn.execute(f"INSERT INTO main.{table}({table}) VALUES('optimize')")


def vocabulary_findings(conn, table: str) -> dict:
    """The Brain's index vocabulary against the live one (`live.<table>`, built
    by `_live_index`): terms, and how many rows and times each occurs."""
    main = _vocab(conn, "main", table)
    live = _vocab(conn, "live", table)

    def count(one, other, columns):
        return conn.execute(
            f"SELECT COUNT(*) FROM (SELECT {columns} FROM {one} EXCEPT "
            f"SELECT {columns} FROM {other})").fetchone()[0]

    return {"differs_from_live": count(main, live, "term, doc, cnt"),
            "live_not_held": count(live, main, "term, doc, cnt"),
            "terms_no_live_content_has": count(main, live, "term"),
            "terms": conn.execute(f"SELECT COUNT(*) FROM {main}").fetchone()[0]}


def _varint(block: bytes, at: int) -> tuple:
    """SQLite's variable-length integer at `at`, and where it ends."""
    value = 0
    for i in range(8):
        byte = block[at + i]
        value = (value << 7) | (byte & 0x7F)
        if not byte & 0x80:
            return value, at + i + 1
    return (value << 8) | block[at + 8], at + 9


def segment_terms(conn, table: str) -> set:
    """Every term physically in `table`'s segments, read from their leaf pages
    (FTS5's documented layout, `fts5_index.c`): a superset of the vocabulary
    `fts5vocab` shows, which hides the terms of rows rewritten or deleted since
    their segment was last merged. A page this cannot read is an error, never
    skipped.

    A leaf is `%_data` row `segment << 37 | page`: two bytes of the first rowid's
    offset, two of where the page index starts, the entries, then the page index
    -- the terms' offsets as varint deltas. A page's first term is whole; each
    later one is a shared-prefix length and the rest."""
    out = set()
    for rowid, block in conn.execute(
            f"SELECT id, block FROM main.{table}_data WHERE id > 10"):
        if (rowid >> 31) & 63:
            continue               # a doclist index page or an interior level
        end = len(block)
        footer = int.from_bytes(block[2:4], "big")
        if not 4 <= footer <= end:
            raise ValueError(f"{table}_data row {rowid} is not a leaf this reads")
        at, offset, last = footer, 0, None
        while at < end:
            delta, at = _varint(block, at)
            offset += delta
            if last is None:
                prefix, here = 0, offset
            else:
                prefix, here = _varint(block, offset)
            size, here = _varint(block, here)
            if here + size > footer or (last is not None and prefix > len(last)):
                raise ValueError(f"{table}_data row {rowid} is not a leaf this "
                                 "reads")
            last = (last[:prefix] if prefix else b"") + block[here:here + size]
            # the first byte says which index: '0' is the whole terms' own
            out.add(last[1:].decode("utf-8", "replace"))
    return out


def _written_free_pages(root: str) -> list:
    """The database file's free pages that hold anything: a writer with
    `secure_delete` leaves every one zero, a trunk page holding page numbers
    only (its list, and entries since taken from it)."""
    out = []
    with open(os.path.join(root, DB), "rb") as fh:
        head = fh.read(100)
        size = int.from_bytes(head[16:18], "big")
        size = 65536 if size == 1 else size
        pages = int.from_bytes(head[28:32], "big")
        trunk, seen = int.from_bytes(head[32:36], "big"), set()
        while trunk and trunk not in seen:
            seen.add(trunk)
            fh.seek((trunk - 1) * size)
            page = fh.read(size)
            count = int.from_bytes(page[4:8], "big")
            if any(int.from_bytes(page[i:i + 4], "big") > pages
                   for i in range(8 + 4 * count, size - 3, 4)):
                out.append(trunk)
            for i in range(count):
                leaf = int.from_bytes(page[8 + 4 * i:12 + 4 * i], "big")
                fh.seek((leaf - 1) * size)
                if fh.read(size).strip(b"\0"):
                    out.append(leaf)
            trunk = int.from_bytes(page[:4], "big")
    return out


def _record_tables(conn) -> list:
    """Every ordinary table: not a virtual table, not one of its shadows."""
    rows = conn.execute("SELECT name, sql FROM main.sqlite_master WHERE type = "
                        "'table'").fetchall()
    virtual = [n for n, s in rows if (s or "").upper().startswith(
        "CREATE VIRTUAL TABLE")]
    shadows = {v + suffix for v in virtual for suffix in (
        "_data", "_idx", "_content", "_docsize", "_config")}
    return sorted(n for n, _ in rows if n not in virtual and n not in shadows
                  and n not in DERIVED and not n.startswith("sqlite_stat"))


def _words_of(text: str) -> set:
    return set(re.findall(r"[a-z0-9]{%d,}" % WORD_LEAST, text.lower()))


def _from_backups(conn, backups) -> set:
    """The words of every erased row as an earlier backup still holds it, less
    the words any live row says."""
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
                        "SELECT row_id FROM erasure WHERE tbl = ?",
                        (table,)).fetchall():
                    got = old.execute(
                        f"SELECT {', '.join(columns)} FROM {table} WHERE "
                        "id = ?", (rid,)).fetchone()
                    for value in got or ():
                        if isinstance(value, str) and not value.startswith(
                                '{"erased":'):
                            out |= _words_of(value)
        finally:
            old.close()
    if not out:
        return out
    for table in _record_tables(conn):
        columns = [r[1] for r in conn.execute(
            f"PRAGMA main.table_info(\"{table}\")")]
        for row in conn.execute(
                "SELECT " + ", ".join(f"\"{c}\"" for c in columns)
                + f" FROM main.\"{table}\""):
            for value in row:
                if isinstance(value, str):
                    out -= _words_of(value)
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
    return sorted(p for p in out
                  if os.path.basename(p) not in brainlock.LOCK_FILES)


def _is_db(root: str, path: str) -> bool:
    return (os.path.dirname(os.path.abspath(path)) == os.path.abspath(root)
            and os.path.basename(path) in DB_FILES)


def _runs(path: str):
    """The words the file's bytes read as, case folded, block by block."""
    carry = b""
    try:
        with open(path, "rb") as fh:
            while True:
                block = fh.read(_CHUNK)
                data = carry + block.lower()
                carry = b""
                if block:
                    # a word cut by the block's end is read with the next one
                    cut = len(data)
                    while cut and data[cut - 1:cut].isalnum() \
                            and len(data) - cut < 4096:
                        cut -= 1
                    data, carry = data[:cut], data[cut:]
                yield _WORD.findall(data)
                if not block:
                    break
    except FileNotFoundError:
        return


def _words_in(path: str, words: set) -> set:
    """Which of `words` the file's bytes hold, as whole words."""
    found: set = set()
    if words:
        wanted = {w.encode() for w in words}
        for got in _runs(path):
            found |= wanted.intersection(got)
    return {w.decode() for w in found}


def _raw_words(conn, root: str, where: str) -> tuple:
    """(the words the database files' bytes read as, the words of a database
    holding only live content).

    The reference is a copy of the live rows (`VACUUM INTO`: no free page, no
    freed space) whose two search indexes are then built again from live content,
    and which is written out again. What the Brain's files say and it does not is
    stale -- words in free pages, in freed space or in the log -- found without
    knowing what was erased. Right after a rebuild the two are laid out alike;
    an index written to since packs live words differently, in fragments."""
    seen: set = set()
    for name in DB_FILES:
        if name.endswith("-shm"):
            continue                   # page numbers only: never content
        for got in _runs(os.path.join(root, name)):
            seen.update(got)
    box = tempfile.mkdtemp(prefix="mentis-remediation-", dir=where)
    try:
        image = os.path.join(box, "reference.db")
        conn.execute("VACUUM main INTO ?", (image,))
        ref = sqlite3.connect(image, isolation_level=None)
        try:
            if all(t in _tables(ref) for t in INDEXES):
                with _Scratch(ref, box):
                    for table in INDEXES:
                        _live_index(ref, table)
                    create = {t: _create_sql(ref, t) for t in INDEXES}
                    ref.execute("BEGIN IMMEDIATE")
                    for table in INDEXES:
                        _replace_index(ref, table, create[table])
                    ref.execute("COMMIT")
                ref.execute("VACUUM")
        finally:
            ref.close()
        reference: set = set()
        for got in _runs(image):
            reference.update(got)
    finally:
        shutil.rmtree(box, ignore_errors=True)
    return ({w.decode() for w in seen}, {w.decode() for w in reference})


def _read_as_live(word: str, known: set) -> bool:
    """Whether `word` is what live bytes read as where values meet: words of
    `known` run together (a row's values are stored side by side), with at most
    `STRAY` bytes of a record's header, which may be letters or digits, at either
    end."""
    for start in range(STRAY + 1):
        reached = {start}
        for at in range(start, len(word)):
            if at not in reached:
                continue
            for end in range(at + WORD_LEAST, len(word) + 1):
                if word[at:end] in known:
                    if len(word) - end <= STRAY:
                        return True
                    reached.add(end)
    return False


def _unaccounted(conn, seen: set, reference: set) -> set:
    """The words of `seen` that neither the reference nor live values run together
    account for."""
    left = seen - reference
    if not left:
        return left
    long = {word for word in left if len(word) > JOINED_MOST}
    # the pieces: the reference's own words, and every word of every live value
    # that a left-over word could be made of
    parts = {word[a:b] for word in left - long for a in range(len(word))
             for b in range(a + WORD_LEAST, len(word) + 1)}
    for word in long:
        parts.update(_trimmed(word))
    known = parts & reference
    for table in _record_tables(conn):
        columns = [f"\"{r[1]}\"" for r in conn.execute(
            f"PRAGMA main.table_info(\"{table}\")")]
        for row in conn.execute(
                f"SELECT {', '.join(columns)} FROM main.\"{table}\""):
            for value in row:
                if isinstance(value, str):
                    known |= parts & _words_of(value)
    return {word for word in left - long if not _read_as_live(word, known)} | {
        word for word in long if not any(p in known for p in _trimmed(word))}


def _trimmed(word: str):
    """`word` less at most `STRAY` bytes at either end."""
    return (word[a:len(word) - b] for a in range(STRAY + 1)
            for b in range(STRAY + 1) if len(word) - a - b >= WORD_LEAST)


def _file_digests(root: str) -> dict:
    out = {}
    for path in _files(root):
        if _is_db(root, path):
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
        info = list(conn.execute(f"PRAGMA main.table_info(\"{table}\")"))
        columns = [f"\"{r[1]}\"" for r in info]
        where, args = "", ()
        if table in upto:
            where, args = " WHERE seq <= ?", (upto[table],)
        key = [f"\"{r[1]}\"" for r in sorted(info, key=lambda r: r[5]) if r[5]]
        order = ", ".join(key or columns)
        h, count = hashlib.sha256(), 0
        for row in conn.execute(f"SELECT {', '.join(columns)} FROM "
                                f"main.\"{table}\"{where} ORDER BY {order}",
                                args):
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
                f"SELECT COALESCE(MAX(seq), 0) FROM main.{table}").fetchone()[0]
    return out


# -- the checks --------------------------------------------------------------------

def _erased_files(conn, root: str) -> list:
    """Bytes of files a deletion removed that are still held, though no live
    admission names them."""
    from mentis.spine import held
    gone = set()
    for (detail,) in conn.execute("SELECT detail FROM main.operational WHERE "
                                  "act = 'conversation-deleted'"):
        try:
            files = json.loads(detail).get("files") or []
        except (TypeError, ValueError, AttributeError):
            continue
        gone |= {f["digest"] for f in files if f.get("digest")}
    if not gone:
        return []
    live = set()
    for aid, locator in conn.execute(
            "SELECT id, json_extract(body, '$.locator') FROM main.entry WHERE "
            "family = 'admission' AND json_extract(body, '$.content') = 'held'"
            ).fetchall():
        if conn.execute("SELECT 1 FROM main.entry WHERE link_relation = "
                        "'purged' AND link_to = ? LIMIT 1",
                        (aid,)).fetchone() is None:
            live |= {d for d in gone if d in str(locator)}
    return sorted(d for d in gone - live if held.path(root, d).exists())


def _checks(store, root: str, where: str, recovered: set,
            rebuilt: bool) -> dict:
    """Step 5, on the Brain as it is. Reads only (its own scratch aside).
    `recovered` are the words earlier backups show erased rows held; `rebuilt`
    says the indexes were just rebuilt, so every byte can be held to account."""
    conn = store._conn
    checks = {}

    def check(name, ok, found):
        checks[name] = {"ok": bool(ok), "found": found}

    free = conn.execute("PRAGMA freelist_count").fetchone()[0]
    if rebuilt:
        check("no free page", free == 0, {"freelist_count": free})
    else:
        written = _written_free_pages(root)
        check("free pages hold nothing", not written, {
            "freelist_count": free, "written": len(written),
            "pages": written[:NAMED]})
    wal = os.path.join(root, DB + "-wal")
    size = os.path.getsize(wal) if os.path.exists(wal) else 0
    check("write-ahead log empty", size == 0, {"wal_bytes": size})
    rows = index_findings(conn)
    check("every index row is live content",
          all(not any(v.values()) for v in rows.values()), rows)
    recall = recall_findings(conn)
    check("the recall index is live content", not any(recall.values()), recall)
    grams = gram_findings(conn)
    check("the gram index is live content", not any(grams.values()), grams)
    with _Scratch(conn, where):
        vocab, physical = {}, {}
        for table in INDEXES:
            _live_index(conn, table)
            vocab[table] = vocabulary_findings(conn, table)
            live = _vocab(conn, "live", table)
            extra = segment_terms(conn, table) - _record_terms(conn, table) - {
                r[0] for r in conn.execute(f"SELECT term FROM {live}")}
            physical[table] = {"count": len(extra),
                               "terms": sorted(extra)[:NAMED]}
    check("index vocabulary is the live vocabulary", all(
        not (v["differs_from_live"] or v["live_not_held"]
             or v["terms_no_live_content_has"]) for v in vocab.values()), vocab)
    check("no index segment holds a term live content does not",
          not any(v["count"] for v in physical.values()), physical)
    seen, reference = _raw_words(conn, root, where)
    if rebuilt:
        stale = _unaccounted(conn, seen, reference)
        check("no word in a database file that live content does not account "
              "for", not stale,
              {"count": len(stale), "words": sorted(stale)[:NAMED]})
    database, elsewhere = {}, {}
    for path in _files(root):
        got = _words_in(path, recovered)
        if not got:
            continue
        if _is_db(root, path):
            # bytes a database of live content reads the same are not the word
            got -= reference
            if got:
                database[path] = got
        else:
            elsewhere[path] = got
    check("no erased row's words, as an earlier backup holds them, in a "
          "database file", not database, {
              "searched": len(recovered), "files": {
                  p: {"count": len(w), "words": sorted(w)[:NAMED]}
                  for p, w in database.items()}})
    integrity = [r[0] for r in conn.execute("PRAGMA integrity_check")]
    check("integrity_check", integrity == ["ok"], integrity[:NAMED])
    chain = store.verify_chain()
    check("record chain", chain["intact"], {
        "intact": chain["intact"], "erasures": chain.get("erasures"),
        "streams": chain.get("streams")})
    files = _erased_files(conn, root)
    check("erased files' bytes are gone", not files, files[:NAMED])
    return {"checks": checks, "elsewhere": elsewhere}


# -- the run -------------------------------------------------------------------------

def _checkpoint(conn) -> None:
    got = list(conn.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone())
    if got[0] != 0:
        raise Refused(f"the write-ahead log could not be truncated ({got}): "
                      "something else has the database open")


def _rebuild(store, where: str, stop) -> dict:
    conn = store._conn
    counts = {}
    with _Scratch(conn, where):
        for table in INDEXES:
            _live_index(conn, table)
        create = {t: _create_sql(conn, t) for t in INDEXES}
        with store.write():
            for table in INDEXES:
                _replace_index(conn, table, create[table])
                counts[table] = conn.execute(
                    f"SELECT COUNT(*) FROM main.{table}").fetchone()[0]
                stop(f"rebuilt:{table}")
            entries = conn.execute(
                "SELECT COUNT(*) FROM main.entry").fetchone()[0]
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
    # the file's own rewrite, the reference copy and the scratch indexes
    need = 3 * migrations.free_space_needed(root)
    free = shutil.disk_usage(os.path.dirname(root)).free
    if free < need:
        raise Refused(f"{free} bytes free beside the Brain; this needs {need}")
    lock, store = migrations._maintenance(root, purpose="remediate-erasure")
    started = time.time()
    # the scratch databases sit beside the Brain, on its volume, never in it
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
                "SELECT COUNT(*) FROM main.erasure").fetchone()[0],
            "evidence_backups": [os.path.abspath(b) for b in evidence_backups],
        }
        recovered = _from_backups(conn, evidence_backups)
        report["erased_words_from_evidence_backups"] = len(recovered)
        files_before = _file_digests(root)
        upto = _appended_upto(conn)
        tables_before = _table_digests(conn, upto)
        if not verify_only:
            # 1. what the files say that live content does not, before
            seen, reference = _raw_words(conn, root, where)
            report["before"] = {
                "words_live_content_does_not_account_for":
                    len(_unaccounted(conn, seen, reference)),
                "erased_words_of_an_evidence_backup_in_database_files":
                    len((seen - reference) & recovered)}
            stop("measured")
            # 2. the pending migrations, 0006 among them
            report["migrations_applied"] = []
            if st.state == migrations.NEEDS_MIGRATE:
                report["migrations_applied"] = migrations._run(
                    store, st, ms=migrations.migrations(),
                    upgrade_id=f"upg-{uuid.uuid4().hex[:12]}",
                    allow_breaking=False, hook=None)["applied"]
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
        verified = _checks(store, root, where, recovered, not verify_only)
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
        "meaning": "erased words (as an evidence backup shows them) found in "
                   "files that are not the database: a live held file may say "
                   "the same words; review each",
        "files": {p: {"count": len(w), "words": sorted(w)[:NAMED]}
                  for p, w in verified["elsewhere"].items()}}
    report["not_covered"] = (
        "copies made while the Brain was affected -- backups, snapshots, "
        "exports, copies for tests -- keep what they held when taken; list and "
        "expire or replace them")
    report["seconds"] = round(time.time() - started, 1)
    report["ok"] = all(c["ok"] for c in checks.values())
    return report

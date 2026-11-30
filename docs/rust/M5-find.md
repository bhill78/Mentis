# M5 indexed `find`

Rust owns `find`'s identity, coordinate, record-name, and Turn-text retrieval. Acquired-source
content remains the R5.2 seam: when a Brain has a declared source, the whole request still goes to
Python so one side supplies one complete answer. A matching Turn with a fillable block also forwards
because Python's render rules add block and field hits.

## Index and rollback

Additive migration `0004-entry-fts` has `min_reader=2`. It creates contentful Unicode-word and
trigram FTS5 tables. The backfill and append trigger index JSON string values, not JSON member names;
the same trigger attaches a Turn or Topic's Conversation when its link is appended. Attested erasure
blanks both indexes. All maintenance therefore commits or rolls back with the record write, including
writes made by a rollback Python release.

Corrective migration `0005-entry-fts-plan` also has `min_reader=2`. It removes the redundant
`(link_relation, seq)` index added with 0004: Windows SQLite preferred that broad index over the
existing scoped link indexes for recursive reply trees, turning a Conversation window into repeated
whole-relation scans. The FTS tables, their content, and both transactional triggers are unchanged.

The record reader declares the migration checksum but still has `LEDGER_LEAST=2`: a pre-migration
Brain remains readable, and an older reader may open and write the additive schema safely. Rust
serves `find` only after the current schema is present at the door.

## `0006-entry-fts-upkeep`: two defects of 0004, corrected

The release-blocking closure of the second one -- gates, the release safeguard, upgrades and the
remediation of affected Brains -- is [`M5-erasure.md`](M5-erasure.md).

**A Brain must not adopt 0004 without 0006.** Both were found on 2026-11-30, before either reached
DAY-TO-DAY.

1. **Every write walked the whole index.** FTS5 addresses a row by `rowid` or `MATCH` only; the
   insert trigger used the unindexed `ref` column, so each `in-conversation` or `topic-of` link (every
   post) read both indexes whole. `find` joined a hit's root the same way. With 2,000 unrelated Turns
   one agent post ran 662,000 instructions in its inserts against 30,000 before; now the whole post is
   unchanged by that growth. The replacement trigger and `find` use `rowid` (the entry's `seq`).
2. **Permanently deleted words stayed in the database file.** `test_seeded_content_is_gone_from_the_
   database_files` failed from 0004 on: the index keeps a rewritten row's old words until a merge, and
   its in-place rewrites left old text in freed space. Each erasure (Python `erasure.write_rows`, Rust
   `Txn::erase`) now optimizes both indexes in its own transaction, 0006 does so once, and every
   writer sets `PRAGMA secure_delete=ON`. FTS5's `secure-delete` option is deliberately not used: it
   finds a deleted row by walking its terms' lists, so every post would slow with the Brain. A Brain
   that ran 0004 without 0006 (TEST) may still hold, in freed space, words its index rewrote before
   the upgrade.

0006 also adds `idx_entry_vocabulary` (definition rows by name and version): a definition lookup
through `(def_name, def_version)` walked every entry of that Kind or Relation, so recording a Turn
cost more with each Turn already recorded. It is additive, `min_reader=2`: an older release opens the
Brain and its appends fire the new trigger (its erasures do not optimize, as before 0006).

### Reads that walked history by choosing a broad index

SQLite prefers `idx_entry_family` (on `family` alone) when a statement says `family = 'entry'` and
orders by `seq`, even over an id list or a Kind: `owner()`, the whole-Brain lookup, recall's and
brief's id reads and others read every entry. They now say `+family`. Link reads by relation alone
now name the Kind too (a link's definition name is its Relation). `door_query_plans` refuses these
shapes and an FTS5 table read without `MATCH` or `rowid`; `agent_post`'s tenfold guard counts the
writer's SQLite instructions (`Txn::meter_work`), which a timing bound of ten times did not catch.

The Turn and thread views searched every delivery's material for a Turn's id, and they and the
window's secondary read searched everything each addressee had ever been sent. All three now take
their candidates from `ref_index` (which every writer keeps for each record id a delivery names), so
they cost what was delivered about those Turns. An id of no record id's form, which no writer mints,
still takes Python's own read.

Still proportional to history, by what they answer: `kinds`' two counts.

## Retrieval and compatibility

Retrieval expands in three indexed stages: exact word/phrase title hits, trigram substring title
hits, then trigram substring prose hits. Current-version validation removes stale version candidates,
and Conversation-local reads supply Python's Turn number and display name. Identity and coordinates
remain exact hits and sort first; names remain ahead of Turns; `here` is ranking, never filtering.

The trigram stage deliberately improves on word-only FTS: Python's correct mid-token and title
substring answers, such as `plan` finding `Planning`, remain present without a record scan. One- and
two-character substring questions cannot be proved complete by FTS5 trigram postings, so they take
the compatibility path to Python instead of returning a partial answer. Unicode/case-fold results
are validated with Python-compatible lowering before they are returned.

`object_reads` holds 1,228 Python-oracle cases byte-for-byte. Its tenfold guard adds 2,000 unrelated
Turns and requires the same answer with bounded latency. `door_query_plans` plans the record half
directly (even on a fixture whose declared source makes public `find` forward) and requires an FTS
virtual-table plan with no unapproved chained-table scan.

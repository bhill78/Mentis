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

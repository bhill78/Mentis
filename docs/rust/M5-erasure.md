# Permanent deletion removes content from the database files

Owner, 2026-11-30: the defect `0004-entry-fts` shipped (erased words stayed in `corpus.db`) is a
release-blocking M5 regression. This is what closes it. The cause and the first correction
(`0006-entry-fts-upkeep`, `secure_delete`, an index merge in every erasure) are in
[`M5-find.md`](M5-find.md).

## The one sanctioned exception to the append-only record

Moved from `AGENTS.md` on 2026-12-03. Permanent deletion with epistemic preservation (owner,
2026-11-13; schema `0002-erasure`): *attested erasure*. Only `mentis.conversation.erasure.delete`
-- the owner permanently deleting a Conversation that is in Trash -- and its `reapply` (the owner
re-applying, on a Brain restored from an earlier backup, a deletion the deletion ledger lists)
may, in one transaction with its `conversation-deleted` act and one `erasure` row per changed
row, replace exactly these content columns with the marker `{"erased":"<deletion act id>"}`:
`entry.body`, `operational.detail` (with `operational.because` set to NULL) and
`delivery.material`. Nothing else: no other column, no other table, no row deleted, no row erased
twice. The triggers refuse every other UPDATE and every DELETE, and `verify_chain` (Python and
Rust) accepts an erased row only as attested. There is no other writer of erasure.

## The guarantee, and the release gates that hold it

After a permanent deletion and its cleanup, the erased content is in no Brain file: the main
database, the write-ahead log and shared memory, free pages and freed space, FTS5's storage
(`*_data`, `*_idx`, `*_content`) and both vocabularies, the deletion ledger and the Brain's other
siblings, and SQLite's temporary files.

| Gate | Covers |
|---|---|
| `tests/test_conversation_erasure.py::test_seeded_content_is_gone_from_the_database_files` | the original gate, kept |
| `tests/test_erasure_files.py` | normal use, a large deletion, a restart, a second deletion; a process killed inside the transaction, after the ledger line, after the commit and before the checkpoint, then recovered; temporary files; writer settings |
| `tests/test_erasure_upgrade.py` | upgrades from production's schema (0001-0003) and TEST's (0001-0005) killed at every step; remediation, also killed at every step; what the remediation check detects |
| `tests/test_search_index_guard.py` | no release exposes 0004/0005 without 0006 |
| `crates/mentis-record/tests/erasure_files.rs` | the Rust writer's erasure, also with the process dying inside it |
| `crates/mentis-record/tests/writer.rs::the_writer_refuses_the_search_index_without_its_upkeep_and_names_the_repair` | the Rust writer's refusal |
| `crates/mentis-install/tests/migrate_interrupted.rs` | the Rust migration killed part way from both schemas |

The Python files that kill or patch Python's own transaction are skipped under
`MENTIS_WRITE_DOOR=rust`; the Rust files cover that writer.

Writers keep freed space zero (`PRAGMA secure_delete=ON`) and keep statement journals in memory
(`PRAGMA temp_store=MEMORY`): a statement journal holds rows as they were before the erasure, and
SQLite writes a large one to a temporary file.

## Never 0004 or 0005 without 0006

- **Release tools** (`tools/env/mentis_env.py`, `tools/linux/mentis_linux.py`, one rule in the
  former): a release that declares the index without its upkeep is not built, deployed, promoted,
  switched to, rolled back to or started. A Brain left at schema 4 or 5 takes only a release that
  brings 0006, with `--migrate` (Linux: `update`). Checked before anything is stopped.
- **Rollback past the correction.** On a Brain that has the index, a release from before 0006
  (production's current one included) would delete without removing the words. A switch to it is
  refused unless `--accept-incomplete-erasure "why"` is given with `rollback`; it is recorded, and
  `remediate-erasure` is owed after any deletion made while it served. The tools' own automatic
  return to the release that was serving, when a new one does not start, is not gated.
- **The record.** Python opens such a Brain read-only (`needs-migrate`) and names the repair.
  The Rust writer refuses it (`OpenRefused::SearchIndexUnrepaired`) and names the repair. Both
  runners apply all pending migrations in one transaction, so neither leaves a Brain between 0003
  and 0006.

## The recall index (`0007-recall-index`)

`recall_words` is a third search index: the lowered words of every entry that states something. Its
erasure trigger (`recall_erasure`) removes the erased row, takes it out of the length counts and
merges the index, in the erasure's own transaction, whichever writer erases. That is what lets a
release that predates 0007 serve such a Brain (it is additive, `min_reader` 2) without leaving
erased words in the index. The writers' `secure_delete` zeroes what the merge frees.
`remediate-erasure` compares the index and its counts with live content (`the recall index is live
content`); the two derived tables are not compared as records.

## The pulse while a native deletion commits

The ledger line is written before the commit, so in between every read is refused by the ledger
gate. Python's `/api/pulse` answers 500 there; the native one answers 200 with the caller's own
`since` as the durable half (empty without one), no `moved`, and reads nothing, so a later pulse
sees what committed. It does so only for a refusal that overlaps a deletion this process is
committing (`conversation_erasure::CommitMark`). A ledger listing a deletion nobody is committing
(a Brain restored from before it, a ledger that could not be put back) is refused, the pulse too.
Every other read of the gate is unchanged.

## The work overview while and after a native deletion

`GET /api/work` (and the drawer, `/api/work/<id>`) refused while a deletion this process is
committing is made again once the commit is over (`CommitMark::over`), within the lane's read
patience, then told busy. Python answers 500 in that window. A gate with no commit behind it is
the 500 every read gets. The work keeper does not take its 5 s pause after a pass the gate
refused: nothing was read, so the next reader's ask retries it.

A kept model behind or failed is answered as it stands with Python's `standing`. Not so one
brought up to before a `conversation-deleted` act: it still holds the erased work, so only the
rebuilt model answers (waited for, then busy). A model not built yet is waited for the same way.
None of these is a forward, which the no-Python table would answer 422.

## Remediating a Brain that ran 0004 (TEST, the preview)

```
# server stopped; run with the release's own Python from its code directory
python -m mentis.brain remediate-erasure <brain> --report <file outside the Brain> \
    [--evidence-backup <backup taken before the deletions>]...
```

It takes the exclusive lock, applies pending migrations, builds both indexes again from live
content, truncates the log, `VACUUM`s, truncates again, and verifies:

1. no free page; an empty log (also after close);
2. every index row says what a live record says; both vocabularies equal vocabularies built again
   from live content;
3. no term in any index segment that no live record says -- read from the segment leaf pages,
   because `fts5vocab` hides the terms of rewritten rows until their segment is merged;
4. no word in a database file that a reference holding only live content does not account for
   (the reference is a `VACUUM INTO` copy with its indexes rebuilt; bytes that read as live values
   run together are accounted for);
5. with `--evidence-backup`: no word of an erased row, as that backup holds it, in a database file
   (found in other files: listed for review, since a live held file may say the same word);
6. erased files' bytes gone; `integrity_check`; the record chain; every record row and every other
   file of the Brain and its siblings (credentials, sessions, ledger) byte for byte unchanged.

Exit 0 all passed, 1 a check failed, 2 refused (nothing changed), 3 failed part way (run it
again). `--verify-only` checks a Brain without writing a record; it asks that free pages be zero
instead of absent and leaves out check 4, which is exact only right after a rebuild.

It needs free space beside the Brain of six times the database and its log, for the rewrite and
the scratch databases (removed afterwards).

**Not covered:** copies made while a Brain was affected (backups, snapshots, exports, test
copies, VM disk backups) keep what they held.

## Measured (devbox, a copy of TEST's Brain: 693 MB, 70,202 entries, 0001-0006)

TEST had no `conversation-deleted` act: nothing was ever permanently deleted from it. Its 1,307
free pages and index segments held 6,169 words live content does not account for (rewritten index
rows, written before `secure_delete`).

- **Remediation:** 272 s, peak memory 1.25 GB, 11 GB written (scratch included), database
  693 MB -> 679 MB. Every check passed.
- **Insert** (a Turn's entry and its link, both index triggers): median 1,400-1,500 SQLite
  instructions and 0.4-0.9 ms on a 254-entry Brain and on this 70,202-entry one: independent of
  history.
- **Permanent deletion**, per Conversation (index: 20 MB words, 123 MB trigram):

  | posts | rows erased | index merge | writer held | total | written by the merge | log before truncation |
  |---|---|---|---|---|---|---|
  | 4 | 42 | 2.1 s | 2.3 s | 3.3 s | 256 MB | 151 MB |
  | 8 | 50 | 2.1 s | 2.3 s | 2.9 s | 268 MB | 151 MB |
  | 40 | 350 | 2.2 s | 2.4 s | 3.0 s | 283 MB | 154 MB |
  | 259 | 2,554 | 2.1 s | 3.0 s | 9.6 s | 266 MB | 178 MB |

  The merge (`optimize`) grows with the index, about 15 ms per MB of it; only the owner's permanent
  deletion pays it. It is kept: removing a row's old words means rewriting every segment that holds
  them, which for the large merged segment is the whole index. FTS5's `secure-delete` option leaves
  the older shadowed copies a rewritten row has in other segments, changes the on-disk format, and
  slows every post (the first correction measured that). An incremental `merge` run after the commit
  would shorten the writer hold but leave erased words on disk between the commit and its last step;
  it is not worth that for an action this rare.

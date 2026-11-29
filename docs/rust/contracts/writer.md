# Contract: the Brain writer (M2)

Owner decision 2026-11-28: Rust becomes the primary implementation of Mentis, persistence included
(`C:\Work\evidence\rust-first-2026-11-28\MIGRATION-PLAN.md`, M2). This is the writer that decision
needs, built from the W0 prototype (`rust-w0`, `tests/w0/writer`) onto the current schema. **No
route uses it yet**, and nothing here changes what Python writes.

## Shape

- `mentis_record::write::Writer::open(root, WriterConfig)` opens `corpus.db` read-write with
  `WRITE_FLAGS` (never `CREATE`), refusing as a reader is refused (missing, restoring, `.mentis.lock`
  held exclusive, a schema ledger other than `0001-adopt` + `0002-erasure`, a deletion the ledger
  lists and the Brain doesn't hold). It holds `.mentis.lock` shared for its life and sets
  `Store`'s pragmas (WAL, `synchronous=NORMAL`, `foreign_keys`, `recursive_triggers`).
- **One task owns the one write connection.** Jobs reach it over a bounded queue
  (`WriterConfig::queue`, default 256); a full queue answers `QueueFull` at once.
- **A job is one transaction:** `.mentis.writer.lock` (W0, bounded by `lock_wait`, default 60 s),
  `BEGIN IMMEDIATE`, the deletion-ledger watch (`Store._watch`), the job, `COMMIT`; any error or
  panic rolls back. A job's checks are made through `Txn::query` (read-only statements, seeing the
  job's own appends), so no check is carried across the lock.
- **Giving up is exact.** `Pending::wait_for` past its limit, or dropping the `Pending`, gives the
  job up: skipped if it hasn't started, rolled back at its commit if it has. One atomic decides
  between "commit" and "given up", so the answer is `Cancelled` (nothing was or will be written)
  or the commit's own answer, never "maybe". `Writer::stats` counts submitted, refused (queue
  full), started, committed, failed and cancelled jobs, and the queue's depth; `Txn::waited` is how
  long a job waited for the writer lock and `BEGIN IMMEDIATE`.
- **API:** `Writer::{append_act, create_entry, create_entries, record_delivery}` for one row, and
  `Writer::submit/run(|tx| ...)` for an atomic multi-write over `Txn::{append_act, append_entry,
  append_entries, append_delivery, erase, query}`.

## Checkpoints (`write/checkpoint.rs`) and backups (`write/backup.rs`)

- **Not in commits:** `wal_autocheckpoint` is off on the write connection. A WAL hook signals each
  commit's frame count to a checkpoint thread.
- **The checkpoint thread:** the writer starts it, it has a `query_only` connection of its own, and
  it is stopped at close. It runs PASSIVE concurrently with commits, past 1,024 waiting frames and
  when commits go quiet (100 ms). It sleeps on that signal: no idle CPU.
- **The writer never waits for it:** it copies a short remainder itself (≤512 frames, only when the
  thread is idle) so the log can restart.
- **TRUNCATE:** only when commits are quiet and everything is copied, to give a file past 64 MB its
  space back.
- **The log's size:** at half the back-pressure bound (~48 MB) the writer has the thread leave a
  gap and copies the last few MB itself, so the log restarts. If the thread is further behind,
  each job slows by up to 20 ms until it catches up. Not while a reader pins the log.
- **At close:** a final TRUNCATE.
- **The longest reader hold** is measured, and said in the log at each doubling past 1 s.
- **Unchanged:** `synchronous`, and kill safety (SQLite's own checkpoints).
- **Selectable:** `CheckpointPolicy::Inline` is SQLite's own autocheckpoint, for comparison.
- **Backups:** `Writer::backup_to(path)` is SQLite's online backup in steps from the write
  connection, between jobs. No snapshot is held across steps, and commits made meanwhile are in the
  copy. `Store.snapshot` uses it through the write door.

## Byte parity with `Store`

Each append reads its chain head inside the transaction and hashes with `canonical`/`row_hash`;
JSON is `pyjson::dump` (`_dump`, the erasure marker's exact form included); `about or []`,
`detail or {}`, `behavioural_sources or []`; the reference index (`ref_index`, `ref_index_mark`,
`catch_up` when behind) and the Trash / deleted-Conversation guard (`conversation/erasure.py`
`Guard`) are ported rule for rule. `Txn::erase` is `Store.erase` (plan, act with
`detail.erasure = {rows, digest}`, erasure rows, the UPDATEs the 0002 triggers allow, index rows
dropped): the only UPDATE of a chained table in the crate. Triggers are unchanged.

What it cannot be sure Python would write the same, it refuses with `Unsure` before writing
(owner, W0 question 10: such writes stay with Python): JSON nested past what `pyjson::loads` reads,
an `about` Python's guard would raise on, and an id written directly against a non-ASCII character
whose `\w` class Python and Rust might disagree on.

Proof: `tests/test_m2_writer_parity.py` (both writers, two copies, every table compared, both
verifiers, readers beside each writer), `crates/mentis-record/tests/writer.rs`. Under stress
(threads and processes, a full queue, Python's `Store` on the same copy, cancellation, failed
writes, a killed writer process): `crates/mentis-record/tests/writer_stress.rs`; numbers:
`crates/mentis-record/benches/writer_stress.rs` and
`C:\Work\evidence\rust-first-2026-11-28\writer-stress.md`.

## Not here

The Conversation-level permanent deletion (inventory, impact, ledger, erase sets, cleanup,
reapply), `append_imported`, `checkpoint`, the index rebuild, a migration runner and Brain
creation. Python's in-process memos are not told of a Rust commit (W0 section 3's compare is
Python's side of the interim door).

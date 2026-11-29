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

## Checkpoints (`write/checkpoint.rs`)

- **Not inside commits:** `wal_autocheckpoint` is off on the write connection. A WAL hook counts the
  frames each commit leaves.
- **When it runs:** the writer task checkpoints between jobs. Normally that is a PASSIVE checkpoint
  once commits go quiet (100 ms after the last one). Under sustained writes it runs once 4,096 frames
  are waiting.
- **Escalation:** past 32,768 frames (a reader held its snapshot) the writer escalates to TRUNCATE,
  waiting at most 250 ms for readers. If a reader holds it off, it backs off: 1 s, then doubling to
  30 s.
- **Large log files:** once commits are quiet and everything is copied back, a log file past 64 MB
  is truncated, if nobody is reading.
- **At close:** a final TRUNCATE.
- **No CPU when idle:** the quiet timer is armed only by a commit. An idle writer blocks on its
  queue.
- **Unchanged:** every checkpoint is SQLite's own, on the one write connection. `synchronous` stays
  `NORMAL`, and a kill mid-checkpoint is recovered by SQLite on the next open.
- **The old behaviour stays selectable:** `WriterConfig::checkpoints = CheckpointPolicy::Inline` is
  SQLite's own autocheckpoint, kept for comparison. The bounds are `checkpoint_bounds`.
- **Not bounded: a reader that never lets go.** SQLite can't restart the log past a snapshot still
  in use, so the log grows for as long as the reader holds it. It is truncated once the reader
  lets go. Rust's read scopes end within 2.5 s.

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

# Contract: the one write door (M2, interim)

While write families still live in Python, Python's `Store` writes through the front's one Rust
[writer](writer.md). This replaces Python's own `BEGIN IMMEDIATE` with a transaction of that
writer, so there is one writer: never two, never a fallback. **Removal point: M7**, when Python
no longer writes. Off unless `MENTIS_WRITE_DOOR=rust`. The default stays Python's local `Store`
until TEST has verified the door.

## Switching it on

- `MENTIS_WRITE_DOOR=rust` in the launcher's environment.
  - **The front:** opens the Brain with `Writer::open` at start, and refuses to start if it can't.
    It serves `POST /private/write`.
  - **The launcher:** starts the front first, because Python's start writes. It waits for the
    door (an empty `POST /private/write` answers 200), then starts Python with
    `MENTIS_WRITE_DOOR_AT=<host>:<port>`, then waits for `/api/server` through the front.
  - **Python:** every `Store` it opens has its connection `query_only` and writes through the
    door.
- **Authentication:** loopback and `X-Mentis-Boot-Secret`, as `/private/grants` has them. There
  is no new scheme.

## The protocol

1. `POST /private/write` `{"begin": {"wait_ms": 5000}}` queues one writer job.
2. The job takes the writer lock and `BEGIN IMMEDIATE`, and runs the deletion-ledger check.
3. It then answers `200 {"began": true}`. A job that hasn't begun within `wait_ms` is given up,
   and the answer is "database is locked", as Python's own `busy_timeout` would give.
4. From then on the connection carries the transaction as frames, each a 4-byte big-endian
   length followed by JSON. The writer task reads and answers them on the socket directly.
   - `query`: a read `Store` makes inside its transaction; it sees the transaction's appends.
     A statement that would write is refused.
   - `entries`, `act`, `delivery`: rows as `Store` builds them, JSON columns already `_dump`ed.
     The writer reads the chain head, hashes, and keeps `ref_index`, as proven in
     `test_m2_writer_parity`. A column that wouldn't be stored byte for byte as given is
     refused.
   - `erase`: `Store.erase`, through `Txn::erase`, the only erasure writer.
   - `catch_up`, `rebuild_index`: `erasure.catch_up` and `erasure.rebuild`.
   - `commit` and `rollback`.
5. The transaction is tied to the connection. If the connection ends first, the transaction
   rolls back. After commit or rollback the connection stays open for the store's next
   transaction.

## Backups

`{"backup": {"path": ..., "corpus_id": ...}}` (not a transaction) makes the front's writer copy the
database to a new file, in steps from its own connection (`Writer::backup_to`). With the door on,
`Store.snapshot` uses it, so a backup never pins the write-ahead log.

## What `Store` keeps exactly

- **Its checks:** the read-beside-writer refusal, read-only refusals and the deletion-ledger
  watch (Python's, through the transaction's reads; the writer checks the ledger as well).
- **Its counters and memo notes:** `writes`, `commits`, `rollbacks`, `committing`, and
  `revisions.note_write`.
- **The write guard:** the Conversations' own `Guard` is asked by the writer (`write/guard.rs`,
  the same rules) unless a deletion is writing its own rows. Any other guard is asked in Python,
  as before.
- **Its exceptions:**

  | Cause | Exception |
  |---|---|
  | A constraint (`UNIQUE`, `CHECK`, the append-only triggers) | `sqlite3.IntegrityError` |
  | Busy | `sqlite3.OperationalError("database is locked")` |
  | Trash or deleted | `ConversationNotWritable` |
  | The ledger | `BrainNotWritable`, through `Store._gated` |
  | An erasure's missing row | `LookupError` |
  | A door that can't carry the write | `WriteDoorUnavailable(sqlite3.OperationalError)`: nothing was written |

- **Op keys:** in door mode, `opkeys` takes no per-key Python lock. The key is asked inside the
  transaction, and the one writer runs one transaction at a time, so a resend finds the first
  one's key or writes first.

## Failure

- **The door is unreachable, or the front is restarting:** the write fails. A kept connection
  that has gone is tried once afresh, because a begin on a dead connection began nothing.
- **A commit's answer is lost:** Python waits for `.mentis.writer.lock` (up to 60 s), which
  means no writer job is still running. It then looks for the transaction's first row. If the
  row is there, the write stands; if not, the write fails. The answer is never "maybe". Within
  the front, the writer's single commit-or-give-up decision (`Pending`) makes the same
  guarantee.

## Where Python writes locally, still one writer

- **A Brain this process has to itself:** under `brainlock.exclusive` (restore, migrate) or an
  exchange apply's hold. Nothing else, no front included, has it open.
- **The owner's ledger override** (`erasure.ledger_unchecked`: check `--repair`, reapply): every
  server refuses that Brain, the front included.

## Proof

- `tests/test_m2_write_door.py`:
  - parity over the 522-transaction corpus;
  - exceptions;
  - no fallback;
  - the front killed mid-transaction and under load;
  - a lost commit answer;
  - retries after a lost response, with and without op keys;
  - fairness across processes.
- `tests/m2_door_plugin.py`: runs ordinary test files through the door.
- `tests/m2_door_rtt.py`: per-op cost.

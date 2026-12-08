//! The Brain writer (M2 of the Rust-first plan, `MIGRATION-PLAN.md`; the W0 design,
//! `docs/rust/W0-design.md`). Contract: `docs/rust/contracts/writer.md`.
//!
//! **One writer task owns the one write connection.** [`Writer::open`] opens `corpus.db` read-write
//! (never creating it), in WAL, and starts one thread that owns that connection for its whole life.
//! Every write is a job sent to that thread over a bounded queue; a full queue refuses at once
//! ([`WriteError::QueueFull`]) rather than queueing without end. A job runs as ONE transaction:
//! the writer lock (`.mentis.writer.lock`, W0), `BEGIN IMMEDIATE`, the deletion ledger's watch,
//! the job's own checks and appends, then `COMMIT`, or `ROLLBACK` on any error. So a check a job
//! makes is made inside the transaction it acts in, and is never carried across a lock.
//!
//! **What a row is, exactly as Python's `Store` writes it.** Each append reads its chain head
//! inside the transaction, hashes with [`crate::canonical`] and [`crate::row_hash`], encodes JSON
//! with [`crate::pyjson::dump`] (`_dump`), keeps `about or []` / `detail or {}`, and maintains the
//! reference index (`ref_index`, `ref_index_mark`) and the Trash / deleted-Conversation guard as
//! `spine/erasure.py` and `conversation/erasure.py` do. The 0002 triggers are unchanged: the only
//! UPDATE this module issues is [`Txn::erase`]'s, the sanctioned erasure, which the triggers check.
//!
//! **No HTTP route uses this yet.** It is the API the later families call.

mod backup;
mod checkpoint;
mod guard;
pub mod opkeys;
pub(crate) mod refs;
mod lag;
pub use lag::{LAG_STATEMENTS, LagRow, lagging};
mod txn;

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OpenFlags};

use crate::lock::{NotTaken, OpenLock, WriterLockFile};
use crate::pyjson::Py;
use crate::{CORPUS_DB, OPEN_LOCK, OpenRefused, RESTORING};

pub use backup::BackupDone;
pub use checkpoint::{Bounds as CheckpointBounds, Policy as CheckpointPolicy};
pub use txn::Txn;

/// The settings `Store.__init__` and `_configure` give a writable connection.
/// `secure_delete`: the search index rewrites rows in place, and what an erasure must remove may
/// not linger in the space that frees. `temp_store`: a statement's own journal holds rows as they
/// were, so it stays in memory, never in a temporary file.
const WRITE_PRAGMAS: &str = "PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON; \
    PRAGMA recursive_triggers=ON; PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; \
    PRAGMA secure_delete=ON; PRAGMA temp_store=MEMORY;";

/// How the write connection is opened: read-write, never created.
const WRITE_FLAGS: OpenFlags = OpenFlags::SQLITE_OPEN_READ_WRITE
    .union(OpenFlags::SQLITE_OPEN_NO_MUTEX)
    .union(OpenFlags::SQLITE_OPEN_EXRESCODE);

/// How a writer is shaped.
#[derive(Clone, Debug)]
pub struct WriterConfig {
    /// Jobs that may wait for the writer task. Past it, [`WriteError::QueueFull`].
    pub queue: usize,
    /// How long a job waits for `.mentis.writer.lock` (W0's `Writer.wait`) before
    /// [`WriteError::WriterLockBusy`].
    pub lock_wait: Duration,
    /// Who runs checkpoints (`write/checkpoint.rs`): a checkpoint thread of the writer's, by default.
    pub checkpoints: checkpoint::Policy,
    /// The frame counts those checkpoints work to.
    pub checkpoint_bounds: checkpoint::Bounds,
}

impl Default for WriterConfig {
    fn default() -> Self {
        WriterConfig {
            queue: 256,
            lock_wait: Duration::from_secs(60),
            checkpoints: checkpoint::Policy::Writer,
            checkpoint_bounds: checkpoint::Bounds::default(),
        }
    }
}

/// One of the three chained tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Table {
    Entry,
    Operational,
    Delivery,
}

impl Table {
    pub fn name(self) -> &'static str {
        match self {
            Table::Entry => "entry",
            Table::Operational => "operational",
            Table::Delivery => "delivery",
        }
    }
}

/// An entry as `_flatten` stores it: `body` is the value, encoded by `_dump` on the way in.
#[derive(Clone, Debug, PartialEq)]
pub struct EntryRecord {
    pub id: String,
    pub family: String,
    pub def_name: Option<String>,
    pub def_version: Option<i64>,
    pub body: Py,
    pub attributed_to: String,
    pub written_by: Option<String>,
    pub recorded_at: f64,
    pub origin: Option<String>,
    pub link_from: Option<String>,
    pub link_to: Option<String>,
    pub link_relation: Option<String>,
    pub link_relation_version: Option<i64>,
}

/// An operational act as `append_operational` takes it: `about or []`, `detail or {}`.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ActRecord {
    pub id: String,
    pub at: f64,
    pub actor: String,
    pub act: String,
    pub conversation: Option<String>,
    pub turn: Option<String>,
    pub execution: Option<String>,
    pub runtime: Option<String>,
    pub because: Option<String>,
    pub caused_by: Option<String>,
    pub about: Option<Py>,
    pub detail: Option<Py>,
}

/// A delivery as `append_delivery` takes it: `behavioural_sources or []`.
#[derive(Clone, Debug, PartialEq)]
pub struct DeliveryRecord {
    pub id: String,
    pub execution: String,
    pub conversation: Option<String>,
    pub participant: Option<String>,
    pub runtime: Option<String>,
    pub mechanism: String,
    pub at: f64,
    pub material: Py,
    pub behavioural_sources: Option<Py>,
    pub operation_ok: bool,
}

/// One row written: where it went, and the link it made in its chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Appended {
    pub table: Table,
    pub id: String,
    pub seq: i64,
    pub prev_hash: String,
    pub hash: String,
}

/// What [`Writer::checkpoint_truncate`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkpointed {
    /// The log was truncated (its last result's `busy` was 0).
    pub truncated: bool,
    /// The last result: (busy, log frames, frames checkpointed).
    pub result: Vec<i64>,
    /// The log file's size afterwards (0 when absent).
    pub wal_bytes: u64,
}

/// What [`Txn::erase`] did: `Store.erase`'s answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Erased {
    pub act: Appended,
    pub rows: usize,
    pub digest: String,
    /// `(table, row id, row hash, residual)`, as the erasure rows hold them.
    pub planned: Vec<(Table, String, String, String)>,
}

/// Why a write did not happen. Nothing was committed in any of these.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum WriteError {
    /// The queue was full: nothing was sent. The caller answers (a 503) rather than waits.
    QueueFull,
    /// The writer task has stopped.
    Closed,
    /// The submitter gave up (its wait ran out, or it dropped the [`Pending`]) before the job
    /// committed. Nothing of the job was written, and it never will be.
    Cancelled,
    /// `.mentis.writer.lock` stayed held past [`WriterConfig::lock_wait`].
    WriterLockBusy,
    /// The deletion ledger lists a permanent deletion this Brain does not hold.
    DeletionsNotHeld { detail: String },
    /// A write into a Conversation in Trash or deleted (`ConversationNotWritable`, 409):
    /// `code` is `conversation-in-trash` or `conversation-deleted`.
    NotWritable {
        code: &'static str,
        conversation: String,
        refused: String,
        error: &'static str,
    },
    /// A value Python would write or read differently than this can be sure of (nesting past
    /// what `loads` reads, a lone surrogate, an `about` Python's guard would raise on). Owner,
    /// W0 question 10: such a write goes to Python, so this refuses before writing anything.
    Unsure { detail: String },
    /// The job's own refusal, in its words.
    Refused { detail: String },
    /// A row an erasure names isn't there (`LookupError`), or its UPDATE count was off.
    Erasure { detail: String },
    /// SQLite's own words.
    Sqlite {
        detail: String,
        /// SQLite's extended result code, 0 when the failure wasn't SQLite's own.
        code: i32,
    },
    /// The job panicked; its transaction was rolled back.
    Panicked,
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WriteError::QueueFull => f.write_str("the writer's queue is full"),
            WriteError::Closed => f.write_str("the writer has stopped"),
            WriteError::Cancelled => {
                f.write_str("the write was given up before it committed; nothing was written")
            }
            WriteError::WriterLockBusy => f.write_str("the writer lock was not free in time"),
            WriteError::DeletionsNotHeld { detail }
            | WriteError::Unsure { detail }
            | WriteError::Refused { detail }
            | WriteError::Erasure { detail } => f.write_str(detail),
            WriteError::NotWritable { error, .. } => f.write_str(error),
            WriteError::Sqlite { detail, .. } => write!(f, "SQLite: {detail}"),
            WriteError::Panicked => f.write_str("the write job panicked and was rolled back"),
        }
    }
}

impl std::error::Error for WriteError {}

pub(crate) fn sql(error: rusqlite::Error) -> WriteError {
    let code = match &error {
        rusqlite::Error::SqliteFailure(failure, _) => failure.extended_code,
        _ => 0,
    };
    WriteError::Sqlite {
        detail: error.to_string(),
        code,
    }
}

/// Why the writer was not opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriterRefused {
    /// The reasons a reader is refused, which apply to the writer first.
    Open(OpenRefused),
    /// The writer's own files or connection.
    Unwritable { detail: String },
}

impl fmt::Display for WriterRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WriterRefused::Open(why) => why.fmt(f),
            WriterRefused::Unwritable { detail } => {
                write!(f, "the Brain could not be opened for writing: {detail}")
            }
        }
    }
}

impl std::error::Error for WriterRefused {}

type Job = Box<dyn FnOnce(&mut txn::State) + Send>;

/// The handle to the writer task. Cloning it is cheap; the task stops when the last handle and
/// [`Writer::close`] have gone.
#[derive(Clone)]
pub struct Writer {
    jobs: SyncSender<Job>,
    corpus_id: String,
    counts: Arc<Counts>,
}

/// What the writer has done since it opened. Read with [`Writer::stats`].
#[derive(Default)]
pub(crate) struct Counts {
    pub(crate) submitted: AtomicU64,
    pub(crate) refused_full: AtomicU64,
    pub(crate) started: AtomicU64,
    pub(crate) committed: AtomicU64,
    pub(crate) failed: AtomicU64,
    pub(crate) cancelled: AtomicU64,
    /// How long jobs held the writer (from taken off the queue to their answer), and waited in
    /// the queue before that, microseconds: in all and at most.
    pub(crate) held_micros_total: AtomicU64,
    pub(crate) held_micros_max: AtomicU64,
    pub(crate) queued_micros_total: AtomicU64,
    pub(crate) queued_micros_max: AtomicU64,
    /// Every committed job advances this condition. Record-dependent waiters sleep here instead
    /// of polling SQLite; they still re-read the record after waking because the commit itself,
    /// not this process-local hint, is authority.
    pub(crate) changes: Arc<(Mutex<u64>, Condvar)>,
    pub(crate) checkpoints: Arc<checkpoint::CheckpointCounts>,
}

/// A snapshot of [`Writer::stats`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WriterStats {
    /// Jobs accepted into the queue.
    pub submitted: u64,
    /// Jobs refused because the queue was full.
    pub refused_full: u64,
    /// Jobs taken off the queue (run, or skipped as given up).
    pub started: u64,
    pub committed: u64,
    /// Rolled back on an error or a panic.
    pub failed: u64,
    /// Given up by their submitter before committing.
    pub cancelled: u64,
    /// PASSIVE checkpoints the checkpoint thread ran (when commits went quiet, or past the busy
    /// bound while they kept coming).
    pub checkpoints: u64,
    /// TRUNCATEs that gave a large log file's space back, and those a reader or the writer held off.
    pub truncations: u64,
    pub truncations_held_off: u64,
    /// The longest a reader's snapshot held the log back, milliseconds (`checkpoint.rs`).
    pub pinned_ms_max: u64,
    /// PASSIVEs the writer ran itself to let the log restart, and the longest, microseconds.
    pub writer_checkpoints: u64,
    pub writer_checkpoint_micros_max: u64,
    /// Times the writer waited because the checkpoint thread had fallen far behind.
    pub backpressure: u64,
    /// Time spent in checkpoints, in all and at most once, microseconds.
    pub checkpoint_micros_total: u64,
    pub checkpoint_micros_max: u64,
    /// Frames in the write-ahead log at the last commit.
    pub wal_frames: u64,
    /// How long jobs held the one writer, and waited in its queue first, microseconds (in all, at
    /// most). A job the write door runs holds it for its caller's whole conversation.
    pub held_micros_total: u64,
    pub held_micros_max: u64,
    pub queued_micros_total: u64,
    pub queued_micros_max: u64,
}

impl WriterStats {
    /// Jobs waiting in the queue now.
    pub fn queued(&self) -> u64 {
        self.submitted.saturating_sub(self.started)
    }
}

/// Where a job is, shared by its [`Pending`] and the writer task: the one decision of whether it
/// commits or is given up, so a submitter that stops waiting is never left unsure.
pub(crate) const QUEUED: u8 = 0;
pub(crate) const COMMITTING: u8 = 1;
pub(crate) const ABANDONED: u8 = 2;

/// The task's join handle, kept by whoever opened the writer.
pub struct WriterTask {
    thread: Option<JoinHandle<()>>,
}

impl WriterTask {
    /// Waits for the task to finish its queue and stop. Every [`Writer`] handle must be dropped
    /// first, or this waits for them.
    pub fn join(mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// An answer still to come. Dropping it before the job commits gives the job up: it is skipped if
/// it hasn't started, and rolled back at its commit if it has.
pub struct Pending<T> {
    answer: Receiver<Result<T, WriteError>>,
    state: Arc<AtomicU8>,
}

impl<T> Pending<T> {
    /// Blocks until the job has committed or rolled back.
    pub fn wait(self) -> Result<T, WriteError> {
        self.answer.recv().unwrap_or(Err(WriteError::Closed))
    }

    /// As [`Pending::wait`], for at most `limit`. Past it the job is given up and this answers
    /// [`WriteError::Cancelled`] (nothing was or will be written) unless the job had already
    /// reached its commit: then this waits for the commit's answer, which is short. The answer is
    /// never "maybe".
    pub fn wait_for(self, limit: Duration) -> Result<T, WriteError> {
        match self.answer.recv_timeout(limit) {
            Ok(answer) => answer,
            Err(RecvTimeoutError::Timeout) => {
                if self
                    .state
                    .compare_exchange(QUEUED, ABANDONED, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    return Err(WriteError::Cancelled);
                }
                self.answer.recv().unwrap_or(Err(WriteError::Closed))
            }
            Err(RecvTimeoutError::Disconnected) => Err(WriteError::Closed),
        }
    }
}

impl<T> Drop for Pending<T> {
    fn drop(&mut self) {
        let _ = self
            .state
            .compare_exchange(QUEUED, ABANDONED, Ordering::AcqRel, Ordering::Acquire);
    }
}

impl Writer {
    /// Opens `root`'s Brain for writing, refusing as a reader is refused (no `corpus.db`, a restore
    /// in progress, `.mentis.lock` held exclusive, a schema ledger this build does not name, a
    /// deletion the ledger lists and the Brain does not hold), or whose schema needs attention
    /// (`inspect.rs`: Python opens such a Brain read-only), and starts the writer task.
    pub fn open(root: &Path, config: WriterConfig) -> Result<(Writer, WriterTask), WriterRefused> {
        Self::open_as(root, config, true)
    }

    /// For the owner's backup alone, which copies a Brain that needs attention as Python's does
    /// and appends nothing.
    pub(crate) fn open_for_backup(
        root: &Path,
        config: WriterConfig,
    ) -> Result<(Writer, WriterTask), WriterRefused> {
        Self::open_as(root, config, false)
    }

    fn open_as(
        root: &Path,
        config: WriterConfig,
        to_append: bool,
    ) -> Result<(Writer, WriterTask), WriterRefused> {
        let shown = || root.display().to_string();
        let db = root.join(CORPUS_DB);
        if !db.is_file() {
            return Err(WriterRefused::Open(OpenRefused::Missing { root: shown() }));
        }
        if root.join(RESTORING).exists() {
            return Err(WriterRefused::Open(OpenRefused::Restoring {
                root: shown(),
            }));
        }
        let open_lock = OpenLock::shared(root).map_err(|why| match why {
            NotTaken::Exclusive => WriterRefused::Open(OpenRefused::Exclusive { root: shown() }),
            NotTaken::Failed(error) => WriterRefused::Unwritable {
                detail: format!("{OPEN_LOCK}: {error}"),
            },
        })?;
        let writer_lock =
            WriterLockFile::open(root).map_err(|error| WriterRefused::Unwritable {
                detail: format!("{}: {error}", crate::lock::WRITER_LOCK),
            })?;
        let unwritable = |error: rusqlite::Error| WriterRefused::Unwritable {
            detail: error.to_string(),
        };
        let conn = Connection::open_with_flags(&db, WRITE_FLAGS).map_err(unwritable)?;
        conn.execute_batch(
            "PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=ON;",
        )
        .map_err(unwritable)?;
        crate::open::check_ledger(&conn).map_err(WriterRefused::Open)?;
        if to_append {
            crate::open::refuse_needs_attention(&conn, root).map_err(WriterRefused::Open)?;
        }
        if crate::open::search_index_unrepaired(&conn).map_err(unwritable)? {
            return Err(WriterRefused::Open(OpenRefused::SearchIndexUnrepaired {
                root: shown(),
            }));
        }
        let corpus_id: String = conn
            .query_row("SELECT corpus_id FROM corpus", [], |row| row.get(0))
            .map_err(|error| {
                WriterRefused::Open(OpenRefused::UnsupportedSchema {
                    detail: format!("it has no corpus identity: {error}"),
                })
            })?;
        let seen = crate::deletions::signature(root);
        if let Some(detail) = crate::deletions::problems(&conn, root, &corpus_id) {
            return Err(WriterRefused::Open(OpenRefused::DeletionsNotHeld {
                detail,
            }));
        }
        conn.execute_batch(WRITE_PRAGMAS).map_err(unwritable)?;
        let refs: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='ref_index'",
                [],
                |row| row.get(0),
            )
            .map_err(unwritable)?;
        let counts = Arc::new(Counts::default());
        // THE CHECKPOINT CONNECTION: `query_only`, so it can't write a row; its thread
        // copies the log back while the writer goes on (`write/checkpoint.rs`)
        let own = if config.checkpoints == checkpoint::Policy::Writer {
            Some(Connection::open_with_flags(&db, WRITE_FLAGS).map_err(unwritable)?)
        } else {
            None
        };
        let checkpoints = checkpoint::Checkpointer::install(
            &conn,
            own,
            config.checkpoints,
            config.checkpoint_bounds,
            Arc::clone(&counts.checkpoints),
            root.join(format!("{CORPUS_DB}-wal")),
        )
        .map_err(unwritable)?;
        let mut state = txn::State::new(
            conn,
            root.to_path_buf(),
            corpus_id.clone(),
            refs > 0,
            seen,
            writer_lock,
            config.lock_wait,
            checkpoints,
            config.checkpoint_bounds,
            Arc::clone(&counts.checkpoints),
            db.clone(),
        );
        let (jobs, queue) = mpsc::sync_channel::<Job>(config.queue.max(1));
        let thread = std::thread::Builder::new()
            .name("mentis-writer".into())
            .spawn(move || {
                // The OPEN lock is held for as long as the task runs, as a Store holds its own.
                let _open_lock = open_lock;
                for job in queue {
                    job(&mut state);
                    state.after_job();
                }
                state.close();
            })
            .map_err(|error| WriterRefused::Unwritable {
                detail: error.to_string(),
            })?;
        Ok((
            Writer {
                jobs,
                corpus_id,
                counts,
            },
            WriterTask {
                thread: Some(thread),
            },
        ))
    }

    /// `corpus.corpus_id`.
    pub fn corpus_id(&self) -> &str {
        &self.corpus_id
    }

    /// What this writer has done so far, and how many jobs wait.
    pub fn stats(&self) -> WriterStats {
        let c = &self.counts;
        let get = |n: &AtomicU64| n.load(Ordering::Relaxed);
        WriterStats {
            submitted: get(&c.submitted),
            refused_full: get(&c.refused_full),
            started: get(&c.started),
            committed: get(&c.committed),
            failed: get(&c.failed),
            cancelled: get(&c.cancelled),
            checkpoints: get(&c.checkpoints.passive),
            truncations: get(&c.checkpoints.truncated),
            truncations_held_off: get(&c.checkpoints.truncate_held_off),
            pinned_ms_max: get(&c.checkpoints.pinned_ms_max),
            writer_checkpoints: get(&c.checkpoints.writer_passive),
            writer_checkpoint_micros_max: get(&c.checkpoints.writer_micros_max),
            backpressure: get(&c.checkpoints.backpressure),
            checkpoint_micros_total: get(&c.checkpoints.micros_total),
            checkpoint_micros_max: get(&c.checkpoints.micros_max),
            wal_frames: get(&c.checkpoints.log_frames),
            held_micros_total: get(&c.held_micros_total),
            held_micros_max: get(&c.held_micros_max),
            queued_micros_total: get(&c.queued_micros_total),
            queued_micros_max: get(&c.queued_micros_max),
        }
    }

    /// The process-local commit position used with [`Writer::wait_for_commit_after`]. It is only a
    /// wake-up cursor; callers must read the record to learn what the commit meant.
    pub fn commit_position(&self) -> u64 {
        self.counts.committed.load(Ordering::Acquire)
    }

    /// Sleep until a job commits after `position`, or `limit` passes. No database lock is held and
    /// failed/rolled-back jobs do not wake the waiter. Returns the current position when it moved.
    pub fn wait_for_commit_after(&self, position: u64, limit: Duration) -> Option<u64> {
        let deadline = Instant::now() + limit;
        let (gate, changed) = &*self.counts.changes;
        let mut guard = gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            let now = self.commit_position();
            if now > position {
                return Some(now);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            let (next, timed) = changed
                .wait_timeout(guard, left)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = next;
            if timed.timed_out() && self.commit_position() <= position {
                return None;
            }
        }
    }

    /// Queues one job: everything in it is one transaction (the atomic multi-write). It may read
    /// through [`Txn::query`] and append through `Txn`'s methods; returning `Err` rolls it all
    /// back. Refuses at once with [`WriteError::QueueFull`] when the queue is full.
    pub fn submit<T, F>(&self, job: F) -> Result<Pending<T>, WriteError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Txn<'_>) -> Result<T, WriteError> + Send + 'static,
    {
        let (answer, pending) = mpsc::sync_channel(1);
        let shared = Arc::new(AtomicU8::new(QUEUED));
        let decided = Arc::clone(&shared);
        let counts = Arc::clone(&self.counts);
        let queued_at = Instant::now();
        let run: Job = Box::new(move |state: &mut txn::State| {
            counts.started.fetch_add(1, Ordering::Relaxed);
            let took_at = Instant::now();
            let micros = |d: Duration| u64::try_from(d.as_micros()).unwrap_or(u64::MAX);
            let queued = micros(took_at.duration_since(queued_at));
            counts.queued_micros_total.fetch_add(queued, Ordering::Relaxed);
            counts.queued_micros_max.fetch_max(queued, Ordering::Relaxed);
            let got = if decided.load(Ordering::Acquire) == ABANDONED {
                Err(WriteError::Cancelled)
            } else {
                catch_unwind(AssertUnwindSafe(|| state.transact(job, &decided))).unwrap_or_else(
                    |_| {
                        state.after_panic();
                        Err(WriteError::Panicked)
                    },
                )
            };
            let counter = match &got {
                Ok(_) => &counts.committed,
                Err(WriteError::Cancelled) => &counts.cancelled,
                Err(_) => &counts.failed,
            };
            let held = micros(took_at.elapsed());
            counts.held_micros_total.fetch_add(held, Ordering::Relaxed);
            counts.held_micros_max.fetch_max(held, Ordering::Relaxed);
            counter.fetch_add(1, Ordering::Release);
            if got.is_ok() {
                let (gate, changed) = &*counts.changes;
                let mut generation = gate
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *generation = generation.wrapping_add(1);
                changed.notify_all();
            }
            let _ = answer.send(got);
        });
        // counted before it can start, so `queued` never goes below zero
        self.counts.submitted.fetch_add(1, Ordering::Relaxed);
        match self.jobs.try_send(run) {
            Ok(()) => Ok(Pending {
                answer: pending,
                state: shared,
            }),
            Err(TrySendError::Full(_)) => {
                self.counts.submitted.fetch_sub(1, Ordering::Relaxed);
                self.counts.refused_full.fetch_add(1, Ordering::Relaxed);
                Err(WriteError::QueueFull)
            }
            Err(TrySendError::Disconnected(_)) => {
                self.counts.submitted.fetch_sub(1, Ordering::Relaxed);
                Err(WriteError::Closed)
            }
        }
    }

    /// Something the writer task does between jobs, outside any transaction (a backup's step).
    /// Waits for room in the queue rather than refusing.
    fn between<T, F>(&self, f: F) -> Result<T, WriteError>
    where
        T: Send + 'static,
        F: FnOnce(&mut txn::State) -> Result<T, WriteError> + Send + 'static,
    {
        let (answer, got) = mpsc::sync_channel(1);
        let job: Job = Box::new(move |state: &mut txn::State| {
            let _ = answer.send(f(state));
        });
        self.jobs.send(job).map_err(|_| WriteError::Closed)?;
        got.recv().unwrap_or(Err(WriteError::Closed))
    }

    /// A consistent copy of the Brain's database at `path` (a new file), by SQLite's online backup
    /// in steps from the writer's own connection, between jobs (`write/backup.rs`): no snapshot
    /// is held across the copy, and the commits made meanwhile are in it.
    pub fn backup_to(&self, path: &Path) -> Result<BackupDone, WriteError> {
        let dest = path.to_path_buf();
        self.between(move |state| state.backup_begin(dest))?;
        loop {
            if let Some(done) = self.between(|state| state.backup_step(backup::STEP_PAGES))? {
                return Ok(done);
            }
        }
    }

    /// `Store.checkpoint`: a truncating checkpoint between jobs, tried again briefly (`tries`
    /// times, `wait` apart) while readers hold snapshots, and the log's size after it.
    pub fn checkpoint_truncate(&self, tries: u32, wait: Duration) -> Result<Checkpointed, WriteError> {
        let mut result = Vec::new();
        let mut truncated = false;
        for _ in 0..tries.max(1) {
            let (busy, log, done) = self.between(|state| state.checkpoint_truncate())?;
            result = vec![busy, log, done];
            if busy == 0 {
                truncated = true;
                break;
            }
            std::thread::sleep(wait);
        }
        let log = self.between(|state| Ok(state.root().join(format!("{CORPUS_DB}-wal"))))?;
        let wal_bytes = std::fs::metadata(log).map_or(0, |m| m.len());
        Ok(Checkpointed {
            truncated,
            result,
            wal_bytes,
        })
    }

    /// `submit` and wait.
    pub fn run<T, F>(&self, job: F) -> Result<T, WriteError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Txn<'_>) -> Result<T, WriteError> + Send + 'static,
    {
        self.submit(job)?.wait()
    }

    /// `Store.append_operational`, alone in its transaction.
    pub fn append_act(&self, act: ActRecord) -> Result<Appended, WriteError> {
        self.run(move |tx| tx.append_act(&act))
    }

    /// `Store.append_entry`, alone in its transaction.
    pub fn create_entry(&self, entry: EntryRecord) -> Result<Appended, WriteError> {
        self.run(move |tx| tx.append_entry(&entry))
    }

    /// `Store.append_entries`: several entries, in order, in one transaction.
    pub fn create_entries(&self, entries: Vec<EntryRecord>) -> Result<Vec<Appended>, WriteError> {
        self.run(move |tx| tx.append_entries(&entries))
    }

    /// `Store.append_delivery`, alone in its transaction.
    pub fn record_delivery(&self, delivery: DeliveryRecord) -> Result<Appended, WriteError> {
        self.run(move |tx| tx.append_delivery(&delivery))
    }
}

/// How long a job may wait for the writer lock, polled at this interval (W0's `LOCK_POLL`).
pub(crate) const LOCK_POLL: Duration = Duration::from_millis(1);

pub(crate) fn wait_for_lock(lock: &WriterLockFile, limit: Duration) -> Result<(), WriteError> {
    let asked = Instant::now();
    loop {
        match lock.try_take() {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error) => {
                return Err(WriteError::Sqlite {
                    detail: format!("{}: {error}", crate::lock::WRITER_LOCK),
                    code: 0,
                });
            }
        }
        if asked.elapsed() >= limit {
            return Err(WriteError::WriterLockBusy);
        }
        std::thread::sleep(LOCK_POLL);
    }
}

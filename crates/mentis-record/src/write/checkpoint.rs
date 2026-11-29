//! Checkpoints, run by the writer task between jobs rather than inside a commit.
//!
//! SQLite's own policy (`wal_autocheckpoint`, 1000 frames) runs a PASSIVE checkpoint inside the
//! COMMIT that crosses the threshold, so that commit, and every job queued behind it, waits for the
//! checkpoint's copy and sync (`writer-stress.md`: stalls of 0.1-1.4 s on the VM's disk). Here:
//!
//! - `wal_autocheckpoint` is off on the writer connection, and a WAL hook counts the frames each
//!   commit leaves in the log. It costs one store per commit.
//! - **When commits go quiet** (no job arrives within [`QUIET`] of the last one), the task runs a
//!   PASSIVE checkpoint. The timer exists only while frames are waiting: an idle writer blocks on
//!   its queue and does nothing at all.
//! - **Under sustained writes** that never go quiet, a PASSIVE checkpoint runs between two jobs once
//!   [`BUSY_FRAMES`] are waiting, so the log stays bounded without waiting for a lull.
//! - **Past [`HARD_FRAMES`]** (a reader held its snapshot while writes went on, so PASSIVE could not
//!   get past it) the task escalates to TRUNCATE, waiting at most [`ESCALATE_WAIT`] for readers to
//!   move on (a read scope ends within 2.5 s). A failed escalation backs off: it is not tried
//!   again for 1 s, then 2, 4 ... to 30 s, so one long reader can't stall every commit.
//! - The writer's close runs a final TRUNCATE.
//!
//! Every checkpoint is SQLite's own, on the one write connection, so a process killed in the middle
//! of one leaves a database SQLite recovers on the next open, and `synchronous` is unchanged.
//! PASSIVE never blocks readers or waits for them. TRUNCATE waits for readers but blocks none.

use std::ffi::{c_char, c_int, c_void};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rusqlite::Connection;

/// How long after the last commit the writer counts as quiet.
pub const QUIET: Duration = Duration::from_millis(100);
/// Frames waiting that make a checkpoint run between jobs even while jobs keep coming (~4 MB at
/// 4 KiB pages; 4096 was measured too, and its larger copies gave longer stalls).
pub const BUSY_FRAMES: i64 = 1024;
/// Frames past which the task escalates to TRUNCATE (~128 MB at 4 KiB pages).
pub const HARD_FRAMES: i64 = 32768;
/// The longest an escalation waits for readers, as its busy timeout: it holds every write meanwhile,
/// so it is short, and one a reader holds off backs off (1 s, doubling to 30 s).
pub const ESCALATE_WAIT: Duration = Duration::from_millis(250);
/// The final checkpoint's wait for readers, at close.
pub const CLOSE_WAIT: Duration = Duration::from_millis(2500);
/// After a quiet checkpoint that left every frame copied: a log file this large (bytes) is
/// truncated to give its space back, when nobody is reading.
pub const TRUNCATE_IDLE_BYTES: u64 = 64 * 1024 * 1024;

/// The frame counts the writer's checkpoints work to. [`Bounds::default`] is the production pair;
/// tests make them small to reach them quickly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub busy_frames: i64,
    pub hard_frames: i64,
}

impl Default for Bounds {
    fn default() -> Self {
        Bounds {
            busy_frames: BUSY_FRAMES,
            hard_frames: HARD_FRAMES,
        }
    }
}

/// Who decides when checkpoints run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    /// This module, as described above. The default.
    Writer,
    /// SQLite's `wal_autocheckpoint` (1000 frames, inside the commit), as `Store` has it. Kept to
    /// measure against.
    Inline,
}

/// What checkpoints have done, read through `Writer::stats`.
#[derive(Default)]
pub(crate) struct CheckpointCounts {
    pub(crate) passive: AtomicU64,
    pub(crate) escalated: AtomicU64,
    pub(crate) escalation_failed: AtomicU64,
    pub(crate) micros_total: AtomicU64,
    pub(crate) micros_max: AtomicU64,
    /// Frames in the log at the last commit (the WAL hook's count).
    pub(crate) log_frames: AtomicU64,
}

/// The WAL hook: the log's frame count after each commit. Registering it replaces
/// `wal_autocheckpoint`, which is also switched off by name first.
unsafe extern "C" fn on_commit(
    ctx: *mut c_void,
    _db: *mut rusqlite::ffi::sqlite3,
    _name: *const c_char,
    frames: c_int,
) -> c_int {
    // SAFETY: `ctx` is the `AtomicI64` the `Checkpointer` keeps alive for the connection's life.
    unsafe { (*(ctx as *const AtomicI64)).store(i64::from(frames), Ordering::Relaxed) };
    rusqlite::ffi::SQLITE_OK
}

pub(crate) struct Checkpointer {
    policy: Policy,
    bounds: Bounds,
    /// Frames in the log, as the hook last said.
    log: Arc<AtomicI64>,
    /// Frames of the log a checkpoint has copied back since the log last restarted.
    backfilled: i64,
    /// The pending count at which an escalation last failed, when, and how many in a row.
    failed_at: Option<(i64, Instant, u32)>,
    /// The log file, to give a large one's space back when it is all copied.
    wal_path: std::path::PathBuf,
    /// Whether frames may be waiting: the quiet timer runs only then.
    dirty: bool,
    /// The log size before which no busy-bound checkpoint runs again.
    next_busy: i64,
    counts: Arc<CheckpointCounts>,
}

/// One `PRAGMA wal_checkpoint(...)`'s answer: (busy, log frames, frames checkpointed).
fn run(conn: &Connection, mode: &str) -> Option<(i64, i64, i64)> {
    let sql = match mode {
        "TRUNCATE" => "PRAGMA wal_checkpoint(TRUNCATE)",
        "RESTART" => "PRAGMA wal_checkpoint(RESTART)",
        _ => "PRAGMA wal_checkpoint(PASSIVE)",
    };
    conn.query_row(sql, [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .ok()
}

impl Checkpointer {
    /// Switches SQLite's own checkpoints off on `conn` and counts commits' frames, under
    /// [`Policy::Writer`]; changes nothing under [`Policy::Inline`].
    pub(crate) fn install(
        conn: &Connection,
        policy: Policy,
        bounds: Bounds,
        counts: Arc<CheckpointCounts>,
        wal_path: std::path::PathBuf,
    ) -> rusqlite::Result<Checkpointer> {
        let log = Arc::new(AtomicI64::new(0));
        if policy == Policy::Writer {
            conn.execute_batch("PRAGMA wal_autocheckpoint=0;")?;
            // SAFETY: the handle is the open connection; the context outlives it because the
            // checkpointer holding `log` lives in the writer's state beside the connection, and
            // the hook is cleared before the connection closes.
            unsafe {
                rusqlite::ffi::sqlite3_wal_hook(
                    conn.handle(),
                    Some(on_commit),
                    Arc::as_ptr(&log) as *mut c_void,
                );
            }
        }
        Ok(Checkpointer {
            policy,
            bounds,
            log,
            backfilled: 0,
            failed_at: None,
            wal_path,
            next_busy: 0,
            // a WAL left by a process that died is checkpointed at the first quiet moment
            dirty: policy == Policy::Writer,
            counts,
        })
    }

    /// Before the connection closes: the hook's context goes with this.
    pub(crate) fn uninstall(&self, conn: &Connection) {
        if self.policy == Policy::Writer {
            // SAFETY: as in `install`; a null callback removes the hook.
            unsafe {
                rusqlite::ffi::sqlite3_wal_hook(conn.handle(), None, std::ptr::null_mut());
            }
        }
    }

    /// Frames written since the log last restarted that no checkpoint has copied back.
    fn pending(&mut self) -> i64 {
        let log = self.log.load(Ordering::Relaxed);
        if log < self.next_busy - self.bounds.busy_frames {
            self.next_busy = 0; // the log restarted
        }
        self.counts
            .log_frames
            .store(log.max(0) as u64, Ordering::Relaxed);
        if log < self.backfilled {
            // the log restarted from its beginning: everything before was copied back
            self.backfilled = 0;
        }
        log - self.backfilled
    }

    /// Whether the writer should wait for a quiet moment rather than block on its queue.
    pub(crate) fn wants_quiet(&self) -> bool {
        self.policy == Policy::Writer && self.dirty
    }

    fn checkpoint(&mut self, conn: &Connection, mode: &'static str) -> bool {
        let began = Instant::now();
        let got = run(conn, mode);
        let us = began.elapsed().as_micros() as u64;
        self.counts.micros_total.fetch_add(us, Ordering::Relaxed);
        self.counts.micros_max.fetch_max(us, Ordering::Relaxed);
        match got {
            Some((busy, log, done)) => {
                if log >= 0 && done >= 0 {
                    self.log.store(log, Ordering::Relaxed);
                    self.backfilled = done;
                }
                if mode == "TRUNCATE" && busy == 0 {
                    self.log.store(0, Ordering::Relaxed);
                    self.backfilled = 0;
                }
                busy == 0
            }
            None => false,
        }
    }

    /// After each job: bound the log under sustained writes, and escalate past the hard bound.
    pub(crate) fn after_job(&mut self, conn: &Connection) {
        if self.policy != Policy::Writer {
            return;
        }
        let pending = self.pending();
        if pending > 0 {
            self.dirty = true;
        }
        if self.maybe_escalate(conn, pending) {
            return;
        }
        let log = self.log.load(Ordering::Relaxed);
        if pending >= self.bounds.busy_frames && log >= self.next_busy {
            self.counts.passive.fetch_add(1, Ordering::Relaxed);
            self.checkpoint(conn, "PASSIVE");
            // one a reader kept from copying everything is not run again for nothing: only once
            // another busy bound's worth of frames has come
            self.next_busy = if self.backfilled >= self.log.load(Ordering::Relaxed) {
                0
            } else {
                log + self.bounds.busy_frames
            };
        }
    }

    /// Past the hard bound, an escalation, unless one a reader held off is still backing off.
    /// Whether it tried.
    fn maybe_escalate(&mut self, conn: &Connection, pending: i64) -> bool {
        let hard = self.bounds.hard_frames;
        if pending < hard {
            return false;
        }
        let retry = match self.failed_at {
            None => true,
            Some((_, when, times)) => {
                when.elapsed() >= Duration::from_secs((1u64 << times.min(5)).min(30))
            }
        };
        if retry {
            self.escalate(conn, pending);
        }
        retry
    }

    fn escalate(&mut self, conn: &Connection, pending: i64) {
        let _ = conn.busy_timeout(ESCALATE_WAIT);
        let done = self.checkpoint(conn, "TRUNCATE");
        let _ = conn.busy_timeout(crate::BUSY_TIMEOUT);
        if done {
            self.counts.escalated.fetch_add(1, Ordering::Relaxed);
            self.failed_at = None;
            self.dirty = false;
        } else {
            self.counts
                .escalation_failed
                .fetch_add(1, Ordering::Relaxed);
            let times = self.failed_at.map_or(0, |f| f.2 + 1);
            self.failed_at = Some((pending, Instant::now(), times));
        }
    }

    /// Commits have gone quiet: copy the log back, and give a large log file's space back if
    /// nobody is reading.
    pub(crate) fn quiet(&mut self, conn: &Connection) {
        if self.policy != Policy::Writer {
            return;
        }
        self.counts.passive.fetch_add(1, Ordering::Relaxed);
        let all = self.checkpoint(conn, "PASSIVE");
        let log = self.log.load(Ordering::Relaxed);
        let big = TRUNCATE_IDLE_BYTES.min(self.bounds.hard_frames as u64 * 4096 / 2);
        let file = std::fs::metadata(&self.wal_path).map_or(0, |m| m.len());
        if all && self.backfilled >= log && file >= big {
            // never waits: with a reader there it simply doesn't happen now
            let _ = conn.busy_timeout(Duration::ZERO);
            self.checkpoint(conn, "TRUNCATE");
            let _ = conn.busy_timeout(crate::BUSY_TIMEOUT);
        }
        let pending = self.pending();
        self.maybe_escalate(conn, pending);
        // what a reader still pins waits for the next commit to arm the timer again
        self.dirty = false;
    }

    /// The writer is closing: everything back into the database, the log emptied.
    pub(crate) fn last(&mut self, conn: &Connection) {
        if self.policy == Policy::Writer {
            let _ = conn.busy_timeout(CLOSE_WAIT);
            self.checkpoint(conn, "TRUNCATE");
        }
    }
}

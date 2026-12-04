//! Checkpoints, run beside the writer rather than by it.
//!
//! SQLite's own policy (`wal_autocheckpoint`, 1000 frames) runs a PASSIVE checkpoint inside the
//! COMMIT that crosses the threshold, so that commit, and every job queued behind it, waits for the
//! checkpoint's copy and sync (`writer-stress.md`: stalls of 0.1-1.4 s on the VM's disk). Here:
//!
//! - **On the writer connection:** `wal_autocheckpoint` is off, and a WAL hook tells the
//!   checkpointer after each commit how many frames the log holds. That costs one lock and one
//!   notify per commit.
//! - **On a checkpoint connection of its own** (`query_only`, so it can't write a row; opened and
//!   closed by the writer's lifecycle), one thread the writer starts and stops runs every
//!   checkpoint. PASSIVE runs concurrently with commits: it copies frames back while the writer
//!   goes on appending, and never waits for or blocks readers. It runs:
//!   - once [`BUSY_FRAMES`] are waiting, while commits keep coming;
//!   - when commits go quiet ([`QUIET`] after the last).
//!
//!   The thread sleeps on a condition the hook signals, and waits with a timeout only while frames
//!   are waiting: an idle writer costs no CPU.
//! - **The log restarts** when a commit finds every frame copied and no reader on an older
//!   snapshot. The writer brings that about by copying a short remainder itself (`after_job`),
//!   which also keeps the log's file near half the back-pressure bound. After a long reader the
//!   catch-up is a PASSIVE on the checkpoint connection, while writes go on.
//! - **TRUNCATE is only for the file's size.** It needs a moment with no writer and no reader, and
//!   holds the writer while it runs, so it is tried only when commits have gone quiet, everything
//!   is copied, and the file has grown past [`TRUNCATE_BYTES`],
//!   with a busy wait of [`TRUNCATE_WAIT`], backing off 1 s, then doubling to 30 s, when it can't.
//! - **Unchanged:** the writer's close runs a final TRUNCATE on the writer connection. Every
//!   checkpoint is SQLite's own, so a process killed in the middle of one leaves a database SQLite
//!   recovers on the next open; `synchronous` is unchanged.
//!
//! It also measures **how long a reader held the log back**: when a PASSIVE stops short of the log's
//! end, the oldest frame it couldn't copy was committed at a time this thread saw. A completed
//! PASSIVE has no pin, so the age of that frame is a reader's snapshot hold (within one checkpoint
//! interval).

use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rusqlite::Connection;

/// How long after the last commit the writer counts as quiet.
pub const QUIET: Duration = Duration::from_millis(100);
/// Frames waiting that start a PASSIVE while commits keep coming (~4 MB at 4 KiB pages).
pub const BUSY_FRAMES: i64 = 1024;
/// A log file past this many frames is a growth worth reporting as unbounded.
pub const HARD_FRAMES: i64 = 32768;
/// The log's file is restarted at half this many frames (~48 MB of a ~96 MB bound at 4 KiB pages);
/// if the checkpoint thread is too far behind for that, the writer slows a little until it isn't:
/// what bounds the log under writes the disk can't copy back as fast (`writer-checkpoints-3.md`).
pub const BACKPRESSURE_FRAMES: i64 = 24576;
/// The most a job is slowed by back-pressure.
pub const THROTTLE: Duration = Duration::from_millis(20);
/// A log file this large is truncated once everything in it is copied back.
pub const TRUNCATE_BYTES: u64 = 64 * 1024 * 1024;
/// The longest a TRUNCATE waits for the writer and readers. It holds the next commit meanwhile.
pub const TRUNCATE_WAIT: Duration = Duration::from_millis(50);
/// The final checkpoint's wait for readers, at close.
pub const CLOSE_WAIT: Duration = Duration::from_millis(2500);

/// The frame counts the checkpoints work to. [`Bounds::default`] is the production pair; tests make
/// them small to reach them quickly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub busy_frames: i64,
    pub hard_frames: i64,
    /// Uncopied frames past which each job is slowed a little ([`THROTTLE`] at most).
    pub backpressure_frames: i64,
}

impl Default for Bounds {
    fn default() -> Self {
        Bounds {
            busy_frames: BUSY_FRAMES,
            hard_frames: HARD_FRAMES,
            backpressure_frames: BACKPRESSURE_FRAMES,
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
    pub(crate) truncated: AtomicU64,
    pub(crate) truncate_held_off: AtomicU64,
    pub(crate) micros_total: AtomicU64,
    pub(crate) micros_max: AtomicU64,
    /// Frames in the log at the last commit (the WAL hook's count).
    pub(crate) log_frames: AtomicU64,
    /// The longest a reader's snapshot held the log back, milliseconds.
    pub(crate) pinned_ms_max: AtomicU64,
    /// PASSIVEs the writer ran itself to finish the log so it restarts, and the longest.
    pub(crate) writer_passive: AtomicU64,
    pub(crate) writer_micros_max: AtomicU64,
    /// Times the writer waited for the checkpoint thread because it had fallen too far behind.
    pub(crate) backpressure: AtomicU64,
}

/// What the hook tells the checkpoint thread.
#[derive(Default)]
struct Signal {
    log: i64,
    commits: u64,
    stop: bool,
}

#[derive(Default)]
struct Shared {
    signal: Mutex<Signal>,
    wake: Condvar,
    /// Frames the checkpoint thread's last PASSIVE copied back, for the writer to finish the rest.
    backfilled: std::sync::atomic::AtomicI64,
    /// Whether the thread's last PASSIVE got no further: a reader holds the log, so nothing more
    /// can be copied back until it lets go, by the thread or the writer.
    pinned: std::sync::atomic::AtomicBool,
    /// The writer wants to finish the log so it restarts: the thread leaves it a gap after its
    /// current copy instead of starting the next one at once.
    want_finish: std::sync::atomic::AtomicBool,
    /// Held by whichever connection is checkpointing, so the writer's finishing PASSIVE waits for
    /// the thread's current one instead of being refused by it.
    running: Mutex<()>,
}

/// The WAL hook, after each commit on the writer connection.
unsafe extern "C" fn on_commit(
    ctx: *mut c_void,
    _db: *mut rusqlite::ffi::sqlite3,
    _name: *const c_char,
    frames: c_int,
) -> c_int {
    // SAFETY: `ctx` is the `Shared` the `Checkpointer` keeps alive until it removes the hook.
    let shared = unsafe { &*(ctx as *const Shared) };
    if let Ok(mut s) = shared.signal.lock() {
        s.log = i64::from(frames);
        s.commits += 1;
    }
    shared.wake.notify_one();
    rusqlite::ffi::SQLITE_OK
}

pub(crate) struct Checkpointer {
    policy: Policy,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    /// After a finish a reader kept from completing: not before this log size, or this time.
    finish_held: std::cell::Cell<Option<(i64, Instant)>>,
}

/// One `PRAGMA wal_checkpoint(...)`'s answer: (busy, log frames, frames checkpointed).
pub(crate) fn run(conn: &Connection, truncate: bool, counts: &CheckpointCounts) -> Option<(i64, i64, i64)> {
    let sql = if truncate {
        "PRAGMA wal_checkpoint(TRUNCATE)"
    } else {
        "PRAGMA wal_checkpoint(PASSIVE)"
    };
    let began = Instant::now();
    let got = conn
        .query_row(sql, [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .ok();
    let us = began.elapsed().as_micros() as u64;
    counts.micros_total.fetch_add(us, Ordering::Relaxed);
    counts.micros_max.fetch_max(us, Ordering::Relaxed);
    got
}

/// The checkpoint thread's own state.
struct Worker {
    conn: Connection,
    bounds: Bounds,
    counts: Arc<CheckpointCounts>,
    wal_path: std::path::PathBuf,
    /// (when this thread saw it, frames in the log then): to date the frames a reader pins.
    seen: VecDeque<(Instant, i64)>,
    last_log: i64,
    backfilled: i64,
    truncate_failed: Option<(Instant, u32)>,
    shared: Arc<Shared>,
}

impl Worker {
    fn note(&mut self, log: i64) {
        if log < self.last_log {
            // the log restarted from its beginning
            self.seen.clear();
            self.backfilled = 0;
            self.shared.backfilled.store(0, Ordering::Relaxed);
        }
        // one entry per 10 ms at most: 4,096 of them date a hold of up to 40 s
        let due = self
            .seen
            .back()
            .is_none_or(|(at, _)| at.elapsed() >= Duration::from_millis(10));
        if (log > self.last_log && due) || self.seen.is_empty() {
            self.seen.push_back((Instant::now(), log));
            if self.seen.len() > 4096 {
                self.seen.pop_front();
            }
        }
        self.last_log = log;
        self.counts
            .log_frames
            .store(log.max(0) as u64, Ordering::Relaxed);
    }

    fn passive(&mut self) {
        self.counts.passive.fetch_add(1, Ordering::Relaxed);
        let got = {
            let _running = self
                .shared
                .running
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            run(&self.conn, false, &self.counts)
        };
        let Some((_, log, done)) = got else {
            return;
        };
        if log < 0 || done < 0 {
            return;
        }
        let pinned = done < log && done <= self.backfilled;
        self.shared.pinned.store(pinned, Ordering::Relaxed);
        self.backfilled = done;
        self.shared.backfilled.store(done, Ordering::Relaxed);
        if done < log {
            // the oldest frame it could not copy: when was it written?
            if let Some((at, _)) = self.seen.iter().find(|(_, frames)| *frames > done) {
                let ms = at.elapsed().as_millis() as u64;
                let before = self.counts.pinned_ms_max.fetch_max(ms, Ordering::Relaxed);
                // said once per doubling past a second, so a log shows the longest hold
                if ms >= 1000 && ms >= before.max(500) * 2 {
                    eprintln!(
                        "mentis-writer: a reader's snapshot has held the write-ahead log back {ms} ms \
                         ({} MB of log)",
                        std::fs::metadata(&self.wal_path).map_or(0, |m| m.len()) / 1_000_000
                    );
                }
            }
        } else {
            self.seen.retain(|(_, frames)| *frames > done);
        }
    }

    /// Everything copied, and the file big: give the space back, without waiting long.
    fn maybe_truncate(&mut self) {
        if self.backfilled < self.last_log {
            return;
        }
        let file = std::fs::metadata(&self.wal_path).map_or(0, |m| m.len());
        let big = TRUNCATE_BYTES.min(self.bounds.hard_frames as u64 * 4096);
        if file < big {
            return;
        }
        if let Some((when, times)) = self.truncate_failed
            && when.elapsed() < Duration::from_secs((1u64 << times.min(5)).min(30))
        {
            return;
        }
        let got = {
            let _running = self
                .shared
                .running
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            run(&self.conn, true, &self.counts)
        };
        match got {
            Some((0, _, _)) => {
                self.counts.truncated.fetch_add(1, Ordering::Relaxed);
                self.truncate_failed = None;
                self.seen.clear();
                self.backfilled = 0;
                self.last_log = 0;
                self.shared.backfilled.store(0, Ordering::Relaxed);
            }
            _ => {
                self.counts
                    .truncate_held_off
                    .fetch_add(1, Ordering::Relaxed);
                let times = self.truncate_failed.map_or(0, |f| f.1 + 1);
                self.truncate_failed = Some((Instant::now(), times));
            }
        }
    }

    fn serve(mut self, shared: Arc<Shared>) {
        // a log a killed process left is copied back at the first quiet moment
        let mut dirty = true;
        let mut seen_commits = 0u64;
        loop {
            let (log, commits, quiet) = {
                let mut s = shared.signal.lock().unwrap_or_else(|p| p.into_inner());
                let mut quiet = false;
                while !s.stop && s.commits == seen_commits {
                    if dirty {
                        let (next, timed) = shared
                            .wake
                            .wait_timeout(s, QUIET)
                            .unwrap_or_else(|p| p.into_inner());
                        s = next;
                        if timed.timed_out() && s.commits == seen_commits {
                            quiet = true;
                            break;
                        }
                    } else {
                        s = shared.wake.wait(s).unwrap_or_else(|p| p.into_inner());
                    }
                }
                if s.stop {
                    return;
                }
                (s.log, s.commits, quiet)
            };
            if quiet {
                self.passive();
                self.maybe_truncate();
                dirty = false;
                continue;
            }
            seen_commits = commits;
            self.note(log);
            dirty = true;
            if log - self.backfilled >= self.bounds.busy_frames {
                if self.shared.want_finish.swap(false, Ordering::Relaxed) {
                    continue; // the writer finishes this one, in the gap
                }
                self.passive();
            }
        }
    }
}

impl Checkpointer {
    /// Under [`Policy::Writer`]: switches SQLite's own checkpoints off on the writer connection,
    /// hooks its commits, and starts the checkpoint thread on `own` (a `query_only` connection of
    /// its own). Under [`Policy::Inline`] changes nothing and starts nothing.
    pub(crate) fn install(
        writer: &Connection,
        own: Option<Connection>,
        policy: Policy,
        bounds: Bounds,
        counts: Arc<CheckpointCounts>,
        wal_path: std::path::PathBuf,
    ) -> rusqlite::Result<Checkpointer> {
        let shared = Arc::new(Shared::default());
        let mut thread = None;
        if policy == Policy::Writer
            && let Some(conn) = own
        {
            writer.execute_batch("PRAGMA wal_autocheckpoint=0;")?;
            conn.execute_batch("PRAGMA query_only=ON;")?;
            conn.busy_timeout(TRUNCATE_WAIT)?;
            // SAFETY: the handle is the open writer connection; the context outlives the hook,
            // which `uninstall` removes before the connection closes.
            unsafe {
                rusqlite::ffi::sqlite3_wal_hook(
                    writer.handle(),
                    Some(on_commit),
                    Arc::as_ptr(&shared) as *mut c_void,
                );
            }
            let worker = Worker {
                conn,
                bounds,
                counts,
                wal_path,
                seen: VecDeque::new(),
                last_log: 0,
                backfilled: 0,
                truncate_failed: None,
                shared: Arc::clone(&shared),
            };
            let for_thread = Arc::clone(&shared);
            thread = Some(
                std::thread::Builder::new()
                    .name("mentis-checkpointer".into())
                    .spawn(move || worker.serve(for_thread))
                    .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?,
            );
        }
        Ok(Checkpointer {
            policy,
            shared,
            thread,
            finish_held: std::cell::Cell::new(None),
        })
    }

    /// After a job, on the writer's thread. **The log restarts only when a commit finds every frame
    /// copied back**, which a checkpoint running beside a busy writer never quite manages: it is
    /// always copying the frames the writer has just added. So the writer finishes it itself:
    ///
    /// - past four busy bounds, when the checkpoint thread is idle and has copied all but half a
    ///   bound, the writer copies that short remainder (a few hundred frames);
    /// - past [`BACKPRESSURE_FRAMES`] of uncopied log (the disk can't copy back as fast as the
    ///   writer writes) each job is slowed by up to [`THROTTLE`], so the writer settles at the
    ///   pace the checkpoint keeps; never one long stall.
    ///
    /// Either way its next commit restarts the log from the beginning.
    pub(crate) fn after_job(&self, writer: &Connection, bounds: Bounds, counts: &CheckpointCounts) {
        if self.thread.is_none() {
            return;
        }
        let log = self.shared.signal.lock().map(|s| s.log).unwrap_or(0);
        let copied = self.shared.backfilled.load(Ordering::Relaxed).min(log);
        if let Some((at_log, when)) = self.finish_held.get()
            && log < at_log
            && when.elapsed() < Duration::from_secs(1)
        {
            return; // a reader still holds the log: finishing can't complete yet
        }
        let finish = |_running: std::sync::MutexGuard<'_, ()>| {
            counts.writer_passive.fetch_add(1, Ordering::Relaxed);
            let got: Option<(i64, i64, i64)> = writer
                .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .ok();
            match got {
                Some((_, l, d)) if d < l => self
                    .finish_held
                    .set(Some((log + bounds.hard_frames / 2, Instant::now()))),
                _ => self.finish_held.set(None),
            }
        };
        // NEVER WAITING FOR THE THREAD, AND NEVER COPYING MUCH ITSELF: the writer finishes only a
        // short remainder, when the thread is idle. While the thread copies (a catch-up after a long
        // reader included) the writer goes on. Only if the thread has fallen a whole
        // `BACKPRESSURE_FRAMES` behind (the disk can't copy back as fast as the writer writes) does
        // the writer wait and help: back-pressure, so the log can't grow without end.
        let began = Instant::now();
        let backlog = log - copied;
        let pinned = self.shared.pinned.load(Ordering::Relaxed);
        // the log's file has grown to half the back-pressure bound: time to restart it
        let full = log >= bounds.backpressure_frames / 2;
        if full && backlog <= bounds.busy_frames * 2 {
            // RESTART: the thread leaves a gap after its current copy, and the writer copies what
            // came meanwhile (a few MB at most); its next commit starts the log from the beginning
            match self.shared.running.try_lock() {
                Ok(running) => finish(running),
                Err(_) => {
                    self.shared.want_finish.store(true, Ordering::Relaxed);
                    return;
                }
            }
        } else if full && !pinned {
            // BACK-PRESSURE, A LITTLE AT A TIME: the file is at its size and the thread still has
            // more than a short remainder to copy, which only happens when the disk can't copy back
            // as fast as the writer writes. Each job slows by up to THROTTLE, more the further
            // behind the thread is, until the thread catches up and the log restarts. Never one
            // long stall; never while a reader pins the log (nothing could be copied).
            if counts.backpressure.fetch_add(1, Ordering::Relaxed) == 0 {
                eprintln!(
                    "mentis-writer: back-pressure: the checkpoint is {} MB behind; jobs are slowed \
                     a little until it keeps pace",
                    backlog * 4096 / 1_000_000
                );
            }
            let over =
                (backlog - bounds.busy_frames * 2) as f64 / (bounds.backpressure_frames / 2) as f64;
            std::thread::sleep(THROTTLE.mul_f64(over.clamp(0.1, 1.0)));
            return;
        } else if log >= bounds.busy_frames * 4 && backlog <= bounds.busy_frames / 2 {
            match self.shared.running.try_lock() {
                Ok(running) => finish(running),
                Err(_) => return,
            }
        } else {
            return;
        }
        let us = began.elapsed().as_micros() as u64;
        counts.writer_micros_max.fetch_max(us, Ordering::Relaxed);
    }

    /// The writer is closing: the checkpoint thread stops, the hook goes, and the writer
    /// connection runs the final TRUNCATE.
    pub(crate) fn last(&mut self, writer: &Connection, counts: &CheckpointCounts) {
        if self.thread.is_some() {
            eprintln!(
                "mentis-writer: closing; the longest a reader's snapshot held the write-ahead log \
                 back was {} ms; {} checkpoints, the longest {} ms",
                counts.pinned_ms_max.load(Ordering::Relaxed),
                counts.passive.load(Ordering::Relaxed),
                counts.micros_max.load(Ordering::Relaxed) / 1000
            );
        }
        if let Some(thread) = self.thread.take() {
            if let Ok(mut s) = self.shared.signal.lock() {
                s.stop = true;
            }
            self.shared.wake.notify_one();
            let _ = thread.join();
        }
        if self.policy == Policy::Writer {
            // SAFETY: as in `install`; a null callback removes the hook.
            unsafe {
                rusqlite::ffi::sqlite3_wal_hook(writer.handle(), None, std::ptr::null_mut());
            }
            let _ = writer.busy_timeout(CLOSE_WAIT);
            let _ = writer.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        }
    }
}

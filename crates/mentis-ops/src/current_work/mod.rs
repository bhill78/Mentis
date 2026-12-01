//! CURRENT WORK, KEPT (`operational/current_work.py`): what an agent and the owner orient by,
//! without rebuilding history. Rust's counterpart of Python's `CurrentWork`, read as
//! `read_model.ReadModel` is read.
//!
//! **One read model of the Brain, kept, never a second record.** Derived only from the record,
//! replaced by deriving it again, written nowhere. A start begins empty and builds it from the
//! record; after that it is brought up to date from the record's tail (`Store.since`): what was
//! written after its cursor is placed against an index of what each part read, and only what
//! those writes reach is evaluated again. A gap past [`tail::CAP`] rows, a permanent deletion, a
//! failed pass and the first pass after a start rebuild.
//!
//! **Its keeper** ([`CurrentWork::start`]) is Python's approved bounded keeper moved, with its
//! bounds: one thread per server, started with it and ending with the process; it brings the model
//! up when a reader asks, and otherwise at most every [`MAINTAIN`], and a pass that finds nothing
//! written does nothing but read the tail's three positions. Reads never build it: a reader asks
//! the keeper to catch up with the record as it stood when asked and waits at most [`WAIT`].
//!
//! Built in steps (`m3ops-STATUS.md`): [`obligations`] (every expectation's state, `owed`) first;
//! the work items (`work_overview.project`) follow on the same cursor.

pub mod obligations;
pub mod owed;
pub mod tail;
pub mod text;
pub mod trunks;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use mentis_record::{Position, ReadClass, RecordReader};

use crate::OpError;
use obligations::{Asked, Obligations};
use tail::{CAP, at_or_past, since};
use trunks::Trunks;

/// How long a reader waits for the model to catch up with the record as it stood when asked
/// (`current_work.WAIT_S`).
pub const WAIT: Duration = Duration::from_secs(2);

/// How often the keeper brings the model up to date unasked (`current_work.MAINTAIN_S`).
pub const MAINTAIN: Duration = Duration::from_secs(5);

/// One moment of the kept model.
#[derive(Clone, Debug, Default)]
pub struct Model {
    /// The record's position it was brought up to: where its next update reads from.
    pub cursor: Position,
    pub obligations: Obligations,
    /// The work items' trunks (`work_overview._trunks`), in write order.
    pub trunks: Trunks,
}

/// What the keeper has done since it started.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub builds: u64,
    pub updates: u64,
    pub obligations: u64,
    pub failures: u64,
    pub rebuilt_because: Vec<(String, u64)>,
}

impl Stats {
    fn rebuilt(&mut self, why: &str) {
        self.builds += 1;
        match self.rebuilt_because.iter_mut().find(|(w, _)| w == why) {
            Some((_, n)) => *n += 1,
            None => self.rebuilt_because.push((why.to_owned(), 1)),
        }
    }
}

/// Why an answer can't be given from the model now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotCurrent {
    /// The first build after a start has not finished.
    NotReady,
    /// The model did not catch up with the record within the wait.
    Behind { as_of: Position, record_at: Position },
    /// The last pass failed; the next one rebuilds.
    Failed(String),
}

/// The kept current work of one Brain.
#[derive(Default)]
pub struct CurrentWork {
    model: RwLock<Option<Model>>,
    updating: Mutex<()>,
    broken: AtomicBool,
    failed: Mutex<Option<String>>,
    wanted: (Mutex<bool>, Condvar),
    moved: (Mutex<u64>, Condvar),
    kept: AtomicBool,
    stats: Mutex<Stats>,
}

fn scope_of(
    reader: &dyn RecordReader,
) -> Result<Box<dyn mentis_record::ReadScope>, OpError> {
    Ok(reader.read_scope(ReadClass::Background)?)
}

impl CurrentWork {
    pub fn new() -> Arc<CurrentWork> {
        Arc::new(CurrentWork::default())
    }

    pub fn stats(&self) -> Stats {
        self.stats.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The last failure, until a pass succeeds.
    pub fn failed(&self) -> Option<String> {
        self.failed.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The model as it stands, read under its lock.
    pub fn with<T>(&self, read: impl FnOnce(Option<&Model>) -> T) -> T {
        let held = self.model.read().unwrap_or_else(|e| e.into_inner());
        read(held.as_ref())
    }

    fn cursor(&self) -> Option<Position> {
        self.with(|model| model.map(|m| m.cursor))
    }

    /// A whole build from the record.
    fn build(&self, reader: &dyn RecordReader, why: &str) -> Result<(), OpError> {
        let mut first = scope_of(reader)?;
        let trunks = Trunks::build(first.as_mut())?;
        let (cursor, obligations) =
            obligations::build(first.as_mut(), &mut || scope_of(reader))?;
        drop(first);
        let held = obligations.len() as u64;
        *self.model.write().unwrap_or_else(|e| e.into_inner()) = Some(Model {
            cursor,
            obligations,
            trunks,
        });
        let mut stats = self.stats.lock().unwrap_or_else(|e| e.into_inner());
        stats.rebuilt(why);
        stats.obligations += held;
        Ok(())
    }

    /// `_update`: what was written after the cursor, placed; only what it reaches evaluated again.
    fn update(&self, reader: &dyn RecordReader, cursor: Position) -> Result<(), OpError> {
        let mut scope = scope_of(reader)?;
        let now = scope.position();
        if now == cursor {
            return Ok(());
        }
        let Some(tail) = since(scope.as_mut(), cursor, CAP)? else {
            drop(scope);
            return self.build(reader, "gap");
        };
        let reached = self.with(|model| {
            model
                .expect("an update is asked only of a model")
                .obligations
                .reached(&tail)
        })?;
        if let Some(why) = reached.rebuild {
            drop(scope);
            return self.build(reader, &why);
        }
        let mut asked: Vec<Asked> = self.with(|model| {
            let held = &model.expect("an update is asked only of a model").obligations;
            reached
                .again
                .iter()
                .filter_map(|id| held.get(id).map(|kept| kept.asked()))
                .collect()
        });
        let known: std::collections::HashSet<String> = asked.iter().map(|a| a.id.clone()).collect();
        for (seq, act) in &tail.acts {
            if act.is("expectation-recorded") && !known.contains(&act.id) {
                asked.push(Asked::of(*seq, act));
            }
        }
        asked.sort_by_key(|a| a.seq);
        let fetched = Trunks::fetch(scope.as_mut(), &tail)?;
        let mut fresh = Vec::with_capacity(asked.len());
        let mut chunks = asked.chunks(obligations::BATCH);
        if let Some(chunk) = chunks.next() {
            fresh.extend(obligations::evaluate(scope.as_mut(), chunk)?);
        }
        drop(scope);
        for chunk in chunks {
            let mut more = scope_of(reader)?;
            fresh.extend(obligations::evaluate(more.as_mut(), chunk)?);
        }
        let evaluated = fresh.len() as u64;
        {
            let mut held = self.model.write().unwrap_or_else(|e| e.into_inner());
            let model = held.as_mut().expect("an update is asked only of a model");
            model.obligations.apply(fresh);
            model.trunks.after(&tail, fetched);
            model.cursor = now;
        }
        let mut stats = self.stats.lock().unwrap_or_else(|e| e.into_inner());
        stats.updates += 1;
        stats.obligations += evaluated;
        Ok(())
    }

    /// `refresh`: bring the model to the record now. A failed pass is not retried as an update:
    /// the next refresh rebuilds, and the failure is kept and said until one succeeds.
    pub fn refresh(&self, reader: &dyn RecordReader) -> Result<(), OpError> {
        let _one = self.updating.lock().unwrap_or_else(|e| e.into_inner());
        let got = match self.cursor() {
            None => self.build(reader, "first"),
            Some(_) if self.broken.load(Ordering::Acquire) => self.build(reader, "after a failure"),
            Some(cursor) => self.update(reader, cursor),
        };
        match &got {
            Ok(()) => {
                self.broken.store(false, Ordering::Release);
                *self.failed.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
            Err(error) => {
                self.broken.store(true, Ordering::Release);
                *self.failed.lock().unwrap_or_else(|e| e.into_inner()) = Some(error.to_string());
                self.stats.lock().unwrap_or_else(|e| e.into_inner()).failures += 1;
            }
        }
        let (gate, changed) = &self.moved;
        *gate.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        changed.notify_all();
        got
    }

    /// Rebuild in full and say what differed from what was kept, brought up to now
    /// (`reconcile`). Explicit only: a test, a diagnostic. Never on a timer.
    pub fn reconcile(&self, reader: &dyn RecordReader) -> Result<Vec<String>, OpError> {
        self.refresh(reader)?;
        let _one = self.updating.lock().unwrap_or_else(|e| e.into_inner());
        let kept = self.with(|model| model.cloned());
        self.build(reader, "reconcile")?;
        let Some(kept) = kept else {
            return Ok(Vec::new());
        };
        Ok(self.with(|now| {
            let now = now.expect("just built");
            if now.cursor != kept.cursor {
                // the record moved between the two: compare what the newer one holds
                return Vec::new();
            }
            let mut differ = kept.obligations.differences(&now.obligations);
            if !kept.trunks.same_as(&now.trunks) {
                differ.push("trunks".into());
            }
            differ
        }))
    }

    /// Keep the model on a thread of its own: built now, then brought up to date whenever a reader
    /// asks or [`MAINTAIN`] passes. No request builds or updates it.
    pub fn start(self: &Arc<Self>, reader: Arc<dyn RecordReader>) {
        if self.kept.swap(true, Ordering::AcqRel) {
            return;
        }
        let me = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("current-work".into())
            .spawn(move || {
                loop {
                    // KEPT IN `failed` and said to readers; the next refresh rebuilds
                    if me.refresh(reader.as_ref()).is_err() {
                        std::thread::sleep(MAINTAIN);
                    }
                    let (gate, wake) = &me.wanted;
                    let mut wanted = gate.lock().unwrap_or_else(|e| e.into_inner());
                    if !*wanted {
                        wanted = wake
                            .wait_timeout(wanted, MAINTAIN)
                            .unwrap_or_else(|e| e.into_inner())
                            .0;
                    }
                    *wanted = false;
                }
            });
        if spawned.is_err() {
            self.kept.store(false, Ordering::Release);
        }
    }

    /// Whether a keeper thread holds this model.
    pub fn is_kept(&self) -> bool {
        self.kept.load(Ordering::Acquire)
    }

    fn want(&self) {
        let (gate, wake) = &self.wanted;
        *gate.lock().unwrap_or_else(|e| e.into_inner()) = true;
        wake.notify_all();
    }

    /// `current`: the model brought up to the record as it stood when asked (`target`), then
    /// `read` of it. Kept: the keeper is asked to catch up and this waits at most `wait`.
    /// Unkept (a test, a tool): brought up to date here.
    pub fn current<T>(
        &self,
        reader: &dyn RecordReader,
        wait: Duration,
        read: impl FnOnce(&Model) -> T,
    ) -> Result<T, NotCurrent> {
        let target = reader
            .read_scope(ReadClass::Foreground)
            .map(|scope| scope.position())
            .map_err(|e| NotCurrent::Failed(e.to_string()))?;
        if !self.is_kept() {
            self.refresh(reader)
                .map_err(|e| NotCurrent::Failed(e.to_string()))?;
        } else {
            self.want();
            let deadline = Instant::now() + wait;
            let (gate, changed) = &self.moved;
            let mut seen = gate.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                let caught_up = self.cursor().is_some_and(|at| at_or_past(at, target))
                    && !self.broken.load(Ordering::Acquire);
                if caught_up {
                    break;
                }
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                seen = changed
                    .wait_timeout(seen, left)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
        }
        if let Some(why) = self.failed() {
            return Err(NotCurrent::Failed(why));
        }
        self.with(|model| match model {
            None => Err(NotCurrent::NotReady),
            Some(model) if !at_or_past(model.cursor, target) => Err(NotCurrent::Behind {
                as_of: model.cursor,
                record_at: target,
            }),
            Some(model) => Ok(read(model)),
        })
    }
}

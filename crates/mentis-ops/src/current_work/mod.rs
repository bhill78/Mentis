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

pub mod items;
pub mod obligations;
pub mod owed;
pub mod relations;
pub mod tail;
pub mod text;
pub mod trunks;

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use mentis_record::{Position, ReadClass, RecordReader};

use crate::OpError;
use items::{Items, Projector};
use obligations::{Asked, Obligations};
use relations::Relations;
use tail::{CAP, at_or_past, since};
use trunks::Trunks;

/// How long a reader waits for the model to catch up with the record as it stood when asked
/// (`current_work.WAIT_S`).
pub const WAIT: Duration = Duration::from_secs(2);

/// How often the keeper brings the model up to date unasked (`current_work.MAINTAIN_S`).
pub const MAINTAIN: Duration = Duration::from_secs(5);

/// How soon the keeper comes back while a round asking git again is under way
/// ([`items::GIT_PASS_MOST`] a pass).
pub const GIT_ROUND_PAUSE: Duration = Duration::from_secs(1);

/// The longest an item whose projection the record was too busy or slow for waits before it is
/// projected again ([`CurrentWork`]'s retries: [`MAINTAIN`], doubling to this).
pub const RETRY_MOST: Duration = Duration::from_secs(60);

/// Whether a projection's failure was only the record being busy or slow just then (its scope ran
/// past its limit, its pool was full, SQLite's lock wait), not something about the item: such an
/// item is projected again ([`CurrentWork`]'s retries), never held as Python's for good.
pub fn transient(why: &str) -> bool {
    why.contains(&mentis_record::RecordError::ScopeExpired.to_string())
        || why.contains("readers are all in use")
        || why.contains("database is locked")
        || why.contains("database table is locked")
}

/// One moment of the kept model.
#[derive(Clone, Debug, Default)]
pub struct Model {
    /// The record's position it was brought up to: where its next update reads from.
    pub cursor: Position,
    pub obligations: Obligations,
    /// The work items' trunks (`work_overview._trunks`), in write order.
    pub trunks: Trunks,
    /// Each trunk's item, where a projector is set ([`CurrentWork::set_projector`]).
    pub items: Items,
    /// The run observation the items were projected with (`rtsig`), and the requests its held
    /// executions name.
    pub observed: Option<(String, std::collections::HashSet<String>)>,
    /// When the round asking git again last began (`git_at`).
    pub git_at: f64,
    /// The items the round under way has not asked git again yet, in order: a round longer than
    /// [`items::GIT_PASS_MOST`] goes on in the passes after.
    pub git_left: Vec<String>,
    /// The pick-ups and carried completions the items' results read.
    pub relations: Arc<Relations>,
}

/// What one pass asks git again ([`Model::git_plan`]).
#[derive(Debug)]
pub struct GitPlan {
    /// The items to ask, in order: the round's leftovers still held, or every item that asked git
    /// when a round begins.
    pub asking: Vec<Arc<items::Projected>>,
    /// A round begins with this pass.
    pub round: bool,
    /// What is left of the round is written back after this pass.
    pub due: bool,
}

impl Model {
    /// What a pass at `clock` asks git again. A round's leftovers are written back even when none
    /// of them is held any more (all forgotten, e.g. by a permanent deletion): else that round
    /// never ends and no round begins again (ops-delegated review N1).
    pub fn git_plan(&self, clock: f64) -> GitPlan {
        let round = self.git_left.is_empty() && clock - self.git_at >= items::GIT_S;
        let asking = if round {
            self.items.git()
        } else {
            self.git_left
                .iter()
                .filter_map(|id| self.items.get(id).cloned())
                .collect()
        };
        GitPlan {
            asking,
            round,
            due: round || !self.git_left.is_empty(),
        }
    }
}

/// What the keeper has done since it started.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub builds: u64,
    pub updates: u64,
    pub obligations: u64,
    pub projected: u64,
    pub failures: u64,
    /// The last build: from its start to its trunks, relations, obligations and items read.
    pub built_in: [Duration; 4],
    pub rebuilt_because: Vec<(String, u64)>,
    /// Every pass's time (build, warm or update), in all and the longest, and which that was.
    pub pass_count: u64,
    pub pass_time: Duration,
    pub pass_time_max: Duration,
    pub longest_pass: &'static str,
    /// Reads that asked the kept model to be current ([`CurrentWork::current`]), how long they
    /// waited for it in all and at most, and those that were not answered from it.
    pub asked: u64,
    pub asked_wait: Duration,
    pub asked_wait_max: Duration,
    pub asked_behind: u64,
    pub asked_not_ready: u64,
    pub asked_failed: u64,
    /// Reads whose record position was refused as busy (currency unchecked).
    pub asked_unchecked: u64,
    /// Projections the record was too busy or slow for, and the items waiting to be projected
    /// again for that now.
    pub transient_failures: u64,
    pub retrying: usize,
    /// The time passes spent asking git again, in all and at most in one pass, and the items the
    /// round under way has still to ask.
    pub git_time: Duration,
    pub git_time_max: Duration,
    pub git_left: usize,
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
    /// The record's own position could not be read just now (its readers were all in use, a
    /// refusal at once), so the model's currency was not checked. Nothing about the model is
    /// known to be wrong. Only [`mentis_record::RecordError::Busy`] gives this.
    Unchecked(String),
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
    projector: RwLock<Option<Arc<dyn Projector>>>,
    warming: Mutex<VecDeque<Arc<crate::acts::Act>>>,
    /// ITEMS THE RECORD WAS TOO BUSY OR SLOW FOR (perf-reads, 2026-12-07): each with its failures
    /// in a row and when it is due again. Such an item was held as "Python words it" until a write
    /// happened to reach it: one projection that outran its scope on a loaded machine (a start
    /// beside a compile) left every Operations board busy, and `/api/work` forwarded, for as long
    /// as the server ran. Now it is projected again at the first pass after it falls due.
    retry: Mutex<std::collections::HashMap<String, (u32, Instant)>>,
    /// Passes begun, and passes finished: one keeper, so pass n begins after pass n-1 ends.
    began: std::sync::atomic::AtomicU64,
    passes: std::sync::atomic::AtomicU64,
}

/// Trunks projected in one read scope.
const PROJECT_BATCH: usize = 16;

/// The wall clock, as an act's `at` reads it.
fn wall() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

fn scope_of(
    reader: &dyn RecordReader,
) -> Result<Box<dyn mentis_record::ReadScope>, OpError> {
    Ok(reader.read_scope(ReadClass::Maintenance)?)
}

impl CurrentWork {
    pub fn new() -> Arc<CurrentWork> {
        Arc::new(CurrentWork::default())
    }

    /// Keep the work items too, projected by `projector` (the server's). Set before the first
    /// build; setting it later rebuilds at the next pass.
    pub fn set_projector(&self, projector: Arc<dyn Projector>) {
        *self.projector.write().unwrap_or_else(|e| e.into_inner()) = Some(projector);
        self.broken.store(true, Ordering::Release);
    }

    pub fn projector(&self) -> Option<Arc<dyn Projector>> {
        self.projector
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// These trunks projected, a batch a scope.
    fn project(
        &self,
        reader: &dyn RecordReader,
        trunks: &[Arc<crate::acts::Act>],
        now: f64,
        relations: &Arc<Relations>,
    ) -> Result<Vec<items::Projected>, OpError> {
        self.project_pass(reader, trunks, now, relations, true)
    }

    /// Project part of one logical pass. A cold build is warmed in bounded batches, but all of
    /// those batches are one projection pass: reads shared at the build's position stay shared
    /// until the final batch, as they did before cold startup was split into bounded passes.
    fn project_pass(
        &self,
        reader: &dyn RecordReader,
        trunks: &[Arc<crate::acts::Act>],
        now: f64,
        relations: &Arc<Relations>,
        finish: bool,
    ) -> Result<Vec<items::Projected>, OpError> {
        let mut out = Vec::with_capacity(trunks.len());
        self.project_each(reader, trunks, now, relations, finish, &mut |batch| out.extend(batch))?;
        Ok(out)
    }

    /// These trunks projected a batch a scope, each batch handed on as it is done: one pass, so
    /// what the items read in common is read once for all of them.
    fn project_each(
        &self,
        reader: &dyn RecordReader,
        trunks: &[Arc<crate::acts::Act>],
        now: f64,
        relations: &Arc<Relations>,
        finish: bool,
        keep: &mut dyn FnMut(Vec<items::Projected>),
    ) -> Result<(), OpError> {
        let Some(projector) = self.projector() else {
            return Ok(());
        };
        // what the items shared is let go however the pass ends
        struct Ended<'a>(&'a dyn Projector, bool);
        impl Drop for Ended<'_> {
            fn drop(&mut self) {
                if self.1 {
                    self.0.pass_ended();
                }
            }
        }
        let _ended = Ended(projector.as_ref(), finish);
        let mut projected = 0;
        let expired = mentis_record::RecordError::ScopeExpired.to_string();
        for chunk in trunks.chunks(PROJECT_BATCH) {
            let began = Instant::now();
            let mut scope = scope_of(reader)?;
            let mut got = projector.project(scope.as_mut(), chunk, now, relations)?;
            drop(scope);
            // A BATCH'S SCOPE THAT RAN OUT ends every item still being read in it: each of those
            // is read again in a scope of its own, once. A reading words an expiry its own way,
            // so past the limit every item without words is read again
            let over = began.elapsed() >= mentis_record::READ_SCOPE_LIMIT;
            for (at, p) in got.iter_mut().enumerate() {
                if matches!(&p.item, Err(why) if over || *why == expired) {
                    let mut alone = scope_of(reader)?;
                    let again = projector.project(alone.as_mut(), &chunk[at..=at], now, relations)?;
                    if let Some(again) = again.into_iter().next() {
                        *p = again;
                    }
                }
            }
            projected += got.len() as u64;
            keep(got);
        }
        self.stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .projected += projected;
        Ok(())
    }

    pub fn stats(&self) -> Stats {
        let mut stats = self.stats.lock().unwrap_or_else(|e| e.into_inner()).clone();
        stats.retrying = self.retry.lock().unwrap_or_else(|e| e.into_inner()).len();
        stats
    }

    /// Note what these projections say of the record's load: an item it was too busy or slow for
    /// is due again after a backoff; one projected, by any answer, is no longer.
    fn note_retries(&self, projected: &[items::Projected]) {
        let now = Instant::now();
        let mut retry = self.retry.lock().unwrap_or_else(|e| e.into_inner());
        let mut failed = 0;
        for p in projected {
            match &p.item {
                Err(why) if transient(why) => {
                    failed += 1;
                    let tries = retry.get(&p.id).map_or(0, |(n, _)| *n) + 1;
                    let wait = MAINTAIN
                        .saturating_mul(1 << (tries - 1).min(10))
                        .min(RETRY_MOST);
                    retry.insert(p.id.clone(), (tries, now + wait));
                }
                _ => {
                    retry.remove(&p.id);
                }
            }
        }
        drop(retry);
        if failed > 0 {
            self.stats.lock().unwrap_or_else(|e| e.into_inner()).transient_failures += failed;
        }
    }

    /// The items due to be projected again now.
    fn retry_due(&self) -> Vec<String> {
        let now = Instant::now();
        self.retry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, (_, at))| *at <= now)
            .map(|(id, _)| id.clone())
            .collect()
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

    pub fn is_warming(&self) -> bool {
        !self.warming.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    pub fn prioritize_conversation(&self, conversation: Option<&str>) {
        if let Some(conversation) = conversation {
            let wanted: HashSet<String> = self.with(|model| model.into_iter()
                .flat_map(|model| model.trunks.in_order())
                .filter(|act| act.conversation.as_deref() == Some(conversation))
                .map(|act| act.id.clone()).collect());
            let mut queue = self.warming.lock().unwrap_or_else(|e| e.into_inner());
            let (mut first, mut rest) = (VecDeque::new(), VecDeque::new());
            while let Some(act) = queue.pop_front() {
                if wanted.contains(&act.id) { first.push_back(act); } else { rest.push_back(act); }
            }
            first.append(&mut rest);
            *queue = first;
        }
        self.want();
    }

    /// A whole build from the record.
    fn build(&self, reader: &dyn RecordReader, why: &str) -> Result<(), OpError> {
        // EACH PART IN A SCOPE OF ITS OWN: together they can outlast one on a loaded machine, and
        // a build that fails starts again. The cursor is the first's position; what a later one
        // read beyond it the next update reads again, to the same end
        let began = Instant::now();
        let (cursor, trunks) = {
            let mut scope = scope_of(reader)?;
            (scope.position(), Trunks::build(scope.as_mut())?)
        };
        let read_trunks = began.elapsed();
        let relations = Arc::new(Relations::build(scope_of(reader)?.as_mut())?);
        let read_relations = began.elapsed();
        let obligations = {
            let mut listing = scope_of(reader)?;
            obligations::build(listing.as_mut(), &mut || scope_of(reader))?.1
        };
        let read_obligations = began.elapsed();
        let held = obligations.len() as u64;
        let projector = self.projector();
        let observed = projector.as_ref().and_then(|p| p.observation());
        let every: VecDeque<Arc<crate::acts::Act>> = if projector.is_some() {
            trunks.in_order().cloned().collect()
        } else { VecDeque::new() };
        let started = wall();
        *self.model.write().unwrap_or_else(|e| e.into_inner()) = Some(Model {
            cursor,
            obligations,
            trunks,
            items: Items::default(),
            observed,
            git_at: started,
            git_left: Vec::new(),
            relations,
        });
        *self.warming.lock().unwrap_or_else(|e| e.into_inner()) = every;
        // every item is projected afresh by the warm that follows
        self.retry.lock().unwrap_or_else(|e| e.into_inner()).clear();
        let mut stats = self.stats.lock().unwrap_or_else(|e| e.into_inner());
        stats.rebuilt(why);
        stats.obligations += held;
        stats.built_in = [read_trunks, read_relations, read_obligations, began.elapsed()];
        Ok(())
    }

    fn warm(&self, reader: &dyn RecordReader) -> Result<(), OpError> {
        let (batch, finish): (Vec<_>, bool) = {
            let mut queue = self.warming.lock().unwrap_or_else(|e| e.into_inner());
            let batch = (0..PROJECT_BATCH).filter_map(|_| queue.pop_front()).collect();
            (batch, queue.is_empty())
        };
        if batch.is_empty() { return Ok(()); }
        let relations = self.with(|model| model.expect("core model").relations.clone());
        let projected = match self.project_pass(reader, &batch, wall(), &relations, finish) {
            Ok(projected) => projected,
            Err(error) => {
                // A failed warm is rebuilt on the next pass. Do not retain shared readings from
                // the abandoned build.
                if !finish && let Some(projector) = self.projector() {
                    projector.pass_ended();
                }
                let mut queue = self.warming.lock().unwrap_or_else(|e| e.into_inner());
                for act in batch.into_iter().rev() { queue.push_front(act); }
                return Err(error);
            }
        };
        self.note_retries(&projected);
        self.model.write().unwrap_or_else(|e| e.into_inner()).as_mut()
            .expect("core model").items.apply(projected);
        Ok(())
    }

    /// `_update`: what was written after the cursor, placed; only what it reaches evaluated again.
    fn update(&self, reader: &dyn RecordReader, cursor: Position) -> Result<(), OpError> {
        let clock = wall();
        // ITEMS WHOSE TIME WINDOW HAS PASSED move with no write (`_window`)
        let due: Vec<String> = self.with(|model| {
            model
                .expect("an update is asked only of a model")
                .items
                .due(clock)
        });
        // A MERGE OR A DEPLOY WRITES NOTHING: every `GIT_S` a round begins that asks git again
        // what items asked it, and those whose answer differs are projected again. A pass asks for
        // at most `GIT_PASS_MOST`; the round goes on where it stopped in the passes after, so the
        // record's writes are never held back behind the repositories (ops-delegated D3)
        let GitPlan { asking, round, due: git_due } = self.with(|model| {
            model.expect("an update is asked only of a model").git_plan(clock)
        });
        // asked before any scope is open: git's answers take what the repositories take
        let asked_at = Instant::now();
        let (git, asked_n): (Vec<String>, usize) = match self.projector() {
            Some(projector) if !asking.is_empty() => {
                projector.git_moved_within(&asking, items::GIT_PASS_MOST)
            }
            _ => (Vec::new(), asking.len()),
        };
        let git_left: Vec<String> = asking[asked_n.min(asking.len())..]
            .iter()
            .map(|p| p.id.clone())
            .collect();
        if !asking.is_empty() {
            let took = asked_at.elapsed();
            let mut stats = self.stats.lock().unwrap_or_else(|e| e.into_inner());
            stats.git_time += took;
            stats.git_time_max = stats.git_time_max.max(took);
            stats.git_left = git_left.len();
        }
        let mut scope = scope_of(reader)?;
        let now = scope.position();
        // WHAT THIS PROCESS OBSERVES OF RUNS MOVES WITH NO WRITE (`rtsig`)
        let observed = self.projector().and_then(|p| p.observation());
        let (moved, handles) = self.with(|model| {
            let model = model.expect("an update is asked only of a model");
            let old = model.observed.as_ref();
            let moved = old.map(|o| &o.0) != observed.as_ref().map(|o| &o.0);
            let mut handles: Vec<String> = Vec::new();
            if let (Some(old), Some(new)) = (old, observed.as_ref()) {
                handles.extend(old.1.symmetric_difference(&new.1).cloned());
            }
            (moved, handles)
        });
        let retry = self.retry_due();
        if now == cursor && due.is_empty() && !moved && git.is_empty() && retry.is_empty() {
            if git_due
                && let Some(model) = self.model.write().unwrap_or_else(|e| e.into_inner()).as_mut()
            {
                if round {
                    model.git_at = clock;
                }
                model.git_left = git_left;
            }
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
        // -- the items: what the tail names, placed against what each read --------
        let refs = match self.projector() {
            Some(projector) => item_refs(projector.as_ref(), scope.as_mut(), &tail)?,
            None => Vec::new(),
        };
        drop(scope);
        let mut fresh = Vec::with_capacity(asked.len());
        for chunk in asked.chunks(obligations::BATCH) {
            fresh.extend(obligations::evaluate_apart(&mut || scope_of(reader), chunk)?);
        }
        let evaluated = fresh.len() as u64;
        let (trunks, touched, relations) = self.with(|model| {
            let model = model.expect("an update is asked only of a model");
            let mut relations = model.relations.clone();
            let mut trunks = model.trunks.clone();
            let changed = fetched.touched.clone();
            trunks.after(&tail, fetched);
            let mut touched: std::collections::HashSet<String> =
                model.items.reached(refs.iter().map(String::as_str));
            touched.extend(due.iter().cloned());
            touched.extend(retry.iter().cloned());
            touched.extend(git.iter().cloned());
            touched.extend(changed);
            if moved {
                touched.extend(model.items.moving());
                touched.extend(model.items.reached(handles.iter().map(String::as_str)));
            }
            if tail
                .acts
                .iter()
                .any(|(_, a)| {
                    a.is("expectation-assigned")
                        || a.is("expectation-met")
                        || a.is("work-discovered")
                })
            {
                Arc::make_mut(&mut relations).after(&tail)?;
            }
            Ok::<_, OpError>((trunks, touched, relations))
        })?;
        let mut forget: Vec<String> = Vec::new();
        let mut again: Vec<Arc<crate::acts::Act>> = Vec::new();
        for id in &touched {
            match trunks.get(id) {
                Some(act) => again.push(act.clone()),
                None => forget.push(id.clone()),
            }
        }
        let projected = self.project(reader, &again, clock, &relations)?;
        {
            let mut held = self.model.write().unwrap_or_else(|e| e.into_inner());
            let model = held.as_mut().expect("an update is asked only of a model");
            model.obligations.apply(fresh);
            model.trunks = trunks;
            model.relations = relations;
            if !forget.is_empty() {
                let mut retry = self.retry.lock().unwrap_or_else(|e| e.into_inner());
                for id in &forget {
                    retry.remove(id);
                }
            }
            for id in &forget {
                model.items.forget(id);
            }
            self.note_retries(&projected);
            model.items.apply(projected);
            model.observed = observed;
            model.cursor = now;
            if git_due {
                if round {
                    model.git_at = clock;
                }
                model.git_left = git_left;
            }
        }
        let mut stats = self.stats.lock().unwrap_or_else(|e| e.into_inner());
        stats.updates += 1;
        stats.obligations += evaluated;
        Ok(())
    }

    /// `refresh`: bring the model to the record now. A failed pass is not retried as an update:
    /// the next refresh rebuilds, and the failure is kept and said until one succeeds.
    pub fn refresh_bounded(&self, reader: &dyn RecordReader) -> Result<(), OpError> {
        let _one = self.updating.lock().unwrap_or_else(|e| e.into_inner());
        self.began.fetch_add(1, Ordering::AcqRel);
        let began = Instant::now();
        let (kind, got) = match self.cursor() {
            None => ("build", self.build(reader, "first")),
            Some(_) if self.broken.load(Ordering::Acquire) => {
                ("build", self.build(reader, "after a failure"))
            }
            Some(_) if self.is_warming() => ("warm", self.warm(reader)),
            Some(cursor) => ("update", self.update(reader, cursor)),
        };
        {
            let took = began.elapsed();
            let mut stats = self.stats.lock().unwrap_or_else(|e| e.into_inner());
            stats.pass_count += 1;
            stats.pass_time += took;
            if took > stats.pass_time_max {
                stats.pass_time_max = took;
                stats.longest_pass = kind;
            }
        }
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
        self.passes.fetch_add(1, Ordering::AcqRel);
        let (gate, changed) = &self.moved;
        *gate.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        changed.notify_all();
        got
    }

    pub fn refresh(&self, reader: &dyn RecordReader) -> Result<(), OpError> {
        self.refresh_bounded(reader)?;
        while self.is_warming() { self.refresh_bounded(reader)?; }
        Ok(())
    }

    /// Make every item waiting to be projected again due now (a test, a measurement).
    pub fn retries_overdue(&self) {
        let now = Instant::now();
        for (_, at) in self.retry.lock().unwrap_or_else(|e| e.into_inner()).values_mut() {
            *at = now;
        }
    }

    /// Make the pass that asks git again due now (a test, a measurement).
    pub fn git_overdue(&self) {
        if let Some(model) = self.model.write().unwrap_or_else(|e| e.into_inner()).as_mut() {
            model.git_at = 0.0;
            model.git_left.clear();
        }
    }

    /// Whether the items are projected with what this process observes of runs.
    pub fn observes(&self) -> bool {
        self.projector().is_some_and(|p| p.observation().is_some())
    }

    /// Rebuild in full and say what differed from what was kept, brought up to now
    /// (`reconcile`). Explicit only: a test, a diagnostic. Never on a timer.
    pub fn reconcile(&self, reader: &dyn RecordReader) -> Result<Vec<String>, OpError> {
        self.refresh(reader)?;
        let _one = self.updating.lock().unwrap_or_else(|e| e.into_inner());
        let kept = self.with(|model| model.cloned());
        self.build(reader, "reconcile")?;
        while self.is_warming() { self.warm(reader)?; }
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
            differ.extend(
                kept.items
                    .differences(&now.items)
                    .into_iter()
                    .map(|id| format!("item:{id}")),
            );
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
                    match me.refresh_bounded(reader.as_ref()) {
                        // REFUSED AT THE LEDGER GATE (a permanent deletion committing): the pass
                        // read nothing and cost nothing, so it is tried again as soon as a reader
                        // asks, not after the pause a failed read of the record earns
                        Ok(())
                        | Err(OpError::Record(mentis_record::RecordError::DeletionsNotHeld {
                            ..
                        })) => {}
                        Err(_) => std::thread::sleep(MAINTAIN),
                    }
                    if me.is_warming() { continue; }
                    // A ROUND OF GIT UNDER WAY goes on sooner than `MAINTAIN`: each pass asks for
                    // at most `GIT_PASS_MOST`, so it costs at most a fifth of the keeper's time
                    let pause = if me.with(|m| m.is_some_and(|m| !m.git_left.is_empty())) {
                        GIT_ROUND_PAUSE
                    } else {
                        MAINTAIN
                    };
                    let (gate, wake) = &me.wanted;
                    let mut wanted = gate.lock().unwrap_or_else(|e| e.into_inner());
                    if !*wanted {
                        wanted = wake
                            .wait_timeout(wanted, pause)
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

    /// Ask the keeper for another bounded pass and wait until it finishes, or until `wait`.
    /// This lets a request waiting on cold projection yield without taking the update lock or
    /// repeatedly re-reading the record position.
    pub fn wait_for_pass(&self, wait: Duration) {
        let (gate, changed) = &self.moved;
        let mut seen = gate.lock().unwrap_or_else(|e| e.into_inner());
        let before = *seen;
        self.want();
        while *seen == before {
            let (next, timed) = changed
                .wait_timeout(seen, wait)
                .unwrap_or_else(|e| e.into_inner());
            seen = next;
            if timed.timed_out() {
                break;
            }
        }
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
        let asked_at = Instant::now();
        let got = self.current_after(reader, wait, read);
        let waited = asked_at.elapsed();
        let mut stats = self.stats.lock().unwrap_or_else(|e| e.into_inner());
        stats.asked += 1;
        stats.asked_wait += waited;
        stats.asked_wait_max = stats.asked_wait_max.max(waited);
        match &got {
            Ok(_) => {}
            Err(NotCurrent::Behind { .. }) => stats.asked_behind += 1,
            Err(NotCurrent::NotReady) => stats.asked_not_ready += 1,
            Err(NotCurrent::Failed(_)) => stats.asked_failed += 1,
            Err(NotCurrent::Unchecked(_)) => stats.asked_unchecked += 1,
        }
        got
    }

    fn current_after<T>(
        &self,
        reader: &dyn RecordReader,
        wait: Duration,
        read: impl FnOnce(&Model) -> T,
    ) -> Result<T, NotCurrent> {
        // The record's position refused because its readers are all in use is not a failed
        // model: currency is unchecked, unless the model's last pass did fail. Any other
        // refusal (SQLite, the deletion-ledger gate) is a failure, in its own words.
        let target = reader
            .read_scope(ReadClass::Foreground)
            .map(|scope| scope.position())
            .map_err(|e| match (self.failed(), e) {
                (Some(why), _) => NotCurrent::Failed(why),
                (None, e @ mentis_record::RecordError::Busy { .. }) => {
                    NotCurrent::Unchecked(e.to_string())
                }
                (None, e) => {
                    NotCurrent::Failed(format!("the record's position could not be read: {e}"))
                }
            })?;
        if !self.is_kept() {
            self.refresh(reader)
                .map_err(|e| NotCurrent::Failed(e.to_string()))?;
        } else {
            // CAUGHT UP WITH THE RECORD AS IT STOOD WHEN ASKED, and -- the runs moving with no
            // write -- a pass begun after the ask, where one comes within the wait
            let asked = self.began.load(Ordering::Acquire);
            let observed_now = self.projector().and_then(|p| p.observation()).map(|o| o.0);
            self.want();
            let deadline = Instant::now() + wait;
            let (gate, changed) = &self.moved;
            let mut seen = gate.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                let caught_up = self.cursor().is_some_and(|at| at_or_past(at, target))
                    && !self.broken.load(Ordering::Acquire)
                    && (observed_now.is_none()
                        || self.with(|m| {
                            m.and_then(|m| m.observed.as_ref()).map(|o| &o.0)
                                == observed_now.as_ref()
                        })
                        || self.passes.load(Ordering::Acquire) > asked);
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

/// What a tail names that an item may have read (`_update`'s placing): each entry by its id and
/// link ends -- a reply also by every Turn above the one it answers, whose reply counts it
/// changes; a new version or deletion also by the name it changes -- and each act by its parent,
/// its id, its Turn, its execution, what it is about, the work its detail names and what the
/// projector tags it with ([`Projector::act_refs`]: a review verdict, by the work it could
/// verify); each delivery by its execution.
fn item_refs(
    projector: &dyn Projector,
    scope: &mut dyn mentis_record::ReadScope,
    tail: &tail::Tail,
) -> Result<Vec<String>, OpError> {
    fn push(r: Option<&str>, out: &mut Vec<String>) {
        if let Some(r) = r.filter(|r| !r.is_empty()) {
            out.push(r.to_owned());
        }
    }
    let mut out: Vec<String> = Vec::new();
    for e in &tail.entries {
        push(Some(&e.id), &mut out);
        push(e.from.as_deref(), &mut out);
        push(e.to.as_deref(), &mut out);
        let Some(to) = e.to.as_deref().filter(|t| !t.is_empty()) else {
            continue;
        };
        match e.relation.as_deref() {
            Some("replies-to") => out.extend(projector.thread_above(scope, to)?),
            Some("supersedes" | "deletes") => {
                out.extend(projector.thread_above(scope, to)?);
                out.push(format!("name:{to}"));
                out.push(format!("name:{}", projector.root_of(scope, to)?));
            }
            _ => {}
        }
    }
    for (_, a) in &tail.acts {
        out.extend(projector.act_refs(scope, a)?);
        // by its parent and kind too: what a narrow read of the parent's acts of that kind
        // depends on (`Rec::kinds_under`)
        if let (Some(parent), Some(kind)) = (
            a.caused_by.as_deref().filter(|p| !p.is_empty()),
            a.act.as_deref().filter(|k| !k.is_empty()),
        ) {
            out.push(format!("under:{parent}:{kind}"));
            // and by who wrote it (`turns::owner_words` reads only the owner's requests)
            if let Some(actor) = a.actor.as_deref().filter(|w| !w.is_empty()) {
                out.push(format!("under:{parent}:{kind}:{actor}"));
            }
        }
        push(a.caused_by.as_deref(), &mut out);
        push(Some(&a.id), &mut out);
        push(a.turn.as_deref(), &mut out);
        push(a.execution.as_deref(), &mut out);
        match a.about() {
            Ok(about) => match about.items() {
                Some(items) => {
                    for item in items {
                        push(item.string().ok().flatten().as_deref(), &mut out);
                    }
                }
                // AN `about` THAT ISN'T A LIST: by its value where that is an id, and by its
                // parent as `about-odd:<parent>`, which what reads its parent's delegations
                // depends on (`Rec::delegations_of`)
                None if !about.is_null() => {
                    push(about.string().ok().flatten().as_deref(), &mut out);
                    if let Some(parent) = a.caused_by.as_deref().filter(|p| !p.is_empty()) {
                        out.push(format!("about-odd:{parent}"));
                    }
                }
                None => {}
            },
            Err(_) => {
                if let Some(parent) = a.caused_by.as_deref().filter(|p| !p.is_empty()) {
                    out.push(format!("about-odd:{parent}"));
                }
            }
        }
        if let Ok(detail) = a.detail_object() {
            for key in ["picked_up_under", "carried_under", "request"] {
                push(detail.text(key).ok().flatten().as_deref(), &mut out);
            }
        }
    }
    for (_, execution) in &tail.delivered {
        push(execution.as_deref(), &mut out);
    }
    Ok(out)
}

#[cfg(test)]
mod git_round_tests {
    use super::*;

    /// A round whose leftovers are no longer held still ends: the pass is due, asks nothing, and
    /// what it writes back is empty, so the next round can begin (review N1).
    #[test]
    fn a_round_whose_leftovers_are_all_forgotten_still_ends() {
        let model = Model {
            git_at: 100.0,
            git_left: vec!["opr-gone".into()],
            ..Model::default()
        };
        let plan = model.git_plan(101.0);
        assert!(plan.asking.is_empty() && !plan.round && plan.due, "{plan:?}");
        let idle = Model { git_at: 100.0, ..Model::default() };
        let plan = idle.git_plan(101.0);
        assert!(!plan.round && !plan.due, "{plan:?}");
        let plan = idle.git_plan(100.0 + items::GIT_S);
        assert!(plan.round && plan.due, "{plan:?}");
    }
}

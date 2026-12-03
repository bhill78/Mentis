//! The writer task's state, and the transaction a job runs in: `Store`'s append paths, its
//! reference index upkeep and its erasure, statement for statement.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, params, types::ValueRef};

use super::guard::{Guard, Guarded};
use super::refs::{self, Ref};
use super::{
    ActRecord, Appended, COMMITTING, DeliveryRecord, EntryRecord, Erased, QUEUED, Table,
    WriteError, sql, wait_for_lock,
};
use crate::lock::WriterLockFile;
use crate::pyjson::{self, Py};
use crate::{
    DELETION_ACT, Flow, LEDGER_WATCH, Param, RecordError, Row, Value, canonical, erasure_digest,
    erasure_marker, row_hash, sha256_hex,
};

const ENTRY_INSERT: &str = "INSERT INTO entry (id,family,def_name,def_version,body,attributed_to,\
    written_by,recorded_at,origin,link_from,link_to,link_relation,link_relation_version,\
    prev_hash,hash) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)";
const ACT_INSERT: &str = "INSERT INTO operational (id,at,actor,act,conversation,turn,execution,\
    runtime,because,caused_by,about,detail,prev_hash,hash) \
    VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)";
const DELIVERY_INSERT: &str = "INSERT INTO delivery (id,execution,conversation,participant,\
    runtime,mechanism,at,material,behavioural_sources,operation_ok,prev_hash,hash) \
    VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)";
const REF_INSERT: &str = "INSERT OR IGNORE INTO ref_index (src, src_conversation, target, kind) \
    VALUES (?1, ?2, ?3, ?4)";
/// `erasure._sentinel()`: the index's rules version, kept as one row of its own.
const REF_RULES_SRC: &str = "~rules";
const REF_RULES: &str = "2";
const HOME_OF: &str = "SELECT link_to FROM entry WHERE link_from = ?1 AND \
    link_relation = 'in-conversation' ORDER BY seq LIMIT 1";
const HOMES_REACH: &str = "UPDATE ref_index SET src_conversation = ?1 WHERE src = ?2 AND \
    src_conversation IS NULL AND (kind IN ('part', 'body') OR kind LIKE 'link:%')";

/// `Store.CHAINED`: the columns each chain covers, in order.
const CHAINED_ENTRY: [&str; 13] = [
    "id",
    "family",
    "def_name",
    "def_version",
    "body",
    "attributed_to",
    "written_by",
    "recorded_at",
    "origin",
    "link_from",
    "link_to",
    "link_relation",
    "link_relation_version",
];
const CHAINED_OPERATIONAL: [&str; 12] = [
    "id",
    "at",
    "actor",
    "act",
    "conversation",
    "turn",
    "execution",
    "runtime",
    "because",
    "caused_by",
    "about",
    "detail",
];
const CHAINED_DELIVERY: [&str; 10] = [
    "id",
    "execution",
    "conversation",
    "participant",
    "runtime",
    "mechanism",
    "at",
    "material",
    "behavioural_sources",
    "operation_ok",
];

fn chained(table: Table) -> &'static [&'static str] {
    match table {
        Table::Entry => &CHAINED_ENTRY,
        Table::Operational => &CHAINED_OPERATIONAL,
        Table::Delivery => &CHAINED_DELIVERY,
    }
}

/// `erasure.MARKED` and `NULLED`: the column that carries the marker, and those nulled with it.
fn marked(table: Table) -> (&'static str, &'static [&'static str]) {
    match table {
        Table::Entry => ("body", &[]),
        Table::Operational => ("detail", &["because"]),
        Table::Delivery => ("material", &[]),
    }
}

/// A column value held by the writer.
#[derive(Clone, Debug, PartialEq)]
enum Cell {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl Cell {
    fn value(&self) -> Value<'_> {
        match self {
            Cell::Null => Value::Null,
            Cell::Integer(n) => Value::Integer(*n),
            Cell::Real(n) => Value::Real(*n),
            Cell::Text(t) => Value::Text(t.as_bytes()),
            Cell::Blob(b) => Value::Blob(b),
        }
    }

    fn of(value: ValueRef<'_>) -> Cell {
        match value {
            ValueRef::Null => Cell::Null,
            ValueRef::Integer(n) => Cell::Integer(n),
            ValueRef::Real(n) => Cell::Real(n),
            ValueRef::Text(t) => Cell::Text(String::from_utf8_lossy(t).into_owned()),
            ValueRef::Blob(b) => Cell::Blob(b.to_vec()),
        }
    }
}

fn text(value: Option<&str>) -> Value<'_> {
    value.map_or(Value::Null, |v| Value::Text(v.as_bytes()))
}

fn int(value: Option<i64>) -> Value<'static> {
    value.map_or(Value::Null, Value::Integer)
}

/// `_dump`, refusing what `loads` could not read back as `json.loads` would.
fn dumped(value: &Py) -> Result<String, WriteError> {
    let out = pyjson::dump(value);
    if pyjson::loads(&out).is_none() {
        return Err(WriteError::Unsure {
            detail: "a JSON value nested past what this writer reads back".into(),
        });
    }
    Ok(out)
}

/// `about or []`, `detail or {}`, `behavioural_sources or []`.
fn or_empty(value: Option<&Py>, empty: Py) -> Py {
    match value {
        Some(v) if v.truthy() => v.clone(),
        _ => empty,
    }
}

/// An entry as stored: `_flatten`.
struct FlatEntry<'a> {
    rec: &'a EntryRecord,
    body: String,
}

impl FlatEntry<'_> {
    fn fields(&self) -> [Value<'_>; 13] {
        let r = self.rec;
        [
            Value::Text(r.id.as_bytes()),
            Value::Text(r.family.as_bytes()),
            text(r.def_name.as_deref()),
            int(r.def_version),
            Value::Text(self.body.as_bytes()),
            Value::Text(r.attributed_to.as_bytes()),
            text(r.written_by.as_deref()),
            Value::Real(r.recorded_at),
            text(r.origin.as_deref()),
            text(r.link_from.as_deref()),
            text(r.link_to.as_deref()),
            text(r.link_relation.as_deref()),
            int(r.link_relation_version),
        ]
    }
}

/// The writer task's own state: the connection and what it keeps across jobs.
pub(crate) struct State {
    conn: Option<Connection>,
    root: PathBuf,
    corpus_id: String,
    refs: bool,
    guard: Guard,
    lock: WriterLockFile,
    lock_wait: Duration,
    ledger_seen: crate::deletions::Signature,
    ledger_looked: Option<Instant>,
    ledger_epoch: u64,
    gated: bool,
    /// How long the current job waited for the writer lock and `BEGIN IMMEDIATE`.
    waited: Duration,
    /// The Brain's database file, which a backup is never written over.
    brain_db: PathBuf,
    /// A backup in progress (`write/backup.rs`), and where it goes.
    backup: Option<(super::backup::Run, PathBuf)>,
    /// When checkpoints run (`write/checkpoint.rs`).
    checkpoints: super::checkpoint::Checkpointer,
    checkpoint_bounds: super::checkpoint::Bounds,
    checkpoint_counts: std::sync::Arc<super::checkpoint::CheckpointCounts>,
}

impl State {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        conn: Connection,
        root: PathBuf,
        corpus_id: String,
        refs: bool,
        ledger_seen: crate::deletions::Signature,
        lock: WriterLockFile,
        lock_wait: Duration,
        checkpoints: super::checkpoint::Checkpointer,
        checkpoint_bounds: super::checkpoint::Bounds,
        checkpoint_counts: std::sync::Arc<super::checkpoint::CheckpointCounts>,
        brain_db: PathBuf,
    ) -> State {
        State {
            brain_db,
            backup: None,
            checkpoint_bounds,
            checkpoint_counts,
            checkpoints,
            conn: Some(conn),
            root,
            corpus_id,
            refs,
            guard: Guard::default(),
            lock,
            lock_wait,
            ledger_seen,
            ledger_looked: None,
            ledger_epoch: crate::deletions::epoch(),
            gated: false,
            waited: Duration::ZERO,
        }
    }

    fn conn(&self) -> &Connection {
        self.conn
            .as_ref()
            .expect("the writer's connection is open until close")
    }

    /// `Store._watch`: the deletion ledger, looked at most once per [`LEDGER_WATCH`] unless gated.
    fn watch(&mut self) -> Result<(), WriteError> {
        let now = Instant::now();
        let epoch = crate::deletions::epoch();
        if !self.gated
            && self.ledger_epoch == epoch
            && self.ledger_looked.is_some_and(|at| now - at < LEDGER_WATCH)
        {
            return Ok(());
        }
        self.ledger_epoch = epoch;
        self.ledger_looked = Some(now);
        let sig = crate::deletions::signature(&self.root);
        if sig == self.ledger_seen && !self.gated {
            return Ok(());
        }
        match crate::deletions::problems(self.conn(), &self.root, &self.corpus_id) {
            None => {
                self.ledger_seen = sig;
                self.gated = false;
                Ok(())
            }
            Some(detail) => {
                self.gated = true;
                Err(WriteError::DeletionsNotHeld { detail })
            }
        }
    }

    /// One job, as one transaction under the writer lock.
    pub(crate) fn transact<T>(
        &mut self,
        job: impl FnOnce(&mut Txn<'_>) -> Result<T, WriteError>,
        decided: &AtomicU8,
    ) -> Result<T, WriteError> {
        let asked = Instant::now();
        wait_for_lock(&self.lock, self.lock_wait)?;
        let got = self.locked(job, decided, asked);
        self.lock.release();
        got
    }

    fn locked<T>(
        &mut self,
        job: impl FnOnce(&mut Txn<'_>) -> Result<T, WriteError>,
        decided: &AtomicU8,
        asked: Instant,
    ) -> Result<T, WriteError> {
        self.conn().execute_batch("BEGIN IMMEDIATE").map_err(sql)?;
        self.waited = asked.elapsed();
        let got = self.watch().and_then(|()| {
            let mut tx = Txn { state: self };
            job(&mut tx)
        });
        // THE ONE DECISION: this commits, unless its submitter gave it up first.
        let got = got.and_then(|value| {
            decided
                .compare_exchange(QUEUED, COMMITTING, Ordering::AcqRel, Ordering::Acquire)
                .map(|_| value)
                .map_err(|_| WriteError::Cancelled)
        });
        let conn = self.conn();
        match got {
            Ok(value) => match conn.execute_batch("COMMIT") {
                Ok(()) => Ok(value),
                Err(error) => {
                    if !conn.is_autocommit() {
                        let _ = conn.execute_batch("ROLLBACK");
                    }
                    Err(sql(error))
                }
            },
            Err(error) => {
                if !conn.is_autocommit() {
                    let _ = conn.execute_batch("ROLLBACK");
                }
                Err(error)
            }
        }
    }

    /// After a job panicked: whatever it left open is rolled back, and the lock let go.
    pub(crate) fn after_panic(&mut self) {
        self.guard.erasing = false;
        if let Some(conn) = self.conn.as_ref()
            && !conn.is_autocommit()
        {
            let _ = conn.execute_batch("ROLLBACK");
        }
        self.lock.release();
    }

    /// One truncating checkpoint on the writer's connection, between jobs, by
    /// `checkpoint.rs`'s own runner: (busy, log frames, frames checkpointed).
    pub(crate) fn checkpoint_truncate(&mut self) -> Result<(i64, i64, i64), WriteError> {
        super::checkpoint::run(self.conn(), true, &self.checkpoint_counts).ok_or_else(|| {
            WriteError::Refused {
                detail: "the checkpoint could not be run".into(),
            }
        })
    }

    /// The Brain directory this writer writes.
    pub(crate) fn root(&self) -> &std::path::Path {
        &self.root
    }

    pub(crate) fn backup_begin(&mut self, path: PathBuf) -> Result<(), WriteError> {
        if self.backup.is_some() {
            return Err(WriteError::Refused {
                detail: "a backup is already in progress".into(),
            });
        }
        let run = super::backup::Run::begin(self.conn(), &self.brain_db, &path)?;
        self.backup = Some((run, path));
        Ok(())
    }

    pub(crate) fn backup_step(
        &mut self,
        pages: i32,
    ) -> Result<Option<super::backup::BackupDone>, WriteError> {
        let Some((run, _)) = self.backup.as_mut() else {
            return Err(WriteError::Refused {
                detail: "no backup is in progress".into(),
            });
        };
        match run.step(pages) {
            Ok(None) => Ok(None),
            Ok(Some(total)) => {
                let (run, path) = self.backup.take().expect("in progress");
                Ok(Some(super::backup::BackupDone {
                    path,
                    pages: total,
                    steps: run.steps,
                    millis: run.began.elapsed().as_millis() as u64,
                }))
            }
            Err(e) => {
                self.backup = None;
                Err(e)
            }
        }
    }

    pub(crate) fn after_job(&mut self) {
        if let Some(conn) = self.conn.as_ref()
            && conn.is_autocommit()
        {
            self.checkpoints
                .after_job(conn, self.checkpoint_bounds, &self.checkpoint_counts);
        }
    }

    pub(crate) fn close(&mut self) {
        self.backup = None;
        if let Some(conn) = self.conn.take() {
            self.checkpoints.last(&conn, &self.checkpoint_counts);
            let _ = conn.close();
        }
    }
}

/// One job's transaction. Everything appended through it commits together or not at all.
pub struct Txn<'s> {
    state: &'s mut State,
}

/// A row read through [`Txn::query`].
struct Live<'r, 's>(&'r rusqlite::Row<'s>, usize);

impl Row for Live<'_, '_> {
    fn column_count(&self) -> usize {
        self.1
    }

    fn value(&self, column: usize) -> Result<Value<'_>, RecordError> {
        if column >= self.1 {
            return Err(RecordError::NoSuchColumn { column });
        }
        let got = self.0.get_ref(column).map_err(|e| RecordError::Sqlite {
            detail: e.to_string(),
        })?;
        Ok(match got {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(n) => Value::Integer(n),
            ValueRef::Real(n) => Value::Real(n),
            ValueRef::Text(t) => Value::Text(t),
            ValueRef::Blob(b) => Value::Blob(b),
        })
    }
}

impl Txn<'_> {
    fn conn(&self) -> &Connection {
        self.state.conn()
    }

    /// For the history guards: from now on, `counter` rises with the SQLite instructions the
    /// writer's connection runs, its triggers' and the search index's own statements included.
    /// A write whose count grows with unrelated history is walking that history. It changes no
    /// answer and no row.
    #[doc(hidden)]
    pub fn meter_work(&mut self, counter: Arc<AtomicU64>) -> Result<(), WriteError> {
        const EVERY: i32 = 10;
        self.state
            .conn
            .as_mut()
            .expect("open")
            .progress_handler(
                EVERY,
                Some(move || {
                    counter.fetch_add(u64::from(EVERY.unsigned_abs()), Ordering::Relaxed);
                    false
                }),
            )
            .map_err(sql)
    }

    /// A read inside the transaction, seeing its own appends: how a job makes its check where it
    /// acts on it. A statement that would write is refused.
    pub fn query(
        &mut self,
        sql_text: &'static str,
        params: &[Param<'_>],
        each: &mut dyn FnMut(&dyn Row) -> Result<Flow, RecordError>,
    ) -> Result<(), WriteError> {
        let conn = self.state.conn();
        let mut st = conn.prepare_cached(sql_text).map_err(sql)?;
        if !st.readonly() {
            return Err(WriteError::Refused {
                detail: "Txn::query reads; it does not write".into(),
            });
        }
        let bound: Vec<rusqlite::types::Value> = params
            .iter()
            .map(|p| match *p {
                Param::Null => rusqlite::types::Value::Null,
                Param::Integer(n) => rusqlite::types::Value::Integer(n),
                Param::Real(n) => rusqlite::types::Value::Real(n),
                Param::Text(t) => rusqlite::types::Value::Text(t.to_owned()),
            })
            .collect();
        let columns = st.column_count();
        let mut rows = st.query(rusqlite::params_from_iter(bound)).map_err(sql)?;
        while let Some(row) = rows.next().map_err(sql)? {
            match each(&Live(row, columns)) {
                Ok(Flow::Continue) => {}
                Ok(Flow::Stop) => break,
                Err(error) => {
                    return Err(WriteError::Refused {
                        detail: error.to_string(),
                    });
                }
            }
        }
        Ok(())
    }

    /// As [`Txn::query`], for a statement the caller holds as text (the write door's, sent by
    /// Python's `Store` inside its transaction). Read-only all the same. Answers the column names.
    pub fn query_text(
        &mut self,
        sql_text: &str,
        params: &[Param<'_>],
        each: &mut dyn FnMut(&dyn Row) -> Result<Flow, RecordError>,
    ) -> Result<Vec<String>, WriteError> {
        let conn = self.state.conn();
        let mut st = conn.prepare_cached(sql_text).map_err(sql)?;
        if !st.readonly() {
            return Err(WriteError::Refused {
                detail: "a read inside the transaction may not write".into(),
            });
        }
        let names: Vec<String> = st.column_names().map(str::to_owned).collect();
        let bound: Vec<rusqlite::types::Value> = params
            .iter()
            .map(|p| match *p {
                Param::Null => rusqlite::types::Value::Null,
                Param::Integer(n) => rusqlite::types::Value::Integer(n),
                Param::Real(n) => rusqlite::types::Value::Real(n),
                Param::Text(t) => rusqlite::types::Value::Text(t.to_owned()),
            })
            .collect();
        let columns = names.len();
        let mut rows = st.query(rusqlite::params_from_iter(bound)).map_err(sql)?;
        while let Some(row) = rows.next().map_err(sql)? {
            match each(&Live(row, columns)) {
                Ok(Flow::Continue) => {}
                Ok(Flow::Stop) => break,
                Err(error) => {
                    return Err(WriteError::Refused {
                        detail: error.to_string(),
                    });
                }
            }
        }
        Ok(names)
    }

    /// `erasure.catch_up`, asked for by name: every record row after the index's mark indexed,
    /// and the mark moved to the end. Answers how many index rows it found.
    pub fn catch_up_index(&mut self) -> Result<usize, WriteError> {
        if !self.state.refs {
            return Ok(0);
        }
        self.catch_up()
    }

    /// `erasure.rebuild`: every index row dropped and made again from the record, under this
    /// build's rules (its sentinel row included). Answers how many rows it holds now.
    pub fn rebuild_index(&mut self) -> Result<usize, WriteError> {
        if !self.state.refs {
            return Ok(0);
        }
        self.conn()
            .execute_batch("DELETE FROM ref_index; DELETE FROM ref_index_mark;")
            .map_err(sql)?;
        let rows = self.catch_up()?;
        self.insert_ref(REF_RULES_SRC, None, REF_RULES, REF_RULES_SRC)?;
        Ok(rows + 1)
    }

    /// How long this job waited for the writer lock and `BEGIN IMMEDIATE` before it ran.
    pub fn waited(&self) -> Duration {
        self.state.waited
    }

    /// The sanctioned deletion's own rows skip the Trash guard (`Guard.erasing`). For the
    /// permanent-deletion flow only.
    pub fn set_erasing(&mut self, on: bool) {
        self.state.guard.erasing = on;
    }

    /// The head of `table`'s chain, read inside the transaction.
    fn head(&self, table: Table) -> Result<String, WriteError> {
        let sql_text = match table {
            Table::Entry => "SELECT hash FROM entry ORDER BY seq DESC LIMIT 1",
            Table::Operational => "SELECT hash FROM operational ORDER BY seq DESC LIMIT 1",
            Table::Delivery => "SELECT hash FROM delivery ORDER BY seq DESC LIMIT 1",
        };
        let got: Option<Option<String>> = self
            .conn()
            .query_row(sql_text, [], |r| r.get(0))
            .optional()
            .map_err(sql)?;
        Ok(got.flatten().unwrap_or_default())
    }

    fn link(table: Table, prev: &str, fields: &[Value<'_>]) -> Result<String, WriteError> {
        let material = canonical(table.name(), fields).map_err(|e| WriteError::Unsure {
            detail: format!("a {} row the chain can't encode: {e}", table.name()),
        })?;
        Ok(row_hash(prev.as_bytes(), &material))
    }

    fn guard(&mut self, row: Guarded<'_>) -> Result<(), WriteError> {
        let conn = self.state.conn.as_ref().expect("open");
        self.state.guard.check(conn, &row)
    }

    /// `Conversations.ensure_writable(*ids)`: `Err(WriteError::NotWritable)` when one of these is,
    /// or belongs to, a Conversation in Trash or deleted. Nothing is written either way.
    pub fn ensure_writable(&mut self, ids: &[&str]) -> Result<(), WriteError> {
        let conn = self.state.conn.as_ref().expect("open");
        self.state.guard.ensure_writable(conn, ids)
    }

    /// `Store.append_entry`.
    pub fn append_entry(&mut self, rec: &EntryRecord) -> Result<Appended, WriteError> {
        Ok(self.append_entries(std::slice::from_ref(rec))?.remove(0))
    }

    /// `Store.append_entries`: one head read, each row's hash carried to the next, then the index.
    pub fn append_entries(&mut self, recs: &[EntryRecord]) -> Result<Vec<Appended>, WriteError> {
        if recs.is_empty() {
            return Ok(Vec::new());
        }
        let flats: Vec<FlatEntry<'_>> = recs
            .iter()
            .map(|rec| {
                Ok(FlatEntry {
                    rec,
                    body: dumped(&rec.body)?,
                })
            })
            .collect::<Result<_, WriteError>>()?;
        for f in &flats {
            self.guard(Guarded::Entry {
                link_from: f.rec.link_from.as_deref(),
                link_to: f.rec.link_to.as_deref(),
                link_relation: f.rec.link_relation.as_deref(),
            })?;
        }
        let mut prev = self.head(Table::Entry)?;
        let mut out = Vec::with_capacity(flats.len());
        {
            let conn = self.conn();
            let mut st = conn.prepare_cached(ENTRY_INSERT).map_err(sql)?;
            for f in &flats {
                let hash = Self::link(Table::Entry, &prev, &f.fields())?;
                let r = f.rec;
                st.execute(params![
                    r.id,
                    r.family,
                    r.def_name,
                    r.def_version,
                    f.body,
                    r.attributed_to,
                    r.written_by,
                    r.recorded_at,
                    r.origin,
                    r.link_from,
                    r.link_to,
                    r.link_relation,
                    r.link_relation_version,
                    prev,
                    hash
                ])
                .map_err(sql)?;
                out.push(Appended {
                    table: Table::Entry,
                    id: r.id.clone(),
                    seq: conn.last_insert_rowid(),
                    prev_hash: std::mem::replace(&mut prev, hash.clone()),
                    hash,
                });
            }
        }
        if self.state.refs {
            self.index_entries(&flats, out[0].seq)?;
        }
        Ok(out)
    }

    /// `Store.append_operational`.
    pub fn append_act(&mut self, rec: &ActRecord) -> Result<Appended, WriteError> {
        let about = dumped(&or_empty(rec.about.as_ref(), Py::List(Vec::new())))?;
        let detail = dumped(&or_empty(rec.detail.as_ref(), Py::Dict(Vec::new())))?;
        self.guard(Guarded::Act {
            act: &rec.act,
            conversation: rec.conversation.as_deref(),
            turn: rec.turn.as_deref(),
            about: &about,
        })?;
        let prev = self.head(Table::Operational)?;
        let fields = [
            Value::Text(rec.id.as_bytes()),
            Value::Real(rec.at),
            Value::Text(rec.actor.as_bytes()),
            Value::Text(rec.act.as_bytes()),
            text(rec.conversation.as_deref()),
            text(rec.turn.as_deref()),
            text(rec.execution.as_deref()),
            text(rec.runtime.as_deref()),
            text(rec.because.as_deref()),
            text(rec.caused_by.as_deref()),
            Value::Text(about.as_bytes()),
            Value::Text(detail.as_bytes()),
        ];
        let hash = Self::link(Table::Operational, &prev, &fields)?;
        let conn = self.conn();
        conn.prepare_cached(ACT_INSERT)
            .and_then(|mut st| {
                st.execute(params![
                    rec.id,
                    rec.at,
                    rec.actor,
                    rec.act,
                    rec.conversation,
                    rec.turn,
                    rec.execution,
                    rec.runtime,
                    rec.because,
                    rec.caused_by,
                    about,
                    detail,
                    prev,
                    hash
                ])
            })
            .map_err(sql)?;
        let seq = conn.last_insert_rowid();
        if self.state.refs {
            self.index_act(rec, &about, &detail, seq)?;
        }
        Ok(Appended {
            table: Table::Operational,
            id: rec.id.clone(),
            seq,
            prev_hash: prev,
            hash,
        })
    }

    /// `Store.append_delivery`.
    pub fn append_delivery(&mut self, rec: &DeliveryRecord) -> Result<Appended, WriteError> {
        let material = dumped(&rec.material)?;
        let sources = dumped(&or_empty(
            rec.behavioural_sources.as_ref(),
            Py::List(Vec::new()),
        ))?;
        self.guard(Guarded::Delivery {
            conversation: rec.conversation.as_deref(),
        })?;
        let ok = i64::from(rec.operation_ok);
        let prev = self.head(Table::Delivery)?;
        let fields = [
            Value::Text(rec.id.as_bytes()),
            Value::Text(rec.execution.as_bytes()),
            text(rec.conversation.as_deref()),
            text(rec.participant.as_deref()),
            text(rec.runtime.as_deref()),
            Value::Text(rec.mechanism.as_bytes()),
            Value::Real(rec.at),
            Value::Text(material.as_bytes()),
            Value::Text(sources.as_bytes()),
            Value::Integer(ok),
        ];
        let hash = Self::link(Table::Delivery, &prev, &fields)?;
        let conn = self.conn();
        conn.prepare_cached(DELIVERY_INSERT)
            .and_then(|mut st| {
                st.execute(params![
                    rec.id,
                    rec.execution,
                    rec.conversation,
                    rec.participant,
                    rec.runtime,
                    rec.mechanism,
                    rec.at,
                    material,
                    sources,
                    ok,
                    prev,
                    hash
                ])
            })
            .map_err(sql)?;
        let seq = conn.last_insert_rowid();
        if self.state.refs {
            let refs = refs::delivery_refs(&rec.id, refs::decode(Some(&material))?.as_ref())?;
            for (src, target, kind) in refs {
                self.insert_ref(&src, rec.conversation.as_deref(), &target, &kind)?;
            }
            self.move_mark("delivery_seq", seq, seq)?;
        }
        Ok(Appended {
            table: Table::Delivery,
            id: rec.id.clone(),
            seq,
            prev_hash: prev,
            hash,
        })
    }

    // -- the reference index (`spine/erasure.py`) ------------------------------------------------

    fn home_of(&self, src: &str) -> Result<Option<String>, WriteError> {
        let conn = self.conn();
        let mut st = conn.prepare_cached(HOME_OF).map_err(sql)?;
        let got: Option<Option<String>> =
            st.query_row([src], |r| r.get(0)).optional().map_err(sql)?;
        Ok(got.flatten())
    }

    fn insert_ref(
        &self,
        src: &str,
        home: Option<&str>,
        target: &str,
        kind: &str,
    ) -> Result<(), WriteError> {
        self.conn()
            .prepare_cached(REF_INSERT)
            .and_then(|mut st| st.execute(params![src, home, target, kind]))
            .map_err(sql)?;
        Ok(())
    }

    /// `UPDATE ref_index_mark SET <column> = last WHERE <column> = first - 1`, else `catch_up`.
    fn move_mark(&mut self, column: &'static str, first: i64, last: i64) -> Result<(), WriteError> {
        let sql_text = match column {
            "entry_seq" => "UPDATE ref_index_mark SET entry_seq = ?1 WHERE entry_seq = ?2",
            "op_seq" => "UPDATE ref_index_mark SET op_seq = ?1 WHERE op_seq = ?2",
            _ => "UPDATE ref_index_mark SET delivery_seq = ?1 WHERE delivery_seq = ?2",
        };
        let moved = self
            .conn()
            .execute(sql_text, params![last, first - 1])
            .map_err(sql)?;
        if moved == 0 {
            self.catch_up()?;
        }
        Ok(())
    }

    /// `erasure.index_entries`.
    fn index_entries(&mut self, flats: &[FlatEntry<'_>], first_seq: i64) -> Result<(), WriteError> {
        let mut rows: Vec<Ref> = Vec::new();
        let mut homes = Vec::new();
        for f in flats {
            let r = f.rec;
            if r.family == "definition" {
                continue;
            }
            let body = refs::decode(Some(&f.body))?;
            rows.extend(refs::entry_refs(
                &r.id,
                body.as_ref(),
                r.link_from.as_deref(),
                r.link_to.as_deref(),
                r.link_relation.as_deref(),
            )?);
            if r.link_relation.as_deref() == Some("in-conversation")
                && let Some(from) = r.link_from.as_deref().filter(|s| !s.is_empty())
            {
                homes.push((r.link_to.clone(), from.to_owned()));
            }
        }
        for (src, target, kind) in &rows {
            let home = self.home_of(src)?;
            self.insert_ref(src, home.as_deref(), target, kind)?;
        }
        for (to, from) in &homes {
            self.conn()
                .prepare_cached(HOMES_REACH)
                .and_then(|mut st| st.execute(params![to, from]))
                .map_err(sql)?;
        }
        let last = first_seq + flats.len() as i64 - 1;
        self.move_mark("entry_seq", first_seq, last)
    }

    /// `erasure.index_act`.
    fn index_act(
        &mut self,
        rec: &ActRecord,
        about: &str,
        detail: &str,
        seq: i64,
    ) -> Result<(), WriteError> {
        let about = refs::decode(Some(about))?
            .filter(Py::truthy)
            .unwrap_or(Py::List(Vec::new()));
        let detail = refs::decode(Some(detail))?;
        for (src, target, kind) in refs::act_refs(
            &rec.id,
            &rec.act,
            &about,
            detail.as_ref(),
            rec.because.as_deref(),
        )? {
            self.insert_ref(&src, rec.conversation.as_deref(), &target, &kind)?;
        }
        self.move_mark("op_seq", seq, seq)
    }

    /// `erasure.catch_up`: every row after the mark, idempotently, and the mark to the end.
    fn catch_up(&mut self) -> Result<usize, WriteError> {
        let marks: Option<(i64, i64, i64)> = self
            .conn()
            .query_row(
                "SELECT entry_seq, op_seq, delivery_seq FROM ref_index_mark WHERE one = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(sql)?;
        let (mut eseq, mut oseq, mut dseq) = marks.unwrap_or((0, 0, 0));
        let from_entry = eseq;
        let mut rows: Vec<(String, Option<String>, String, String)> = Vec::new();
        type EntryRow = (
            i64,
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let entries: Vec<EntryRow> = self.collect(
            "SELECT seq, id, family, body, link_from, link_to, link_relation FROM entry \
             WHERE seq > ?1 ORDER BY seq",
            eseq,
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )?;
        for (seq, eid, family, body, lf, lt, rel) in entries {
            eseq = seq;
            if family == "definition" {
                continue;
            }
            let body = refs::decode(body.as_deref())?;
            for (src, t, kind) in refs::entry_refs(
                &eid,
                body.as_ref(),
                lf.as_deref(),
                lt.as_deref(),
                rel.as_deref(),
            )? {
                let home = self.home_of(&src)?;
                rows.push((src, home, t, kind));
            }
        }
        type ActRow = (
            i64,
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let acts: Vec<ActRow> = self.collect(
            "SELECT seq, id, act, conversation, about, detail, because FROM operational \
             WHERE seq > ?1 ORDER BY seq",
            oseq,
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )?;
        for (seq, aid, act, conv, about, detail, because) in acts {
            oseq = seq;
            let about = refs::decode(about.as_deref())?
                .filter(Py::truthy)
                .unwrap_or(Py::List(Vec::new()));
            let detail = refs::decode(detail.as_deref())?;
            for (src, t, kind) in
                refs::act_refs(&aid, &act, &about, detail.as_ref(), because.as_deref())?
            {
                rows.push((src, conv.clone(), t, kind));
            }
        }
        type DlvRow = (i64, String, Option<String>, Option<String>);
        let deliveries: Vec<DlvRow> = self.collect(
            "SELECT seq, id, conversation, material FROM delivery WHERE seq > ?1 ORDER BY seq",
            dseq,
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        for (seq, did, conv, material) in deliveries {
            dseq = seq;
            let material = refs::decode(material.as_deref())?;
            for (src, t, kind) in refs::delivery_refs(&did, material.as_ref())? {
                rows.push((src, conv.clone(), t, kind));
            }
        }
        for (src, home, t, kind) in &rows {
            self.insert_ref(src, home.as_deref(), t, kind)?;
        }
        let homes: Vec<(Option<String>, Option<String>)> = self.collect(
            "SELECT link_from, link_to FROM entry WHERE link_relation = 'in-conversation' \
             AND seq > ?1",
            from_entry,
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        for (lf, lt) in homes {
            self.conn()
                .prepare_cached(HOMES_REACH)
                .and_then(|mut st| st.execute(params![lt, lf]))
                .map_err(sql)?;
        }
        let conn = self.conn();
        if marks.is_some() {
            conn.execute(
                "UPDATE ref_index_mark SET entry_seq = ?1, op_seq = ?2, delivery_seq = ?3 WHERE one = 1",
                params![eseq, oseq, dseq],
            )
        } else {
            conn.execute(
                "INSERT INTO ref_index_mark (one, entry_seq, op_seq, delivery_seq) VALUES (1, ?1, ?2, ?3)",
                params![eseq, oseq, dseq],
            )
        }
        .map_err(sql)?;
        Ok(rows.len())
    }

    fn collect<T>(
        &self,
        sql_text: &str,
        after: i64,
        each: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>, WriteError> {
        let conn = self.conn();
        let mut st = conn.prepare_cached(sql_text).map_err(sql)?;
        st.query_map([after], each)
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<T>>>()
            .map_err(sql)
    }

    // -- erasure (0002; `Store.erase`, `erasure.plan_rows`, `erasure.write_rows`) -----------------

    /// `Store.erase`: the deletion act (its `detail` given the erasure's count and digest), then
    /// the erasure rows, then the UPDATEs the 0002 triggers allow, in this one transaction. The
    /// only UPDATE of a chained table this crate makes. The ledger and the Conversation-level
    /// inventory stay with the caller (`conversation/erasure.py`).
    pub fn erase(
        &mut self,
        deletion: &ActRecord,
        targets: &[(Table, String)],
    ) -> Result<Erased, WriteError> {
        if deletion.act != DELETION_ACT {
            return Err(WriteError::Refused {
                detail: format!("an erasure is attested by a {DELETION_ACT:?} act"),
            });
        }
        let mut unique: Vec<(Table, String)> = Vec::new();
        for t in targets {
            if !unique.contains(t) {
                unique.push(t.clone());
            }
        }
        self.conn()
            .execute_batch("PRAGMA secure_delete=ON")
            .map_err(sql)?;
        let aid = deletion.id.as_str();
        let mark = erasure_marker(aid);
        let mut planned = Vec::with_capacity(unique.len());
        for (table, rid) in &unique {
            let cols = chained(*table);
            let sql_text = format!(
                "SELECT {}, hash FROM {} WHERE id = ?1",
                cols.join(","),
                table.name()
            );
            let got: Option<(Vec<Cell>, Option<String>)> = self
                .conn()
                .query_row(&sql_text, [rid], |r| {
                    let mut cells = Vec::with_capacity(cols.len());
                    for at in 0..cols.len() {
                        cells.push(Cell::of(r.get_ref(at)?));
                    }
                    Ok((cells, r.get(cols.len())?))
                })
                .optional()
                .map_err(sql)?;
            let Some((mut cells, hash)) = got else {
                return Err(WriteError::Erasure {
                    detail: format!("no {} row {rid}", table.name()),
                });
            };
            let (col, nulled) = marked(*table);
            for (at, name) in cols.iter().enumerate() {
                if *name == col {
                    cells[at] = Cell::Text(mark.clone());
                } else if nulled.contains(name) {
                    cells[at] = Cell::Null;
                }
            }
            let values: Vec<Value<'_>> = cells.iter().map(Cell::value).collect();
            let residual = canonical(table.name(), &values)
                .map(|bytes| sha256_hex(&bytes))
                .map_err(|e| WriteError::Unsure {
                    detail: format!("a row the chain can't encode: {e}"),
                })?;
            planned.push((*table, rid.clone(), hash.unwrap_or_default(), residual));
        }
        let digest = erasure_digest(
            planned
                .iter()
                .map(|(t, id, h, r)| (t.name(), id.as_str(), h.as_str(), r.as_str())),
        );
        let mut rec = deletion.clone();
        let mut detail = rec
            .detail
            .clone()
            .filter(Py::truthy)
            .unwrap_or(Py::Dict(Vec::new()));
        if !detail.is_dict() {
            return Err(WriteError::Refused {
                detail: "a deletion act's detail is a dict".into(),
            });
        }
        detail.set(
            "erasure",
            Py::Dict(vec![
                ("rows".into(), Py::int(planned.len())),
                ("digest".into(), Py::str(digest.clone())),
            ]),
        );
        rec.detail = Some(detail);
        let act = self.append_act(&rec)?;
        let rows = self.write_erasure_rows(aid, &mark, &planned)?;
        self.optimize_search()?;
        self.verify_erased(aid, &mark, &planned)?;
        Ok(Erased {
            act,
            rows,
            digest,
            planned,
        })
    }

    /// `erasure._verify_erased`, inside the transaction: every planned row now holds the marker
    /// and its residual under its own hash, and the act's count and digest cover exactly the
    /// erasure rows. Anything else rolls the deletion back.
    fn verify_erased(
        &self,
        aid: &str,
        mark: &str,
        planned: &[(Table, String, String, String)],
    ) -> Result<(), WriteError> {
        for (table, rid, hash, residual) in planned {
            let cols = chained(*table);
            let sql_text = format!(
                "SELECT {}, hash FROM {} WHERE id = ?1",
                cols.join(","),
                table.name()
            );
            let (cells, now_hash): (Vec<Cell>, Option<String>) = self
                .conn()
                .query_row(&sql_text, [rid], |r| {
                    let mut cells = Vec::with_capacity(cols.len());
                    for at in 0..cols.len() {
                        cells.push(Cell::of(r.get_ref(at)?));
                    }
                    Ok((cells, r.get(cols.len())?))
                })
                .map_err(sql)?;
            let (col, nulled) = marked(*table);
            let holds = cols.iter().zip(&cells).all(|(name, cell)| {
                if *name == col {
                    matches!(cell, Cell::Text(text) if text == mark)
                } else {
                    !nulled.contains(name) || *cell == Cell::Null
                }
            });
            let values: Vec<Value<'_>> = cells.iter().map(Cell::value).collect();
            let stands = canonical(table.name(), &values)
                .map(|bytes| sha256_hex(&bytes))
                .map_err(|e| WriteError::Unsure {
                    detail: format!("a row the chain can't encode: {e}"),
                })?;
            if now_hash.unwrap_or_default() != *hash || !holds || stands != *residual {
                return Err(WriteError::Erasure {
                    detail: format!(
                        "erasure of {} {rid} did not verify; nothing was deleted",
                        table.name()
                    ),
                });
            }
        }
        let unverified = || WriteError::Erasure {
            detail: "the deletion's erasure rows did not verify; nothing was deleted".into(),
        };
        let mut held: Vec<(String, String, String, String)> = self
            .conn()
            .prepare_cached(
                "SELECT tbl, row_id, row_hash, residual FROM erasure WHERE deletion = ?1",
            )
            .map_err(sql)?
            .query_map([aid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .map_err(sql)?
            .collect::<rusqlite::Result<_>>()
            .map_err(sql)?;
        let mut wanted: Vec<(String, String, String, String)> = planned
            .iter()
            .map(|(t, i, h, r)| (t.name().to_owned(), i.clone(), h.clone(), r.clone()))
            .collect();
        held.sort();
        wanted.sort();
        let detail: String = self
            .conn()
            .query_row("SELECT detail FROM operational WHERE id = ?1", [aid], |r| {
                r.get(0)
            })
            .map_err(sql)?;
        let attested = pyjson::loads(&detail).and_then(|d| d.get("erasure").cloned());
        let digest = erasure_digest(
            held.iter()
                .map(|(t, i, h, r)| (t.as_str(), i.as_str(), h.as_str(), r.as_str())),
        );
        let covers = attested.is_some_and(|e| {
            e.get("rows") == Some(&Py::int(held.len()))
                && e.get("digest").and_then(Py::as_str) == Some(digest.as_str())
        });
        if held != wanted || !covers {
            return Err(unverified());
        }
        Ok(())
    }

    /// The search indexes keep a rewritten row's old words until their segments merge: each is
    /// merged whole, in the erasure's transaction, so what was erased is in none of them. Its cost
    /// grows with the Brain; only the owner's permanent deletion pays it.
    fn optimize_search(&mut self) -> Result<(), WriteError> {
        for (name, optimize) in [
            (
                "entry_fts",
                "INSERT INTO entry_fts(entry_fts) VALUES('optimize')",
            ),
            (
                "entry_fts_trigram",
                "INSERT INTO entry_fts_trigram(entry_fts_trigram) VALUES('optimize')",
            ),
        ] {
            let held: bool = self
                .conn()
                .query_row(
                    "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' \
                     AND name = ?1)",
                    [name],
                    |row| row.get(0),
                )
                .map_err(sql)?;
            if held {
                self.conn().execute_batch(optimize).map_err(sql)?;
            }
        }
        Ok(())
    }

    /// `erasure.write_rows`.
    fn write_erasure_rows(
        &mut self,
        aid: &str,
        mark: &str,
        planned: &[(Table, String, String, String)],
    ) -> Result<usize, WriteError> {
        let conn = self.conn();
        {
            let mut st = conn
                .prepare_cached(
                    "INSERT INTO erasure (deletion, tbl, row_id, row_hash, residual) \
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )
                .map_err(sql)?;
            for (t, rid, h, res) in planned {
                st.execute(params![aid, t.name(), rid, h, res])
                    .map_err(sql)?;
            }
        }
        let mut n = 0;
        for table in [Table::Entry, Table::Operational, Table::Delivery] {
            let ids: Vec<&str> = planned
                .iter()
                .filter(|p| p.0 == table)
                .map(|p| p.1.as_str())
                .collect();
            let update = match table {
                Table::Entry => {
                    "UPDATE entry SET body = ?1 WHERE id IN (SELECT value FROM json_each(?2))"
                }
                Table::Operational => {
                    "UPDATE operational SET detail = ?1, because = NULL \
                     WHERE id IN (SELECT value FROM json_each(?2))"
                }
                Table::Delivery => {
                    "UPDATE delivery SET material = ?1 WHERE id IN (SELECT value FROM json_each(?2))"
                }
            };
            for chunk in ids.chunks(500) {
                let list = serde_json::to_string(chunk).expect("ids are JSON");
                n += conn.execute(update, params![mark, list]).map_err(sql)?;
            }
        }
        if n != planned.len() {
            return Err(WriteError::Erasure {
                detail: format!("erasure updated {n} rows, {} planned", planned.len()),
            });
        }
        if self.state.refs {
            for (table, kinds) in [
                (Table::Entry, "kind IN ('part', 'body')"),
                (Table::Operational, "kind LIKE 'detail:%'"),
                (Table::Delivery, "kind = 'material'"),
            ] {
                let gone: Vec<&str> = planned
                    .iter()
                    .filter(|p| p.0 == table)
                    .map(|p| p.1.as_str())
                    .collect();
                for chunk in gone.chunks(500) {
                    let list = serde_json::to_string(chunk).expect("ids are JSON");
                    conn.execute(
                        &format!(
                            "DELETE FROM ref_index WHERE {kinds} AND src IN \
                             (SELECT value FROM json_each(?1))"
                        ),
                        [list],
                    )
                    .map_err(sql)?;
                }
            }
        }
        Ok(n)
    }
}

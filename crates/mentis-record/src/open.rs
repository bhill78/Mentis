//! Opening a Brain, the class pools, and the one place a connection is opened.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use rusqlite::{Connection, OpenFlags};

use crate::lock::{NotTaken, OpenLock};
use crate::scope::{Clock, Reaper, Scope};
use crate::{
    BrainOpener, CORPUS_DB, OPEN_FLAGS, OPEN_LOCK, OPEN_PRAGMAS, OpenRefused, RESTORING, ReadClass,
    ReadScope, RecordError, RecordReader, SchemaState, SchemaStatus,
};

/// The `schema_migration` rows this build reads: id and checksum, in order.
/// `tests/ledger_names.rs` holds this to Python's `migrations` list, so a Python migration can't
/// pass unnoticed.
pub const LEDGER: &[(&str, &str)] = &[
    (
        "0001-adopt",
        "d33bb0262da6f313f2f8b859a1ccc3f610773f9e75cdd91b2948e214cf3c39bb",
    ),
    // Attested erasure and the reference index (`erasure-design.md`), additive, min_reader 2.
    (
        "0002-erasure",
        "b63e365b2978a121f7d26a1dc4040860f3ba56a01a06948d001df0721beddeae",
    ),
    // An index on `operational(act, seq)`, additive, min_reader 2: no row or rule changes.
    (
        "0003-operational-act-index",
        "2099ed22f94cfa79ffedd53dd7f1f91fd6d6105df1097a33f398fd38e0e8e133",
    ),
    // FTS5 over entry JSON values, maintained by triggers in the appending/erasure transaction.
    // Additive, min_reader 2: older readers ignore it and their appends still fire its triggers.
    (
        "0004-entry-fts",
        "ebd80e808d5e028026162bc489e5c20d9bebaed864d5a4269ba5e67219e9ca85",
    ),
    // Remove 0004's redundant relation-only index, which made Windows SQLite choose an
    // unscoped reply-tree plan. The FTS tables and their maintenance triggers stay intact.
    (
        "0005-entry-fts-plan",
        "32c4820270f176da24597309714e4eca8de6998a499c15cf8a21d533063c8b70",
    ),
    // 0004's insert trigger addressed index rows by an unindexed column, so each link appended
    // read the whole index; it now addresses them by rowid. Both indexes are optimized once, so
    // no erased words wait in them, and a partial index on definition rows keeps a vocabulary lookup off the entries of
    // the same name. No record row changes.
    (
        "0006-entry-fts-upkeep",
        "de77713520b8dc7b82ef7544d67af0e3642ac0940da5fbed4c9da98b26a3f072",
    ),
    // `recall`'s ranking statistics: the words and lengths of what states something, kept by
    // triggers in every writer's transaction. Additive, min_reader 2: a Brain without it is read
    // as before and `recall` doesn't rank there.
    (
        "0007-recall-index",
        "2e2ef3de02ac6fc29c9187fb2d4b3b30915b58e2e8d05639c2feaf36c267d6d6",
    ),
    // `find` on one and two characters: the distinct 1- and 2-grams of each searchable entry, kept by
    // triggers in every writer's transaction and deleted with an erased entry. Additive, min_reader 2.
    (
        "0008-find-grams",
        "9e734b2a608481e55d1e1306b5d4b6a71904ad738f32bb8d822a2b85505aa7ca",
    ),
    // 0008 cut a long text by copying what was left of it at every step, so a write cost the square
    // of its size; the same grams, cut by halves. Additive, min_reader 2.
    (
        "0009-find-grams-split",
        "597ff086f4417c1297839d3c1a5ed8f9a48052cd2f87804cc8f9fd4edabea253",
    ),
    // An index on `delivery(conversation)`, additive, min_reader 2: a Conversation's deliveries (what
    // its permanent deletion erases) are a SEARCH, not a whole-table scan. No row or rule changes.
    (
        "0010-delivery-conversation-index",
        "9a17f45d756c75162e280531752a7b83f664fbe33815078f4f101717e273903f",
    ),
];

/// The schema version this build reads to: the last of [`LEDGER`]. A Brain at a later version is
/// opened when every ledger row's `min_reader` is at most this.
pub const READER_VERSION: i64 = LEDGER.len() as i64;
/// How much of [`LEDGER`] a Brain must hold to be read: through `0002-erasure`, whose rules every
/// reader and the writer depend on. A later additive step (an index) may be absent -- a Brain not yet
/// migrated, or rolled back to a release before it -- and is read the same.
pub const LEDGER_LEAST: usize = 2;

/// Each class's cap on open scopes: the one table of them. Foreground and Agent each take what
/// `spine/store.py`'s readers keep idle (`_IDLE_READERS`). Only Foreground is exercised in R1.
pub const READER_CAPS: [(ReadClass, usize); 5] = [
    (ReadClass::Foreground, 8),
    (ReadClass::Agent, 8),
    (ReadClass::Background, 2),
    (ReadClass::Connector, 2),
    (ReadClass::Maintenance, 2),
];

/// VM steps between looks at the clock (`contracts/record.md`).
const PROGRESS_EVERY: i32 = 1000;

/// Every connection in this crate is opened here, and nowhere else.
fn open_connection(db: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(db, OPEN_FLAGS)?;
    #[cfg(feature = "sql-trace")]
    let conn = crate::trace::switched_on(conn)?;
    conn.execute_batch(OPEN_PRAGMAS)?;
    Ok(conn)
}

/// A look at a Brain that may be in any state, for `mentis brain status|verify|inspect`.
pub(crate) fn looking(db: &Path) -> rusqlite::Result<Connection> {
    open_connection(db)
}

/// An existing Brain opened outside a serving process, while its cross-language OPEN lock is held
/// exclusive.  Migration and restore use this door; the flags cannot create a missing database.
const MAINTENANCE_FLAGS: OpenFlags = OpenFlags::SQLITE_OPEN_READ_WRITE
    .union(OpenFlags::SQLITE_OPEN_NO_MUTEX)
    .union(OpenFlags::SQLITE_OPEN_EXRESCODE);

/// The one variation used to create a new Brain.  Creation is explicit at the API and still holds
/// the exclusive OPEN lock for the connection's whole life.
const CREATE_FLAGS: OpenFlags = MAINTENANCE_FLAGS.union(OpenFlags::SQLITE_OPEN_CREATE);

/// Finished backup copies are not live Brains.  They have their own explicit read and maintenance
/// doors so verification cannot accidentally create one and finalisation cannot open another file.
const BACKUP_READ_FLAGS: OpenFlags = OpenFlags::SQLITE_OPEN_READ_ONLY
    .union(OpenFlags::SQLITE_OPEN_NO_MUTEX)
    .union(OpenFlags::SQLITE_OPEN_EXRESCODE);
const BACKUP_WRITE_FLAGS: OpenFlags = OpenFlags::SQLITE_OPEN_READ_WRITE
    .union(OpenFlags::SQLITE_OPEN_NO_MUTEX)
    .union(OpenFlags::SQLITE_OPEN_EXRESCODE);

/// The exclusive, cross-language maintenance hold.  A connection borrowed from it cannot outlive
/// the hold, making the lock lifetime part of the type rather than a convention at each caller.
pub(crate) struct Maintenance {
    root: PathBuf,
    _lock: OpenLock,
}

/// Recovery tooling's read of the live Brain.  It deliberately bypasses the deletion-ledger gate
/// (so a damaged Brain can still be backed up) but uses the reader flags and holds the same shared
/// OPEN lock as every ordinary reader.
pub(crate) struct RecoveryRead {
    db: PathBuf,
    _lock: OpenLock,
}

impl RecoveryRead {
    pub(crate) fn shared(root: &Path) -> Result<Self, NotTaken> {
        Ok(Self {
            db: root.join(CORPUS_DB),
            _lock: OpenLock::shared(root)?,
        })
    }

    pub(crate) fn connection(&self) -> rusqlite::Result<RecoveryConnection<'_>> {
        Ok(RecoveryConnection {
            conn: open_connection(&self.db)?,
            _hold: self,
        })
    }
}

pub(crate) struct RecoveryConnection<'a> {
    conn: Connection,
    _hold: &'a RecoveryRead,
}

impl RecoveryConnection<'_> {
    pub(crate) fn connection(&self) -> &Connection {
        &self.conn
    }
}

impl Maintenance {
    pub(crate) fn exclusive(root: &Path) -> Result<Self, NotTaken> {
        Ok(Self {
            root: root.to_path_buf(),
            _lock: OpenLock::exclusive(root)?,
        })
    }

    pub(crate) fn existing(&self) -> rusqlite::Result<MaintenanceConnection<'_>> {
        let conn = Connection::open_with_flags(self.root.join(CORPUS_DB), MAINTENANCE_FLAGS)?;
        maintenance_pragmas(&conn)?;
        Ok(MaintenanceConnection { conn, _hold: self })
    }

    pub(crate) fn create(&self) -> rusqlite::Result<MaintenanceConnection<'_>> {
        let conn = Connection::open_with_flags(self.root.join(CORPUS_DB), CREATE_FLAGS)?;
        maintenance_pragmas(&conn)?;
        Ok(MaintenanceConnection { conn, _hold: self })
    }
}

fn maintenance_pragmas(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON; \
         PRAGMA recursive_triggers=ON; PRAGMA synchronous=FULL;",
    )
}

pub(crate) struct MaintenanceConnection<'a> {
    conn: Connection,
    _hold: &'a Maintenance,
}

impl MaintenanceConnection<'_> {
    /// New and restored Brains are put in the writer's WAL mode before the immediate transaction.
    pub(crate) fn begin_immediate_wal(&self) -> rusqlite::Result<()> {
        self.conn
            .execute_batch("PRAGMA journal_mode=WAL; BEGIN IMMEDIATE;")
    }

    pub(crate) fn connection(&self) -> &Connection {
        &self.conn
    }

    pub(crate) fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

/// Open a finished backup copy read-only.  It has no OPEN lock because it is immutable recovery
/// material, not the live Brain, and the flags cannot create or write it.
pub(crate) fn backup_read(path: &Path) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(path, BACKUP_READ_FLAGS)
}

/// Open the just-created backup copy for final metadata reads and switching it back to a single
/// DELETE-journal file.  The stepped writer backup created it; these flags cannot create another.
pub(crate) fn backup_finalize(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(path, BACKUP_WRITE_FLAGS)?;
    conn.pragma_update(None, "journal_mode", "DELETE")?;
    Ok(conn)
}

/// A connection, with the clock its progress handler watches.
pub(crate) struct Pooled {
    pub(crate) conn: Connection,
    pub(crate) clock: Arc<Clock>,
}

#[derive(Default)]
struct PoolState {
    in_use: usize,
    idle: Vec<Pooled>,
    peak: usize,
}

thread_local! {
    /// Until when a scope asked on this thread may wait for a place in its class's pool
    /// ([`waiting_for_places_until`]); `None`: it is refused at once at the cap.
    static PLACE_DEADLINE: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    /// Places this thread holds now, in any pool. Within a deadline, a thread that holds one is
    /// given another past the cap rather than made to wait: eight holders each waiting for a second
    /// place would wait for each other until the deadline (measured: every board read took 8 s).
    /// So the cap counts the requests reading at once; a request's own nested scopes ride on its
    /// place.
    static HELD: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
}

/// `f`, with every scope it asks on this thread allowed to wait until `deadline` for a place in its
/// class's pool when the class is at its cap, instead of being refused at once (perf-reads,
/// 2026-12-07). Nested, never past the deadline it runs within. The wait is for the asking class's
/// own places only: no class ever waits behind another.
///
/// Why: a request reads in several short scopes, so with more requests in hand than a class has
/// places, some found the pool full for a moment and were refused at once (TEST's live check, 12
/// readers: 4,472 of 5,660 work drawers and 401 of 666 Operations boards answered 503 within
/// 0.2 s), although a place came free a few milliseconds later.
pub fn waiting_for_places_until<T>(deadline: Instant, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<Instant>);
    impl Drop for Restore {
        fn drop(&mut self) {
            PLACE_DEADLINE.with(|cell| cell.set(self.0));
        }
    }
    let _restore = Restore(PLACE_DEADLINE.with(|cell| {
        let outer = cell.get();
        cell.replace(Some(outer.map_or(deadline, |outer| outer.min(deadline))))
    }));
    f()
}

/// One class's counts ([`crate::PoolStats`]), apart from its pool's lock where they can be.
#[derive(Default)]
pub(crate) struct Counted {
    /// Scopes that waited for a place, and the longest wait, microseconds.
    waited: AtomicU64,
    wait_micros_max: AtomicU64,
    /// Nested scopes given past the cap to a thread already holding a place.
    nested: AtomicU64,
    taken: AtomicU64,
    refused: AtomicU64,
    expired: AtomicU64,
    snapshot_wait_micros_max: AtomicU64,
}

/// What a reader and its scopes share. The lock goes when the last of them does, so no connection
/// outlives the hold on `.mentis.lock`.
pub(crate) struct Shared {
    db: PathBuf,
    epoch: Instant,
    pools: [Mutex<PoolState>; READER_CAPS.len()],
    /// Signalled when a place in that class's pool comes free.
    freed: [std::sync::Condvar; READER_CAPS.len()],
    counted: [Counted; READER_CAPS.len()],
    opened: AtomicUsize,
    _lock: OpenLock,
}

fn index_of(class: ReadClass) -> usize {
    READER_CAPS
        .iter()
        .position(|(c, _)| *c == class)
        .expect("every class is in the table")
}

fn name_of(class: ReadClass) -> &'static str {
    match class {
        ReadClass::Foreground => "foreground",
        ReadClass::Agent => "agent",
        ReadClass::Background => "background",
        ReadClass::Connector => "connector",
        ReadClass::Maintenance => "maintenance",
    }
}

impl Shared {
    fn pool(&self, class: ReadClass) -> MutexGuard<'_, PoolState> {
        self.pools[index_of(class)]
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn connect(&self) -> rusqlite::Result<Pooled> {
        let mut conn = open_connection(&self.db)?;
        let clock = Arc::new(Clock::new(self.epoch));
        let watching = Arc::clone(&clock);
        conn.progress_handler(PROGRESS_EVERY, Some(move || watching.passed()))?;
        self.opened.fetch_add(1, Ordering::Relaxed);
        Ok(Pooled { conn, clock })
    }

    /// A place in `class`'s pool, and a connection to go with it.
    pub(crate) fn take(&self, class: ReadClass) -> Result<Pooled, RecordError> {
        let at = index_of(class);
        let held = {
            let mut pool = self.pool(class);
            let mut began: Option<Instant> = None;
            let nested = HELD.with(std::cell::Cell::get) > 0;
            while pool.in_use >= READER_CAPS[at].1 {
                let deadline = PLACE_DEADLINE.with(std::cell::Cell::get);
                if deadline.is_some() && nested {
                    self.counted[at].nested.fetch_add(1, Ordering::Relaxed);
                    break;
                }
                let left = deadline
                    .map(|deadline| deadline.saturating_duration_since(Instant::now()))
                    .filter(|left| !left.is_zero());
                let Some(left) = left else {
                    self.counted[at].refused.fetch_add(1, Ordering::Relaxed);
                    return Err(RecordError::Busy {
                        class: name_of(class),
                    });
                };
                began.get_or_insert_with(Instant::now);
                pool = self.freed[at]
                    .wait_timeout(pool, left)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            if let Some(began) = began {
                let micros = u64::try_from(began.elapsed().as_micros()).unwrap_or(u64::MAX);
                self.counted[at].waited.fetch_add(1, Ordering::Relaxed);
                self.counted[at].wait_micros_max.fetch_max(micros, Ordering::Relaxed);
            }
            pool.in_use += 1;
            pool.peak = pool.peak.max(pool.in_use);
            pool.idle.pop()
        };
        self.counted[at].taken.fetch_add(1, Ordering::Relaxed);
        HELD.with(|n| n.set(n.get() + 1));
        match held {
            Some(pooled) => Ok(pooled),
            None => self.connect().map_err(|error| {
                self.release(class, None);
                RecordError::Sqlite {
                    detail: error.to_string(),
                }
            }),
        }
    }

    /// A scope of `class` ended past its limit.
    pub(crate) fn expired(&self, class: ReadClass) {
        self.counted[index_of(class)].expired.fetch_add(1, Ordering::Relaxed);
    }

    /// How long a scope of `class` waited for its snapshot.
    pub(crate) fn snapshot_waited(&self, class: ReadClass, waited: std::time::Duration) {
        let micros = u64::try_from(waited.as_micros()).unwrap_or(u64::MAX);
        self.counted[index_of(class)]
            .snapshot_wait_micros_max
            .fetch_max(micros, Ordering::Relaxed);
    }

    fn stats(&self) -> Vec<crate::PoolStats> {
        READER_CAPS
            .iter()
            .enumerate()
            .map(|(at, (class, cap))| {
                let (in_use, peak) = {
                    let pool = self.pool(*class);
                    (pool.in_use, pool.peak)
                };
                let counted = &self.counted[at];
                crate::PoolStats {
                    class: name_of(*class),
                    cap: *cap,
                    taken: counted.taken.load(Ordering::Relaxed),
                    refused: counted.refused.load(Ordering::Relaxed),
                    expired: counted.expired.load(Ordering::Relaxed),
                    peak,
                    in_use,
                    snapshot_wait_micros_max: counted.snapshot_wait_micros_max.load(Ordering::Relaxed),
                    waited: counted.waited.load(Ordering::Relaxed),
                    nested_past_cap: counted.nested.load(Ordering::Relaxed),
                    place_wait_micros_max: counted.wait_micros_max.load(Ordering::Relaxed),
                }
            })
            .collect()
    }

    /// Gives up a place, and the connection with it unless it is in any doubt.
    pub(crate) fn release(&self, class: ReadClass, back: Option<Pooled>) {
        let mut pool = self.pool(class);
        pool.in_use -= 1;
        if let Some(pooled) = back {
            pool.idle.push(pooled);
        }
        drop(pool);
        HELD.with(|n| n.set(n.get() - 1));
        self.freed[index_of(class)].notify_one();
    }
}

/// A Brain opened for reading.
pub struct Reader {
    shared: Arc<Shared>,
    reaper: Arc<Reaper>,
    corpus_id: String,
    /// The Brain's directory, whose deletion ledger is checked again whenever it changes.
    root: PathBuf,
    gate: Mutex<Gate>,
}

/// THE LEDGER GATE (Python's `Store.ledger_gate`, round 5): the ledger and its erase sets as last
/// checked, and what that check said. A scope is only begun after the ledger is seen unchanged
/// since a check that passed, so content a deletion took is never read again once the ledger
/// says it was taken. Stat only, while nothing changes.
#[derive(Default)]
struct Gate {
    seen: Option<crate::deletions::Signature>,
    refused: Option<String>,
    /// When the signature was last taken: at most once per [`LEDGER_WATCH`] while ungated.
    looked: Option<Instant>,
    /// The ledger epoch seen then: a later one is looked at without waiting.
    epoch: u64,
}

/// Python's `store.WATCH_S`: a stat of the ledger costs up to a millisecond on Windows, so an
/// ungated reader takes it at most this often, and sees another process's change within it.
pub const LEDGER_WATCH: std::time::Duration = std::time::Duration::from_millis(25);

impl Reader {
    /// Connections waiting in `class`'s pool. What a test can see of a return to the pool.
    pub fn idle_connections(&self, class: ReadClass) -> usize {
        self.shared.pool(class).idle.len()
    }

    /// Connections opened so far, in every class.
    pub fn connections_opened(&self) -> usize {
        self.shared.opened.load(Ordering::Relaxed)
    }
}

impl RecordReader for Reader {
    fn read_scope(&self, class: ReadClass) -> Result<Box<dyn ReadScope>, RecordError> {
        self.ledger_gate()?;
        let scope = Scope::begin(Arc::clone(&self.shared), &self.reaper, class)?;
        Ok(Box::new(scope))
    }

    fn corpus_id(&self) -> &str {
        &self.corpus_id
    }

    fn pool_stats(&self) -> Option<Vec<crate::PoolStats>> {
        Some(self.shared.stats())
    }
}

impl Reader {
    /// The ledger gate: when the ledger or its erase sets changed since they were last checked,
    /// check them again (on a connection of its own), and refuse every scope while they list a
    /// deletion this Brain does not hold.
    fn ledger_gate(&self) -> Result<(), RecordError> {
        let mut gate = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
        let epoch = crate::deletions::epoch();
        if gate.refused.is_none()
            && gate.epoch == epoch
            && gate.looked.is_some_and(|at| at.elapsed() < LEDGER_WATCH)
        {
            return Ok(());
        }
        gate.epoch = epoch;
        gate.looked = Some(Instant::now());
        let now = crate::deletions::signature(&self.root);
        // Gated, it checks again at every scope, as Python's `Store._watch` does.
        if gate.seen.as_ref() != Some(&now) || gate.refused.is_some() {
            let conn = open_connection(&self.shared.db).map_err(|error| RecordError::Sqlite {
                detail: error.to_string(),
            })?;
            gate.refused = crate::deletions::problems(&conn, &self.root, &self.corpus_id);
            gate.seen = Some(now);
        }
        match &gate.refused {
            Some(detail) => Err(RecordError::DeletionsNotHeld {
                detail: detail.clone(),
            }),
            None => Ok(()),
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.reaper.close();
    }
}

/// The opener: `Brain::open(root)`.
pub struct Brain;

impl BrainOpener for Brain {
    type Reader = Reader;

    fn open(root: &Path) -> Result<Reader, OpenRefused> {
        reader(root, true)
    }
}

/// A reader of a Brain whatever its schema ledger says, for `mentis brain verify`: it walks the
/// chains of a Brain that needs attention, as Python's read-only `Store` does. Nothing serves one.
pub(crate) fn unchecked(root: &Path) -> Result<Reader, OpenRefused> {
    reader(root, false)
}

fn reader(root: &Path, ledger_checked: bool) -> Result<Reader, OpenRefused> {
    let shown = || root.display().to_string();
    let db = root.join(CORPUS_DB);
    if !db.is_file() {
        return Err(OpenRefused::Missing { root: shown() });
    }
    if root.join(RESTORING).exists() {
        return Err(OpenRefused::Restoring { root: shown() });
    }
    let lock = OpenLock::shared(root).map_err(|why| match why {
        NotTaken::Exclusive => OpenRefused::Exclusive { root: shown() },
        NotTaken::Failed(error) => OpenRefused::Unreadable {
            detail: format!("{OPEN_LOCK}: {error}"),
        },
    })?;
    let shared = Arc::new(Shared {
        db,
        epoch: Instant::now(),
        pools: Default::default(),
        freed: Default::default(),
        counted: Default::default(),
        opened: AtomicUsize::new(0),
        _lock: lock,
    });
    let first = shared.connect().map_err(unreadable)?;
    if ledger_checked {
        check_ledger(&first.conn)?;
    }
    let corpus_id: String = first
        .conn
        .query_row("SELECT corpus_id FROM corpus", [], |row| row.get(0))
        .map_err(|error| OpenRefused::UnsupportedSchema {
            detail: format!("it has no corpus identity: {error}"),
        })?;
    // A Brain restored from before a permanent deletion its ledger lists is not served.
    let seen = crate::deletions::signature(root);
    if let Some(detail) = crate::deletions::problems(&first.conn, root, &corpus_id) {
        return Err(OpenRefused::DeletionsNotHeld { detail });
    }
    shared.pool(ReadClass::Foreground).idle.push(first);
    let reaper = Reaper::start();
    #[cfg(feature = "row-h-probe")]
    crate::probe::start(Arc::downgrade(&shared), Arc::clone(&reaper));
    Ok(Reader {
        shared,
        reaper,
        corpus_id,
        root: root.to_path_buf(),
        gate: Mutex::new(Gate {
            seen: Some(seen),
            refused: None,
            looked: None,
            epoch: crate::deletions::epoch(),
        }),
    })
}

fn unreadable(error: rusqlite::Error) -> OpenRefused {
    OpenRefused::Unreadable {
        detail: error.to_string(),
    }
}

/// Whether the ledger holds the search index of `0004-entry-fts` (or `0005`) without the upkeep
/// of `0006-entry-fts-upkeep`, under which permanently deleted words stay in the database file.
/// A release never serves such a Brain writable (owner, 2026-11-30).
pub(crate) fn search_index_unrepaired(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM schema_migration WHERE id IN          ('0004-entry-fts', '0005-entry-fts-plan')) AND NOT EXISTS          (SELECT 1 FROM schema_migration WHERE id = '0006-entry-fts-upkeep')",
        [],
        |row| row.get(0),
    )
}

/// What `root`'s Brain says its schema state is (Python's `migrations.status_of`): the one check
/// the writer, an upgrade, an update and a serving front share. Reads only, under the shared OPEN
/// lock.
pub fn schema_status(root: &Path) -> Result<SchemaStatus, OpenRefused> {
    let shown = || root.display().to_string();
    let db = root.join(CORPUS_DB);
    if !db.is_file() {
        return Err(OpenRefused::Missing { root: shown() });
    }
    if root.join(RESTORING).exists() {
        return Err(OpenRefused::Restoring { root: shown() });
    }
    let _lock = OpenLock::shared(root).map_err(|why| match why {
        NotTaken::Exclusive => OpenRefused::Exclusive { root: shown() },
        NotTaken::Failed(error) => OpenRefused::Unreadable {
            detail: format!("{OPEN_LOCK}: {error}"),
        },
    })?;
    let conn = open_connection(&db).map_err(unreadable)?;
    crate::inspect::inspect(&conn).map_err(unreadable)
}

/// Refuses a Brain that needs attention, in Python's words.
pub(crate) fn refuse_needs_attention(conn: &Connection, root: &Path) -> Result<(), OpenRefused> {
    let status = crate::inspect::inspect(conn).map_err(unreadable)?;
    if status.state == SchemaState::NeedsAttention {
        return Err(OpenRefused::NeedsAttention {
            root: root.display().to_string(),
            problems: status.problems,
        });
    }
    Ok(())
}

pub(crate) fn check_ledger(conn: &Connection) -> Result<(), OpenRefused> {
    let tables: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'schema_migration'",
            [],
            |row| row.get(0),
        )
        .map_err(unreadable)?;
    if tables == 0 {
        return Err(OpenRefused::UnsupportedSchema {
            detail: "it has no schema ledger".to_string(),
        });
    }
    let mut rows = conn
        .prepare("SELECT id, checksum FROM schema_migration ORDER BY seq")
        .map_err(unreadable)?;
    let found: Vec<(String, String)> = rows
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(unreadable)?
        .collect::<Result<_, _>>()
        .map_err(unreadable)?;
    // THE PREFIX THIS BUILD NAMES must match row for row. Two relaxations, each additive only:
    // fewer rows down to LEDGER_LEAST (a Brain not yet migrated to a later additive step, read the
    // same), and more rows than LEDGER names when each says a reader of this version may use it.
    let prefix = found.len() >= LEDGER_LEAST
        && found
            .iter()
            .zip(LEDGER)
            .all(|((id, sum), (want_id, want_sum))| id == want_id && sum == want_sum);
    let known = prefix && found.len() >= LEDGER.len();
    if prefix && found.len() <= LEDGER.len() {
        return Ok(());
    }
    // A LATER MIGRATION THIS BUILD DOESN'T NAME is read as Python's gate reads it
    // (`migrations.status_of`: `version > target and min_reader <= target`): every row past what
    // this build knows must say a reader of this build's version may use the Brain. An index, say,
    // changes no row and no rule; a release that predates it can still open, and be rolled back to.
    // A ledger that can't say its readers (no `min_reader`) is refused, as one that says too high.
    if known {
        let readers: Option<Vec<Option<i64>>> = conn
            .prepare("SELECT min_reader FROM schema_migration ORDER BY seq")
            .ok()
            .and_then(|mut later| {
                later
                    .query_map([], |row| row.get(0))
                    .ok()?
                    .collect::<Result<_, _>>()
                    .ok()
            });
        let this = READER_VERSION;
        if readers.is_some_and(|rs| rs.iter().all(|r| r.is_some_and(|r| r <= this))) {
            return Ok(());
        }
    }
    let ids: Vec<&str> = found.iter().map(|(id, _)| id.as_str()).collect();
    let named: Vec<&str> = LEDGER.iter().map(|(id, _)| *id).collect();
    Err(OpenRefused::UnsupportedSchema {
        detail: format!(
            "its ledger holds {ids:?}, and this build names {named:?} with their checksums"
        ),
    })
}

//! `GET /api/brain/overview` (`mentis/web/brain_overview.py`): what this Brain holds and what it
//! takes to move. Read-only.
//!
//! Logical counts come from the record through [`BrainOverview`] (`ReadOp`), reusing
//! [`crate::lists`] for conversations/states/posts and [`crate::governance::ladder_tally`] for
//! records by Kind and Ladder status. Physical disk sizes and single-flight folder measurement
//! (`STORE_KEPT_S = 600.0`) live in [`assemble`], never leaking OS paths or exception text.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::pyjson::{self, Py, dict};
use mentis_record::{CORPUS_DB, Flow, ReadScope, Value};

use crate::governance::{self, TallyRow};
use crate::lists::{ALL_CONVERSATIONS, conversation_facts, deleted, read_conversations, states_of};
use crate::window::reads::text;
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest};

/// How long a measurement of the Brain folder on disk is kept (`?measure=1` re-walks at once).
pub const STORE_KEPT_S: f64 = 600.0;

const CURRENT: [&str; 4] = ["adopted", "adoption_requested", "recorded", "declined"];
const PAST: [&str; 2] = ["superseded", "deleted"];

/// The only reasons this module ever gives for a failed read. Nothing from OS strerror or paths.
pub const DENIED: &str = "access was denied";
pub const NOT_FOUND: &str = "it was not found";
pub const IN_USE: &str = "it is in use by another program";
pub const IO_ERROR: &str = "the disk reported a read error";
pub const DATABASE: &str = "the database could not be read";
pub const NOT_A_FOLDER: &str = "it is not a folder";
pub const UNREADABLE: &str = "it could not be read";

/// `mentis.sources.registry.REGISTRY` connector ids and labels, matching Python byte-for-byte.
const CONNECTORS: [(&str, &str); 11] = [
    ("filesystem", "Folder on this machine"),
    ("git", "Git repository"),
    ("sqlite", "SQLite database file"),
    ("slack", "Slack"),
    ("jira", "Jira"),
    ("confluence", "Confluence"),
    ("gmail", "Gmail"),
    ("http-api", "HTTP API"),
    ("web", "Web pages"),
    ("rss-atom", "RSS / Atom feeds"),
    ("web-search", "Web search"),
];

/// Connectors whose binding lives on the public web (`fetch.Network`, always bound).
const NETWORK_CONNECTORS: [&str; 3] = ["web", "rss-atom", "web-search"];
/// Connectors whose binding lives in `<brain>.source-bindings.json` / `MENTIS_SOURCE_BINDINGS`.
const LOCAL_BINDING_CONNECTORS: [&str; 3] = ["filesystem", "git", "sqlite"];

/// `mentis.spine.backup._SKIP` (all 8 `brainlock.LOCK_FILES` plus Python caches).
const SKIP_NAMES: [&str; 10] = [
    ".mentis.lock",
    ".mentis.serve.lock",
    ".mentis.serve.json",
    ".mentis.restoring",
    ".mentis.sole.lock",
    ".mentis.owner.lock",
    ".mentis.claim",
    ".mentis.writer.lock",
    ".pytest_cache",
    "__pycache__",
];

/// `mentis.spine.backup.AUX`: carried by `--portable`.
const AUX: [&str; 3] = ["instances", "mentis-corpus.json", "presentation"];

fn known_what(name: &str) -> Option<&'static str> {
    match name {
        "instances" => Some("runtime-notes"),
        "mentis-corpus.json" => Some("identity"),
        "presentation" => Some("presentation"),
        "derived" => Some("derived"),
        "mcp-policy.json" => Some("agent-policy"),
        _ => None,
    }
}

fn backup_skip(name: &str) -> bool {
    SKIP_NAMES.contains(&name) || name.ends_with("-wal") || name.ends_with("-shm")
}

/// Classify an `std::io::Error` into one of `REASONS` without ever revealing paths or strerror.
pub fn why_io(err: &std::io::Error) -> &'static str {
    use std::io::ErrorKind;
    if let Some(code) = err.raw_os_error() {
        #[cfg(windows)]
        match code {
            32 | 33 => return IN_USE,
            5 => return DENIED,
            2 | 3 => return NOT_FOUND,
            _ => {}
        }
        #[cfg(unix)]
        match code {
            // EACCES=13, EPERM=1, ENOENT=2, EBUSY=16, ETXTBSY=26, EIO=5, ENOTDIR=20
            13 | 1 => return DENIED,
            2 => return NOT_FOUND,
            16 | 26 => return IN_USE,
            5 => return IO_ERROR,
            20 => return NOT_A_FOLDER,
            _ => {}
        }
    }
    match err.kind() {
        ErrorKind::PermissionDenied => DENIED,
        ErrorKind::NotFound => NOT_FOUND,
        ErrorKind::NotADirectory => NOT_A_FOLDER,
        _ => UNREADABLE,
    }
}

fn is_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn digest_of(locator: &str) -> Option<&str> {
    let d = locator.strip_prefix("sha256:")?;
    is_digest(d).then_some(d)
}

fn held_path(root: &Path, digest: &str) -> PathBuf {
    root.join("artifacts")
        .join("sha256")
        .join(&digest[..2])
        .join(digest)
}

// -- SQL statements (all indexed, registered with door_query_plans) ------------------------------

const ERASED_MARK: &str = "SELECT COALESCE(MAX(seq), 0) FROM erasure";

const HELD_FILE_TALLY: &str = "WITH held AS (\
    SELECT json_extract(e.body, '$.locator') AS loc,\
     json_extract(e.body, '$.envelope.size') AS size,\
     json_extract(e.body, '$.source') AS source,\
     EXISTS (SELECT 1 FROM entry l WHERE l.link_relation = 'purged'\
             AND l.link_to = e.id) AS purged\
    FROM entry e WHERE e.def_name = 'admission'\
     AND +e.family = 'admission'\
     AND json_extract(e.body, '$.content') = 'held') \
    SELECT CASE WHEN instr(source, ':') > 0\
     THEN substr(source, 1, instr(source, ':') - 1)\
     ELSE COALESCE(source, '') END AS origin,\
     loc, MAX(size), COUNT(*), SUM(purged) \
    FROM held WHERE loc IS NOT NULL GROUP BY origin, loc";

const SOURCE_DECLARATIONS: &str = "SELECT detail FROM operational INDEXED BY idx_operational_act \
    WHERE act = 'source-collection-declared' ORDER BY seq";

// Use the ordinary read PRAGMAs that `Store.database_pages()` uses.  The equivalent
// `pragma_page_count` / `pragma_page_size` table-valued functions are an optional SQLite
// compile-time feature and are absent from some bundled builds.
const PAGE_COUNT: &str = "PRAGMA page_count";
const PAGE_SIZE: &str = "PRAGMA page_size";

pub const STATEMENTS: &[&str] = &[ERASED_MARK, HELD_FILE_TALLY, SOURCE_DECLARATIONS];

// -- Process-local caches (mirroring `_tally_kept`, `_measured`, `_measuring` in Python) ---------

type TallyKey = (u64, u64, i64);

fn tally_cache() -> &'static Mutex<HashMap<PathBuf, (TallyKey, BTreeMap<String, TallyRow>)>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, (TallyKey, BTreeMap<String, TallyRow>)>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Clone, Debug)]
struct FolderItem {
    what: String,
    files: Option<u64>,
    bytes: Option<u64>,
    why_not: Option<&'static str>,
    portable: bool,
}

#[derive(Clone, Debug)]
struct FolderMeasurement {
    at: f64,
    at_name: HashMap<String, u64>,
    stray: u64,
    stray_bytes: u64,
    store_why_not: Option<&'static str>,
    items: Vec<FolderItem>,
    listing_why_not: Option<&'static str>,
}

struct InFlight {
    done: Mutex<Option<FolderMeasurement>>,
    ready: Condvar,
}

#[derive(Default)]
struct FolderCache {
    measured: HashMap<PathBuf, Arc<FolderMeasurement>>,
    measuring: HashMap<PathBuf, Arc<InFlight>>,
}

fn folder_cache() -> &'static Mutex<FolderCache> {
    static CACHE: OnceLock<Mutex<FolderCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(FolderCache::default()))
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

// -- Record read (`BrainOverview` ReadOp) --------------------------------------------------------

#[derive(Clone, Debug)]
pub struct BrainOverviewArgs {
    pub brain_root: PathBuf,
}

#[derive(Clone, Debug)]
pub struct DeclaredSource {
    pub collection: String,
    pub name: Option<String>,
    pub connector: String,
}

#[derive(Clone, Debug)]
pub struct HeldRow {
    pub origin: String,
    pub locator: String,
    pub size: Option<i64>,
    pub refs: i64,
    pub purged: i64,
}

#[derive(Clone, Debug)]
pub struct RecordSnapshot {
    pub conversations_total: usize,
    pub conversations_archived: usize,
    pub conversations_trash: usize,
    pub posts: i64,
    pub tally: BTreeMap<String, TallyRow>,
    pub declarations: Vec<DeclaredSource>,
    pub held_rows: Vec<HeldRow>,
    pub db_pages: Result<(i64, i64), &'static str>,
}

impl serde::Serialize for RecordSnapshot {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str("brain-overview-snapshot")
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct BrainOverview;

impl ReadOp for BrainOverview {
    type Args = BrainOverviewArgs;
    type Row = RecordSnapshot;
    const NAME: &'static str = "brain-overview";
    const BUDGET: Budget = Budget { statements: 64 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        req: &ReadRequest<BrainOverviewArgs>,
    ) -> Result<ReadAnswer<RecordSnapshot>, OpError> {
        // 1. Conversations & posts (reusing `lists`).
        let gone = deleted(scope)?;
        let mut roots = read_conversations(scope, ALL_CONVERSATIONS, &[])?;
        roots.retain(|(id, _)| !gone.contains(id));
        let ids: Vec<String> = roots.iter().map(|(id, _)| id.clone()).collect();
        let states = states_of(scope, &ids)?;
        let list = mentis_rules::id_list(ids.iter().map(String::as_str));
        let facts = if ids.is_empty() {
            HashMap::new()
        } else {
            conversation_facts(scope, &list)?
        };
        let mut archived = 0usize;
        let mut trash = 0usize;
        let mut posts = 0i64;
        for id in &ids {
            if let Some(st) = states.get(id) {
                match st.state {
                    "archived" => archived += 1,
                    "trashed" => trash += 1,
                    _ => {}
                }
            }
            if let Some(f) = facts.get(id) {
                posts += f.posts;
            }
        }

        // 2. Ladder tally (cached until record position or erasure mark advances).
        let pos = scope.position();
        let mut erased_mark = 0i64;
        scope.query(ERASED_MARK, &[], &mut |row| {
            if let Value::Integer(v) = row.value(0)? {
                erased_mark = v;
            }
            Ok(Flow::Stop)
        })?;
        let key: TallyKey = (pos.entry, pos.operational, erased_mark);
        let cached = tally_cache().lock().ok().and_then(|c| {
            c.get(&req.args.brain_root)
                .filter(|(k, _)| *k == key)
                .map(|(_, v)| v.clone())
        });
        let tally = match cached {
            Some(t) => t,
            None => {
                let got = governance::ladder_tally(scope)?;
                if let Ok(mut c) = tally_cache().lock() {
                    c.insert(req.args.brain_root.clone(), (key, got.clone()));
                }
                got
            }
        };

        // 3. Declared sources.
        let mut declarations = Vec::new();
        scope.query(SOURCE_DECLARATIONS, &[], &mut |row| {
            let Some(raw) = text(row, 0)? else {
                return Ok(Flow::Continue);
            };
            let Some(det) = pyjson::loads(&raw) else {
                return Ok(Flow::Continue);
            };
            let col = det
                .get("collection")
                .and_then(Py::as_str)
                .filter(|s| !s.is_empty());
            let conn = det
                .get("connector")
                .and_then(Py::as_str)
                .filter(|s| !s.is_empty());
            if let (Some(collection), Some(connector)) = (col, conn) {
                let name = det
                    .get("name")
                    .and_then(Py::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                declarations.push(DeclaredSource {
                    collection: collection.to_owned(),
                    name,
                    connector: connector.to_owned(),
                });
            }
            Ok(Flow::Continue)
        })?;

        // 4. Held file tally (one grouped SQL statement).
        let mut held_rows = Vec::new();
        scope.query(HELD_FILE_TALLY, &[], &mut |row| {
            let origin = text(row, 0)?.unwrap_or_default();
            let locator = text(row, 1)?.unwrap_or_default();
            let size = match row.value(2)? {
                Value::Integer(n) => Some(n),
                Value::Real(f) => Some(f as i64),
                _ => None,
            };
            let refs = match row.value(3)? {
                Value::Integer(n) => n,
                _ => 0,
            };
            let purged = match row.value(4)? {
                Value::Integer(n) => n,
                _ => 0,
            };
            held_rows.push(HeldRow {
                origin,
                locator,
                size,
                refs,
                purged,
            });
            Ok(Flow::Continue)
        })?;

        // 5. Database pages (`PRAGMA page_count` / `page_size`).
        let mut pages = None;
        let mut page_size = None;
        let pages_res = (|| -> Result<(i64, i64), &'static str> {
            scope
                .query(PAGE_COUNT, &[], &mut |row| {
                    if let Value::Integer(v) = row.value(0)? {
                        pages = Some(v);
                    }
                    Ok(Flow::Stop)
                })
                .map_err(|_| DATABASE)?;
            scope
                .query(PAGE_SIZE, &[], &mut |row| {
                    if let Value::Integer(v) = row.value(0)? {
                        page_size = Some(v);
                    }
                    Ok(Flow::Stop)
                })
                .map_err(|_| DATABASE)?;
            match (pages, page_size) {
                (Some(p), Some(s)) => Ok((p, s)),
                _ => Err(DATABASE),
            }
        })();

        Ok(ReadAnswer {
            rows: vec![RecordSnapshot {
                conversations_total: ids.len(),
                conversations_archived: archived,
                conversations_trash: trash,
                posts,
                tally,
                declarations,
                held_rows,
                db_pages: pages_res,
            }],
            as_of: pos,
            more: None,
            not_searched: Vec::new(),
        })
    }
}

// -- Physical measurement + assembly -------------------------------------------------------------

fn tree_measure(path: &Path) -> (u64, u64, Option<&'static str>) {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => return (0, 0, Some(why_io(&e))),
    };
    if meta.is_file() {
        return (1, meta.len(), None);
    }
    let mut files = 0u64;
    let mut size = 0u64;
    let mut why: Option<&'static str> = None;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let rd = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) => {
                why = why.or(Some(why_io(&e)));
                continue;
            }
        };
        for entry in rd {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    why = why.or(Some(why_io(&e)));
                    continue;
                }
            };
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if backup_skip(&name_str) {
                continue;
            }
            let p = entry.path();
            match std::fs::symlink_metadata(&p) {
                Ok(m) => {
                    if m.file_type().is_symlink() {
                        continue;
                    }
                    if m.is_dir() {
                        stack.push(p);
                    } else if m.is_file() {
                        size += m.len();
                        files += 1;
                    }
                }
                Err(e) => {
                    why = why.or(Some(why_io(&e)));
                }
            }
        }
    }
    (files, size, why)
}

fn walk_store(root: &Path) -> (HashMap<String, u64>, u64, u64, Option<&'static str>) {
    let top = root.join("artifacts");
    let mut at_name: HashMap<String, u64> = HashMap::new();
    let mut other = 0u64;
    let mut other_bytes = 0u64;
    let mut why: Option<&'static str> = None;
    let mut stack: Vec<PathBuf> = Vec::new();
    match std::fs::metadata(&top) {
        Ok(m) => {
            if m.is_dir() {
                stack.push(top);
            } else {
                why = Some(NOT_A_FOLDER);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => why = Some(why_io(&e)),
    }
    while let Some(here) = stack.pop() {
        let rd = match std::fs::read_dir(&here) {
            Ok(rd) => rd,
            Err(e) => {
                why = why.or(Some(why_io(&e)));
                continue;
            }
        };
        for entry in rd {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    why = why.or(Some(why_io(&e)));
                    continue;
                }
            };
            let p = entry.path();
            let meta = match std::fs::symlink_metadata(&p) {
                Ok(m) => m,
                Err(e) => {
                    why = why.or(Some(why_io(&e)));
                    continue;
                }
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(p);
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            let size = meta.len();
            let fname = entry.file_name();
            let fname_str = fname.to_string_lossy();
            let expected = if is_digest(&fname_str) {
                Some(held_path(root, &fname_str))
            } else {
                None
            };
            let at_expected = expected.as_ref().is_some_and(|exp| {
                #[cfg(windows)]
                {
                    p.to_string_lossy()
                        .eq_ignore_ascii_case(&exp.to_string_lossy())
                }
                #[cfg(not(windows))]
                {
                    p == *exp
                }
            });
            if at_expected {
                at_name.insert(fname_str.into_owned(), size);
            } else {
                other += 1;
                other_bytes += size;
            }
        }
    }
    (at_name, other, other_bytes, why)
}

fn walk_folder(root: &Path) -> FolderMeasurement {
    let (at_name, stray, stray_bytes, store_why_not) = walk_store(root);
    let mut items: Vec<FolderItem> = Vec::new();
    let mut rest_files = 0u64;
    let mut rest_bytes = 0u64;
    let mut rest_why: Option<&'static str> = None;
    let mut seen_rest = false;

    let mut listing_why_not: Option<&'static str> = None;
    let mut top: Vec<String> = Vec::new();
    match std::fs::read_dir(root) {
        Ok(rd) => {
            for entry in rd {
                match entry {
                    Ok(e) => top.push(e.file_name().to_string_lossy().into_owned()),
                    Err(e) => listing_why_not = listing_why_not.or(Some(why_io(&e))),
                }
            }
            top.sort();
        }
        Err(e) => listing_why_not = Some(why_io(&e)),
    }

    let db_wal = format!("{CORPUS_DB}-wal");
    let db_shm = format!("{CORPUS_DB}-shm");
    let db_journal = format!("{CORPUS_DB}-journal");

    for name in top {
        if name == CORPUS_DB
            || name == "artifacts"
            || name == db_wal
            || name == db_shm
            || name == db_journal
            || backup_skip(&name)
        {
            continue;
        }
        let (n, size, why) = tree_measure(&root.join(&name));
        if let Some(what) = known_what(&name) {
            items.push(FolderItem {
                what: what.to_owned(),
                files: if why.is_some() { None } else { Some(n) },
                bytes: if why.is_some() { None } else { Some(size) },
                why_not: why,
                portable: AUX.contains(&name.as_str()),
            });
        } else {
            seen_rest = true;
            rest_files += n;
            rest_bytes += size;
            rest_why = rest_why.or(why);
        }
    }
    if seen_rest {
        items.push(FolderItem {
            what: "other".to_owned(),
            files: if rest_why.is_some() {
                None
            } else {
                Some(rest_files)
            },
            bytes: if rest_why.is_some() {
                None
            } else {
                Some(rest_bytes)
            },
            why_not: rest_why,
            portable: false,
        });
    }

    FolderMeasurement {
        at: now_secs(),
        at_name,
        stray,
        stray_bytes,
        store_why_not,
        items,
        listing_why_not,
    }
}

/// Kept measurement or single-flight walk per Brain root.
fn measure_folder(root: &Path, measure: bool) -> Arc<FolderMeasurement> {
    let key = root.to_path_buf();
    let (mine, flight) = {
        let mut cache = folder_cache().lock().unwrap_or_else(|p| p.into_inner());
        if !measure
            && let Some(kept) = cache.measured.get(&key)
            && now_secs() - kept.at < STORE_KEPT_S
        {
            return kept.clone();
        }
        if let Some(running) = cache.measuring.get(&key) {
            (false, running.clone())
        } else {
            let f = Arc::new(InFlight {
                done: Mutex::new(None),
                ready: Condvar::new(),
            });
            cache.measuring.insert(key.clone(), f.clone());
            (true, f)
        }
    };
    if !mine {
        let mut guard = flight.done.lock().unwrap_or_else(|p| p.into_inner());
        while guard.is_none() {
            guard = flight.ready.wait(guard).unwrap_or_else(|p| p.into_inner());
        }
        return Arc::new(guard.clone().unwrap());
    }
    let got = walk_folder(root);
    let arc = Arc::new(got.clone());
    {
        let mut cache = folder_cache().lock().unwrap_or_else(|p| p.into_inner());
        cache.measured.insert(key.clone(), arc.clone());
        cache.measuring.remove(&key);
    }
    {
        let mut done = flight.done.lock().unwrap_or_else(|p| p.into_inner());
        *done = Some(got);
        flight.ready.notify_all();
    }
    arc
}

fn read_manifest_name_role(root: &Path) -> (Py, Py) {
    let marker = root.join("mentis-corpus.json");
    let Ok(text) = std::fs::read_to_string(&marker) else {
        return (Py::None, Py::None);
    };
    let Some(doc) = pyjson::loads(&text) else {
        return (Py::None, Py::None);
    };
    if !doc.is_dict() {
        return (Py::None, Py::None);
    }
    if let Some(Py::Int(digits)) = doc.get("corpus_version")
        && !digits.starts_with('-')
        && digits != "0"
        && digits != "1"
    {
        return (Py::None, Py::None);
    }
    let or_none = |name: &str| match doc.get(name) {
        Some(v) if v.truthy() => v.clone(),
        _ => Py::None,
    };
    (or_none("name"), or_none("role"))
}

fn bindings_path(root: &Path) -> PathBuf {
    if let Some(env) = std::env::var_os("MENTIS_SOURCE_BINDINGS").filter(|v| !v.is_empty()) {
        return PathBuf::from(env);
    }
    let mut s = root.as_os_str().to_os_string();
    // Strip trailing path separator as Python's `_brain_root(corpus).rstrip("\\/") + SUFFIX` does.
    let trimmed = s.to_string_lossy();
    let trimmed = trimmed.trim_end_matches(['\\', '/']);
    s = std::ffi::OsString::from(trimmed);
    s.push(".source-bindings.json");
    PathBuf::from(s)
}

fn read_local_bindings(root: &Path) -> Result<Py, &'static str> {
    let path = bindings_path(root);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let doc = pyjson::loads(&text).ok_or(UNREADABLE)?;
            if !doc.is_dict() {
                return Err(UNREADABLE);
            }
            Ok(doc)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Py::Dict(Vec::new())),
        Err(e) => Err(why_io(&e)),
    }
}

fn records_section(tally: &BTreeMap<String, TallyRow>, governs: bool) -> Py {
    let mut kinds: Vec<Py> = Vec::new();
    let mut standing: Vec<(&'static str, usize)> = CURRENT.iter().map(|&s| (s, 0)).collect();
    let mut past = 0usize;
    let mut total = 0usize;
    for (kind, row) in tally {
        if row.governs != governs {
            continue;
        }
        let mut now = 0usize;
        for (&status, &n) in &row.statuses {
            if PAST.contains(&status) {
                past += n;
            } else {
                now += n;
                if let Some((_, count)) = standing.iter_mut().find(|(s, _)| *s == status) {
                    *count += n;
                } else {
                    standing.push((status, n));
                }
            }
        }
        if now > 0 {
            total += now;
            kinds.push(dict([("kind", Py::str(kind)), ("count", Py::int(now))]));
        }
    }
    let standing_py: Vec<Py> = standing
        .into_iter()
        .map(|(s, n)| dict([("status", Py::str(s)), ("count", Py::int(n))]))
        .collect();
    dict([
        ("total", Py::int(total)),
        ("kinds", Py::List(kinds)),
        ("standing", Py::List(standing_py)),
        ("past", Py::int(past)),
    ])
}

fn item_py(i: &FolderItem) -> Py {
    dict([
        ("what", Py::str(&i.what)),
        ("files", i.files.map_or(Py::None, Py::int)),
        ("bytes", i.bytes.map_or(Py::None, Py::int)),
        ("why_not", Py::opt_str(i.why_not)),
        ("portable", Py::Bool(i.portable)),
    ])
}

/// Assemble the exact `GET /api/brain/overview` JSON payload from the record snapshot + disk stats.
pub fn assemble(root: &Path, corpus_id: &str, snap: &RecordSnapshot, measure: bool) -> Py {
    let now = now_secs();
    let (corpus_name, corpus_role) = read_manifest_name_role(root);

    // 1. Sources section.
    let connector_labels: HashMap<&str, &str> = CONNECTORS.iter().copied().collect();
    let connector_ids: HashSet<&str> = CONNECTORS.iter().map(|(id, _)| *id).collect();
    let local_bindings = if snap
        .declarations
        .iter()
        .any(|d| LOCAL_BINDING_CONNECTORS.contains(&d.connector.as_str()))
    {
        Some(read_local_bindings(root))
    } else {
        None
    };

    let mut collections_py: Vec<Py> = Vec::with_capacity(snap.declarations.len());
    let mut bound_count = 0usize;
    let mut sources_why: Option<&'static str> = None;
    for d in &snap.declarations {
        let bound: Option<bool> = if NETWORK_CONNECTORS.contains(&d.connector.as_str()) {
            Some(true)
        } else if LOCAL_BINDING_CONNECTORS.contains(&d.connector.as_str()) {
            match local_bindings.as_ref().unwrap() {
                Ok(doc) => {
                    let is_bound = doc
                        .get(corpus_id)
                        .and_then(|c| c.get(&d.collection))
                        .is_some();
                    Some(is_bound)
                }
                Err(why) => {
                    sources_why = sources_why.or(Some(*why));
                    None
                }
            }
        } else {
            sources_why = sources_why.or(Some(UNREADABLE));
            None
        };
        if bound == Some(true) {
            bound_count += 1;
        }
        let label = connector_labels
            .get(d.connector.as_str())
            .copied()
            .unwrap_or(d.connector.as_str());
        collections_py.push(dict([
            ("collection", Py::str(&d.collection)),
            ("name", Py::opt_str(d.name.as_deref())),
            ("connector", Py::str(&d.connector)),
            ("connector_label", Py::str(label)),
            ("bound", bound.map_or(Py::None, Py::Bool)),
        ]));
    }
    let sources_total = collections_py.len();
    let sources_py = dict([
        ("total", Py::int(sources_total)),
        (
            "bound",
            if sources_why.is_some() {
                Py::None
            } else {
                Py::int(bound_count)
            },
        ),
        ("bound_why_not", Py::opt_str(sources_why)),
        ("collections", Py::List(collections_py)),
    ]);

    // 2. Files (logical).
    let mut live: HashMap<String, Option<i64>> = HashMap::new();
    let mut seen: HashMap<String, bool> = HashMap::new();
    let mut references = 0i64;
    let mut purged_refs = 0i64;
    struct OriginAcc {
        group: &'static str,
        origin: Option<String>,
        references: i64,
        files: HashMap<String, Option<i64>>,
    }
    let mut origins: HashMap<(&'static str, Option<String>), OriginAcc> = HashMap::new();
    for r in &snap.held_rows {
        let Some(digest) = digest_of(&r.locator) else {
            continue;
        };
        references += r.refs;
        purged_refs += r.purged;
        let alive = r.refs > r.purged;
        let prev = seen.get(digest).copied().unwrap_or(false);
        seen.insert(digest.to_owned(), prev || alive);
        if alive {
            match r.size {
                Some(sz) => {
                    let cur = live.get(digest).copied().flatten().unwrap_or(0);
                    live.insert(digest.to_owned(), Some(sz.max(cur)));
                }
                None => {
                    live.entry(digest.to_owned()).or_insert(None);
                }
            }
            let group: &'static str = match r.origin.as_str() {
                "submission" => "attached",
                "execution" => "returned",
                o if connector_ids.contains(o) => "source",
                _ => "other",
            };
            let shown = if group == "source" {
                Some(r.origin.clone())
            } else {
                None
            };
            let entry = origins
                .entry((group, shown.clone()))
                .or_insert_with(|| OriginAcc {
                    group,
                    origin: shown,
                    references: 0,
                    files: HashMap::new(),
                });
            entry.references += r.refs - r.purged;
            entry.files.insert(digest.to_owned(), r.size);
        }
    }
    let purged_only: HashSet<String> = seen
        .into_iter()
        .filter(|(_, alive)| !*alive)
        .map(|(d, _)| d)
        .collect();
    let sized_count = live.values().filter(|v| v.is_some()).count();
    let recorded_bytes: i64 = live.values().filter_map(|v| *v).sum();

    let mut origin_rows: Vec<(i64, &'static str, Option<String>, i64, usize)> = origins
        .into_values()
        .map(|o| {
            let bytes: i64 = o.files.values().filter_map(|v| *v).sum();
            (bytes, o.group, o.origin, o.references, o.files.len())
        })
        .collect();
    origin_rows.sort_by(|a, b| {
        b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)).then_with(|| {
            a.2.as_deref()
                .unwrap_or("")
                .cmp(b.2.as_deref().unwrap_or(""))
        })
    });
    let origins_py: Vec<Py> = origin_rows
        .into_iter()
        .map(|(bytes, group, origin, refs, unique)| {
            dict([
                ("group", Py::str(group)),
                ("origin", Py::opt_str(origin.as_deref())),
                ("references", Py::int(refs)),
                ("unique", Py::int(unique)),
                ("bytes", Py::int(bytes)),
            ])
        })
        .collect();

    let files_logical = dict([
        ("unique", Py::int(live.len())),
        ("references", Py::int(references - purged_refs)),
        ("purged_references", Py::int(purged_refs)),
        ("purged_files", Py::int(purged_only.len())),
        ("recorded_bytes", Py::int(recorded_bytes)),
        ("unsized", Py::int(live.len() - sized_count)),
        ("origins", Py::List(origins_py)),
    ]);

    // 3. Physical: database files (three stats, every request).
    let db_names = [
        CORPUS_DB.to_owned(),
        format!("{CORPUS_DB}-wal"),
        format!("{CORPUS_DB}-shm"),
    ];
    let mut db_files_py: Vec<Py> = Vec::new();
    let mut db_why: Option<&'static str> = None;
    let mut db_total_bytes = 0u64;
    let mut db_sidecar_bytes = 0u64;
    for name in &db_names {
        match std::fs::metadata(root.join(name)) {
            Ok(meta) => {
                let sz = meta.len();
                db_total_bytes += sz;
                if name != CORPUS_DB {
                    db_sidecar_bytes += sz;
                }
                db_files_py.push(dict([
                    ("name", Py::str(name)),
                    ("why_not", Py::None),
                    ("bytes", Py::int(sz)),
                ]));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if name == CORPUS_DB {
                    db_why = db_why.or(Some(NOT_FOUND));
                    db_files_py.push(dict([
                        ("name", Py::str(name)),
                        ("bytes", Py::None),
                        ("why_not", Py::str(NOT_FOUND)),
                    ]));
                }
            }
            Err(e) => {
                let w = why_io(&e);
                db_why = db_why.or(Some(w));
                db_files_py.push(dict([
                    ("name", Py::str(name)),
                    ("bytes", Py::None),
                    ("why_not", Py::str(w)),
                ]));
            }
        }
    }
    let (copy_bytes, copy_why) = match snap.db_pages {
        Ok((pages, page_size)) => (Some((pages as u128) * (page_size as u128)), None),
        Err(w) => (None, Some(w)),
    };

    // 4. Physical: folder measurement + files named since measurement.
    let m = measure_folder(root, measure);
    let mut since: HashMap<String, u64> = HashMap::new();
    let mut store_why = m.store_why_not;
    for d in live.keys() {
        if !m.at_name.contains_key(d) {
            match std::fs::metadata(held_path(root, d)) {
                Ok(meta) => {
                    since.insert(d.clone(), meta.len());
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => store_why = store_why.or(Some(why_io(&e))),
            }
        }
    }
    // `ChainMap(since, m.at_name)`
    let mut on_disk: HashMap<&str, u64> = HashMap::with_capacity(m.at_name.len() + since.len());
    for (d, &sz) in &m.at_name {
        on_disk.insert(d.as_str(), sz);
    }
    for (d, &sz) in &since {
        on_disk.insert(d.as_str(), sz);
    }
    let missing: Vec<&str> = live
        .keys()
        .filter(|d| !on_disk.contains_key(d.as_str()))
        .map(String::as_str)
        .collect();
    let unnamed: Vec<&str> = on_disk
        .keys()
        .copied()
        .filter(|d| !live.contains_key(*d) && !purged_only.contains(*d))
        .collect();
    let purged_here: Vec<&str> = on_disk
        .keys()
        .copied()
        .filter(|d| purged_only.contains(*d))
        .collect();
    let carried: Vec<&str> = on_disk
        .keys()
        .copied()
        .filter(|d| !purged_only.contains(*d))
        .collect();

    let on_disk_bytes: u128 = on_disk.values().map(|&v| v as u128).sum();
    let missing_bytes: i128 = missing
        .iter()
        .map(|d| live.get(*d).copied().flatten().unwrap_or(0) as i128)
        .sum();
    let unnamed_bytes: u128 = unnamed.iter().map(|d| on_disk[*d] as u128).sum();
    let purged_here_bytes: u128 = purged_here.iter().map(|d| on_disk[*d] as u128).sum();
    let carried_bytes: u128 = carried.iter().map(|d| on_disk[*d] as u128).sum();
    let whole = store_why.is_none();

    let known_u128 = |n: u128| if whole { Py::int(n) } else { Py::None };
    let known_i128 = |n: i128| if whole { Py::int(n) } else { Py::None };
    let known_usize = |n: usize| if whole { Py::int(n) } else { Py::None };

    let kept_items: Vec<&FolderItem> = m.items.iter().filter(|i| i.portable).collect();
    let other_items: Vec<&FolderItem> = m.items.iter().filter(|i| !i.portable).collect();
    let listing_why = m.listing_why_not;
    let kept_why = listing_why.or_else(|| kept_items.iter().find_map(|i| i.why_not));
    let other_why = listing_why.or_else(|| other_items.iter().find_map(|i| i.why_not));
    let kept_bytes: Option<u128> = if kept_why.is_some() {
        None
    } else {
        Some(
            kept_items
                .iter()
                .map(|i| i.bytes.unwrap_or(0) as u128)
                .sum(),
        )
    };
    let other_bytes: Option<u128> = if other_why.is_some() {
        None
    } else {
        Some(
            other_items
                .iter()
                .map(|i| i.bytes.unwrap_or(0) as u128)
                .sum(),
        )
    };

    let portable_why: Option<String> = if let Some(w) = copy_why {
        Some(format!("the database's size could not be read ({w})"))
    } else if let Some(w) = store_why {
        Some(format!("the stored files could not all be read ({w})"))
    } else if let Some(w) = kept_why {
        Some(format!(
            "part of the Brain's folder could not be read ({w})"
        ))
    } else {
        None
    };
    let portable_bytes: Option<u128> = if portable_why.is_some() {
        None
    } else {
        Some(copy_bytes.unwrap_or(0) + carried_bytes + kept_bytes.unwrap_or(0))
    };

    let kept_py: Vec<Py> = kept_items.iter().map(|i| item_py(i)).collect();
    let other_py: Vec<Py> = other_items.iter().map(|i| item_py(i)).collect();

    dict([
        (
            "brain",
            dict([
                ("id", Py::str(corpus_id)),
                ("corpus_name", corpus_name),
                ("corpus_role", corpus_role),
            ]),
        ),
        ("read_at", Py::Float(now)),
        (
            "counts",
            dict([
                (
                    "conversations",
                    dict([
                        ("total", Py::int(snap.conversations_total)),
                        ("archived", Py::int(snap.conversations_archived)),
                        ("trash", Py::int(snap.conversations_trash)),
                    ]),
                ),
                ("posts", Py::int(snap.posts)),
                ("knowledge", records_section(&snap.tally, false)),
                ("governing", records_section(&snap.tally, true)),
                ("files", files_logical),
                ("sources", sources_py),
            ]),
        ),
        (
            "storage",
            dict([
                ("measured_at", Py::Float(m.at)),
                ("kept_for_s", Py::Float(STORE_KEPT_S)),
                (
                    "database",
                    dict([
                        (
                            "bytes",
                            if db_why.is_some() {
                                Py::None
                            } else {
                                Py::int(db_total_bytes)
                            },
                        ),
                        ("why_not", Py::opt_str(db_why)),
                        ("files", Py::List(db_files_py)),
                        ("copy_bytes", copy_bytes.map_or(Py::None, Py::int)),
                    ]),
                ),
                (
                    "files",
                    dict([
                        ("why_not", Py::opt_str(store_why)),
                        ("on_disk", known_usize(on_disk.len())),
                        ("bytes", known_u128(on_disk_bytes)),
                        ("missing", known_usize(missing.len())),
                        ("missing_bytes", known_i128(missing_bytes)),
                        ("unnamed", known_usize(unnamed.len())),
                        ("unnamed_bytes", known_u128(unnamed_bytes)),
                        ("purged_present", known_usize(purged_here.len())),
                        ("purged_present_bytes", known_u128(purged_here_bytes)),
                        ("stray", known_u128(m.stray as u128)),
                        ("stray_bytes", known_u128(m.stray_bytes as u128)),
                    ]),
                ),
                ("kept", Py::List(kept_py)),
                ("other", Py::List(other_py.clone())),
                ("folder_why_not", Py::opt_str(listing_why)),
            ]),
        ),
        (
            "portable",
            dict([
                ("bytes", portable_bytes.map_or(Py::None, Py::int)),
                ("why_not", Py::opt_str(portable_why.as_deref())),
                ("as", Py::str("python -m mentis.brain backup --portable")),
                ("not_counted", Py::List(vec![Py::str("BACKUP.json")])),
                (
                    "parts",
                    Py::List(vec![
                        dict([
                            ("part", Py::str("database")),
                            ("bytes", copy_bytes.map_or(Py::None, Py::int)),
                        ]),
                        dict([
                            ("part", Py::str("files")),
                            ("bytes", known_u128(carried_bytes)),
                            ("count", known_usize(carried.len())),
                        ]),
                        dict([
                            ("part", Py::str("kept")),
                            ("bytes", kept_bytes.map_or(Py::None, Py::int)),
                            (
                                "count",
                                if listing_why.is_some() {
                                    Py::None
                                } else {
                                    Py::int(kept_items.len())
                                },
                            ),
                        ]),
                    ]),
                ),
                (
                    "left_out",
                    dict([
                        ("sources", Py::int(sources_total)),
                        ("purged_files", known_usize(purged_here.len())),
                        ("purged_bytes", known_u128(purged_here_bytes)),
                        ("missing_files", known_usize(missing.len())),
                        ("stray_files", known_u128(m.stray as u128)),
                        ("stray_bytes", known_u128(m.stray_bytes as u128)),
                        ("other", Py::List(other_py)),
                        ("other_bytes", other_bytes.map_or(Py::None, Py::int)),
                        (
                            "sidecar_bytes",
                            if db_why.is_some() {
                                Py::None
                            } else {
                                Py::int(db_sidecar_bytes)
                            },
                        ),
                    ]),
                ),
            ]),
        ),
    ])
}

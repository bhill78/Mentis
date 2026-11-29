//! What the writer's stress tests and bench share: Brain copies, groups, and the record checks.
//! Every Brain here is a COPY made with SQLite's backup API from a read-only connection
//! (AGENTS.md "Brains") and removed when dropped.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::pyjson::Py;
use mentis_record::write::{ActRecord, Appended, DeliveryRecord, EntryRecord, Txn, WriteError};
use mentis_record::{Brain, BrainOpener, ChainVerifier, Chains};
use rusqlite::{Connection, OpenFlags};

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// The Brain the copies are taken from: `MENTIS_STRESS_BRAIN`, else R1's erasure fixture (a small
/// real Brain at schema 0002).
pub fn base() -> PathBuf {
    if let Ok(dir) = std::env::var("MENTIS_STRESS_BRAIN") {
        return PathBuf::from(dir);
    }
    let fixtures = std::env::var("MENTIS_R1_FIXTURES")
        .expect("MENTIS_STRESS_BRAIN or MENTIS_R1_FIXTURES names a Brain to copy");
    PathBuf::from(fixtures).join("erasure").join("brain")
}

/// A Python that can import this clone's `mentis`: `MENTIS_STRESS_PYTHON`, else the oracle the
/// parity tests use (`MENTIS_PARITY_PYTHON`), else R1's venv.
pub fn python() -> Command {
    let exe = std::env::var("MENTIS_STRESS_PYTHON")
        .or_else(|_| std::env::var("MENTIS_PARITY_PYTHON"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let venv =
                PathBuf::from(std::env::var("MENTIS_R1_FIXTURES").expect("a Python")).join("venv");
            if cfg!(windows) {
                venv.join("Scripts").join("python.exe")
            } else {
                venv.join("bin").join("python")
            }
        });
    let mut command = Command::new(exe);
    command
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8");
    command
}

/// One copy, removed with everything beside it when dropped.
pub struct BrainCopy {
    pub dir: PathBuf,
    pub root: PathBuf,
}

impl Drop for BrainCopy {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub fn scratch(name: &str) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let base = std::env::var("MENTIS_STRESS_TMP")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_TARGET_TMPDIR")));
    let dir = base.join(format!(
        "{name}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// SQLite's backup of [`base`]'s `corpus.db`, from a read-only connection.
pub fn copy(name: &str) -> BrainCopy {
    let dir = scratch(name);
    let root = dir.join("brain");
    std::fs::create_dir_all(&root).unwrap();
    let src = Connection::open_with_flags(
        base().join("corpus.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .unwrap();
    let dst = Connection::open(root.join("corpus.db")).unwrap();
    // SQLite's online backup, by its C API (rusqlite's wrapper is a feature this crate doesn't take)
    // SAFETY: both handles are open connections for the whole call, and `finish` frees the backup.
    unsafe {
        use rusqlite::ffi;
        let main = c"main".as_ptr();
        let b = ffi::sqlite3_backup_init(dst.handle(), main, src.handle(), main);
        assert!(!b.is_null(), "the backup starts");
        assert_eq!(ffi::sqlite3_backup_step(b, -1), ffi::SQLITE_DONE);
        assert_eq!(ffi::sqlite3_backup_finish(b), ffi::SQLITE_OK);
    }
    dst.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
    BrainCopy { dir, root }
}

pub fn now_ns() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as i64
}

/// The ids of group `k` of submitter `tag`: `ffff` + 2 hex of tag + 6 hex of k.
pub fn gid(prefix: &str, tag: u32, k: u32) -> String {
    format!("{prefix}-ffff{tag:02x}{k:06x}")
}

/// One group, the unit every check counts: an entry, an act naming it with the job's own
/// interval in its detail, and a delivery. `rows` adds more acts to make a bigger job.
pub fn write_group(tx: &mut Txn<'_>, tag: u32, k: u32, extra: u32) -> Result<Appended, WriteError> {
    let t0 = now_ns();
    let e = gid("ent", tag, k);
    tx.append_entry(&EntryRecord {
        id: e.clone(),
        family: "entry".into(),
        def_name: Some("contribution".into()),
        def_version: Some(1),
        body: Py::Dict(vec![(
            "parts".into(),
            Py::List(vec![Py::Dict(vec![
                ("type".into(), Py::str("text")),
                ("text".into(), Py::str(format!("stress {tag} {k}"))),
            ])]),
        )]),
        attributed_to: "owner".into(),
        written_by: Some("m2-stress".into()),
        recorded_at: t0 as f64 / 1e9,
        origin: None,
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;
    for x in 0..extra {
        tx.append_act(&ActRecord {
            id: format!("opr-eeee{tag:02x}{:06x}", k * 64 + x),
            at: t0 as f64 / 1e9,
            actor: "owner".into(),
            act: "probe".into(),
            about: Some(Py::List(vec![Py::str(e.clone())])),
            ..ActRecord::default()
        })?;
    }
    tx.append_delivery(&DeliveryRecord {
        id: gid("dlv", tag, k),
        execution: format!("exe-{:012x}", (tag as u64) << 24 | k as u64),
        conversation: None,
        participant: None,
        runtime: None,
        mechanism: "mcp".into(),
        at: t0 as f64 / 1e9,
        material: Py::Dict(vec![("turn".into(), Py::str(e.clone()))]),
        behavioural_sources: None,
        operation_ok: true,
    })?;
    // the act last, so its interval covers the whole job; t1 is taken just before COMMIT
    let t1 = now_ns();
    tx.append_act(&ActRecord {
        id: gid("opr", tag, k),
        at: t0 as f64 / 1e9,
        actor: "owner".into(),
        act: "turn-said".into(),
        turn: Some(e.clone()),
        about: Some(Py::List(vec![Py::str(e)])),
        detail: Some(Py::Dict(vec![
            ("t0".into(), Py::int(t0)),
            ("t1".into(), Py::int(t1)),
            ("by".into(), Py::str("rust")),
        ])),
        ..ActRecord::default()
    })
}

/// What the record says, read after the writers have stopped.
#[derive(Debug, Default)]
pub struct Audit {
    /// Per tag, the groups held whole.
    pub whole: BTreeMap<u32, BTreeSet<u32>>,
    /// Groups with some but not all of their three rows.
    pub torn: Vec<(u32, u32)>,
    /// Rows in a chain whose `prev_hash` isn't the previous row's `hash`, or that share one.
    pub forks: u64,
    /// Committed intervals `[t0, t1]` that overlap another's: two writers at once.
    pub overlaps: u64,
    pub intervals: u64,
}

fn parse_gid(id: &str) -> Option<(u32, u32)> {
    let hex = id.get(4..)?;
    if hex.len() != 12 || !hex.starts_with("ffff") {
        return None;
    }
    Some((
        u32::from_str_radix(&hex[4..6], 16).ok()?,
        u32::from_str_radix(&hex[6..], 16).ok()?,
    ))
}

/// The ids shaped like a group's that the base Brain already holds (a random id can start with
/// `ffff`): left out of every audit.
pub fn baseline() -> &'static (BTreeSet<String>, [i64; 3]) {
    static HELD: std::sync::OnceLock<(BTreeSet<String>, [i64; 3])> = std::sync::OnceLock::new();
    HELD.get_or_init(|| {
        let db = Connection::open_with_flags(
            base().join("corpus.db"),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .unwrap();
        let mut ids = BTreeSet::new();
        let mut counts = [0i64; 3];
        for (at, table) in ["entry", "operational", "delivery"].iter().enumerate() {
            let mut st = db
                .prepare(&format!("SELECT id FROM {table} WHERE id GLOB '???-ffff*'"))
                .unwrap();
            for id in st.query_map([], |r| r.get::<_, String>(0)).unwrap() {
                ids.insert(id.unwrap());
                counts[at] += 1;
            }
        }
        (ids, counts)
    })
}

pub fn audit(root: &Path) -> Audit {
    let skip = &baseline().0;
    let db = Connection::open_with_flags(
        root.join("corpus.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .unwrap();
    let mut seen: BTreeMap<(u32, u32), u8> = BTreeMap::new();
    for (table, bit) in [("entry", 1u8), ("operational", 2), ("delivery", 4)] {
        let mut st = db
            .prepare(&format!("SELECT id FROM {table} WHERE id GLOB '???-ffff*'"))
            .unwrap();
        let ids: Vec<String> = st
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        for id in ids {
            if skip.contains(&id) {
                continue;
            }
            if let Some(g) = parse_gid(&id) {
                *seen.entry(g).or_default() |= bit;
            }
        }
    }
    let mut out = Audit::default();
    for ((tag, k), bits) in seen {
        if bits == 7 {
            out.whole.entry(tag).or_default().insert(k);
        } else {
            out.torn.push((tag, k));
        }
    }
    for table in ["entry", "operational", "delivery"] {
        let mut st = db
            .prepare(&format!("SELECT prev_hash, hash FROM {table} ORDER BY seq"))
            .unwrap();
        let rows: Vec<(Option<String>, Option<String>)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let mut prevs = BTreeSet::new();
        let mut last: Option<String> = None;
        for (prev, hash) in rows {
            if let Some(hash) = hash.as_ref() {
                if let Some(before) = &last
                    && prev.as_deref().unwrap_or("") != before
                {
                    out.forks += 1;
                }
                if !prevs.insert(prev.clone().unwrap_or_default()) {
                    out.forks += 1;
                }
                last = Some(hash.clone());
            }
        }
    }
    let mut st = db
        .prepare(
            "SELECT json_extract(detail, '$.t0'), json_extract(detail, '$.t1') FROM operational \
             WHERE json_extract(detail, '$.t0') IS NOT NULL AND id GLOB 'opr-ffff*' ORDER BY 1",
        )
        .unwrap();
    let spans: Vec<(i64, i64)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    out.intervals = spans.len() as u64;
    let mut reach = i64::MIN;
    for (t0, t1) in spans {
        if t0 < reach {
            out.overlaps += 1;
        }
        reach = reach.max(t1);
    }
    out
}

/// Both verifiers over the copy: Rust's `Chains` and Python's `Store.verify_chain`.
pub fn verify_both(root: &Path) -> (bool, bool, String) {
    let reader = Brain::open(root).expect("the copy opens for reading");
    let report = Chains.verify_report(&reader).expect("the verifier runs");
    drop(reader);
    let done = python()
        .arg("-c")
        .arg(
            "import json, sys\nfrom mentis.spine.store import Store\n\
             s = Store(sys.argv[1], access='read')\ngot = s.verify_chain()\ns.close()\n\
             print(json.dumps({'intact': got['intact']}))",
        )
        .arg(root)
        .output()
        .expect("Python starts");
    let said =
        String::from_utf8_lossy(&done.stdout).into_owned() + &String::from_utf8_lossy(&done.stderr);
    (report.intact(), said.contains("\"intact\": true"), said)
}

pub fn integrity_ok(root: &Path) -> bool {
    let db = Connection::open_with_flags(
        root.join("corpus.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .unwrap();
    let got: String = db
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    got == "ok"
}

/// Rows and heads: what a failed write must leave exactly as it was.
pub fn fingerprint(root: &Path) -> Vec<String> {
    let db = Connection::open_with_flags(
        root.join("corpus.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .unwrap();
    let mut out = Vec::new();
    for q in [
        "SELECT COUNT(*) || ':' || COALESCE(MAX(seq),0) || ':' || COALESCE((SELECT hash FROM entry ORDER BY seq DESC LIMIT 1),'') FROM entry",
        "SELECT COUNT(*) || ':' || COALESCE(MAX(seq),0) || ':' || COALESCE((SELECT hash FROM operational ORDER BY seq DESC LIMIT 1),'') FROM operational",
        "SELECT COUNT(*) || ':' || COALESCE(MAX(seq),0) || ':' || COALESCE((SELECT hash FROM delivery ORDER BY seq DESC LIMIT 1),'') FROM delivery",
        "SELECT COUNT(*) FROM ref_index",
        "SELECT entry_seq || ':' || op_seq || ':' || delivery_seq FROM ref_index_mark",
        "SELECT group_concat(name || '=' || seq) FROM sqlite_sequence",
        "SELECT COUNT(*) FROM erasure",
    ] {
        out.push(
            db.query_row(q, [], |r| r.get::<_, String>(0))
                .unwrap_or_default(),
        );
    }
    out
}

/// Percentile of sorted microseconds.
pub fn pct(sorted: &[u64], p: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let at = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[at.min(sorted.len() - 1)]
}

/// The Conversation with the most acts, for readers to read.
pub fn conversation_of(root: &Path) -> String {
    rusqlite::Connection::open_with_flags(
        root.join("corpus.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap()
    .query_row(
        "SELECT conversation FROM operational WHERE conversation IS NOT NULL \
         GROUP BY conversation ORDER BY COUNT(*) DESC LIMIT 1",
        [],
        |r| r.get(0),
    )
    .unwrap_or_else(|_| "ent-000000000000".into())
}

/// One JSON line, printed and appended to `M2_STRESS_OUT` if it names a file.
pub fn emit(line: String) {
    println!("{line}");
    if let Ok(path) = std::env::var("M2_STRESS_OUT") {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(f, "{line}").unwrap();
    }
}

/// This process's CPU time (user + system), seconds; Linux only.
pub fn cpu_seconds() -> Option<f64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let rest = stat.rsplit(')').next()?;
    let f: Vec<&str> = rest.split_whitespace().collect();
    let ticks: f64 = f.get(11)?.parse::<f64>().ok()? + f.get(12)?.parse::<f64>().ok()?;
    Some(ticks / 100.0)
}

pub fn wal_bytes(root: &Path) -> u64 {
    std::fs::metadata(root.join("corpus.db-wal")).map_or(0, |m| m.len())
}

/// A reader of its own, not a read scope: it holds one snapshot until it is dropped.
pub fn held_reader(root: &Path) -> Connection {
    let c = Connection::open_with_flags(
        root.join("corpus.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .unwrap();
    c.execute_batch("BEGIN; SELECT COUNT(*) FROM operational;")
        .unwrap();
    c
}

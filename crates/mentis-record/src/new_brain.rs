//! Explicit creation of a fresh Brain without Python.

use std::fmt;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::json;

use crate::lock::{NotTaken, OpenLock};
use crate::{CORPUS_DB, LEDGER, RESTORING, Value, canonical, row_hash};

const SCHEMA: &str = include_str!("new_brain.sql");
const MIRROR_BASE: i64 = 1_000_000;

const MIGRATIONS: [(&str, i64, i64, &str, i64); 5] = [
    ("0001-adopt", 0, 1, "additive", 1),
    ("0002-erasure", 1, 2, "additive", 2),
    ("0003-operational-act-index", 2, 3, "additive", 2),
    ("0004-entry-fts", 3, 4, "additive", 2),
    ("0005-entry-fts-plan", 4, 5, "additive", 2),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatedBrain {
    pub corpus_id: String,
    pub upgrade_id: String,
    pub version: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CreateRefused {
    Exists { root: String },
    Restoring { root: String },
    Busy { root: String },
    Unwritable { detail: String },
}

impl fmt::Display for CreateRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CreateRefused::Exists { root } => write!(f, "a Brain already exists at {root}"),
            CreateRefused::Restoring { root } => {
                write!(f, "the Brain at {root} has an interrupted restore")
            }
            CreateRefused::Busy { root } => {
                write!(
                    f,
                    "the Brain at {root} is already open or under maintenance"
                )
            }
            CreateRefused::Unwritable { detail } => {
                write!(f, "the new Brain could not be created: {detail}")
            }
        }
    }
}

impl std::error::Error for CreateRefused {}

fn failed(error: impl fmt::Display) -> CreateRefused {
    CreateRefused::Unwritable {
        detail: error.to_string(),
    }
}

pub(crate) fn create(root: &Path) -> Result<CreatedBrain, CreateRefused> {
    let shown = root.display().to_string();
    if root.join(RESTORING).exists() {
        return Err(CreateRefused::Restoring { root: shown });
    }
    let db = root.join(CORPUS_DB);
    if db.metadata().is_ok_and(|m| m.len() > 0) {
        return Err(CreateRefused::Exists { root: shown });
    }
    fs::create_dir_all(root).map_err(failed)?;
    let _lock = OpenLock::exclusive(root).map_err(|why| match why {
        NotTaken::Exclusive => CreateRefused::Busy {
            root: root.display().to_string(),
        },
        NotTaken::Failed(error) => failed(error),
    })?;

    let made = !db.exists();
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_EXRESCODE;
    let result = (|| {
        let conn = Connection::open_with_flags(&db, flags).map_err(failed)?;
        let tables: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'",
                [],
                |row| row.get(0),
            )
            .map_err(failed)?;
        if tables != 0 {
            return Err(CreateRefused::Exists {
                root: root.display().to_string(),
            });
        }
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON; \
             PRAGMA recursive_triggers=ON; BEGIN IMMEDIATE;",
        )
        .map_err(failed)?;
        let written = populate(&conn);
        match written {
            Ok(created) => {
                conn.execute_batch("COMMIT").map_err(failed)?;
                Ok(created)
            }
            Err(error) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(error)
            }
        }
    })();

    if result.is_err() && made {
        // A failed creation must not leave something that opening can mistake for a Brain.
        let empty = Connection::open_with_flags(
            &db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .ok()
        .and_then(|conn| {
            conn.query_row(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' LIMIT 1",
                [],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .ok()
        })
        .flatten()
        .is_none();
        if empty {
            for name in [CORPUS_DB, "corpus.db-wal", "corpus.db-shm"] {
                let _ = fs::remove_file(root.join(name));
            }
        }
    }
    result
}

fn populate(conn: &Connection) -> Result<CreatedBrain, CreateRefused> {
    conn.execute_batch(SCHEMA).map_err(failed)?;
    let now = now()?;
    let corpus_id = uuid()?;
    let upgrade_id = format!("new-{}", random_hex(6)?);
    let applied_by = json!({"component": "mentis-record", "language": "rust"}).to_string();
    conn.execute(
        "INSERT INTO corpus (one, corpus_id, label, created_at, chained_from_first) \
         VALUES (1, ?1, '', ?2, 1)",
        params![corpus_id, now],
    )
    .map_err(failed)?;
    conn.execute(
        "INSERT INTO scratch_setting (one, retain_days) VALUES (1, 7)",
        [],
    )
    .map_err(failed)?;

    let mut previous = String::new();
    for (offset, ((id, from, to, kind, min_reader), (ledger_id, checksum))) in
        MIGRATIONS.iter().zip(LEDGER).enumerate()
    {
        debug_assert_eq!(id, ledger_id);
        let seq = offset as i64 + 1;
        let operation = format!("opr-{}", random_hex(6)?);
        let because = format!("schema migration {id}");
        let detail = json!({
            "applied_by": serde_json::from_str::<serde_json::Value>(&applied_by)
                .expect("constant JSON"),
            "checksum": checksum,
            "from_version": from,
            "kind": kind,
            "ledger_seq": seq,
            "migration": id,
            "min_reader": min_reader,
            "to_version": to,
            "upgrade_id": upgrade_id,
        })
        .to_string();
        let fields = [
            Value::Text(operation.as_bytes()),
            Value::Real(now),
            Value::Text(b"mentis"),
            Value::Text(b"schema-migrated"),
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Text(because.as_bytes()),
            Value::Null,
            Value::Text(b"[]"),
            Value::Text(detail.as_bytes()),
        ];
        let material = canonical("operational", &fields).map_err(failed)?;
        let hash = row_hash(previous.as_bytes(), &material);
        conn.execute(
            "INSERT INTO operational (id, at, actor, act, conversation, turn, execution, \
             runtime, because, caused_by, about, detail, prev_hash, hash) \
             VALUES (?1, ?2, 'mentis', 'schema-migrated', NULL, NULL, NULL, NULL, ?3, NULL, \
             '[]', ?4, ?5, ?6)",
            params![operation, now, because, detail, previous, hash],
        )
        .map_err(failed)?;
        conn.execute(
            "INSERT INTO schema_migration (seq, id, from_version, to_version, kind, min_reader, \
             checksum, applied_by, applied_at, upgrade_id, operational_ref) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                seq, id, from, to, kind, min_reader, checksum, applied_by, now, upgrade_id,
                operation
            ],
        )
        .map_err(failed)?;
        previous = hash;
    }
    // Migration 0002 made the empty reference index after the first evidence act existed.
    conn.execute(
        "INSERT INTO ref_index_mark (one, entry_seq, op_seq, delivery_seq) VALUES (1, 0, 1, 0)",
        [],
    )
    .map_err(failed)?;
    conn.execute(
        "INSERT INTO ref_index (src, src_conversation, target, kind) \
         VALUES ('~rules', NULL, '2', '~rules')",
        [],
    )
    .map_err(failed)?;
    conn.pragma_update(None, "user_version", MIRROR_BASE + LEDGER.len() as i64)
        .map_err(failed)?;
    Ok(CreatedBrain {
        corpus_id,
        upgrade_id,
        version: LEDGER.len() as i64,
    })
}

fn now() -> Result<f64, CreateRefused> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .map_err(failed)
}

fn random<const N: usize>() -> Result<[u8; N], CreateRefused> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(failed)?;
    Ok(bytes)
}

fn random_hex(bytes: usize) -> Result<String, CreateRefused> {
    if bytes != 6 {
        return Err(failed("unsupported random identifier size"));
    }
    Ok(hex(&random::<6>()?))
}

fn uuid() -> Result<String, CreateRefused> {
    let mut bytes = random::<16>()?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let h = hex(&bytes);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    ))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

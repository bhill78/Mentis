//! Explicit, exclusive migration of an existing Brain without Python.
//!
//! The definitions and ledger checksums are the frozen Python migration contract. Every pending
//! step, its chained evidence and the schema mirror commit in one SQLite transaction.

use std::fmt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;

use crate::lock::NotTaken;
use crate::open::Maintenance;
use crate::pyjson::Py;
use crate::write::refs;
use crate::{CORPUS_DB, LEDGER, RESTORING, Value, canonical, row_hash};

const MIRROR_BASE: i64 = 1_000_000;
const ERASURE_SCHEMA: &str = include_str!("migration_0002.sql");
const FTS_SCHEMA: &str = include_str!("migration_0004.sql");
const FTS_UPKEEP: &str = include_str!("migration_0006.sql");
const RECALL_INDEX: &str = include_str!("migration_0007.sql");
const FIND_GRAMS: &str = include_str!("migration_0008.sql");
const FIND_GRAMS_SPLIT: &str = include_str!("migration_0009.sql");
const MIGRATIONS: [(&str, i64, i64, &str, i64); 10] = [
    ("0001-adopt", 0, 1, "additive", 1),
    ("0002-erasure", 1, 2, "additive", 2),
    ("0003-operational-act-index", 2, 3, "additive", 2),
    ("0004-entry-fts", 3, 4, "additive", 2),
    ("0005-entry-fts-plan", 4, 5, "additive", 2),
    ("0006-entry-fts-upkeep", 5, 6, "additive", 2),
    ("0007-recall-index", 6, 7, "additive", 2),
    ("0008-find-grams", 7, 8, "additive", 2),
    ("0009-find-grams-split", 8, 9, "additive", 2),
    ("0010-delivery-conversation-index", 9, 10, "additive", 2),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigratedBrain {
    pub applied: Vec<String>,
    pub from_version: i64,
    pub to_version: i64,
    pub upgrade_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MigrationRefused {
    Missing { root: String },
    Restoring { root: String },
    Busy { root: String },
    Unsupported { detail: String },
    /// The schema needs attention (`inspect.rs`): Python's own words; nothing is upgraded.
    NeedsAttention { explain: String },
    Failed { detail: String },
}

impl fmt::Display for MigrationRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing { root } => write!(f, "no Brain at {root}"),
            Self::Restoring { root } => write!(f, "the Brain at {root} has an interrupted restore"),
            Self::Busy { root } => write!(
                f,
                "the Brain at {root} is already open or under maintenance"
            ),
            Self::Unsupported { detail } => write!(f, "the Brain cannot be migrated: {detail}"),
            Self::NeedsAttention { explain } => f.write_str(explain),
            Self::Failed { detail } => write!(f, "the Brain migration was rolled back: {detail}"),
        }
    }
}

impl std::error::Error for MigrationRefused {}

fn failed(error: impl fmt::Display) -> MigrationRefused {
    MigrationRefused::Failed {
        detail: error.to_string(),
    }
}

pub fn migrate(root: &Path) -> Result<MigratedBrain, MigrationRefused> {
    let shown = root.display().to_string();
    let db = root.join(CORPUS_DB);
    if !db.is_file() {
        return Err(MigrationRefused::Missing { root: shown.clone() });
    }
    if root.join(RESTORING).exists() {
        return Err(MigrationRefused::Restoring { root: shown.clone() });
    }
    let maintenance = Maintenance::exclusive(root).map_err(|why| match why {
        NotTaken::Exclusive => MigrationRefused::Busy {
            root: root.display().to_string(),
        },
        NotTaken::Failed(error) => failed(error),
    })?;
    let mut maintenance_conn = maintenance.existing().map_err(failed)?;
    let conn = maintenance_conn.connection_mut();
    let found = ledger(conn)?;
    let from = found.len() as i64;
    if found.is_empty() {
        return Err(MigrationRefused::Unsupported {
            detail:
                "it has no schema ledger; Rust migration does not adopt a legacy unledgered Brain"
                    .into(),
        });
    }
    if found.len() > LEDGER.len()
        || !found
            .iter()
            .zip(LEDGER)
            .all(|((id, sum), (want_id, want_sum))| id == want_id && sum == want_sum)
    {
        return Err(MigrationRefused::Unsupported {
            detail: format!(
                "its ledger is not this build's prefix: {:?}",
                found.iter().map(|r| &r.0).collect::<Vec<_>>()
            ),
        });
    }
    let status = crate::inspect::inspect(conn).map_err(failed)?;
    if let Some(explain) = status.needs_attention(&shown) {
        return Err(MigrationRefused::NeedsAttention { explain });
    }
    let user_version = status.user_version;
    if user_version != MIRROR_BASE + from {
        return Err(MigrationRefused::Unsupported {
            detail: format!(
                "schema mirror is {user_version}, expected {}; reconcile a legacy open before migrating",
                MIRROR_BASE + from
            ),
        });
    }
    if found.len() == LEDGER.len() {
        return Ok(MigratedBrain {
            applied: Vec::new(),
            from_version: from,
            to_version: from,
            upgrade_id: String::new(),
        });
    }
    let upgrade_id = format!("upg-{}", random_hex()?);
    // What a migration frees (an index's old segments) is zeroed, as every writer's is.
    conn.execute_batch("PRAGMA secure_delete=ON")
        .map_err(failed)?;
    let tx = conn.transaction().map_err(failed)?;
    let result = apply_pending(&tx, found.len(), &upgrade_id);
    match result {
        Ok(applied) => {
            check_inside(&tx)?;
            tx.commit().map_err(failed)?;
            Ok(MigratedBrain {
                applied,
                from_version: from,
                to_version: LEDGER.len() as i64,
                upgrade_id,
            })
        }
        Err(error) => Err(error),
    }
}

fn ledger(conn: &Connection) -> Result<Vec<(String, String)>, MigrationRefused> {
    let has: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='schema_migration'",
            [],
            |r| r.get(0),
        )
        .map_err(failed)?;
    if has == 0 {
        return Ok(Vec::new());
    }
    let mut statement = conn
        .prepare("SELECT id, checksum FROM schema_migration ORDER BY seq")
        .map_err(failed)?;
    statement
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(failed)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(failed)
}

fn apply_pending(
    conn: &Connection,
    held: usize,
    upgrade_id: &str,
) -> Result<Vec<String>, MigrationRefused> {
    let mut applied = Vec::new();
    for (index, (name, ..)) in MIGRATIONS.iter().enumerate().skip(held) {
        match index + 1 {
            2 => {
                conn.execute_batch(ERASURE_SCHEMA).map_err(failed)?;
                rebuild_refs(conn)?;
            }
            3 => {
                conn.execute_batch(
                    "CREATE INDEX IF NOT EXISTS idx_operational_act ON operational(act, seq);",
                )
                .map_err(failed)?;
            }
            4 => {
                conn.execute_batch(FTS_SCHEMA).map_err(failed)?;
            }
            5 => {
                conn.execute_batch("DROP INDEX IF EXISTS idx_entry_link_relation;")
                    .map_err(failed)?;
            }
            6 => {
                conn.execute_batch(FTS_UPKEEP).map_err(failed)?;
            }
            7 => {
                conn.execute_batch(RECALL_INDEX).map_err(failed)?;
            }
            8 => {
                conn.execute_batch(FIND_GRAMS).map_err(failed)?;
            }
            9 => {
                conn.execute_batch(FIND_GRAMS_SPLIT).map_err(failed)?;
            }
            10 => {
                conn.execute_batch(
                    "CREATE INDEX IF NOT EXISTS idx_delivery_conversation ON delivery(conversation);",
                )
                .map_err(failed)?;
            }
            _ => {
                return Err(MigrationRefused::Unsupported {
                    detail: "Rust migration starts at an adopted version-1 Brain".into(),
                });
            }
        }
        append_evidence(conn, index, upgrade_id)?;
        applied.push(name.to_string());
    }
    conn.pragma_update(None, "user_version", MIRROR_BASE + MIGRATIONS.len() as i64)
        .map_err(failed)?;
    Ok(applied)
}

fn rebuild_refs(conn: &Connection) -> Result<(), MigrationRefused> {
    let mut rows: Vec<(String, Option<String>, String, String)> = Vec::new();
    let mut homes: Vec<(String, Option<String>)> = Vec::new();
    {
        let mut st = conn.prepare("SELECT id, family, body, link_from, link_to, link_relation FROM entry ORDER BY seq").map_err(failed)?;
        let mut found = st.query([]).map_err(failed)?;
        while let Some(row) = found.next().map_err(failed)? {
            let (id, family, body, lf, lt, relation): (
                String,
                String,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
            ) = (
                row.get(0).map_err(failed)?,
                row.get(1).map_err(failed)?,
                row.get(2).map_err(failed)?,
                row.get(3).map_err(failed)?,
                row.get(4).map_err(failed)?,
                row.get(5).map_err(failed)?,
            );
            if relation.as_deref() == Some("in-conversation")
                && let Some(from) = lf.as_deref().filter(|s| !s.is_empty())
            {
                homes.push((from.to_owned(), lt.clone()));
            }
            if family == "definition" {
                continue;
            }
            let decoded = refs::decode(body.as_deref()).map_err(failed)?;
            for (src, target, kind) in refs::entry_refs(
                &id,
                decoded.as_ref(),
                lf.as_deref(),
                lt.as_deref(),
                relation.as_deref(),
            )
            .map_err(failed)?
            {
                rows.push((src, None, target, kind));
            }
        }
    }
    {
        let mut st = conn.prepare("SELECT id, act, conversation, about, detail, because FROM operational ORDER BY seq").map_err(failed)?;
        let mut found = st.query([]).map_err(failed)?;
        while let Some(row) = found.next().map_err(failed)? {
            let (id, act, conversation, about, detail, because): (
                String,
                String,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
            ) = (
                row.get(0).map_err(failed)?,
                row.get(1).map_err(failed)?,
                row.get(2).map_err(failed)?,
                row.get(3).map_err(failed)?,
                row.get(4).map_err(failed)?,
                row.get(5).map_err(failed)?,
            );
            let about = refs::decode(about.as_deref())
                .map_err(failed)?
                .filter(Py::truthy)
                .unwrap_or(Py::List(Vec::new()));
            let detail = refs::decode(detail.as_deref()).map_err(failed)?;
            for (src, target, kind) in
                refs::act_refs(&id, &act, &about, detail.as_ref(), because.as_deref())
                    .map_err(failed)?
            {
                rows.push((src, conversation.clone(), target, kind));
            }
        }
    }
    {
        let mut st = conn
            .prepare("SELECT id, conversation, material FROM delivery ORDER BY seq")
            .map_err(failed)?;
        let mut found = st.query([]).map_err(failed)?;
        while let Some(row) = found.next().map_err(failed)? {
            let (id, conversation, material): (String, Option<String>, Option<String>) = (
                row.get(0).map_err(failed)?,
                row.get(1).map_err(failed)?,
                row.get(2).map_err(failed)?,
            );
            let material = refs::decode(material.as_deref()).map_err(failed)?;
            for (src, target, kind) in
                refs::delivery_refs(&id, material.as_ref()).map_err(failed)?
            {
                rows.push((src, conversation.clone(), target, kind));
            }
        }
    }
    for (src, home, target, kind) in rows {
        conn.execute("INSERT OR IGNORE INTO ref_index (src, src_conversation, target, kind) VALUES (?1, ?2, ?3, ?4)", params![src, home, target, kind]).map_err(failed)?;
    }
    for (src, home) in homes {
        conn.execute(
            "UPDATE ref_index SET src_conversation=?1 WHERE src=?2 AND src_conversation IS NULL",
            params![home, src],
        )
        .map_err(failed)?;
    }
    let entry: i64 = conn
        .query_row("SELECT COALESCE(MAX(seq),0) FROM entry", [], |r| r.get(0))
        .map_err(failed)?;
    let op: i64 = conn
        .query_row("SELECT COALESCE(MAX(seq),0) FROM operational", [], |r| {
            r.get(0)
        })
        .map_err(failed)?;
    let delivery: i64 = conn
        .query_row("SELECT COALESCE(MAX(seq),0) FROM delivery", [], |r| {
            r.get(0)
        })
        .map_err(failed)?;
    conn.execute(
        "INSERT INTO ref_index_mark (one, entry_seq, op_seq, delivery_seq) VALUES (1, ?1, ?2, ?3)",
        params![entry, op, delivery],
    )
    .map_err(failed)?;
    conn.execute("INSERT OR IGNORE INTO ref_index (src, src_conversation, target, kind) VALUES ('~rules', NULL, '2', '~rules')", []).map_err(failed)?;
    Ok(())
}

fn append_evidence(
    conn: &Connection,
    index: usize,
    upgrade_id: &str,
) -> Result<(), MigrationRefused> {
    let (id, from, to, kind, min_reader) = MIGRATIONS[index];
    let checksum = LEDGER[index].1;
    let seq = index as i64 + 1;
    let operation = format!("opr-{}", random_hex()?);
    let now = now()?;
    let applied_by = json!({"component":"mentis-record","language":"rust"});
    let because = format!("schema migration {id}");
    let detail = json!({"applied_by":applied_by,"checksum":checksum,"from_version":from,"kind":kind,"ledger_seq":seq,"migration":id,"min_reader":min_reader,"to_version":to,"upgrade_id":upgrade_id}).to_string();
    let previous: String = conn
        .query_row(
            "SELECT COALESCE(hash,'') FROM operational ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(failed)?
        .unwrap_or_default();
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
    let hash = row_hash(
        previous.as_bytes(),
        &canonical("operational", &fields).map_err(failed)?,
    );
    conn.execute("INSERT INTO operational (id,at,actor,act,conversation,turn,execution,runtime,because,caused_by,about,detail,prev_hash,hash) VALUES (?1,?2,'mentis','schema-migrated',NULL,NULL,NULL,NULL,?3,NULL,'[]',?4,?5,?6)", params![operation, now, because, detail, previous, hash]).map_err(failed)?;
    conn.execute("INSERT INTO schema_migration (seq,id,from_version,to_version,kind,min_reader,checksum,applied_by,applied_at,upgrade_id,operational_ref) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)", params![seq,id,from,to,kind,min_reader,checksum,applied_by.to_string(),now,upgrade_id,operation]).map_err(failed)?;
    if index >= 1 {
        let op_seq = conn.last_insert_rowid();
        conn.execute("UPDATE ref_index_mark SET op_seq=?1 WHERE one=1", [op_seq])
            .map_err(failed)?;
    }
    Ok(())
}

fn check_inside(conn: &Connection) -> Result<(), MigrationRefused> {
    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(failed)?;
    if integrity != "ok" {
        return Err(failed(format!("integrity_check: {integrity}")));
    }
    let foreign: i64 = conn
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .map_err(failed)?;
    if foreign != 0 {
        return Err(failed(format!("foreign_key_check: {foreign} violation(s)")));
    }
    let ledger = ledger(conn)?;
    if ledger.len() != LEDGER.len()
        || !ledger
            .iter()
            .zip(LEDGER)
            .all(|((id, sum), (want_id, want_sum))| id == want_id && sum == want_sum)
    {
        return Err(failed("the resulting ledger is not the current ledger"));
    }
    let entries: i64 = conn
        .query_row("SELECT COUNT(*) FROM entry", [], |r| r.get(0))
        .map_err(failed)?;
    let words: i64 = conn
        .query_row("SELECT COUNT(*) FROM entry_fts", [], |r| r.get(0))
        .map_err(failed)?;
    let trigrams: i64 = conn
        .query_row("SELECT COUNT(*) FROM entry_fts_trigram", [], |r| r.get(0))
        .map_err(failed)?;
    if words != entries || trigrams != entries {
        return Err(failed("FTS backfill did not cover every entry"));
    }
    let unbalanced: i64 = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM recall_words)                     - (SELECT COUNT(*) FROM recall_entry WHERE length IS NOT NULL)                     + abs((SELECT COUNT(*) FROM recall_entry WHERE length IS NOT NULL)                     - (SELECT COALESCE(SUM(entries), 0) FROM recall_length))",
            [],
            |r| r.get(0),
        )
        .map_err(failed)?;
    if unbalanced != 0 {
        return Err(failed("the recall index and its length counts disagree"));
    }
    Ok(())
}

fn now() -> Result<f64, MigrationRefused> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .map_err(failed)
}

fn random_hex() -> Result<String, MigrationRefused> {
    let mut bytes = [0u8; 6];
    getrandom::fill(&mut bytes).map_err(failed)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

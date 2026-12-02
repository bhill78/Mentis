//! `spine/migrations.py`'s `inspect()`: what a Brain's schema state is. The ledger decides; the
//! `user_version` mirror, the migration evidence and the required triggers are only compared with
//! it. Python opens a Brain with any problem here READ-ONLY and repairs nothing; the writer, an
//! upgrade, an update and a serving front all ask this one function.
//!
//! It reads the schema, the ledger rows and the `schema-migrated` acts (by
//! `idx_operational_act`, from `0003`), never the history: its cost is the number of migrations.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;

use crate::pyjson::{self, Py};
use crate::{LEDGER, READER_VERSION};

const MIRROR_BASE: i64 = 1_000_000;
/// What every release older than the ledger writes into `user_version` on every open.
const LEGACY_USER_VERSION: i64 = 1;
/// The reader version such a release counts as.
const LEGACY_READER: i64 = 1;
const KINDS: [&str; 3] = ["additive", "appended-data", "breaking"];

/// `migrations.PROTECTED_TRIGGERS`.
const PROTECTED_TRIGGERS: [&str; 14] = [
    "corpus_no_delete",
    "corpus_no_update",
    "delivery_no_delete",
    "delivery_no_replace",
    "delivery_no_update",
    "entry_no_delete",
    "entry_no_replace",
    "entry_no_update",
    "operational_no_delete",
    "operational_no_replace",
    "operational_no_update",
    "schema_migration_no_delete",
    "schema_migration_no_replace",
    "schema_migration_no_update",
];

/// The further triggers a ledger that records a migration must have, in `required_triggers`' order.
const MIGRATION_TRIGGERS: [(&str, &[&str]); 4] = [
    (
        "0002-erasure",
        &[
            "erasure_attested",
            "erasure_no_delete",
            "erasure_no_replace",
            "erasure_no_update",
        ],
    ),
    ("0004-entry-fts", &["entry_fts_insert", "entry_fts_erasure"]),
    ("0007-recall-index", &["recall_erasure", "recall_insert"]),
    (
        "0008-find-grams",
        &[
            "entry_gram_erasure",
            "entry_gram_insert",
            "entry_gram_supersede",
        ],
    ),
];

/// `required_triggers(ledger)`, by the ledger's migration ids.
pub fn required_triggers(ids: &[&str]) -> Vec<&'static str> {
    let mut out = PROTECTED_TRIGGERS.to_vec();
    for (migration, triggers) in MIGRATION_TRIGGERS {
        if ids.contains(&migration) {
            out.extend_from_slice(triggers);
        }
    }
    out
}

/// `migrations.Status.state`. `NeedsMigrate` is read-only to Python; the Rust writer still writes
/// the older ledgers `check_ledger` admits (a rollback's), so only `NeedsAttention` is refused here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchemaState {
    Open,
    OpenWithWarning,
    Unadopted,
    NeedsMigrate,
    NeedsAttention,
    NeedsNewer,
}

impl SchemaState {
    /// Python's word for it.
    pub fn name(self) -> &'static str {
        match self {
            SchemaState::Open => "open",
            SchemaState::OpenWithWarning => "open-with-warning",
            SchemaState::Unadopted => "unadopted",
            SchemaState::NeedsMigrate => "needs-migrate",
            SchemaState::NeedsAttention => "needs-attention",
            SchemaState::NeedsNewer => "needs-newer-mentis",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaStatus {
    pub state: SchemaState,
    /// The ledger's version, `None` without a ledger.
    pub version: Option<i64>,
    pub min_reader: Option<i64>,
    pub user_version: i64,
    pub problems: Vec<String>,
    pub warnings: Vec<String>,
    pub legacy_open: bool,
}

impl SchemaStatus {
    /// `Status.explain(root)` for a Brain that needs attention.
    pub fn needs_attention(&self, root: &str) -> Option<String> {
        (self.state == SchemaState::NeedsAttention).then(|| explain_attention(root, &self.problems))
    }
}

pub(crate) fn explain_attention(root: &str, problems: &[String]) -> String {
    let at = if root.is_empty() {
        String::new()
    } else {
        format!(" at {root}")
    };
    format!(
        "Brain{at} NEEDS ATTENTION and is opened read-only; nothing has been repaired: {}",
        problems.join("; ")
    )
}

struct Row {
    seq: i64,
    id: String,
    from_version: i64,
    to_version: i64,
    kind: String,
    min_reader: i64,
    checksum: String,
    operational_ref: String,
}

fn repr(text: &str) -> String {
    pyjson::repr(text).unwrap_or_else(|| format!("'{text}'"))
}

fn short(checksum: &str) -> String {
    checksum.chars().take(12).collect()
}

fn names(conn: &Connection, kind: &str) -> rusqlite::Result<BTreeSet<String>> {
    conn.prepare("SELECT name FROM sqlite_master WHERE type = ?1")?
        .query_map([kind], |row| row.get(0))?
        .collect()
}

/// The `schema-migrated` acts' query, by `idx_operational_act` where the Brain has it.
pub const EVIDENCE_SQL: &str = "SELECT id, detail FROM operational WHERE act = ?1";

/// Python's `d.get(name) == number` for what `json.loads` can hold.
fn equals_int(value: Option<&Py>, number: i64) -> bool {
    match value {
        Some(Py::Int(digits)) => digits.parse() == Ok(number),
        Some(Py::Float(float)) => *float == number as f64,
        Some(Py::Bool(truth)) => i64::from(*truth) == number,
        _ => false,
    }
}

/// `inspect(conn)`. Reads only.
pub(crate) fn inspect(conn: &Connection) -> rusqlite::Result<SchemaStatus> {
    let user_version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let tables = names(conn, "table")?;
    let mut status = SchemaStatus {
        state: SchemaState::Open,
        version: None,
        min_reader: None,
        user_version,
        problems: Vec::new(),
        warnings: Vec::new(),
        legacy_open: false,
    };
    if !tables.contains("schema_migration") {
        if user_version == 0 || user_version == LEGACY_USER_VERSION {
            status.state = SchemaState::Unadopted;
        } else {
            status.state = SchemaState::NeedsAttention;
            status.problems.push(format!(
                "no schema ledger, yet user_version is {user_version}: no release writes that \
                 without a ledger"
            ));
        }
        return Ok(status);
    }
    let rows: Vec<Row> = conn
        .prepare(
            "SELECT seq, id, from_version, to_version, kind, min_reader, checksum, \
             operational_ref FROM schema_migration ORDER BY seq",
        )?
        .query_map([], |row| {
            Ok(Row {
                seq: row.get(0)?,
                id: row.get(1)?,
                from_version: row.get(2)?,
                to_version: row.get(3)?,
                kind: row.get(4)?,
                min_reader: row.get(5)?,
                checksum: row.get(6)?,
                operational_ref: row.get(7)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    if rows.is_empty() {
        status.state = SchemaState::NeedsAttention;
        status.problems.push(
            "the schema ledger exists but is empty: no runner commits a ledger without its \
             first row"
                .into(),
        );
        return Ok(status);
    }

    let mut version = 0;
    for (index, row) in rows.iter().enumerate() {
        let number = index as i64 + 1;
        if row.seq != number {
            status
                .problems
                .push(format!("ledger gap: row {number} has seq {}", row.seq));
            break;
        }
        if row.from_version != version || row.to_version != version + 1 {
            status.problems.push(format!(
                "ledger gap at {}: {} -> {} does not follow version {version}",
                row.id, row.from_version, row.to_version
            ));
            break;
        }
        if !KINDS.contains(&row.kind.as_str()) {
            status
                .problems
                .push(format!("{}: unknown kind {}", row.id, repr(&row.kind)));
        }
        let known = usize::try_from(row.to_version - 1)
            .ok()
            .and_then(|at| LEDGER.get(at));
        if let Some((id, checksum)) = known {
            if *id != row.id {
                status.problems.push(format!(
                    "version {} was reached by {}, but this Mentis declares {} for it",
                    row.to_version,
                    repr(&row.id),
                    repr(id)
                ));
            } else if *checksum != row.checksum {
                status.problems.push(format!(
                    "{}: ledger checksum {} does not match the declared definition {}",
                    row.id,
                    short(&row.checksum),
                    short(checksum)
                ));
            }
        }
        version = row.to_version;
    }
    status.version = Some(version);
    let min_reader = rows.iter().map(|row| row.min_reader).max().unwrap_or(0);
    status.min_reader = Some(min_reader);

    // EVIDENCE: one schema-migrated act per ledger row, and no other
    if tables.contains("operational") {
        let mut acts = BTreeMap::new();
        let mut statement = conn.prepare(EVIDENCE_SQL)?;
        let mut found = statement.query(["schema-migrated"])?;
        while let Some(row) = found.next()? {
            let id: String = row.get(0)?;
            let detail = match row.get::<_, rusqlite::types::Value>(1)? {
                rusqlite::types::Value::Text(text) => pyjson::loads(&text),
                rusqlite::types::Value::Blob(bytes) => String::from_utf8(bytes)
                    .ok()
                    .and_then(|text| pyjson::loads(&text)),
                _ => None,
            };
            // what doesn't parse describes nothing: Python's `{}`
            acts.insert(id, detail.unwrap_or(Py::Dict(Vec::new())));
        }
        let mut named = BTreeSet::new();
        for row in &rows {
            named.insert(row.operational_ref.as_str());
            match acts.get(&row.operational_ref) {
                None | Some(Py::None) => status.problems.push(format!(
                    "ledger row {} names operational record {} as its evidence and there is no \
                     such schema-migrated act",
                    row.id, row.operational_ref
                )),
                Some(detail) => {
                    if detail.get("migration").and_then(Py::as_str) != Some(row.id.as_str())
                        || !equals_int(detail.get("ledger_seq"), row.seq)
                        || detail.get("checksum").and_then(Py::as_str)
                            != Some(row.checksum.as_str())
                    {
                        status.problems.push(format!(
                            "the schema-migrated act {} does not describe ledger row {}",
                            row.operational_ref, row.id
                        ));
                    }
                }
            }
        }
        for id in acts.keys().filter(|id| !named.contains(id.as_str())) {
            status
                .problems
                .push(format!("schema-migrated act {id} has no ledger row"));
        }
    } else {
        status
            .problems
            .push("no operational table to hold the ledger's evidence".into());
    }

    let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
    let triggers = names(conn, "trigger")?;
    let missing: Vec<&str> = required_triggers(&ids)
        .into_iter()
        .filter(|name| !triggers.contains(*name))
        .collect();
    if !missing.is_empty() {
        status.problems.push(format!(
            "append-only triggers missing: {}",
            missing.join(", ")
        ));
    }
    if ids.contains(&"0004-entry-fts") {
        let missing: Vec<&str> = ["entry_fts", "entry_fts_trigram"]
            .into_iter()
            .filter(|name| !tables.contains(*name))
            .collect();
        if !missing.is_empty() {
            status.problems.push(format!(
                "derived full-text index missing: {}",
                missing.join(", ")
            ));
        }
    }

    if user_version != MIRROR_BASE + version {
        if user_version == LEGACY_USER_VERSION {
            status.legacy_open = true;
            if min_reader > LEGACY_READER {
                status.problems.push(format!(
                    "a release older than the schema ledger opened this Brain (user_version \
                     reset to 1), and the Brain needs a reader of at least {min_reader}: that \
                     release could not use it safely and may have written to it"
                ));
            } else {
                status.warnings.push(
                    "a release older than the schema ledger opened this Brain since its last \
                     migration (user_version reset to 1). Every change so far is additive, so it \
                     did no harm. Run `python -m mentis.brain reconcile <brain>` to record it"
                        .into(),
                );
            }
        } else {
            status.problems.push(format!(
                "user_version is {user_version}; the ledger at version {version} implies {}",
                MIRROR_BASE + version
            ));
        }
    }

    let target = READER_VERSION;
    status.state = if !status.problems.is_empty() {
        SchemaState::NeedsAttention
    } else if version == target || (version > target && min_reader <= target) {
        if status.warnings.is_empty() {
            SchemaState::Open
        } else {
            SchemaState::OpenWithWarning
        }
    } else if version < target {
        SchemaState::NeedsMigrate
    } else {
        SchemaState::NeedsNewer
    };
    Ok(status)
}

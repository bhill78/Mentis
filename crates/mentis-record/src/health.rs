//! `python -m mentis.brain {status,verify,inspect}` without Python: the same answers, key for key.
//! Nothing here writes, creates or repairs anything.

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Component, Path, PathBuf};

use rusqlite::Connection;
use rusqlite::types::Value as Sql;

use crate::inspect::{SchemaState, SchemaStatus};
use crate::lock::{NotTaken, OpenLock};
use crate::pyjson::{self, Py};
use crate::{CORPUS_DB, ChainReport, ChainVerifier, Chains, ErasureBroken, LEDGER, RESTORING};

const MIRROR_BASE: i64 = 1_000_000;
/// `corpus.store.CORPUS_VERSION`.
const CORPUS_VERSION: i64 = 1;
/// `bootstrap.baseline`'s name for the owner Participant.
const OWNER_ABOUT: &str = "the owner";
const BACKUP_MANIFEST: &str = "BACKUP.json";
const BACKUP_KINDS: [&str; 2] = ["local-recovery", "portable"];
const BACKUPS_DIR: &str = "backups";
const CHAIN_NOTE: &str = "tamper-evident, not tamper-proof: this detects editing under the chain, \
not rewriting of the chain itself. Removing a tail, or recomputing from an edited row onwards, \
produces a consistent chain. Compare `head` with a value kept outside this file to close those.";

/// The indexes each migration declares and drops (`migrations.declared_indexes`), by the id the
/// ledger records: only a row with this build's own checksum counts.
const INDEXES: [(&str, &[&str], &[&str]); 9] = [
    (
        "0001-adopt",
        &[
            "idx_entry_family",
            "idx_entry_definition",
            "idx_entry_link_to",
            "idx_entry_link_from",
            "idx_delivery_execution",
            "idx_delivery_participant",
            "idx_operational_turn",
            "idx_operational_actor",
            "idx_operational_conversation",
            "idx_operational_execution",
            "idx_operational_caused_by",
            "idx_entry_admission_source",
        ],
        &[],
    ),
    (
        "0002-erasure",
        &[
            "idx_erasure_deletion",
            "idx_ref_index_target",
            "idx_ref_index_src",
        ],
        &[],
    ),
    ("0003-operational-act-index", &["idx_operational_act"], &[]),
    ("0004-entry-fts", &["idx_entry_link_relation"], &[]),
    ("0005-entry-fts-plan", &[], &["idx_entry_link_relation"]),
    ("0006-entry-fts-upkeep", &["idx_entry_vocabulary"], &[]),
    ("0007-recall-index", &["idx_recall_entry_unmeasured"], &[]),
    ("0008-find-grams", &["idx_entry_gram_seq"], &[]),
    ("0009-find-grams-split", &[], &[]),
];

/// Why there is no answer, and with which of `mentis.brain`'s exit statuses.
#[derive(Debug)]
pub enum NoAnswer {
    /// Exit 2: `<command> refused: <why>`.
    Refused(String),
    /// Exit 1: it could not be done; Python ends with a traceback here.
    Failed(String),
}

impl fmt::Display for NoAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(why) | Self::Failed(why) => f.write_str(why),
        }
    }
}

impl From<rusqlite::Error> for NoAnswer {
    fn from(error: rusqlite::Error) -> Self {
        Self::Failed(error.to_string())
    }
}

/// `brainlock.refuse_if_restoring`'s words, if a restore of `root` is unfinished.
fn restoring(root: &Path) -> Option<String> {
    let marker = root.join(RESTORING);
    if !marker.exists() {
        return None;
    }
    let quarantine = std::fs::read_to_string(marker)
        .ok()
        .and_then(|text| pyjson::loads(&text))
        .and_then(|held| held.get("quarantine_id").cloned())
        .filter(Py::truthy)
        .and_then(|id| id.as_str().map(|id| format!(" (quarantine {id})")))
        .unwrap_or_default();
    Some(format!(
        "the Brain at {} is in the middle of an interrupted restore{quarantine}. Nothing may \
         open or create it until the restore is resumed or reversed: `mentis backup resume \
         --brain <brain> --id <quarantine id> [--reverse]`",
        root.display()
    ))
}

fn names(conn: &Connection, kind: &str) -> rusqlite::Result<BTreeSet<String>> {
    conn.prepare("SELECT name FROM sqlite_master WHERE type = ?1")?
        .query_map([kind], |row| row.get(0))?
        .collect()
}

fn py(value: Sql) -> Py {
    match value {
        Sql::Null => Py::None,
        Sql::Integer(n) => Py::int(n),
        Sql::Real(n) => Py::Float(n),
        Sql::Text(text) => Py::Str(text),
        Sql::Blob(bytes) => Py::Str(String::from_utf8_lossy(&bytes).into_owned()),
    }
}

const LEDGER_COLUMNS: [&str; 11] = [
    "seq",
    "id",
    "from_version",
    "to_version",
    "kind",
    "min_reader",
    "checksum",
    "applied_by",
    "applied_at",
    "upgrade_id",
    "operational_ref",
];

/// `Status.ledger`: the rows as Python's `dict`s.
fn ledger_rows(conn: &Connection) -> rusqlite::Result<Vec<Py>> {
    if !names(conn, "table")?.contains("schema_migration") {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT {} FROM schema_migration ORDER BY seq",
        LEDGER_COLUMNS.join(", ")
    );
    conn.prepare(&sql)?
        .query_map([], |row| {
            let mut fields = Vec::with_capacity(LEDGER_COLUMNS.len());
            for (at, name) in LEDGER_COLUMNS.iter().enumerate() {
                fields.push(((*name).to_owned(), py(row.get::<_, Sql>(at)?)));
            }
            Ok(Py::Dict(fields))
        })?
        .collect()
}

fn text_of<'a>(row: &'a Py, name: &str) -> &'a str {
    row.get(name).and_then(Py::as_str).unwrap_or("")
}

/// `Status.explain(root)`.
fn explain(status: &SchemaStatus, ledger: &[Py], root: &str) -> String {
    let at = format!(" at {root}");
    let version = status.version.map_or("None".into(), |v| v.to_string());
    match status.state {
        SchemaState::Open => format!("Brain{at} is at schema version {version}"),
        SchemaState::OpenWithWarning => format!(
            "Brain{at} is at schema version {version}, with a warning: {}",
            status.warnings.join("; ")
        ),
        SchemaState::Unadopted => format!(
            "Brain{at} predates the schema ledger and is opened read-only. Run `python -m \
             mentis.migrate \"{root}\" --plan`, then `--apply`, to adopt it"
        ),
        SchemaState::NeedsMigrate => {
            let held: BTreeSet<&str> = ledger.iter().map(|row| text_of(row, "id")).collect();
            if (held.contains("0004-entry-fts") || held.contains("0005-entry-fts-plan"))
                && !held.contains("0006-entry-fts-upkeep")
            {
                // No native command rewrites those files yet.
                format!(
                    "Brain{at} ran 0004-entry-fts without 0006-entry-fts-upkeep and is not \
                     opened for writing: its search index would keep erased words in its files. \
                     Repair, with the server stopped: `python -m mentis.migrate \"{root}\" \
                     --apply`, then `python -m mentis.brain remediate-erasure \"{root}\"`"
                )
            } else {
                format!(
                    "Brain{at} is at schema version {version}; this Mentis needs {}. It is \
                     opened read-only. Run `mentis brain migrate --brain \"{root}\"`",
                    LEDGER.len()
                )
            }
        }
        SchemaState::NeedsNewer => format!(
            "Brain{at} is at schema version {version} and needs a reader of at least {}; this \
             Mentis is {}. It needs a newer Mentis",
            status.min_reader.map_or("None".into(), |v| v.to_string()),
            LEDGER.len()
        ),
        SchemaState::NeedsAttention => crate::inspect::explain_attention(root, &status.problems),
    }
}

fn strings(items: &[String]) -> Py {
    Py::List(items.iter().map(|item| Py::str(item.as_str())).collect())
}

fn number(value: Option<i64>) -> Py {
    value.map_or(Py::None, Py::int)
}

fn writable(state: SchemaState) -> bool {
    matches!(state, SchemaState::Open | SchemaState::OpenWithWarning)
}

/// `Status.as_dict()`.
fn as_dict(status: &SchemaStatus, ledger: Vec<Py>) -> Py {
    pyjson::dict([
        ("state", Py::str(status.state.name())),
        ("target", Py::int(LEDGER.len())),
        ("version", number(status.version)),
        ("min_reader", number(status.min_reader)),
        ("user_version", Py::int(status.user_version)),
        ("ledger", Py::List(ledger)),
        ("problems", strings(&status.problems)),
        ("warnings", strings(&status.warnings)),
        ("legacy_open", Py::Bool(status.legacy_open)),
        ("writable", Py::Bool(writable(status.state))),
        (
            "expected_user_version",
            number(status.version.map(|version| MIRROR_BASE + version)),
        ),
    ])
}

struct Found {
    status: SchemaStatus,
    ledger: Vec<Py>,
}

/// `migrations.status_of(root)`.
fn status_of(root: &Path) -> Result<Found, NoAnswer> {
    if let Some(why) = restoring(root) {
        return Err(NoAnswer::Refused(why));
    }
    let db = root.join(CORPUS_DB);
    if !db.is_file() {
        return Err(NoAnswer::Refused(format!("no Brain at {}", root.display())));
    }
    let conn = crate::open::looking(&db)?;
    Ok(Found {
        status: crate::inspect::inspect(&conn)?,
        ledger: ledger_rows(&conn)?,
    })
}

/// `mentis brain status`: the answer, and whether this release would write the Brain (exit 0).
pub fn brain_status(root: &Path) -> Result<(Py, bool), NoAnswer> {
    let found = status_of(root)?;
    let said = explain(&found.status, &found.ledger, &root.display().to_string());
    let writes = writable(found.status.state);
    let mut out = as_dict(&found.status, found.ledger);
    out.set("explain", Py::Str(said));
    Ok((out, writes))
}

fn missing_indexes(ledger: &[Py], have: &BTreeSet<String>) -> Vec<String> {
    let mut declared = BTreeSet::new();
    for row in ledger {
        let id = text_of(row, "id");
        let known = LEDGER
            .iter()
            .any(|(known, sum)| *known == id && *sum == text_of(row, "checksum"));
        if !known {
            continue;
        }
        if let Some((_, made, gone)) = INDEXES.iter().find(|(name, ..)| *name == id) {
            declared.extend(made.iter().copied());
            for name in gone.iter() {
                declared.remove(name);
            }
        }
    }
    declared
        .into_iter()
        .filter(|name| !have.contains(*name))
        .map(str::to_owned)
        .collect()
}

fn broken_row(broken: &crate::ChainBreak) -> Py {
    pyjson::dict([
        ("seq", Py::int(broken.seq)),
        ("id", Py::opt_str(broken.id.as_deref())),
        ("why", Py::str(broken.why)),
    ])
}

/// `Store.verify_chain()`'s answer.
fn chain_answer(report: &ChainReport) -> Py {
    let streams = report
        .tables
        .iter()
        .map(|table| {
            (
                table.table.to_string(),
                pyjson::dict([
                    ("rows", Py::int(table.rows)),
                    ("chained", Py::int(table.chained)),
                    ("before_the_chain", Py::int(table.before_the_chain)),
                    ("head", Py::opt_str(table.head.as_deref())),
                    (
                        "broken_at",
                        table.broken_at.as_ref().map_or(Py::None, broken_row),
                    ),
                    ("erased", Py::int(table.erased)),
                ]),
            )
        })
        .collect();
    let erasures = &report.erasures;
    let broken = match &erasures.broken {
        None => Py::None,
        Some(ErasureBroken::Act { deletion, why }) => pyjson::dict([
            ("deletion", Py::str(deletion.clone())),
            ("why", Py::str(*why)),
        ]),
        Some(ErasureBroken::Row { table, id, why }) => pyjson::dict([
            ("table", Py::str(table.clone())),
            ("id", Py::str(id.clone())),
            ("why", Py::str(*why)),
        ]),
    };
    pyjson::dict([
        ("intact", Py::Bool(report.intact())),
        ("streams", Py::Dict(streams)),
        (
            "erasures",
            pyjson::dict([
                ("acts", Py::int(erasures.acts)),
                ("rows", Py::int(erasures.rows)),
                ("pending", Py::int(erasures.pending)),
                ("broken", broken),
            ]),
        ),
        (
            "chained_from_first_row",
            Py::Bool(report.chained_from_first_row),
        ),
        ("note", Py::str(CHAIN_NOTE)),
    ])
}

/// Whether every chained table the Brain has carries its hash columns.
fn chained(conn: &Connection, tables: &BTreeSet<String>) -> rusqlite::Result<bool> {
    for table in ["entry", "operational", "delivery"] {
        if !tables.contains(table) {
            continue;
        }
        let held: i64 = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name IN ('prev_hash', 'hash')",
            [table],
            |row| row.get(0),
        )?;
        if held != 2 {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `mentis-corpus.json` under `at`: what its `corpus_version` says, or `None` without one.
fn marker(at: &Path) -> Py {
    let text = match std::fs::read_to_string(at.join("mentis-corpus.json")) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Py::None,
        Err(error) => {
            return pyjson::dict([("error", Py::str(format!("OSError: {error}")))]);
        }
    };
    let Some(held) = pyjson::loads(&text).filter(Py::is_dict) else {
        return pyjson::dict([("error", Py::str("ValueError: not a JSON object"))]);
    };
    let version = held.get("corpus_version").cloned().unwrap_or(Py::None);
    let known = match &version {
        Py::Int(digits) => digits
            .parse::<i64>()
            .map_or(digits.starts_with('-'), |v| v <= CORPUS_VERSION),
        Py::Bool(_) => true,
        _ => false,
    };
    pyjson::dict([("corpus_version", version), ("known", Py::Bool(known))])
}

/// `mentis brain verify`: the answer, and whether the Brain is sound (exit 0).
pub fn brain_verify(root: &Path) -> Result<(Py, bool), NoAnswer> {
    if let Some(why) = restoring(root) {
        return Err(NoAnswer::Refused(why));
    }
    let shown = root.display().to_string();
    let db = root.join(CORPUS_DB);
    if !db.is_file() {
        return Err(NoAnswer::Refused(format!(
            "no Brain at {shown}. Opening never creates one: create it with `mentis brain \
             create --config <configuration file>`"
        )));
    }
    let _lock = OpenLock::shared(root).map_err(|why| match why {
        NotTaken::Exclusive => NoAnswer::Refused(format!(
            "the Brain at {shown} is being migrated, reconciled or restored; open it when that \
             has finished"
        )),
        NotTaken::Failed(error) => NoAnswer::Failed(error.to_string()),
    })?;
    let conn = crate::open::looking(&db)?;
    let status = crate::inspect::inspect(&conn)?;
    let ledger = ledger_rows(&conn)?;
    if let Some(corpus) = corpus_id(&conn)?
        && let Some(words) = crate::deletions::problems(&conn, root, &corpus)
    {
        let mut problems = status.problems.clone();
        problems.push(words);
        return Err(NoAnswer::Failed(format!(
            "Brain at {shown} is NOT OPENED, for reading or writing: {}",
            problems.join("; ")
        )));
    }
    let integrity: Vec<String> = conn
        .prepare("PRAGMA integrity_check")?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let mut violations = 0usize;
    {
        let mut statement = conn.prepare("PRAGMA foreign_key_check")?;
        let mut rows = statement.query([])?;
        while rows.next()?.is_some() {
            violations += 1;
        }
    }
    let tables = names(&conn, "table")?;
    let report = if tables.contains("entry") && chained(&conn, &tables)? {
        let reader =
            crate::open::unchecked(root).map_err(|why| NoAnswer::Failed(why.to_string()))?;
        Some(
            Chains
                .verify_report(&reader)
                .map_err(|why| NoAnswer::Failed(why.to_string()))?,
        )
    } else {
        None
    };
    let triggers: Vec<String> = names(&conn, "trigger")?.into_iter().collect();
    let lacking = missing_indexes(&ledger, &names(&conn, "index")?);
    drop(conn);

    let markers = [
        ("brain", marker(root)),
        ("instances", marker(&root.join("instances"))),
    ];
    let mut problems = status.problems.clone();
    if integrity != ["ok"] {
        let first: Vec<String> = integrity
            .iter()
            .take(5)
            .map(|line| pyjson::repr(line).unwrap_or_else(|| format!("'{line}'")))
            .collect();
        problems.push(format!("integrity_check: [{}]", first.join(", ")));
    }
    if violations > 0 {
        problems.push(format!("foreign_key_check: {violations} violation(s)"));
    }
    if let Some(report) = report.as_ref().filter(|report| !report.intact()) {
        let broken = report
            .tables
            .iter()
            .filter_map(|table| {
                let broken = table.broken_at.as_ref()?;
                Some((table.table.to_string(), broken_row(broken)))
            })
            .collect();
        problems.push(format!("hash chain broken: {}", Py::Dict(broken).dumps()));
    }
    for (name, held) in &markers {
        if held.get("known") == Some(&Py::Bool(false)) {
            let version = held.get("corpus_version").cloned().unwrap_or(Py::None);
            problems.push(format!(
                "{name} marker corpus_version {} is newer than this Mentis knows",
                match version {
                    Py::None => "None".into(),
                    other => other.dumps(),
                }
            ));
        }
    }
    if !lacking.is_empty() {
        problems.push(format!(
            "derived indexes the ledger's migrations declare are missing: {}. They hold nothing \
             the record does not; re-create them with `python -m mentis.brain rebuild-derived \
             \"{shown}\"`",
            lacking.join(", ")
        ));
    }
    let sound = problems.is_empty() && writable(status.state);
    let said = explain(&status, &ledger, &shown);
    let answer = pyjson::dict([
        ("brain", Py::str(shown.as_str())),
        ("status", as_dict(&status, ledger)),
        ("explain", Py::Str(said)),
        ("integrity_check", strings(&integrity)),
        ("foreign_key_violations", Py::int(violations)),
        ("chain", report.as_ref().map_or(Py::None, chain_answer)),
        ("triggers", strings(&triggers)),
        ("markers", pyjson::dict(markers)),
        ("missing_indexes", strings(&lacking)),
        ("ok", Py::Bool(sound)),
        ("problems", strings(&problems)),
    ]);
    Ok((answer, sound))
}

fn corpus_id(conn: &Connection) -> rusqlite::Result<Option<String>> {
    let tables = names(conn, "table")?;
    if !tables.contains("corpus") || !tables.contains("operational") {
        return Ok(None);
    }
    let mut statement = conn.prepare("SELECT corpus_id FROM corpus")?;
    let mut rows = statement.query([])?;
    match rows.next()? {
        Some(row) => row.get(0),
        None => Ok(None),
    }
}

/// `os.path.abspath`: absolute, with `.` and `..` resolved by name alone.
pub fn abspath(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn folders(path: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(path)
        .map(|listing| {
            listing
                .filter_map(|entry| Some(entry.ok()?.path()))
                .collect()
        })
        .unwrap_or_default()
}

/// `brain.inspect.backup_reason`: why a folder is a backup of a Brain rather than a Brain.
fn backup_reason(folder: &Path) -> Option<String> {
    let manifest = |at: &Path| at.join(BACKUP_MANIFEST).is_file();
    if !folder.is_dir() {
        return None;
    }
    if manifest(folder) {
        return Some(format!("it holds {BACKUP_MANIFEST}"));
    }
    let name = file_name(folder);
    let parent = folder.parent().unwrap_or(folder);
    let grand = parent.parent().map(file_name).unwrap_or_default();
    let base = name.strip_suffix(".partial").unwrap_or(&name);
    if grand.to_lowercase() == BACKUPS_DIR
        && BACKUP_KINDS
            .iter()
            .any(|kind| base.ends_with(&format!("-{kind}")))
    {
        return Some(format!(
            "it is a backup's folder ({BACKUPS_DIR}/{}/{name})",
            file_name(parent)
        ));
    }
    let here = name.to_lowercase() == BACKUPS_DIR;
    let under = file_name(parent).to_lowercase() == BACKUPS_DIR;
    if (here || under)
        && folders(folder).iter().any(|child| {
            child.is_dir()
                && (manifest(child) || (here && folders(child).iter().any(|g| manifest(g))))
        })
    {
        return Some(format!("it is a folder of backups ({name})"));
    }
    None
}

/// The owner aliases the Brain records, and its Entry count.
fn owners_and_records(db: &Path) -> rusqlite::Result<(Vec<Py>, i64)> {
    let conn = crate::open::looking(db)?;
    let bodies: Vec<Sql> = conn
        .prepare(
            "SELECT body FROM entry WHERE def_name = 'participant' AND family = 'entry' AND \
             link_relation IS NULL ORDER BY seq",
        )?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let count = conn.query_row("SELECT COUNT(*) FROM entry", [], |row| row.get(0))?;
    let owners = bodies
        .into_iter()
        .filter_map(|body| match body {
            Sql::Text(text) => pyjson::loads(&text),
            _ => None,
        })
        .filter(|body| body.get("about").and_then(Py::as_str) == Some(OWNER_ABOUT))
        .filter_map(|body| body.get("alias").filter(|alias| alias.truthy()).cloned())
        .collect();
    Ok((owners, count))
}

/// What a folder holds (`brain.inspect.inspect`, installer plan S5; the desktop app reads it).
pub struct Inspection {
    pub answer: Py,
    /// Exit 0; otherwise 2.
    pub usable: bool,
    /// `inspect.words`, the answer without `--json`.
    pub words: String,
}

pub fn brain_inspect(folder: &Path) -> Inspection {
    let folder = abspath(folder);
    let shown = folder.display().to_string();
    let db = folder.join(CORPUS_DB);
    let mut out = pyjson::dict([
        ("folder", Py::str(shown.as_str())),
        ("is_brain", Py::Bool(false)),
        ("is_backup", Py::Bool(false)),
        ("usable", Py::Bool(false)),
        ("schema", Py::None),
        ("backup_first", Py::Bool(false)),
        ("owner", Py::None),
        ("owners", Py::List(Vec::new())),
        ("records", Py::None),
        ("version", Py::None),
        ("min_reader", Py::None),
        ("target", Py::int(LEDGER.len())),
        ("state", Py::None),
        ("explain", Py::str("")),
    ]);
    look(&folder, &shown, &db, &mut out);
    let usable = out.get("usable") == Some(&Py::Bool(true));
    let words = words(&out);
    Inspection {
        answer: out,
        usable,
        words,
    }
}

fn look(folder: &Path, shown: &str, db: &Path, out: &mut Py) {
    if !folder.is_dir() {
        out.set(
            "explain",
            Py::str(format!("There is no folder at {shown}.")),
        );
        return;
    }
    if let Some(why) = backup_reason(folder) {
        // Never usable, whatever its corpus.db would say: serving it would change it.
        out.set("is_backup", Py::Bool(true));
        out.set("schema", Py::str("backup"));
        out.set("is_brain", Py::Bool(db.is_file()));
        out.set(
            "explain",
            Py::str(format!(
                "{shown} is a backup of a Brain ({why}), not a Brain to use: serving it would \
                 change it, and it would no longer restore. Choose the Brain itself, or restore \
                 the backup first."
            )),
        );
        return;
    }
    if !db.is_file() {
        out.set(
            "explain",
            Py::str(format!(
                "{shown} is not a Mentis Brain: it holds no {CORPUS_DB}."
            )),
        );
        return;
    }
    let found = match status_of(folder) {
        Ok(found) => found,
        Err(NoAnswer::Failed(why)) => {
            out.set(
                "explain",
                Py::str(format!(
                    "{shown} is not a Mentis Brain: its {CORPUS_DB} cannot be read as a \
                     database ({why})."
                )),
            );
            return;
        }
        Err(NoAnswer::Refused(why)) => {
            out.set("is_brain", Py::Bool(true));
            out.set("schema", Py::str("needs-attention"));
            out.set("explain", Py::str(format!("BrainBusy: {why}")));
            return;
        }
    };
    let status = &found.status;
    out.set("is_brain", Py::Bool(true));
    out.set("state", Py::str(status.state.name()));
    out.set("version", number(status.version));
    out.set("min_reader", number(status.min_reader));
    let mut said = explain(status, &found.ledger, shown);
    let mut schema = match status.state {
        SchemaState::NeedsNewer => "too-new",
        SchemaState::NeedsAttention => "needs-attention",
        SchemaState::Unadopted | SchemaState::NeedsMigrate => "will-upgrade",
        _ if status.legacy_open => "will-upgrade",
        _ => "compatible",
    };
    if schema == "will-upgrade" {
        out.set("backup_first", Py::Bool(true));
    }
    match owners_and_records(db) {
        Ok((owners, records)) => {
            out.set("owner", owners.first().cloned().unwrap_or(Py::None));
            out.set("owners", Py::List(owners));
            out.set("records", Py::int(records));
        }
        // An unadopted Brain may predate a column; its schema state stands.
        Err(error) => said.push_str(&format!(
            " (its owner and records could not be read: {error})"
        )),
    }
    // A Brain missing deletions its ledger lists is not opened by Mentis.
    let missing = crate::open::looking(db)
        .and_then(|conn| match corpus_id(&conn)? {
            Some(corpus) => crate::deletions::missing(&conn, folder, &corpus),
            None => Ok(Ok(Vec::new())),
        })
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    if !missing.is_empty() {
        schema = "needs-attention";
        out.set("state", Py::str("deletions-not-held"));
        said = format!(
            "Mentis will not open this Brain: {}",
            crate::deletions::words(folder, &missing)
        );
        out.set(
            "deletions_missing",
            Py::List(missing.into_iter().map(|m| m.row()).collect()),
        );
    }
    out.set("schema", Py::str(schema));
    out.set(
        "usable",
        Py::Bool(matches!(schema, "compatible" | "will-upgrade")),
    );
    out.set("explain", Py::Str(said));
}

fn words(out: &Py) -> String {
    let said = text_of(out, "explain");
    if out.get("is_brain") != Some(&Py::Bool(true)) || out.get("is_backup") == Some(&Py::Bool(true))
    {
        return said.to_owned();
    }
    let head = match text_of(out, "schema") {
        "compatible" => "a Mentis Brain this release uses as it is",
        "will-upgrade" => "a Mentis Brain this release brings up to date, taking a backup first",
        "too-new" => "a Mentis Brain that needs a newer Mentis",
        _ => "a Mentis Brain that needs attention",
    };
    let owner = match out.get("owner").and_then(Py::as_str) {
        Some(owner) => owner,
        None => "(none recorded)",
    };
    let records = match out.get("records") {
        Some(Py::Int(count)) => count.as_str(),
        _ => "?",
    };
    format!(
        "{}: {head}.\n  owner: {owner}\n  records: {records}\n  {said}",
        text_of(out, "folder")
    )
}

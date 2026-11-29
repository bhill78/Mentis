//! Python-compatible local-recovery and portable Brain backups.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};

use crate::write::{Writer, WriterConfig};
use crate::{Brain, BrainOpener, CHAINED_TABLES, CORPUS_DB, ChainVerifier, Chains, LEDGER};

const FORMAT: u32 = 1;
pub(crate) const MANIFEST: &str = "BACKUP.json";
const PARTIAL: &str = ".partial";
pub(crate) const AUX: [&str; 3] = ["instances", "mentis-corpus.json", "presentation"];
pub(crate) const STORE: [&str; 2] = ["artifacts", "sha256"];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackupKind {
    LocalRecovery,
    Portable,
}

impl BackupKind {
    fn name(self) -> &'static str {
        match self {
            BackupKind::LocalRecovery => "local-recovery",
            BackupKind::Portable => "portable",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BackupCreated {
    pub path: PathBuf,
    pub id: String,
    pub kind: BackupKind,
    pub corpus_id: String,
    pub stored_files: usize,
    pub unnamed_stored_files: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BackupCheck {
    pub usable: bool,
    pub intact: bool,
    pub problems: Vec<String>,
    pub live_store_problems: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum BackupRefused {
    Exists { path: String },
    Invalid { detail: String },
    Failed { detail: String },
}

impl fmt::Display for BackupRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BackupRefused::Exists { path } => {
                write!(
                    f,
                    "{path} already exists; a backup never writes over anything"
                )
            }
            BackupRefused::Invalid { detail } | BackupRefused::Failed { detail } => {
                f.write_str(detail)
            }
        }
    }
}

impl std::error::Error for BackupRefused {}

fn failed(error: impl fmt::Display) -> BackupRefused {
    BackupRefused::Failed {
        detail: error.to_string(),
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct FileFact {
    size: u64,
    sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct StoredFact {
    digest: String,
    size: Option<u64>,
}

/// Create a backup at `dest`, using the writer task's stepped SQLite copy. `dest.partial` exists
/// until every byte verifies and is then renamed to `dest`.
pub fn create_backup(
    root: &Path,
    dest: &Path,
    kind: BackupKind,
) -> Result<BackupCreated, BackupRefused> {
    let partial = partial_of(dest)?;
    if dest.exists() {
        return Err(BackupRefused::Exists {
            path: dest.display().to_string(),
        });
    }
    if partial.exists() {
        return Err(BackupRefused::Exists {
            path: partial.display().to_string(),
        });
    }
    let parent = partial
        .parent()
        .ok_or_else(|| failed("the backup has no parent directory"))?;
    fs::create_dir_all(parent).map_err(failed)?;
    fs::create_dir(&partial).map_err(failed)?;
    let made = (|| {
        let (writer, task) =
            Writer::open(root, WriterConfig::default()).map_err(|why| failed(why.to_string()))?;
        let corpus_id = writer.corpus_id().to_owned();
        writer
            .backup_to(&partial.join(CORPUS_DB))
            .map_err(|why| failed(why.to_string()))?;
        for name in AUX {
            let source = root.join(name);
            if source.exists() {
                copy_item(&source, &partial.join(name))?;
            }
        }
        drop(writer);
        task.join();

        let copied_db = partial.join(CORPUS_DB);
        let conn = Connection::open(&copied_db).map_err(failed)?;
        conn.pragma_update(None, "journal_mode", "DELETE")
            .map_err(failed)?;
        let (referenced, purged) = stored_sets(&conn)?;
        let tables = heads(&conn)?;
        let min_reader: i64 = conn
            .query_row("SELECT MAX(min_reader) FROM schema_migration", [], |row| {
                row.get(0)
            })
            .map_err(failed)?;
        let user_version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(failed)?;
        drop(conn);

        let mut stored = Vec::new();
        let mut problems = Vec::new();
        for digest in &referenced {
            let source = stored_path(root, digest);
            let fact = match file_fact(&source) {
                Ok(fact) if fact.sha256 == *digest => Some(fact),
                Ok(_) => {
                    problems.push(format!("stored file {digest} is corrupt in the live Brain"));
                    None
                }
                Err(_) => {
                    problems.push(format!("stored file {digest} is missing in the live Brain"));
                    None
                }
            };
            stored.push(StoredFact {
                digest: digest.clone(),
                size: fact.as_ref().map(|f| f.size),
            });
            if kind == BackupKind::Portable
                && let Some(_) = fact
            {
                copy_stored(root, &partial, digest)?;
            }
        }

        let mut unnamed = Vec::new();
        let mut not_carried = Vec::new();
        let mut purged_left_out = Vec::new();
        if kind == BackupKind::Portable {
            for item in store_contents(root)? {
                match item {
                    StoreItem::Digest(digest, _fact) if purged.contains(&digest) => {
                        purged_left_out.push(digest)
                    }
                    StoreItem::Digest(digest, fact) if !referenced.contains(&digest) => {
                        copy_stored(root, &partial, &digest)?;
                        unnamed.push(StoredFact {
                            digest,
                            size: Some(fact.size),
                        });
                    }
                    StoreItem::Digest(_, _) => {}
                    StoreItem::Other(path, size, why) => not_carried.push(json!({
                        "file": path, "size": size, "why": why
                    })),
                }
            }
        }
        unnamed.sort_by(|a, b| a.digest.cmp(&b.digest));
        purged_left_out.sort();

        let files = item_manifest(&partial)?;
        let created = now()?;
        let id = format!("bk-{}", random_hex()?);
        let marker_corpus_id = marker_id(root);
        let db_sha256 = file_fact(&copied_db)?.sha256;
        let mut document = json!({
            "format": FORMAT,
            "id": id,
            "kind": kind.name(),
            "corpus_id": corpus_id,
            "marker_corpus_id": marker_corpus_id,
            "brain": root.to_string_lossy(),
            "created_at": created,
            "created_at_utc": created.to_string(),
            "code": {"component": "mentis-record", "language": "rust"},
            "ledger": {
                "state": "open", "version": LEDGER.len(), "min_reader": min_reader,
                "user_version": user_version
            },
            "db_sha256": db_sha256,
            "tables": tables,
            "stored_files": stored,
            "items": carried_items(&partial),
            "files": files,
        });
        if kind == BackupKind::Portable {
            document["unnamed_stored_files"] = serde_json::to_value(&unnamed).unwrap();
            document["purged_stored_files_left_out"] = json!(purged_left_out);
            document["stored_files_not_carried"] = json!(not_carried);
        }
        write_manifest(&partial, &document)?;
        let check = verify_backup_as(&partial, Some(root), true)?;
        problems.extend(check.problems);
        problems.extend(check.live_store_problems);
        problems.sort();
        problems.dedup();
        if !problems.is_empty() {
            return Err(BackupRefused::Invalid {
                detail: format!(
                    "the backup did not verify and was removed: {}",
                    problems.join("; ")
                ),
            });
        }
        document["creation_checks"] = json!({
            "usable": true, "problems": [], "checked_at": now()?.to_string(),
            "portable_copy": if kind == BackupKind::Portable { json!({"copied": stored.len() + unnamed.len()}) } else { Json::Null }
        });
        write_manifest(&partial, &document)?;
        fs::rename(&partial, dest).map_err(failed)?;
        Ok(BackupCreated {
            path: dest.to_path_buf(),
            id,
            kind,
            corpus_id,
            stored_files: stored.len(),
            unnamed_stored_files: unnamed.len(),
        })
    })();
    if made.is_err() && partial.is_dir() {
        let _ = fs::remove_dir_all(&partial);
    }
    made
}

/// Verify the backup itself and, for local-recovery, the referenced files in `live_brain`.
pub fn verify_backup(
    backup: &Path,
    live_brain: Option<&Path>,
) -> Result<BackupCheck, BackupRefused> {
    verify_backup_as(backup, live_brain, false)
}

fn verify_backup_as(
    backup: &Path,
    live_brain: Option<&Path>,
    creating: bool,
) -> Result<BackupCheck, BackupRefused> {
    let mut problems = Vec::new();
    let mut live_store_problems = Vec::new();
    if !creating && backup.to_string_lossy().ends_with(PARTIAL) {
        problems.push("the backup was never completed (.partial)".into());
    }
    let manifest_path = backup.join(MANIFEST);
    let text = fs::read_to_string(&manifest_path).map_err(|_| BackupRefused::Invalid {
        detail: format!("no readable {MANIFEST}: not a finished backup"),
    })?;
    let meta: Json = serde_json::from_str(&text).map_err(|_| BackupRefused::Invalid {
        detail: format!("no readable {MANIFEST}: not a finished backup"),
    })?;
    if meta.get("format").and_then(Json::as_u64) != Some(FORMAT as u64) {
        problems.push(format!("backup format is not {FORMAT}"));
    }
    let db = backup.join(CORPUS_DB);
    if !db.is_file() {
        problems.push("corpus.db is missing".into());
    } else if file_fact(&db)?.sha256 != meta["db_sha256"].as_str().unwrap_or("") {
        problems.push("corpus.db does not hash to the recorded sha256".into());
    } else {
        let conn =
            Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(failed)?;
        let integrity: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .map_err(failed)?;
        if integrity != "ok" {
            problems.push(format!("integrity_check: {integrity}"));
        }
        crate::open::check_ledger(&conn).map_err(|why| BackupRefused::Invalid {
            detail: why.to_string(),
        })?;
        let actual_heads = heads(&conn)?;
        if meta.get("tables") != Some(&actual_heads) {
            problems.push("the chained table heads differ from the manifest".into());
        }
        let (referenced, purged) = stored_sets(&conn)?;
        drop(conn);
        let listed: BTreeMap<String, Option<u64>> = meta
            .get("stored_files")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
            .filter_map(|row| {
                Some((
                    row.get("digest")?.as_str()?.to_owned(),
                    row.get("size").and_then(Json::as_u64),
                ))
            })
            .collect();
        if listed.keys().cloned().collect::<BTreeSet<_>>() != referenced {
            problems.push(format!(
                "{MANIFEST} stored files differ from the backup's own record"
            ));
        }
        match meta.get("kind").and_then(Json::as_str) {
            Some("portable") => {
                for (digest, size) in &listed {
                    check_stored(backup, digest, *size, &mut problems);
                }
                let unnamed: BTreeMap<String, Option<u64>> = meta
                    .get("unnamed_stored_files")
                    .and_then(Json::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|row| {
                        Some((
                            row.get("digest")?.as_str()?.to_owned(),
                            row.get("size").and_then(Json::as_u64),
                        ))
                    })
                    .collect();
                for (digest, size) in &unnamed {
                    if purged.contains(digest) {
                        problems.push(format!("portable backup carries purged file {digest}"));
                    }
                    check_stored(backup, digest, *size, &mut problems);
                }
                let accounted: BTreeSet<String> =
                    listed.keys().chain(unnamed.keys()).cloned().collect();
                for item in store_contents(backup)? {
                    match item {
                        StoreItem::Digest(digest, _) if !accounted.contains(&digest) => {
                            problems.push(format!("stored file {digest} is not in {MANIFEST}"))
                        }
                        StoreItem::Other(path, _, _) => {
                            problems.push(format!("stored file {path} is not in {MANIFEST}"))
                        }
                        _ => {}
                    }
                }
            }
            Some("local-recovery") => {
                let live = live_brain
                    .map(Path::to_path_buf)
                    .or_else(|| meta.get("brain").and_then(Json::as_str).map(PathBuf::from));
                if let Some(live) = live.filter(|path| path.is_dir()) {
                    for (digest, size) in &listed {
                        check_stored(&live, digest, *size, &mut live_store_problems);
                    }
                } else {
                    live_store_problems.push(
                        "the live Brain is not there; a local recovery backup needs its stored files"
                            .into(),
                    );
                }
            }
            other => problems.push(format!("unknown kind {other:?}")),
        }
    }
    let have = item_manifest(backup)?;
    let recorded: BTreeMap<String, FileFact> =
        serde_json::from_value(meta.get("files").cloned().unwrap_or_else(|| json!({})))
            .unwrap_or_default();
    if have != recorded {
        problems.push("carried files differ from the record".into());
    }
    // The normal Reader/chain verifier is the authority. Its lock file is backup metadata, not a
    // carried item, and is removed after the read.
    if problems.is_empty() {
        match Brain::open(backup) {
            Ok(reader) => {
                if !Chains.verify_report(&reader).map_err(failed)?.intact() {
                    problems.push("hash chain broken".into());
                }
                drop(reader);
                let _ = fs::remove_file(backup.join(crate::OPEN_LOCK));
            }
            Err(why) => problems.push(why.to_string()),
        }
    }
    let intact = problems.is_empty();
    let usable = intact && live_store_problems.is_empty();
    Ok(BackupCheck {
        usable,
        intact,
        problems,
        live_store_problems,
    })
}

fn heads(conn: &Connection) -> Result<Json, BackupRefused> {
    let mut out = serde_json::Map::new();
    for table in CHAINED_TABLES {
        let sql = format!("SELECT COUNT(*), COALESCE(MAX(seq), 0) FROM {table}");
        let (count, max_seq): (i64, i64) = conn
            .query_row(&sql, [], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(failed)?;
        let head = if max_seq == 0 {
            None
        } else {
            conn.query_row(
                &format!("SELECT hash FROM {table} WHERE seq = ?1"),
                [max_seq],
                |row| row.get::<_, Option<String>>(0),
            )
            .map_err(failed)?
        };
        out.insert(
            table.into(),
            json!({"count": count, "max_seq": max_seq, "head": head}),
        );
    }
    Ok(Json::Object(out))
}

fn stored_sets(conn: &Connection) -> Result<(BTreeSet<String>, BTreeSet<String>), BackupRefused> {
    let mut held = BTreeSet::new();
    let mut purged = BTreeSet::new();
    let mut rows = conn
        .prepare(
            "SELECT e.body, EXISTS (SELECT 1 FROM entry l \
             WHERE l.link_relation = 'purged' AND l.link_to = e.id) \
             FROM entry e WHERE e.def_name = 'admission'",
        )
        .map_err(failed)?;
    let values = rows
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
        })
        .map_err(failed)?;
    for row in values {
        let (body, is_purged) = row.map_err(failed)?;
        let Ok(Json::Object(body)) = serde_json::from_str::<Json>(&body) else {
            continue;
        };
        if body.get("content").and_then(Json::as_str) != Some("held") {
            continue;
        }
        let Some(digest) = body
            .get("locator")
            .and_then(Json::as_str)
            .and_then(|locator| locator.strip_prefix("sha256:"))
            .filter(|digest| is_digest(digest))
        else {
            continue;
        };
        if is_purged {
            purged.insert(digest.to_owned());
        } else {
            held.insert(digest.to_owned());
        }
    }
    purged.retain(|digest| !held.contains(digest));
    Ok((held, purged))
}

#[derive(Debug)]
enum StoreItem {
    Digest(String, FileFact),
    Other(String, u64, &'static str),
}

fn store_contents(root: &Path) -> Result<Vec<StoreItem>, BackupRefused> {
    let top = root.join(STORE[0]).join(STORE[1]);
    if !top.exists() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    visit_files(&top, &mut files)?;
    files.sort();
    let mut out = Vec::new();
    for path in files {
        let relative = path
            .strip_prefix(root)
            .map_err(failed)?
            .to_string_lossy()
            .replace('\\', "/");
        let size = path.metadata().map_err(failed)?.len();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if is_digest(name) && path == stored_path(root, name) {
            let fact = file_fact(&path)?;
            if fact.sha256 == name {
                out.push(StoreItem::Digest(name.to_owned(), fact));
            } else {
                out.push(StoreItem::Other(
                    relative,
                    size,
                    "it does not hash to its name",
                ));
            }
        } else {
            out.push(StoreItem::Other(
                relative,
                size,
                if name.starts_with(".incoming-") {
                    "a write that never finished"
                } else {
                    "it is not at the name of its content"
                },
            ));
        }
    }
    Ok(out)
}

fn item_manifest(root: &Path) -> Result<BTreeMap<String, FileFact>, BackupRefused> {
    let mut out = BTreeMap::new();
    for name in AUX {
        let top = root.join(name);
        if top.is_file() {
            out.insert(name.into(), file_fact(&top)?);
        } else if top.is_dir() {
            let mut files = Vec::new();
            visit_files(&top, &mut files)?;
            files.sort();
            for path in files {
                if skipped(&path) {
                    continue;
                }
                let relative = path
                    .strip_prefix(root)
                    .map_err(failed)?
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(relative, file_fact(&path)?);
            }
        }
    }
    Ok(out)
}

fn visit_files(root: &Path, out: &mut Vec<PathBuf>) -> Result<(), BackupRefused> {
    for entry in fs::read_dir(root).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let path = entry.path();
        if path.is_dir() {
            if !skipped(&path) {
                visit_files(&path, out)?;
            }
        } else if path.is_file() && !skipped(&path) {
            out.push(path);
        }
    }
    Ok(())
}

fn skipped(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    matches!(
        name,
        ".mentis.lock"
            | ".mentis.writer.lock"
            | ".mentis.serve.lock"
            | "__pycache__"
            | ".pytest_cache"
    ) || name.ends_with("-wal")
        || name.ends_with("-shm")
}

pub(crate) fn copy_item(source: &Path, target: &Path) -> Result<(), BackupRefused> {
    if source.is_dir() {
        fs::create_dir(target).map_err(failed)?;
        for entry in fs::read_dir(source).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            if !skipped(&entry.path()) {
                copy_item(&entry.path(), &target.join(entry.file_name()))?;
            }
        }
    } else {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(failed)?;
        }
        fs::copy(source, target).map_err(failed)?;
    }
    Ok(())
}

fn copy_stored(source: &Path, target: &Path, digest: &str) -> Result<(), BackupRefused> {
    let from = stored_path(source, digest);
    let to = stored_path(target, digest);
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).map_err(failed)?;
    }
    fs::copy(from, to).map_err(failed)?;
    Ok(())
}

fn check_stored(root: &Path, digest: &str, size: Option<u64>, problems: &mut Vec<String>) {
    if !is_digest(digest) {
        problems.push(format!("{digest:?} is not a digest"));
        return;
    }
    match file_fact(&stored_path(root, digest)) {
        Ok(fact) if fact.sha256 != digest => problems.push(format!("{digest} is corrupt")),
        Ok(fact) if size.is_some_and(|size| size != fact.size) => {
            problems.push(format!("{digest} has the wrong size"))
        }
        Ok(_) => {}
        Err(_) => problems.push(format!("{digest} is missing")),
    }
}

pub(crate) fn stored_path(root: &Path, digest: &str) -> PathBuf {
    root.join(STORE[0])
        .join(STORE[1])
        .join(&digest[..2])
        .join(digest)
}

pub(crate) fn is_digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn file_fact(path: &Path) -> Result<FileFact, BackupRefused> {
    let mut file = File::open(path).map_err(failed)?;
    let size = file.metadata().map_err(failed)?.len();
    let mut digest = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(failed)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(FileFact {
        size,
        sha256: hex(&digest.finalize()),
    })
}

fn carried_items(root: &Path) -> Vec<&'static str> {
    std::iter::once(CORPUS_DB)
        .chain(AUX)
        .filter(|name| root.join(name).exists())
        .collect()
}

fn marker_id(root: &Path) -> Option<String> {
    let value: Json =
        serde_json::from_slice(&fs::read(root.join("mentis-corpus.json")).ok()?).ok()?;
    value.get("corpus_id")?.as_str().map(str::to_owned)
}

fn write_manifest(root: &Path, document: &Json) -> Result<(), BackupRefused> {
    let path = root.join(MANIFEST);
    let mut file = File::create(path).map_err(failed)?;
    serde_json::to_writer_pretty(&mut file, document).map_err(failed)?;
    file.write_all(b"\n").map_err(failed)?;
    file.sync_all().map_err(failed)
}

fn partial_of(dest: &Path) -> Result<PathBuf, BackupRefused> {
    let name = dest
        .file_name()
        .ok_or_else(|| failed("the backup destination has no name"))?;
    let mut partial = name.to_os_string();
    partial.push(PARTIAL);
    Ok(dest.with_file_name(partial))
}

fn now() -> Result<f64, BackupRefused> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .map_err(failed)
}

fn random_hex() -> Result<String, BackupRefused> {
    let mut bytes = [0u8; 6];
    getrandom::fill(&mut bytes).map_err(failed)?;
    Ok(hex(&bytes))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

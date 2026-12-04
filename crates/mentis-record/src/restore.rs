//! Confirmed restore with a persistent marker and move-not-delete quarantine.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};

use crate::backup::{MANIFEST, PORTABLE_AUX, copy_item, is_digest, stored_path};
use crate::lock::{NotTaken, OpenLock};
use crate::open::Maintenance;
use crate::{CORPUS_DB, RESTORING, Value, canonical, row_hash, verify_backup};

const SIDECARS: [&str; 3] = ["corpus.db-wal", "corpus.db-shm", "corpus.db-journal"];
const INTENT: &str = "RESTORE.json";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RestorePlan {
    pub digest: String,
    pub mode: String,
    pub brain: PathBuf,
    pub backup: PathBuf,
    pub backup_id: String,
    pub backup_kind: String,
    pub corpus_id: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RestoreDone {
    pub restore_id: String,
    pub brain: PathBuf,
    pub backup: PathBuf,
    pub quarantine: PathBuf,
    pub operational: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuarantineDiscarded {
    pub restore_id: String,
    pub quarantine: PathBuf,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum RestoreRefused {
    Confirmation { expected: String },
    DiscardConfirmation { expected: String },
    Busy { detail: String },
    Invalid { detail: String },
    Failed { detail: String },
}

impl fmt::Display for RestoreRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RestoreRefused::Confirmation { expected } => {
                write!(f, "restore needs --confirm {expected}; nothing was changed")
            }
            RestoreRefused::DiscardConfirmation { expected } => {
                write!(f, "discarding quarantine needs --confirm {expected}")
            }
            RestoreRefused::Busy { detail }
            | RestoreRefused::Invalid { detail }
            | RestoreRefused::Failed { detail } => f.write_str(detail),
        }
    }
}

impl std::error::Error for RestoreRefused {}

fn failed(error: impl fmt::Display) -> RestoreRefused {
    RestoreRefused::Failed {
        detail: error.to_string(),
    }
}

/// Compute the decision digest without writing the target. Restore recomputes it after taking the
/// maintenance lock, so a target changed after this plan is refused.
pub fn plan_restore(root: &Path, backup: &Path) -> Result<RestorePlan, RestoreRefused> {
    if root.join(RESTORING).exists() {
        return Err(RestoreRefused::Busy {
            detail: format!(
                "the Brain at {} is in the middle of an interrupted restore",
                root.display()
            ),
        });
    }
    let check = verify_backup(backup, root.is_dir().then_some(root)).map_err(|why| {
        RestoreRefused::Invalid {
            detail: why.to_string(),
        }
    })?;
    if !check.usable {
        let mut problems = check.problems;
        problems.extend(check.live_store_problems);
        return Err(RestoreRefused::Invalid {
            detail: format!("the backup is not usable: {}", problems.join("; ")),
        });
    }
    let meta = metadata(backup)?;
    let backup_id = text(&meta, "id")?;
    let backup_kind = text(&meta, "kind")?;
    let corpus_id = text(&meta, "corpus_id")?;
    let mode = if root.join(CORPUS_DB).is_file() {
        "replace"
    } else {
        "new-location"
    };
    let decision = json!({
        "format": 1,
        "brain": absolute_words(root),
        "backup": absolute_words(backup),
        "backup_id": backup_id,
        "backup_kind": backup_kind,
        "backup_manifest_sha256": sha256_file(&backup.join(MANIFEST))?,
        "mode": mode,
        "current": target_fingerprint(root)?,
    });
    let digest = sha256_bytes(serde_json::to_string(&decision).unwrap().as_bytes());
    Ok(RestorePlan {
        digest,
        mode: mode.into(),
        brain: root.to_path_buf(),
        backup: backup.to_path_buf(),
        backup_id,
        backup_kind,
        corpus_id,
    })
}

/// Restore only after the current plan's digest is confirmed. Nothing is deleted: replaced state
/// remains in the returned quarantine directory.
pub fn restore_backup(
    root: &Path,
    backup: &Path,
    confirm: &str,
) -> Result<RestoreDone, RestoreRefused> {
    let before = plan_restore(root, backup)?;
    if confirm != before.digest {
        return Err(RestoreRefused::Confirmation {
            expected: before.digest,
        });
    }
    fs::create_dir_all(root).map_err(failed)?;
    let maintenance = Maintenance::exclusive(root).map_err(|why| match why {
        NotTaken::Exclusive => RestoreRefused::Busy {
            detail: format!(
                "the Brain at {} is open or under maintenance",
                root.display()
            ),
        },
        NotTaken::Failed(error) => failed(error),
    })?;
    let locked = plan_restore(root, backup)?;
    if locked.digest != confirm {
        return Err(RestoreRefused::Confirmation {
            expected: locked.digest,
        });
    }
    let restore_id = format!("rst-{}", random_hex()?);
    let quarantine = quarantine_path(root, &restore_id, false)?;
    let quarantine_partial = quarantine_path(root, &restore_id, true)?;
    if quarantine.exists() || quarantine_partial.exists() {
        return Err(RestoreRefused::Failed {
            detail: format!("quarantine {} already exists", quarantine.display()),
        });
    }
    fs::create_dir(&quarantine_partial).map_err(failed)?;
    let mut intent = json!({
        "format": 1, "id": restore_id, "brain": absolute_words(root),
        "quarantine": absolute_words(&quarantine),
        "backup": absolute_words(backup), "backup_id": locked.backup_id,
        "backup_kind": locked.backup_kind, "plan_digest": locked.digest,
        "mode": locked.mode, "started_at": now()?, "moved": [], "placed": [],
        "blobs_added": [], "blobs_replaced": [], "steps": {}
    });
    write_json(&quarantine_partial.join(INTENT), &intent)?;
    fs::rename(&quarantine_partial, &quarantine).map_err(failed)?;
    write_json(
        &root.join(RESTORING),
        &json!({"quarantine_id": restore_id, "backup": absolute_words(backup)}),
    )?;

    let result = drive(root, backup, &quarantine, &mut intent, &maintenance);
    match result {
        Ok(operation) => {
            intent["complete"] = Json::Bool(true);
            intent["completed_at"] = json!(now()?);
            write_json(&quarantine.join(INTENT), &intent)?;
            fs::remove_file(root.join(RESTORING)).map_err(failed)?;
            drop(maintenance);
            Ok(RestoreDone {
                restore_id,
                brain: root.to_path_buf(),
                backup: backup.to_path_buf(),
                quarantine,
                operational: operation,
            })
        }
        Err(error) => {
            intent["error"] = json!(error.to_string());
            let _ = write_json(&quarantine.join(INTENT), &intent);
            Err(error)
        }
    }
}

/// Continue an interrupted Rust restore, or put its quarantined original back. Both directions are
/// idempotent; the persistent marker is removed only after one direction completes.
pub fn resume_restore(
    root: &Path,
    restore_id: &str,
    reverse: bool,
) -> Result<RestoreDone, RestoreRefused> {
    let quarantine = quarantine_path(root, restore_id, false)?;
    let mut intent = read_json(&quarantine.join(INTENT))?;
    if intent.get("id").and_then(Json::as_str) != Some(restore_id) {
        return Err(RestoreRefused::Invalid {
            detail: format!("no restore {restore_id} for {}", root.display()),
        });
    }
    let backup = PathBuf::from(intent.get("backup").and_then(Json::as_str).ok_or_else(|| {
        RestoreRefused::Invalid {
            detail: "restore intent has no backup".into(),
        }
    })?);
    if !reverse && intent.get("complete").and_then(Json::as_bool) == Some(true) {
        return Ok(RestoreDone {
            restore_id: restore_id.into(),
            brain: root.to_path_buf(),
            backup,
            quarantine,
            operational: intent["steps"]["recorded"]
                .as_str()
                .unwrap_or("")
                .to_owned(),
        });
    }
    let maintenance = Maintenance::exclusive(root).map_err(|why| match why {
        NotTaken::Exclusive => RestoreRefused::Busy {
            detail: format!(
                "the Brain at {} is open or under maintenance",
                root.display()
            ),
        },
        NotTaken::Failed(error) => failed(error),
    })?;
    if reverse {
        reverse_drive(root, &quarantine, &mut intent)?;
        intent["reversed"] = Json::Bool(true);
        intent["reversed_at"] = json!(now()?);
        write_json(&quarantine.join(INTENT), &intent)?;
        if root.join(RESTORING).exists() {
            fs::remove_file(root.join(RESTORING)).map_err(failed)?;
        }
        drop(maintenance);
        return Ok(RestoreDone {
            restore_id: restore_id.into(),
            brain: root.to_path_buf(),
            backup,
            quarantine,
            operational: String::new(),
        });
    }
    if intent.get("reversed").and_then(Json::as_bool) == Some(true) {
        return Err(RestoreRefused::Invalid {
            detail: format!("restore {restore_id} was reversed and cannot continue forward"),
        });
    }
    if !root.join(RESTORING).exists() {
        write_json(
            &root.join(RESTORING),
            &json!({"quarantine_id": restore_id, "backup": absolute_words(&backup)}),
        )?;
    }
    let operation = drive(root, &backup, &quarantine, &mut intent, &maintenance)?;
    intent["complete"] = Json::Bool(true);
    intent["completed_at"] = json!(now()?);
    write_json(&quarantine.join(INTENT), &intent)?;
    fs::remove_file(root.join(RESTORING)).map_err(failed)?;
    drop(maintenance);
    Ok(RestoreDone {
        restore_id: restore_id.into(),
        brain: root.to_path_buf(),
        backup,
        quarantine,
        operational: operation,
    })
}

/// Remove a completed or reversed restore quarantine after an explicit, exact confirmation.
/// An unfinished restore and its recovery material are never removed.
pub fn discard_quarantine(
    root: &Path,
    restore_id: &str,
    confirm: &str,
) -> Result<QuarantineDiscarded, RestoreRefused> {
    validate_restore_id(restore_id)?;
    if confirm != restore_id {
        return Err(RestoreRefused::DiscardConfirmation {
            expected: restore_id.to_owned(),
        });
    }
    let quarantine = quarantine_path(root, restore_id, false)?;
    let intent = read_json(&quarantine.join(INTENT))?;
    let brain = absolute_words(root);
    if intent.get("id").and_then(Json::as_str) != Some(restore_id)
        || intent.get("brain").and_then(Json::as_str) != Some(brain.as_str())
    {
        return Err(RestoreRefused::Invalid {
            detail: format!("no restore {restore_id} for {}", root.display()),
        });
    }
    if intent.get("complete").and_then(Json::as_bool) != Some(true)
        && intent.get("reversed").and_then(Json::as_bool) != Some(true)
    {
        return Err(RestoreRefused::Busy {
            detail: format!(
                "restore {restore_id} is unfinished; resume or reverse it before discarding its quarantine"
            ),
        });
    }
    if root.join(RESTORING).exists() {
        return Err(RestoreRefused::Busy {
            detail: format!(
                "the Brain at {} is in the middle of an interrupted restore",
                root.display()
            ),
        });
    }
    let lock = OpenLock::exclusive(root).map_err(|why| match why {
        NotTaken::Exclusive => RestoreRefused::Busy {
            detail: format!(
                "the Brain at {} is open or under maintenance",
                root.display()
            ),
        },
        NotTaken::Failed(error) => failed(error),
    })?;
    let locked_intent = read_json(&quarantine.join(INTENT))?;
    if locked_intent.get("complete").and_then(Json::as_bool) != Some(true)
        && locked_intent.get("reversed").and_then(Json::as_bool) != Some(true)
    {
        return Err(RestoreRefused::Busy {
            detail: format!(
                "restore {restore_id} is unfinished; resume or reverse it before discarding its quarantine"
            ),
        });
    }
    fs::remove_dir_all(&quarantine).map_err(failed)?;
    drop(lock);
    Ok(QuarantineDiscarded {
        restore_id: restore_id.to_owned(),
        quarantine,
    })
}

fn drive(
    root: &Path,
    backup: &Path,
    quarantine: &Path,
    intent: &mut Json,
    maintenance: &Maintenance,
) -> Result<String, RestoreRefused> {
    if intent["steps"].get("moved").and_then(Json::as_bool) != Some(true) {
        let already = strings(intent, "moved");
        for name in SIDECARS
            .into_iter()
            .chain(std::iter::once(CORPUS_DB))
            .chain(PORTABLE_AUX)
        {
            if already.iter().any(|moved| moved == name) {
                continue;
            }
            let source = root.join(name);
            if source.exists() {
                let target = quarantine.join(name);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(failed)?;
                }
                fs::rename(&source, &target).map_err(failed)?;
                intent["moved"].as_array_mut().unwrap().push(json!(name));
                write_json(&quarantine.join(INTENT), intent)?;
            }
        }
        intent["steps"]["moved"] = Json::Bool(true);
        write_json(&quarantine.join(INTENT), intent)?;
    }

    let meta = metadata(backup)?;
    if meta.get("kind").and_then(Json::as_str) == Some("portable") {
        let mut digests = Vec::new();
        for key in ["stored_files", "unnamed_stored_files"] {
            for row in meta.get(key).and_then(Json::as_array).into_iter().flatten() {
                if let Some(digest) = row.get("digest").and_then(Json::as_str)
                    && is_digest(digest)
                {
                    digests.push(digest.to_owned());
                }
            }
        }
        digests.sort();
        digests.dedup();
        for digest in digests {
            let source = stored_path(backup, &digest);
            let target = stored_path(root, &digest);
            let existing = target.is_file().then(|| sha256_file(&target)).transpose()?;
            if existing.as_deref() == Some(&digest) {
                continue;
            }
            if target.exists() {
                let aside = quarantine
                    .join("replaced-stored-files")
                    .join(&digest[..2])
                    .join(&digest);
                fs::create_dir_all(aside.parent().unwrap()).map_err(failed)?;
                fs::rename(&target, &aside).map_err(failed)?;
                intent["blobs_replaced"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!(digest));
            } else {
                intent["blobs_added"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!(digest));
            }
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(failed)?;
            }
            fs::copy(source, target).map_err(failed)?;
            write_json(&quarantine.join(INTENT), intent)?;
        }
    }

    for name in PORTABLE_AUX
        .into_iter()
        .chain(std::iter::once(CORPUS_DB))
    {
        let source = backup.join(name);
        if !source.exists() {
            continue;
        }
        let temporary = root.join(format!(
            ".restore-{}-{name}",
            intent["id"].as_str().unwrap()
        ));
        if temporary.exists() && !same_item(&source, &temporary)? {
            move_to_aborted(&temporary, quarantine)?;
        }
        if !temporary.exists() {
            copy_item(&source, &temporary).map_err(|why| failed(why.to_string()))?;
        }
        let target = root.join(name);
        if target.exists() {
            if same_item(&source, &target)? {
                if temporary.exists() {
                    move_to_aborted(&temporary, quarantine)?;
                }
                if !intent["placed"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v == name)
                {
                    intent["placed"].as_array_mut().unwrap().push(json!(name));
                    write_json(&quarantine.join(INTENT), intent)?;
                }
                continue;
            }
            move_to_aborted(&temporary, quarantine)?;
            return Err(RestoreRefused::Failed {
                detail: format!("something different is already at {}", target.display()),
            });
        }
        fs::rename(&temporary, &target).map_err(failed)?;
        intent["placed"].as_array_mut().unwrap().push(json!(name));
        write_json(&quarantine.join(INTENT), intent)?;
    }
    for sidecar in SIDECARS {
        if root.join(sidecar).exists() {
            return Err(RestoreRefused::Failed {
                detail: format!("foreign SQLite sidecar {sidecar} remained beside the restore"),
            });
        }
    }
    let conn = maintenance.existing().map_err(failed)?;
    conn.begin_immediate_wal().map_err(failed)?;
    let operation = record_restore(conn.connection(), intent)?;
    intent["steps"]["recorded"] = json!(operation);
    let integrity: String = conn
        .connection()
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(failed)?;
    if integrity != "ok" {
        return Err(RestoreRefused::Failed {
            detail: format!("restored Brain failed integrity_check: {integrity}"),
        });
    }
    crate::open::check_ledger(conn.connection()).map_err(|why| RestoreRefused::Failed {
        detail: why.to_string(),
    })?;
    intent["steps"]["verified"] = Json::Bool(true);
    Ok(operation)
}

fn record_restore(conn: &Connection, intent: &Json) -> Result<String, RestoreRefused> {
    if let Ok(existing) = conn.query_row(
        "SELECT id FROM operational WHERE act = 'brain-restored' \
         AND json_extract(detail, '$.restore_id') = ?1 ORDER BY seq LIMIT 1",
        [intent["id"].as_str().unwrap_or("")],
        |row| row.get::<_, String>(0),
    ) {
        conn.execute_batch("COMMIT").map_err(failed)?;
        return Ok(existing);
    }
    let operation = format!("opr-{}", random_hex()?);
    let at = now()?;
    let backup_id = intent["backup_id"].as_str().unwrap_or("");
    let because = format!("restored from backup {backup_id}");
    let detail = json!({
        "restore_id": intent["id"], "backup_id": intent["backup_id"],
        "backup": intent["backup"], "quarantine": intent["quarantine"],
        "discarded": {}, "plan_digest": intent["plan_digest"],
        "stored_files_replaced": intent["blobs_replaced"]
    })
    .to_string();
    let previous: Option<String> = conn
        .query_row(
            "SELECT hash FROM operational ORDER BY seq DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .ok()
        .flatten();
    let previous = previous.unwrap_or_default();
    let fields = [
        Value::Text(operation.as_bytes()),
        Value::Real(at),
        Value::Text(b"mentis"),
        Value::Text(b"brain-restored"),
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
    let inserted = conn.execute(
        "INSERT INTO operational (id, at, actor, act, conversation, turn, execution, runtime, \
         because, caused_by, about, detail, prev_hash, hash) \
         VALUES (?1, ?2, 'mentis', 'brain-restored', NULL, NULL, NULL, NULL, ?3, NULL, '[]', ?4, ?5, ?6)",
        params![operation, at, because, detail, previous, hash],
    );
    match inserted {
        Ok(_) => conn.execute_batch("COMMIT").map_err(failed)?,
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK");
            return Err(failed(error));
        }
    }
    Ok(operation)
}

fn reverse_drive(root: &Path, quarantine: &Path, intent: &mut Json) -> Result<(), RestoreRefused> {
    let aborted = quarantine.join("aborted-restore");
    fs::create_dir_all(&aborted).map_err(failed)?;
    for name in SIDECARS
        .into_iter()
        .chain(PORTABLE_AUX)
        .chain(std::iter::once(CORPUS_DB))
    {
        let path = root.join(name);
        if path.exists() {
            move_to_aborted(&path, quarantine)?;
        }
    }
    for digest in strings(intent, "blobs_added") {
        let path = stored_path(root, &digest);
        if path.exists() {
            let target = aborted
                .join("stored-files")
                .join(&digest[..2])
                .join(&digest);
            fs::create_dir_all(target.parent().unwrap()).map_err(failed)?;
            fs::rename(path, target).map_err(failed)?;
        }
    }
    for digest in strings(intent, "blobs_replaced") {
        let path = stored_path(root, &digest);
        if path.exists() {
            let target = aborted
                .join("stored-files")
                .join(&digest[..2])
                .join(&digest);
            fs::create_dir_all(target.parent().unwrap()).map_err(failed)?;
            fs::rename(path, target).map_err(failed)?;
        }
        let original = quarantine
            .join("replaced-stored-files")
            .join(&digest[..2])
            .join(&digest);
        if original.exists() {
            let target = stored_path(root, &digest);
            fs::create_dir_all(target.parent().unwrap()).map_err(failed)?;
            fs::rename(original, target).map_err(failed)?;
        }
    }
    for name in strings(intent, "moved") {
        let source = quarantine.join(&name);
        let target = root.join(&name);
        if source.exists() {
            if target.exists() {
                return Err(RestoreRefused::Failed {
                    detail: format!("cannot put {name} back: {} exists", target.display()),
                });
            }
            fs::rename(source, target).map_err(failed)?;
        }
    }
    intent["reversal"] = json!({"complete": true});
    Ok(())
}

fn strings(value: &Json, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
        .map(str::to_owned)
        .collect()
}

fn move_to_aborted(path: &Path, quarantine: &Path) -> Result<(), RestoreRefused> {
    if !path.exists() {
        return Ok(());
    }
    let name = path
        .file_name()
        .ok_or_else(|| failed("an interrupted restore item has no name"))?;
    let base = quarantine.join("aborted-restore").join(name);
    fs::create_dir_all(base.parent().unwrap()).map_err(failed)?;
    let target = if !base.exists() {
        base
    } else {
        (1..)
            .map(|n| {
                quarantine
                    .join("aborted-restore")
                    .join(format!("{}-{n}", name.to_string_lossy()))
            })
            .find(|candidate| !candidate.exists())
            .expect("an unused aborted name exists")
    };
    fs::rename(path, target).map_err(failed)
}

fn same_item(left: &Path, right: &Path) -> Result<bool, RestoreRefused> {
    if left.is_file() || right.is_file() {
        return Ok(left.is_file() && right.is_file() && sha256_file(left)? == sha256_file(right)?);
    }
    if !(left.is_dir() && right.is_dir()) {
        return Ok(false);
    }
    let mut a = BTreeMap::new();
    let mut b = BTreeMap::new();
    fingerprint_tree(left, left, &mut a)?;
    fingerprint_tree(right, right, &mut b)?;
    Ok(a == b)
}

fn metadata(backup: &Path) -> Result<Json, RestoreRefused> {
    let bytes = fs::read(backup.join(MANIFEST)).map_err(failed)?;
    serde_json::from_slice(&bytes).map_err(failed)
}

fn read_json(path: &Path) -> Result<Json, RestoreRefused> {
    let bytes = fs::read(path).map_err(failed)?;
    serde_json::from_slice(&bytes).map_err(failed)
}

fn text(meta: &Json, key: &str) -> Result<String, RestoreRefused> {
    meta.get(key)
        .and_then(Json::as_str)
        .map(str::to_owned)
        .ok_or_else(|| RestoreRefused::Invalid {
            detail: format!("backup manifest has no {key}"),
        })
}

fn target_fingerprint(root: &Path) -> Result<Json, RestoreRefused> {
    let mut files = BTreeMap::new();
    for name in std::iter::once(CORPUS_DB).chain(PORTABLE_AUX) {
        let path = root.join(name);
        if path.is_file() {
            files.insert(name.to_owned(), sha256_file(&path)?);
        } else if path.is_dir() {
            fingerprint_tree(root, &path, &mut files)?;
        }
    }
    Ok(json!(files))
}

fn fingerprint_tree(
    root: &Path,
    at: &Path,
    out: &mut BTreeMap<String, String>,
) -> Result<(), RestoreRefused> {
    for entry in fs::read_dir(at).map_err(failed)? {
        let path = entry.map_err(failed)?.path();
        if path.is_dir() {
            fingerprint_tree(root, &path, out)?;
        } else if path.is_file() {
            out.insert(
                path.strip_prefix(root)
                    .map_err(failed)?
                    .to_string_lossy()
                    .replace('\\', "/"),
                sha256_file(&path)?,
            );
        }
    }
    Ok(())
}

fn quarantine_path(root: &Path, id: &str, partial: bool) -> Result<PathBuf, RestoreRefused> {
    validate_restore_id(id)?;
    let name = root
        .file_name()
        .ok_or_else(|| failed("the Brain has no directory name"))?
        .to_string_lossy();
    Ok(root.with_file_name(format!(
        "{name}.quarantine-{id}{}",
        if partial { ".partial" } else { "" }
    )))
}

fn validate_restore_id(id: &str) -> Result<(), RestoreRefused> {
    if id.strip_prefix("rst-").is_some_and(|tail| {
        tail.len() == 12
            && tail
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    }) {
        Ok(())
    } else {
        Err(RestoreRefused::Invalid {
            detail: format!("invalid restore id {id:?}"),
        })
    }
}

fn write_json(path: &Path, value: &Json) -> Result<(), RestoreRefused> {
    let temporary = path.with_extension(format!("tmp-{}", random_hex()?));
    fs::write(&temporary, serde_json::to_vec_pretty(value).unwrap()).map_err(failed)?;
    replace(&temporary, path).map_err(failed)
}

#[cfg(not(windows))]
fn replace(source: &Path, target: &Path) -> std::io::Result<()> {
    fs::rename(source, target)
}

#[cfg(windows)]
fn replace(source: &Path, target: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let target: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: both buffers are NUL-terminated and live through the call.
    if unsafe {
        MoveFileExW(
            source.as_ptr(),
            target.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } != 0
    {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn sha256_file(path: &Path) -> Result<String, RestoreRefused> {
    let mut file = File::open(path).map_err(failed)?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(failed)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(hex(&hash.finalize()))
}

fn sha256_bytes(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn random_hex() -> Result<String, RestoreRefused> {
    let mut bytes = [0u8; 6];
    getrandom::fill(&mut bytes).map_err(failed)?;
    Ok(hex(&bytes))
}

fn now() -> Result<f64, RestoreRefused> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .map_err(failed)
}

fn absolute_words(path: &Path) -> String {
    (if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    })
    .to_string_lossy()
    .into_owned()
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

//! Writing the deletion ledger (`spine/erasure.py`: `ledger_record`, `ledger_append`,
//! `_write_atomic`, `ledger_snapshot`, `ledger_restore`, `erase_set_bytes`), byte for byte, beside
//! the reader in [`crate::deletions`]. Only the owner's permanent deletion writes here: its erase
//! set and its line, each written and fsynced BEFORE the deletion commits, and taken back out if
//! the commit does not happen.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use crate::deletions::{self, Line, erase_set_dir, ledger_path};
use crate::pyjson::{self, Py};

fn partial(path: &Path) -> PathBuf {
    let mut text = path.as_os_str().to_owned();
    text.push(".partial");
    PathBuf::from(text)
}

/// `_fsync_dir`: where the platform opens directories.
fn fsync_dir(path: &Path) {
    #[cfg(unix)]
    if let Ok(dir) = std::fs::File::open(path) {
        let _ = dir.sync_all();
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// `_write_atomic`: the whole file written beside, fsynced, then renamed over the old one.
fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = partial(path);
    {
        let mut fh = std::fs::File::create(&tmp)?;
        fh.write_all(data)?;
        fh.flush()?;
        fh.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    fsync_dir(path.parent().unwrap_or(Path::new(".")));
    Ok(())
}

/// `ledger_snapshot`: the ledger's bytes as they are now (`None`: no ledger yet).
pub fn ledger_snapshot(root: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(ledger_path(root)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// `ledger_restore`: the ledger put back to a snapshot, atomically.
pub fn ledger_restore(root: &Path, previous: Option<&[u8]>) -> std::io::Result<()> {
    let path = ledger_path(root);
    match previous {
        None => {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            fsync_dir(path.parent().unwrap_or(Path::new(".")));
            Ok(())
        }
        Some(bytes) => write_atomic(&path, bytes),
    }
}

/// `ledger_append`: one more line, the whole ledger rewritten atomically with it.
fn ledger_append(root: &Path, entry: &Py) -> std::io::Result<()> {
    let path = ledger_path(root);
    let line = pyjson::dump(entry) + "\n";
    let mut old = ledger_snapshot(root)?.unwrap_or_default();
    if !old.is_empty() && !old.ends_with(b"\n") {
        old.push(b'\n');
    }
    old.extend_from_slice(line.as_bytes());
    write_atomic(&path, &old)
}

/// One file a deletion purges, as its erase set names it: (Admission, digest).
pub type ErasedFile = (String, Option<String>);

/// `erase_set_bytes`: the sidecar's exact bytes, ids only, canonical
/// (`sort_keys=True, separators=(",", ":")`). Every value is an id, a table name or a digest.
pub fn erase_set_bytes(
    deletion: &str,
    conversation: &str,
    corpus_id: &Py,
    rows: &[(String, String)],
    files: &[ErasedFile],
) -> Vec<u8> {
    let mut rows: Vec<&(String, String)> = rows.iter().collect();
    rows.sort();
    let mut files: Vec<&ErasedFile> = files.iter().collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let value = Py::Dict(vec![
        ("deletion".into(), Py::str(deletion)),
        ("conversation".into(), Py::str(conversation)),
        ("corpus_id".into(), corpus_id.clone()),
        (
            "rows".into(),
            Py::List(
                rows.into_iter()
                    .map(|(t, r)| Py::List(vec![Py::str(t), Py::str(r)]))
                    .collect(),
            ),
        ),
        (
            "files".into(),
            Py::List(
                files
                    .into_iter()
                    .map(|(a, d)| {
                        Py::Dict(vec![
                            ("admission".into(), Py::str(a)),
                            ("digest".into(), Py::opt_str(d.as_deref())),
                        ])
                    })
                    .collect(),
            ),
        ),
    ]);
    pyjson::dumps_compact(&value, true).into_bytes()
}

/// `ledger_record`: the deletion's erase-set sidecar, then (with `append`) its ledger line naming
/// the sidecar and its digest -- each written and fsynced. `entry` holds the line's own fields
/// (`deletion` and `conversation` among them). `Err`, with nothing claimed, when either cannot be
/// written. Answers the sidecar's name.
pub fn ledger_record(
    root: &Path,
    entry: &Py,
    rows: &[(String, String)],
    files: &[ErasedFile],
    append: bool,
) -> std::io::Result<String> {
    let dir = erase_set_dir(root);
    std::fs::create_dir_all(&dir)?;
    let deletion = entry.get("deletion").and_then(Py::as_str).unwrap_or_default();
    let conversation = entry.get("conversation").and_then(Py::as_str).unwrap_or_default();
    let corpus_id = entry.get("corpus_id").cloned().unwrap_or(Py::None);
    let data = erase_set_bytes(deletion, conversation, &corpus_id, rows, files);
    let name = format!("{deletion}.json");
    let target = dir.join(&name);
    let tmp = partial(&target);
    {
        let mut fh = std::fs::File::create(&tmp)?;
        fh.write_all(&data)?;
        fh.flush()?;
        fh.sync_all()?;
    }
    std::fs::rename(&tmp, &target)?;
    fsync_dir(&dir);
    if append {
        let mut line = entry.clone();
        line.set("erase_set", Py::str(&name));
        line.set("erase_set_digest", Py::str(crate::chain::sha256_hex(&data)));
        ledger_append(root, &line)?;
    }
    Ok(name)
}

/// What the ledger holds of one deletion (`_ledger_repaired`'s first question).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Holding {
    /// Its line, and the erase set it names, read whole.
    Whole,
    /// Its line, but not its erase set (gone, unreadable, or not what the line says).
    LineOnly,
    /// No line of this corpus names it.
    Absent,
}

/// This corpus's ledger line for `deletion`, and whether its erase set reads whole. `Err` where
/// the ledger itself can't be read.
pub fn ledger_holds(root: &Path, corpus_id: &str, deletion: &str) -> Result<Holding, String> {
    for line in deletions::ledger_entries(root, Some(corpus_id))? {
        if let Line::Entry(entry, _) = line
            && entry.get("deletion").and_then(serde_json::Value::as_str) == Some(deletion)
        {
            return Ok(if deletions::read_erase_set(root, &entry).is_ok() {
                Holding::Whole
            } else {
                Holding::LineOnly
            });
        }
    }
    Ok(Holding::Absent)
}

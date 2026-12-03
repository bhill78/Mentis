//! The two small files beside a record that `mentis brain` reads: an unfinished restore's marker
//! and a store's `mentis-corpus.json`. Read only, by fixed name.

use std::path::Path;

use crate::RESTORING;
use crate::pyjson::{self, Py};

/// `corpus.store.CORPUS_VERSION`.
const CORPUS_VERSION: i64 = 1;

/// `brainlock.refuse_if_restoring`'s words, if a restore of `root` is unfinished.
pub(crate) fn restoring(root: &Path) -> Option<String> {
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

/// `mentis-corpus.json` under `at`: what its `corpus_version` says, or `None` without one.
pub(crate) fn marker(at: &Path) -> Py {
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

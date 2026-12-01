//! What `resolve` says an acquired observation is: `reading.provenance` (B7). Which version of which
//! object this Admission is, the sweep that produced it, whether a newer one has been recorded since,
//! and the extractions a reader may ask for. The reference is pinned: it never moves.
//!
//! The record is read first and its scope dropped before any held file or stored extraction is
//! looked at. An extraction is never made here: `reading.extractions` only says what state each is
//! in, and a current one that isn't stored has a state only the Python process that would make it
//! knows (pending, transient, unavailable or missing), so that read forwards.

use std::io::Read as _;

use super::read::{Kept, bulk_admission, digest_of, held_path, is_extractor_id, is_purged, stored};
use super::*;

const PRODUCED_BY: &str = "SELECT link_from FROM entry WHERE link_to = ?1 \
    AND link_relation = 'produced' ORDER BY seq";
const ACT: &str = "SELECT act, at, actor FROM operational WHERE id = ?1";

/// The statements this module adds to [`super::STATEMENTS`].
pub(super) const STATEMENTS: [&str; 2] = [PRODUCED_BY, ACT];

/// `registry.REGISTRY`: each connector Mentis knows, its label and its `live`
/// (`tests/worker_reads.rs` holds this to Python's).
const CONNECTORS: [(&str, &str, Option<&str>); 11] = [
    ("filesystem", "Folder on this machine", Some("local-reveal")),
    ("git", "Git repository", None),
    ("sqlite", "SQLite database file", None),
    ("slack", "Slack", Some("permalink")),
    ("jira", "Jira", Some("permalink")),
    ("confluence", "Confluence", Some("permalink")),
    ("gmail", "Gmail", Some("permalink")),
    ("http-api", "HTTP API", Some("permalink")),
    ("web", "Web pages", Some("permalink")),
    ("rss-atom", "RSS / Atom feeds", Some("permalink")),
    ("web-search", "Web search", Some("permalink")),
];

/// How much of a held file `engine.head` reads to ask which extractor takes it.
const HEAD_BYTES: u64 = 64;

/// What [`provenance`] found.
pub(crate) enum Provenance {
    /// The fields `resolve` adds, in Python's order.
    Said(Object),
    /// Why this is no Bulk Source acquisition, in Python's words.
    Refused(String),
    /// A case this door can't say exactly as Python would.
    Python,
    Unreadable,
    Pressure,
}

/// `reading.provenance` of one Admission reference.
pub(crate) fn provenance(record: &dyn RecordReader, root: &Path, reference: &str) -> Provenance {
    match said(record, root, reference) {
        Ok(Ok(fields)) => Provenance::Said(fields),
        Ok(Err(why)) => Provenance::Refused(why),
        Err(Forward::Case) => Provenance::Python,
        Err(Forward::Unreadable) => Provenance::Unreadable,
        Err(Forward::Pressure) => Provenance::Pressure,
    }
}

/// The record's side of it, read in one scope.
struct Seen {
    entry: Observed,
    history: Vec<Observed>,
    collection_name: Option<Stored>,
    sweep: Option<Object>,
    purged: bool,
}

fn seen(scope: &mut dyn ReadScope, reference: &str) -> Result<Result<Seen, String>, Forward> {
    let entry = match bulk_admission(scope, reference)? {
        Ok(entry) => entry,
        Err(why) => return Ok(Err(why)),
    };
    // `bulk_admission` held both to be text.
    let text = |key: &str| -> Result<String, Forward> {
        entry
            .obs
            .get(key)
            .and_then(|value| value.string().ok().flatten())
            .ok_or(Forward::Case)
    };
    let (collection, connector) = (text("collection")?, text("connector")?);
    let mut collection_name = None;
    for declaration in declarations(scope)? {
        if declaration
            .detail
            .says("collection", &collection)
            .map_err(|_| Forward::Case)?
        {
            // `decl["name"]` raises where there is none.
            collection_name = Some(declaration.held("name")?.clone());
            break;
        }
    }
    let history = admissions(scope, &format!("{connector}:{collection}"))?;
    let mut producers = Vec::new();
    scope.query(PRODUCED_BY, &[Param::Text(&entry.id)], &mut |row| {
        producers.push(text_column(row, 0)?);
        Ok(Flow::Continue)
    })?;
    let mut sweep = None;
    for producer in producers.into_iter().flatten().filter(|id| !id.is_empty()) {
        let mut found = None;
        scope.query(ACT, &[Param::Text(&producer)], &mut |row| {
            found = Some((
                text_column(row, 0)?,
                match row.value(1)? {
                    mentis_record::Value::Real(at) => Some(at),
                    _ => None,
                },
                text_column(row, 2)?,
            ));
            Ok(Flow::Stop)
        })?;
        let Some((Some(act), at, actor)) = found else {
            continue;
        };
        if act == "source-swept" {
            let mut shown = Dict::new();
            shown.say("act", &producer);
            shown.put("at", Stored::of(&at.ok_or(Forward::Case)?));
            shown.put("actor", Stored::of(&actor));
            sweep = Some(shown.0);
            break;
        }
    }
    let purged = is_purged(scope, &entry.id)?;
    Ok(Ok(Seen {
        entry,
        history,
        collection_name,
        sweep,
        purged,
    }))
}

fn said(
    record: &dyn RecordReader,
    root: &Path,
    reference: &str,
) -> Result<Result<Object, String>, Forward> {
    let seen = {
        let mut scope = record.read_scope(ReadClass::Agent)?;
        match seen(&mut *scope, reference)? {
            Ok(seen) => seen,
            Err(why) => return Ok(Err(why)),
        }
    };
    let entry = &seen.entry;
    let object = entry.object()?;
    let mut history = Vec::new();
    for observed in &seen.history {
        if observed.object()? == object {
            history.push(observed);
        }
    }
    let n = history.iter().position(|x| x.id == entry.id).map(|i| i + 1);
    let last: &Observed = history.last().copied().unwrap_or(entry);
    let connector = entry
        .obs
        .get("connector")
        .and_then(|value| value.string().ok().flatten())
        .ok_or(Forward::Case)?;
    let known = CONNECTORS.iter().find(|(id, _, _)| *id == connector);
    // `str(o.get("object") or "")`. An observation with no object is labelled by a connector
    // reading a `None` key: Python's.
    let key = object.ok_or(Forward::Case)?;
    let nature = if key.starts_with(".git/commits/") {
        "author's claim"
    } else if key.starts_with(".git/") {
        "change evidence"
    } else {
        "acquired file"
    };
    let mut out = Dict::new();
    out.say("ref", &entry.id);
    out.say("what", "an acquired observation");
    out.put("collection", entry.get("collection"));
    out.put(
        "collection_name",
        seen.collection_name.clone().unwrap_or_else(Stored::null),
    );
    out.put("connector", entry.get("connector"));
    match known {
        Some((_, label, live)) => {
            out.say("connector_label", label);
            out.put("live", Stored::of(live));
        }
        None => {
            out.put("connector_label", entry.get("connector"));
            out.put("live", Stored::null());
        }
    }
    out.put("object", entry.get("object"));
    out.put(
        "label",
        label(entry.obs.get("connector"), &key, &entry.obs)?,
    );
    out.say("nature", nature);
    out.say("claim_or_evidence", nature);
    for field in ["action", "state", "batch", "digest", "size", "payload_type"] {
        out.put(field, entry.get(field));
    }
    // `(o.get("encoding") or {}).get("text")`.
    let text = match entry.obs.get("encoding") {
        None => Stored::null(),
        Some(encoding) => match encoding.truthy() {
            Some(false) => Stored::null(),
            Some(true) if encoding.text().starts_with('{') => Object::parse(encoding.text())
                .ok_or(Forward::Case)?
                .get_or_null("text"),
            _ => return Err(Forward::Case),
        },
    };
    out.put("text", text);
    out.put("admitted_at", entry.body.get_or_null("admitted_at"));
    out.put("sweep", Stored::of(&seen.sweep));
    let mut version = Dict::new();
    version.put("n", Stored::of(&n));
    version.put("of", Stored::of(&history.len()));
    out.put("version", Stored::of(&version.0));
    out.say("latest", &last.id);
    out.put("latest_state", last.get("state"));
    let extractions = if seen.purged {
        Vec::new()
    } else {
        extractions(root, entry)?
    };
    out.put("extractions", Stored::of(&extractions));
    out.put("newer_exists", Stored::of(&(last.id != entry.id)));
    let observations: Vec<Object> = history
        .iter()
        .map(|x| {
            let mut row = Dict::new();
            row.say("ref", &x.id);
            row.put("state", x.get("state"));
            row.put("action", x.get("action"));
            row.put("admitted_at", x.body.get_or_null("admitted_at"));
            row.0
        })
        .collect();
    out.put("observations", Stored::of(&observations));
    out.say(
        "note",
        "this reference names this observation and never moves; a newer one is shown, never \
         followed silently",
    );
    Ok(Ok(out.0))
}

/// `engine.head`: the first bytes of the held file, or none where there is no file.
fn head(root: &Path, digest: &str) -> Result<Vec<u8>, Forward> {
    let mut head = Vec::new();
    match std::fs::File::open(held_path(root, digest)) {
        Ok(file) => {
            file.take(HEAD_BYTES)
                .read_to_end(&mut head)
                .map_err(|_| Forward::Case)?;
            Ok(head)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(head),
        Err(_) => Err(Forward::Case),
    }
}

/// `reading.extractions`: the current ones configured for the observation's type, then any other
/// identity the store holds for the same bytes.
fn extractions(root: &Path, entry: &Observed) -> Result<Vec<Object>, Forward> {
    let digest = digest_of(entry.body.get("locator"))?;
    let Some(digest) = digest.filter(|_| entry.is_present()) else {
        return Ok(Vec::new());
    };
    // `names_for(payload_type or "")`: a list or an object can't be looked up.
    if let Some(payload) = entry.obs.get("payload_type")
        && (payload.text().starts_with('{') || payload.text().starts_with('['))
    {
        return Err(Forward::Case);
    }
    let pdf = entry
        .obs
        .says("payload_type", read::PDF_TYPE)
        .map_err(|_| Forward::Case)?;
    let head = head(root, &digest)?;
    let mut out = Vec::new();
    let mut seen = None;
    if pdf && head.starts_with(read::PDF_SIGNATURE) {
        let id = search::current_pdf();
        let Kept::Held(got) = stored(root, &digest, &id)? else {
            return Err(Forward::Case);
        };
        out.push(extraction(
            &id,
            "pdf-text",
            &got,
            true,
            Stored::of(&read::PDF_SCHEME),
        ));
        seen = Some(id);
    }
    let dir = root.join("derived").join("extractions").join(&digest);
    let mut ids = Vec::new();
    match std::fs::read_dir(&dir) {
        Ok(entries) => {
            for found in entries {
                let found = found.map_err(|_| Forward::Case)?;
                let Ok(name) = found.file_name().into_string() else {
                    continue;
                };
                if found.path().is_dir() && is_extractor_id(&name) {
                    ids.push(name);
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(Forward::Case),
    }
    ids.sort();
    for id in ids {
        if seen.as_deref() == Some(id.as_str()) {
            continue;
        }
        // Corrupt is said in Python's words; a key with no manifest has a state of its process.
        let Kept::Held(got) = stored(root, &digest, &id)? else {
            return Err(Forward::Case);
        };
        let name = id.split('@').next().unwrap_or_default();
        let scheme = Stored::of(&got.locator_scheme);
        out.push(extraction(&id, name, &got, false, scheme));
    }
    Ok(out)
}

/// One extraction's row, of a stored key.
fn extraction(
    id: &str,
    name: &str,
    got: &read::Representation,
    current: bool,
    scheme: Stored,
) -> Object {
    let mut row = Dict::new();
    row.say("extractor_id", id);
    row.say("name", name);
    row.say(
        "state",
        python::strip(got.status.split(':').next().unwrap_or_default()),
    );
    row.say("status", &got.status);
    row.put("current", Stored::of(&current));
    row.put("chars", Stored::of(&got.text.chars().count()));
    row.put("locator_scheme", scheme);
    row.say("why", &got.status);
    row.0
}

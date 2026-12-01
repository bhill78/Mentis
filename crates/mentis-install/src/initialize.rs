//! The smallest usable local baseline for a freshly created Brain.
//!
//! Vocabulary remains record data.  A new installed Brain declares exactly what the Python library
//! declares in a Brain it creates -- the spine's seed Kinds and Relations, the establishing and
//! superseding roles among them, then the Conversation layer's -- so that every write either side
//! makes finds its definition (a Participant added, a request posted, a version superseded).  It
//! then admits its owner and an initial Conversation, before the optional welcome and governance
//! content exists.

use crate::Refused;
use mentis_record::pyjson::{Py, loads};
use mentis_record::write::{ActRecord, EntryRecord, Writer, WriterConfig};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Each definition body as the library stores it, in the order it writes them. Generated from that
/// library by `tools/rust/gen_new_brain_vocabulary.py`; `tests/test_new_brain_vocabulary.py`
/// fails when the two differ.
const VOCABULARY: &str = include_str!("new_brain_vocabulary.json");

/// `(name, body)` of each definition of [`VOCABULARY`].
fn vocabulary() -> Result<Vec<(String, Py)>, Refused> {
    let invalid = || Refused("the built-in new-Brain vocabulary is invalid".into());
    let Some(Py::List(bodies)) = loads(VOCABULARY.trim_end()) else {
        return Err(invalid());
    };
    bodies
        .into_iter()
        .map(|body| {
            let name = body
                .get("kind")
                .or_else(|| body.get("relation"))
                .and_then(Py::as_str)
                .ok_or_else(invalid)?
                .to_owned();
            Ok((name, body))
        })
        .collect()
}

fn now() -> Result<f64, Refused> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .map_err(|error| Refused(error.to_string()))
}

fn id(prefix: &str) -> Result<String, Refused> {
    let mut random = [0_u8; 6];
    getrandom::fill(&mut random).map_err(|error| Refused(error.to_string()))?;
    Ok(format!(
        "{prefix}-{}",
        random
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    ))
}

fn body(raw: &str) -> Result<Py, Refused> {
    loads(raw).ok_or_else(|| Refused("the built-in new-Brain vocabulary is invalid".into()))
}

/// Append the local owner, an initial Conversation, and only the vocabulary they need.
///
/// This is separate from `Brain::create`: schema creation stays the record primitive, while the
/// installed product's explicit `mentis brain create` command produces a Brain a person can use.
pub fn initialize_new_brain(root: &Path) -> Result<(String, String), Refused> {
    let at = now()?;
    let owner = id("ent")?;
    let conversation = id("ent")?;
    let definitions = vocabulary()?;
    let owner_for_job = owner.clone();
    let conversation_for_job = conversation.clone();
    let (writer, task) =
        Writer::open(root, WriterConfig::default()).map_err(|error| Refused(error.to_string()))?;
    let pending = writer
        .submit(move |tx| {
            for (name, definition) in definitions.iter() {
                tx.append_entry(&EntryRecord {
                    id: id("def").map_err(|error| mentis_record::write::WriteError::Refused {
                        detail: error.0,
                    })?,
                    family: "definition".into(),
                    def_name: Some(name.clone()),
                    def_version: Some(1),
                    body: definition.clone(),
                    attributed_to: "human".into(),
                    written_by: None,
                    recorded_at: at,
                    origin: None,
                    link_from: None,
                    link_to: None,
                    link_relation: None,
                    link_relation_version: None,
                })?;
            }
            for (entry, kind, raw) in [
                (
                    owner_for_job.as_str(),
                    "participant",
                    r#"{"alias":"@owner","about":"the owner"}"#,
                ),
                (
                    conversation_for_job.as_str(),
                    "conversation",
                    r#"{"name":"Welcome","about":"The first local Conversation in this Brain."}"#,
                ),
            ] {
                tx.append_entry(&EntryRecord {
                    id: entry.into(),
                    family: "entry".into(),
                    def_name: Some(kind.into()),
                    def_version: Some(1),
                    body: body(raw).map_err(|error| mentis_record::write::WriteError::Refused {
                        detail: error.0,
                    })?,
                    attributed_to: "human".into(),
                    written_by: None,
                    recorded_at: at,
                    origin: Some("mentis:new-brain".into()),
                    link_from: None,
                    link_to: None,
                    link_relation: None,
                    link_relation_version: None,
                })?;
                tx.append_entry(&EntryRecord {
                    id: id("ent").map_err(|error| mentis_record::write::WriteError::Refused {
                        detail: error.0,
                    })?,
                    family: "entry".into(),
                    def_name: Some("establishes".into()),
                    def_version: Some(1),
                    body: body(r#"{"reason":"created directly"}"#).map_err(|error| {
                        mentis_record::write::WriteError::Refused { detail: error.0 }
                    })?,
                    attributed_to: "human".into(),
                    written_by: None,
                    recorded_at: at,
                    origin: None,
                    link_from: Some(entry.into()),
                    link_to: Some(entry.into()),
                    link_relation: Some("establishes".into()),
                    link_relation_version: Some(1),
                })?;
            }
            tx.append_act(&ActRecord {
                id: id("opr").map_err(|error| mentis_record::write::WriteError::Refused {
                    detail: error.0,
                })?,
                at,
                actor: owner_for_job.clone(),
                act: "brain-initialized".into(),
                conversation: Some(conversation_for_job.clone()),
                about: Some(Py::List(vec![
                    Py::str(&owner_for_job),
                    Py::str(&conversation_for_job),
                ])),
                detail: Some(
                    body(r#"{"source":"mentis:new-brain","baseline":"local-minimum"}"#).map_err(
                        |error| mentis_record::write::WriteError::Refused { detail: error.0 },
                    )?,
                ),
                ..ActRecord::default()
            })?;
            Ok(())
        })
        .map_err(|error| Refused(error.to_string()))?;
    let result = pending.wait().map_err(|error| Refused(error.to_string()));
    drop(writer);
    task.join();
    result?;
    Ok((owner, conversation))
}

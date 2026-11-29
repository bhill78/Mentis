//! The durable, shared half of a worker `brief`.
//!
//! Python composes this foundation from the record and then adds `outstanding_work` from its kept
//! `CurrentWork` model. Rust must not serve a complete brief until that live projection moves, but
//! the record half can move independently and be checked now. Every read below is keyed by the
//! named Conversation (or by the small vocabulary catalogue); unrelated Turns are never walked.

use std::collections::{BTreeMap, HashMap, HashSet};

use mentis_record::{Flow, Id, Param, ReadClass, ReadScope, RecordReader};
use mentis_rules::standing_many;

use crate::owner_decisions::{OwnerDecisions, OwnerDecisionsArgs};
use crate::pyjson::{dict, loads, Py};
use crate::vocabulary::{Ground, Vocabulary};
use crate::window::reads::{self, text};
use crate::{python, OpError, ReadOp, ReadRequest};

const CONVERSATION: &str = "SELECT body FROM entry WHERE id = ?1 AND family = 'entry' \
     AND def_name = 'conversation' AND link_relation IS NULL LIMIT 1";
const WHOLE_BRAIN: &str = "SELECT id FROM entry WHERE family = 'entry' \
     AND def_name = 'whole-brain' AND link_relation IS NULL ORDER BY seq";
const PARTICIPANTS: &str =
    "SELECT id,link_from FROM entry WHERE link_relation = 'participates-in' \
     AND link_to = ?1 ORDER BY seq LIMIT 65";
const PARTICIPANT_BODIES: &str = "SELECT id,body FROM entry WHERE family = 'entry' \
     AND link_relation IS NULL AND id IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const PARTICIPANT_EXECUTIONS: &str =
    "SELECT actor,detail FROM operational WHERE conversation = ?1 \
     AND act = 'execution-started' AND actor IN (SELECT value FROM json_each(?2)) ORDER BY seq";
const PLACEMENTS: &str = "SELECT id,link_from,link_to,body,recorded_at FROM entry \
     WHERE link_relation = 'scoped-to' AND link_to IN (SELECT value FROM json_each(?1)) \
     ORDER BY seq LIMIT 65";
const MATERIAL: &str = "SELECT id,def_name,body,recorded_at FROM entry WHERE family = 'entry' \
     AND link_relation IS NULL AND id IN (SELECT value FROM json_each(?1)) ORDER BY recorded_at,seq";
const RECENT: &str = "SELECT e.id,e.body FROM entry l JOIN entry e ON e.id = l.link_from \
     WHERE l.link_relation = 'in-conversation' AND l.link_to = ?1 AND e.family = 'entry' \
       AND e.def_name = 'contribution' AND e.link_relation IS NULL \
       AND NOT EXISTS (SELECT 1 FROM entry s WHERE s.link_to = l.id AND s.link_relation = \
         (SELECT body FROM entry WHERE def_name = 'superseding-relation' LIMIT 1)) \
     ORDER BY e.recorded_at DESC,e.seq DESC LIMIT 5";

/// The statements specific to this projection. The shared standing, alias, vocabulary and decision
/// readers register their own statements with the door-wide plan guard.
pub const STATEMENTS: &[&str] = &[
    CONVERSATION,
    WHOLE_BRAIN,
    PARTICIPANTS,
    PARTICIPANT_BODIES,
    PARTICIPANT_EXECUTIONS,
    PLACEMENTS,
    MATERIAL,
    RECENT,
];

#[derive(Clone)]
struct Material {
    id: String,
    kind: String,
    body: Py,
    recorded_at: f64,
}

fn body_string(body: &Py, field: &str) -> Result<Option<String>, OpError> {
    match body.get(field) {
        None | Some(Py::None) => Ok(None),
        Some(Py::Str(value)) => Ok(Some(value.clone())),
        _ => Err(OpError::NotOwned {
            why: format!("brief foundation has a non-text {field}"),
        }),
    }
}

fn participants(scope: &mut dyn ReadScope, conversation: &str) -> Result<Vec<Py>, OpError> {
    let mut links = Vec::new();
    scope.query(PARTICIPANTS, &[Param::Text(conversation)], &mut |row| {
        links.push((
            text(row, 0)?.unwrap_or_default(),
            text(row, 1)?.unwrap_or_default(),
        ));
        Ok(Flow::Continue)
    })?;
    if links.len() == 65 {
        return Err(OpError::NotOwned {
            why: "brief has more than 64 participant placements".into(),
        });
    }
    let link_ids: Vec<Id> = links.iter().map(|(id, _)| Id(id.clone())).collect();
    let standing = standing_many(scope, &link_ids, None)?;
    let mut ids: Vec<String> = links
        .into_iter()
        .filter(|(link, _)| {
            standing
                .get(&Id(link.clone()))
                .is_none_or(|state| state.superseded_by.is_empty())
        })
        .map(|(_, participant)| participant)
        .collect();
    ids.sort();
    ids.dedup();
    let aliases = crate::views::aliases(scope, &ids)?;
    let list = mentis_rules::id_list(ids.iter().map(String::as_str));
    let mut declared = HashMap::new();
    if !ids.is_empty() {
        let mut bodies = Vec::new();
        scope.query(PARTICIPANT_BODIES, &[Param::Text(&list)], &mut |row| {
            bodies.push((
                text(row, 0)?.unwrap_or_default(),
                text(row, 1)?.unwrap_or_default(),
            ));
            Ok(Flow::Continue)
        })?;
        for (id, body) in bodies {
            let body = loads(&body).ok_or_else(|| OpError::NotOwned {
                why: "participant body is not JSON".into(),
            })?;
            declared.insert(id, body_string(&body, "persona")?);
        }
    }
    let mut executed: HashMap<String, Option<String>> = HashMap::new();
    if !ids.is_empty() {
        let mut executions = Vec::new();
        scope.query(
            PARTICIPANT_EXECUTIONS,
            &[Param::Text(conversation), Param::Text(&list)],
            &mut |row| {
                executions.push((
                    text(row, 0)?.unwrap_or_default(),
                    text(row, 1)?.unwrap_or_default(),
                ));
                Ok(Flow::Continue)
            },
        )?;
        for (actor, detail) in executions {
            let detail = loads(&detail).ok_or_else(|| OpError::NotOwned {
                why: "execution detail is not JSON".into(),
            })?;
            executed.insert(actor, body_string(&detail, "persona")?);
        }
    }
    Ok(ids
        .into_iter()
        .map(|id| {
            let persona = declared
                .get(&id)
                .cloned()
                .flatten()
                .or_else(|| executed.get(&id).cloned().flatten());
            dict([
                ("id", Py::str(&id)),
                (
                    "alias",
                    Py::str(aliases.get(&id).map_or(id.as_str(), String::as_str)),
                ),
                ("persona", Py::opt_str(persona.as_deref())),
            ])
        })
        .collect())
}

fn decisions(scope: &mut dyn ReadScope, conversation: &str) -> Result<Vec<Py>, OpError> {
    let request = ReadRequest {
        args: OwnerDecisionsArgs {
            conversation: conversation.to_owned(),
        },
        cursor: None,
        limit: Some(5),
        deadline: std::time::Instant::now() + std::time::Duration::from_secs(5),
    };
    let page = OwnerDecisions
        .read(scope, &request)?
        .rows
        .into_iter()
        .next()
        .ok_or_else(|| OpError::NotOwned {
            why: "brief owner decisions moved while read".into(),
        })?;
    Ok(page
        .open
        .into_iter()
        .map(|row| {
            dict([
                ("id", Py::str(&row.expectation)),
                ("title", Py::str(&row.question)),
            ])
        })
        .collect())
}

fn governance(
    scope: &mut dyn ReadScope,
    conversation: &str,
) -> Result<(Vec<Py>, Vec<Py>, Vec<Py>), OpError> {
    let mut whole = Vec::new();
    scope.query(WHOLE_BRAIN, &[], &mut |row| {
        whole.push(text(row, 0)?.unwrap_or_default());
        Ok(Flow::Continue)
    })?;
    let mut targets = vec![conversation.to_owned()];
    targets.extend(whole.iter().cloned());
    let target_list = mentis_rules::id_list(targets.iter().map(String::as_str));
    let mut raw = Vec::new();
    scope.query(PLACEMENTS, &[Param::Text(&target_list)], &mut |row| {
        let body = text(row, 3)?
            .and_then(|body| loads(&body))
            .unwrap_or_else(|| dict([]));
        raw.push((
            reads::Link {
                id: text(row, 0)?.unwrap_or_default(),
                from: text(row, 1)?.unwrap_or_default(),
                to: text(row, 2)?.unwrap_or_default(),
                attributed_to: None,
                recorded_at: Py::None,
            },
            body,
        ));
        Ok(Flow::Continue)
    })?;
    if raw.len() == 65 {
        return Err(OpError::NotOwned {
            why: "brief has more than 64 governance placements".into(),
        });
    }
    let bodies: HashMap<String, Py> = raw
        .iter()
        .map(|(link, body)| (link.id.clone(), body.clone()))
        .collect();
    let live = reads::in_force(scope, raw.into_iter().map(|(link, _)| link).collect())?;
    let whole: HashSet<String> = whole.into_iter().collect();
    let mut scopes: HashMap<String, (bool, bool)> = HashMap::new();
    let mut delivery: HashMap<(String, &'static str), Option<String>> = HashMap::new();
    for link in live {
        let place = if link.to == conversation {
            "conversation"
        } else if whole.contains(&link.to) {
            "whole-brain"
        } else {
            continue;
        };
        let state = scopes.entry(link.from.clone()).or_default();
        if place == "conversation" {
            state.0 = true;
        } else {
            state.1 = true;
        }
        let declared = bodies
            .get(&link.id)
            .map(|body| body_string(body, "delivery"))
            .transpose()?
            .flatten();
        delivery.insert((link.from, place), declared);
    }
    let ids: Vec<String> = scopes.keys().cloned().collect();
    if ids.is_empty() {
        return Ok((Vec::new(), Vec::new(), Vec::new()));
    }
    let list = mentis_rules::id_list(ids.iter().map(String::as_str));
    let mut material = BTreeMap::new();
    let mut held = Vec::new();
    scope.query(MATERIAL, &[Param::Text(&list)], &mut |row| {
        held.push((
            text(row, 0)?.unwrap_or_default(),
            text(row, 1)?.unwrap_or_default(),
            text(row, 2)?.unwrap_or_default(),
            reads::as_f64(&reads::number(row, 3)?),
        ));
        Ok(Flow::Continue)
    })?;
    for (id, kind, body, recorded_at) in held {
        let item = Material {
            id,
            kind,
            body: loads(&body).ok_or_else(|| OpError::NotOwned {
                why: "material body is not JSON".into(),
            })?,
            recorded_at,
        };
        material.insert((item.recorded_at.to_bits(), item.id.clone()), item);
    }
    let vocabulary = Vocabulary::read(scope)?.kinds()?;
    let named: Vec<Id> = ids.iter().cloned().map(Id).collect();
    let standing = standing_many(scope, &named, None)?;
    let mut governing = Vec::new();
    let mut workflows = Vec::new();
    let mut disciplines = Vec::new();
    for item in material.into_values() {
        let Some(definition) = vocabulary.get(&item.kind) else {
            continue;
        };
        if definition.ground()? != Ground::DirectsWork
            || !standing
                .get(&Id(item.id.clone()))
                .is_some_and(|state| state.stands)
        {
            continue;
        }
        let (here, everywhere) = scopes[&item.id];
        let content = crate::conversation_live::content_of(&item.body, definition)?;
        let about = body_string(&item.body, "about")?.unwrap_or_default();
        let name = body_string(&item.body, "name")?.unwrap_or_default();
        let title = python::first_line(
            [
                content.as_str(),
                about.as_str(),
                name.as_str(),
                item.id.as_str(),
            ]
            .into_iter()
            .find(|value| !value.is_empty())
            .unwrap_or(&item.id),
            160,
        );
        let shown_delivery = delivery
            .get(&(item.id.clone(), "conversation"))
            .cloned()
            .flatten()
            .filter(|value| !value.is_empty())
            .or_else(|| {
                delivery
                    .get(&(item.id.clone(), "whole-brain"))
                    .cloned()
                    .flatten()
                    .filter(|value| !value.is_empty())
            })
            .unwrap_or_else(|| "full".to_owned());
        let mut placed = Vec::new();
        if here {
            placed.push(Py::str("conversation"));
        }
        if everywhere {
            placed.push(Py::str("whole-brain"));
        }
        governing.push(dict([
            ("id", Py::str(&item.id)),
            ("title", Py::str(&title)),
            ("delivery", Py::str(&shown_delivery)),
            ("scope", Py::List(placed)),
        ]));
        let reference = dict([
            ("id", Py::str(&item.id)),
            ("kind", Py::str(&item.kind)),
            ("title", Py::str(&title)),
            ("delivery", Py::str("reference")),
        ]);
        if item.kind == "workflow" {
            workflows.push(reference);
        } else if item.kind == "discipline" {
            disciplines.push(reference);
        }
    }
    Ok((governing, workflows, disciplines))
}

fn recent(scope: &mut dyn ReadScope, conversation: &str) -> Result<Vec<Py>, OpError> {
    let mut held = Vec::new();
    scope.query(RECENT, &[Param::Text(conversation)], &mut |row| {
        held.push((
            text(row, 0)?.unwrap_or_default(),
            text(row, 1)?.unwrap_or_default(),
        ));
        Ok(Flow::Continue)
    })?;
    let mut rows = Vec::new();
    for (id, body) in held {
        let body = loads(&body).ok_or_else(|| OpError::NotOwned {
            why: "Turn body is not JSON".into(),
        })?;
        let parts = body
            .get("parts")
            .and_then(Py::as_list)
            .ok_or_else(|| OpError::NotOwned {
                why: "Turn parts are not a list".into(),
            })?;
        let mut words = String::new();
        for part in parts {
            if part.get("type").and_then(Py::as_str) == Some("text") {
                let Some(value) = part.get("text").and_then(Py::as_str) else {
                    return Err(OpError::NotOwned {
                        why: "Turn text is not text".into(),
                    });
                };
                words.push_str(value);
                words.push(' ');
            }
        }
        rows.push(dict([
            ("id", Py::str(&id)),
            ("summary", Py::str(python::first_line(words.trim(), 120))),
        ]));
    }
    rows.reverse();
    Ok(rows)
}

/// Compose `orientation.foundation` without its live `outstanding_work` addition.
pub fn durable_foundation(
    record: &dyn RecordReader,
    class: ReadClass,
    conversation: &str,
    access_scope: &str,
) -> Result<Py, OpError> {
    let mut scope = record.read_scope(class)?;
    let mut body = None;
    scope.query(CONVERSATION, &[Param::Text(conversation)], &mut |row| {
        body = text(row, 0)?.and_then(|body| loads(&body));
        Ok(Flow::Stop)
    })?;
    let body = body.ok_or_else(|| OpError::NotFound {
        what: conversation.to_owned(),
    })?;
    let name = body_string(&body, "name")?
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| conversation.to_owned());
    let about = body_string(&body, "about")?.unwrap_or_default();
    let people = participants(&mut *scope, conversation)?;
    let open = decisions(&mut *scope, conversation)?;
    let (governing, workflows, disciplines) = governance(&mut *scope, conversation)?;
    let recent = recent(&mut *scope, conversation)?;
    Ok(dict([
        ("conversation", Py::str(conversation)),
        ("name", Py::str(&name)),
        ("about", Py::str(&about)),
        ("scope", Py::str(access_scope)),
        ("participants", Py::List(people)),
        ("open_owner_decisions", Py::List(open)),
        ("applicable_workflows", Py::List(workflows)),
        ("applicable_disciplines", Py::List(disciplines)),
        ("standing_governance", Py::List(governing)),
        ("recent_context", Py::List(recent)),
    ]))
}

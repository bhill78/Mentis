//! The record's part of a worker `brief`: `orientation.foundation`, the caller's composition
//! (`orientation.for_agent`'s composed half), and the prepared blocks and identifiers
//! (`orientation.blocks`, `identifiers`). The caller's Task Gravity, the kept current work and the
//! public answer are the server's (`brief_op`). Every read below is keyed by the named
//! Conversation, by the governance placed there and on the whole Brain, or by the small
//! vocabulary catalogue; unrelated Turns are never walked.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use mentis_record::{Flow, Id, Param, ReadClass, ReadScope, RecordReader};
use mentis_rules::standing_many;
use sha2::{Digest, Sha256};

use crate::compose::{self, Composition, Repository};
use crate::owner_decisions::{OwnerDecisions, OwnerDecisionsArgs};
use crate::pyjson::{Py, dict, loads};
use crate::vocabulary::{Ground, Vocabulary};
use crate::window::reads::{self, text};
use crate::{OpError, ReadOp, ReadRequest, python};

const CONVERSATION: &str = "SELECT body FROM entry WHERE id = ?1 AND family = 'entry' \
     AND def_name = 'conversation' AND link_relation IS NULL LIMIT 1";
const WHOLE_BRAIN: &str = "SELECT id FROM entry WHERE +family = 'entry' \
     AND def_name = 'whole-brain' AND link_relation IS NULL ORDER BY seq";
const PARTICIPANTS: &str = "SELECT id,link_from FROM entry WHERE link_relation = 'participates-in' \
     AND link_to = ?1 ORDER BY seq";
const PARTICIPANT_BODIES: &str = "SELECT id,body FROM entry WHERE +family = 'entry' \
     AND link_relation IS NULL AND id IN (SELECT value FROM json_each(?1)) ORDER BY seq";
/// The newest `execution-started` of each of these in the Conversation, and no other's detail: a
/// run's detail holds all it was given (tens of KB), so reading each past one cost the history.
const LAST_EXECUTIONS: &str = "SELECT actor,detail FROM operational WHERE seq IN (SELECT MAX(seq)      FROM operational WHERE conversation = ?1 AND +act = 'execution-started'      AND +actor IN (SELECT value FROM json_each(?2)) GROUP BY +actor) ORDER BY seq";
const PLACEMENTS: &str = "SELECT id,link_from,link_to,body,recorded_at FROM entry \
     WHERE link_relation = 'scoped-to' AND link_to IN (SELECT value FROM json_each(?1)) \
     ORDER BY seq";
/// Every Participant once: a renamed one's later versions are that Participant's alias.
const PARTICIPANT_COUNT: &str = "SELECT COUNT(*) FROM entry e WHERE e.def_name = 'participant' \
     AND +e.family = 'entry' AND e.link_relation IS NULL AND NOT EXISTS (SELECT 1 FROM entry v \
     WHERE v.link_from = e.id AND v.link_relation = (SELECT def_name FROM entry \
     WHERE family = 'definition' AND json_extract(body, '$.substrate_role') = 'supersedes' \
     ORDER BY seq LIMIT 1))";
const BRAIN_PLACEMENTS: &str = "SELECT id,link_from,link_to FROM entry \
     WHERE link_relation = 'scoped-to' AND link_to IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const PLACED_ENTRIES: &str = "SELECT id,def_name,body FROM entry WHERE +family = 'entry' \
     AND link_relation IS NULL AND id IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const MATERIAL: &str = "SELECT id,def_name,body,recorded_at FROM entry WHERE +family = 'entry' \
     AND link_relation IS NULL AND id IN (SELECT value FROM json_each(?1)) ORDER BY recorded_at,seq";
const RECENT: &str = "SELECT e.id FROM entry l JOIN entry e ON e.id = l.link_from \
     WHERE l.link_relation = 'in-conversation' AND l.link_to = ?1 AND e.family = 'entry' \
       AND e.def_name = 'contribution' AND e.link_relation IS NULL \
     ORDER BY e.recorded_at DESC,e.seq DESC LIMIT 5";
/// The statements specific to this projection. The shared standing, alias, vocabulary, decision
/// and composer readers register their own statements with the door-wide plan guard.
pub const STATEMENTS: &[&str] = &[
    CONVERSATION,
    WHOLE_BRAIN,
    PARTICIPANTS,
    PARTICIPANT_BODIES,
    crate::lists::DIRECTORY_TURNS,
    LAST_EXECUTIONS,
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
    // And who posted or is addressed there (`artifacts.taking_part`), not only who is linked.
    let mut taking: HashMap<String, &'static str> =
        ids.drain(..).map(|id| (id, "joined")).collect();
    crate::lists::taking_part(scope, conversation, &mut taking)?;
    ids.extend(taking.into_keys());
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
    // As `foundation`: only who declares no Persona is asked of their last run here.
    let unworn: Vec<&str> = ids
        .iter()
        .filter(|id| declared.get(*id).is_none_or(Option::is_none))
        .map(String::as_str)
        .collect();
    let mut executed: HashMap<String, Option<String>> = HashMap::new();
    if !unworn.is_empty() {
        let unworn = mentis_rules::id_list(unworn.into_iter());
        let mut executions = Vec::new();
        scope.query(
            LAST_EXECUTIONS,
            &[Param::Text(conversation), Param::Text(&unworn)],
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
            offset: 0,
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

/// The standing governance of one Conversation: the foundation's rows, its Workflows and
/// Disciplines by reference, and `_applicable_governance`'s names.
struct Governance {
    governing: Vec<Py>,
    workflows: Vec<Py>,
    disciplines: Vec<Py>,
    applicable: Vec<Py>,
}

fn governance(scope: &mut dyn ReadScope, conversation: &str) -> Result<Governance, OpError> {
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
    let bodies: HashMap<String, Py> = raw
        .iter()
        .map(|(link, body)| (link.id.clone(), body.clone()))
        .collect();
    let live = reads::in_force(scope, raw.into_iter().map(|(link, _)| link).collect())?;
    let mut destinations = whole.clone();
    destinations.sort();
    let whole: HashSet<String> = whole.into_iter().collect();
    // Which whole-Brain destination first holds each piece, in id order.
    let mut held_at: HashMap<String, usize> = HashMap::new();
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
            let at = destinations.iter().position(|id| *id == link.to).unwrap_or(0);
            held_at
                .entry(link.from.clone())
                .and_modify(|held| *held = (*held).min(at))
                .or_insert(at);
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
        return Ok(Governance {
            governing: Vec::new(),
            workflows: Vec::new(),
            disciplines: Vec::new(),
            applicable: Vec::new(),
        });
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
    // `governs`' order: by `recorded_at`; pieces recorded at one moment as Python's merged
    // placements hold them -- the whole Brain's first, by destination, then the record's order.
    for (written, (id, kind, body, recorded_at)) in held.into_iter().enumerate() {
        let item = Material {
            id,
            kind,
            body: loads(&body).ok_or_else(|| OpError::NotOwned {
                why: "material body is not JSON".into(),
            })?,
            recorded_at,
        };
        let destination = held_at.get(&item.id).copied();
        let placed = (destination.is_none(), destination.unwrap_or(0), written);
        material.insert((item.recorded_at.to_bits(), placed), item);
    }
    let vocabulary = Vocabulary::read(scope)?.kinds()?;
    let named: Vec<Id> = ids.iter().cloned().map(Id).collect();
    let standing = standing_many(scope, &named, None)?;
    let mut governing = Vec::new();
    let mut workflows = Vec::new();
    let mut disciplines = Vec::new();
    let mut applicable = Vec::new();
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
        let named_by = [content.as_str(), about.as_str(), item.id.as_str()]
            .into_iter()
            .find(|value| !value.is_empty())
            .unwrap_or(&item.id);
        applicable.push(dict([
            ("id", Py::str(&item.id)),
            ("title", Py::str(python::first_line(named_by, 160))),
            ("scope", Py::List(placed.clone())),
        ]));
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
    Ok(Governance {
        governing,
        workflows,
        disciplines,
        applicable,
    })
}

/// `foundation`'s recent context: the last five Turns, each summarised from how it NOW reads
/// (`versions.presented`: an edit's current words under the root's id, a deletion's blanked body).
fn recent(scope: &mut dyn ReadScope, conversation: &str) -> Result<Vec<Py>, OpError> {
    let mut held = Vec::new();
    scope.query(RECENT, &[Param::Text(conversation)], &mut |row| {
        held.push(Id(text(row, 0)?.unwrap_or_default()));
        Ok(Flow::Continue)
    })?;
    let readings = mentis_rules::now_reads(scope, &held)?;
    let mut rows = Vec::new();
    for id in held {
        let reading = readings
            .get(&id)
            .filter(|reading| !reading.python_says)
            .ok_or_else(|| OpError::NotOwned {
                why: "how a recent Turn now reads is Python's to say".into(),
            })?;
        let body = loads(&reading.body_json).ok_or_else(|| OpError::NotOwned {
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
            ("id", Py::str(&id.0)),
            ("summary", Py::str(python::first_line(words.trim(), 120))),
        ]));
    }
    rows.reverse();
    Ok(rows)
}

/// `len(all_participants())`.
pub fn participant_count(scope: &mut dyn ReadScope) -> Result<i64, OpError> {
    let mut count = 0;
    scope.query(PARTICIPANT_COUNT, &[], &mut |row| {
        count = row.value(0)?.integer().unwrap_or_default();
        Ok(Flow::Stop)
    })?;
    Ok(count)
}

/// `Surface._applicable_governance()` with no Conversation: standing material placed on the whole
/// Brain whose Kind directs work, each by id and title.
pub fn brain_wide_governance(scope: &mut dyn ReadScope) -> Result<Vec<Py>, OpError> {
    let mut whole = Vec::new();
    scope.query(WHOLE_BRAIN, &[], &mut |row| {
        whole.push(text(row, 0)?.unwrap_or_default());
        Ok(Flow::Continue)
    })?;
    if whole.is_empty() {
        return Ok(Vec::new());
    }
    whole.sort();
    let list = mentis_rules::id_list(whole.iter().map(String::as_str));
    let mut placed = Vec::new();
    scope.query(BRAIN_PLACEMENTS, &[Param::Text(&list)], &mut |row| {
        placed.push(reads::Link {
            id: text(row, 0)?.unwrap_or_default(),
            from: text(row, 1)?.unwrap_or_default(),
            to: text(row, 2)?.unwrap_or_default(),
            attributed_to: None,
            recorded_at: Py::None,
        });
        Ok(Flow::Continue)
    })?;
    let live = reads::in_force(scope, placed)?;
    if live.is_empty() {
        return Ok(Vec::new());
    }
    let list = mentis_rules::id_list(live.iter().map(|link| link.from.as_str()));
    let mut held = Vec::new();
    scope.query(PLACED_ENTRIES, &[Param::Text(&list)], &mut |row| {
        held.push((
            text(row, 0)?.unwrap_or_default(),
            text(row, 1)?.unwrap_or_default(),
            text(row, 2)?.unwrap_or_default(),
        ));
        Ok(Flow::Continue)
    })?;
    let vocabulary = Vocabulary::read(scope)?.kinds()?;
    // Each whole-Brain destination in id order, its material in the record's; one piece once.
    let mut ordered = Vec::new();
    let mut seen = HashSet::new();
    for destination in &whole {
        let here: HashSet<&str> = live
            .iter()
            .filter(|link| &link.to == destination)
            .map(|link| link.from.as_str())
            .collect();
        for (at, (id, kind, _)) in held.iter().enumerate() {
            let directs = match vocabulary.get(kind) {
                Some(definition) => definition.ground()? == Ground::DirectsWork,
                None => false,
            };
            if directs && here.contains(id.as_str()) && seen.insert(id.as_str()) {
                ordered.push(at);
            }
        }
    }
    let named: Vec<Id> = ordered.iter().map(|at| Id(held[*at].0.clone())).collect();
    let standing = standing_many(scope, &named, None)?;
    let mut rows = Vec::new();
    for at in ordered {
        let (id, kind, body) = &held[at];
        if !standing.get(&Id(id.clone())).is_some_and(|state| state.stands) {
            continue;
        }
        let body = loads(body).ok_or_else(|| OpError::NotOwned {
            why: "material body is not JSON".into(),
        })?;
        let definition = &vocabulary[kind];
        let mut title = formed_title(&body, definition)?;
        if title.is_empty() {
            let content = crate::conversation_live::content_of(&body, definition)?;
            title = python::first_line(&content, 160).to_string();
        }
        if title.is_empty() {
            title = id.clone();
        }
        rows.push(dict([
            ("id", Py::str(id)),
            ("title", Py::str(&title)),
            ("scope", Py::List(vec![Py::str("whole-brain")])),
        ]));
    }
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
    foundation_in(&mut *scope, conversation, access_scope)
}

/// [`durable_foundation`] at a scope already held.
pub fn foundation_in(
    scope: &mut dyn ReadScope,
    conversation: &str,
    access_scope: &str,
) -> Result<Py, OpError> {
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
    let people = participants(scope, conversation)?;
    let open = decisions(scope, conversation)?;
    let Governance {
        governing,
        workflows,
        disciplines,
        ..
    } = governance(scope, conversation)?;
    let recent = recent(scope, conversation)?;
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

fn formed_title(
    body: &Py,
    definition: &crate::vocabulary::KindDefinition,
) -> Result<String, OpError> {
    if !loads(definition.form.text()).is_some_and(|form| form.truthy()) {
        return Ok(String::new());
    }
    let mut declared = Vec::new();
    for field in definition.fields.items_or_none()? {
        declared.extend(field.string()?);
    }
    Ok(["name", "about"]
        .into_iter()
        .filter(|wanted| declared.iter().any(|field| field == wanted))
        .filter_map(|name| body.get(name).and_then(Py::as_str))
        .map(python::strip)
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(" — "))
}

/// What one caller's composition delivers: `for_agent`'s `delivered`, `levels` and `withheld`.
#[derive(Clone, Debug, PartialEq)]
pub struct Delivered {
    /// What governs and what the Brain knows about the work, condensed and rendered.
    pub delivered: String,
    /// One row per delivered component, with the level it crossed at.
    pub levels: Vec<Py>,
    /// Everything the composition left out, with the reason.
    pub withheld: Vec<Py>,
}

/// The one composition a caller's brief is made of (`orientation.composed`):
/// `Conversations.compose` with the Persona worn, the Workflow named and the work asked.
pub fn composed(
    scope: &mut dyn ReadScope,
    files: &Path,
    asked: &compose::Args<'_>,
) -> Result<Composition, OpError> {
    let composition = compose::compose_with_files(scope, asked, files)?;
    if let Some(why) = &composition.knowledge_unread {
        return Err(OpError::NotOwned {
            why: format!("brief knowledge Python has to rank: {why}"),
        });
    }
    Ok(composition)
}

/// `orientation.for_agent`'s composed half: `condense` (against the request's declared
/// repository where there is a request) and `render`, over the tiers a brief delivers -- what
/// governs, what the Brain knows about the work, and the Persona. The Conversation's orientation
/// and the request are left out: the foundation says the one and the caller holds the other.
pub fn delivered(
    scope: &mut dyn ReadScope,
    composition: &Composition,
    question: Option<&str>,
    repository: Repository<'_>,
) -> Result<Delivered, OpError> {
    let deliveries = compose::condense(scope, composition, &[], question, repository)?;
    let mut chosen = Composition {
        components: Vec::new(),
        conflicts: Vec::new(),
        withheld: Vec::new(),
        knowledge_unread: None,
        orientation_lines_cut: 0,
    };
    let mut held = Vec::new();
    for (component, delivery) in composition.components.iter().zip(deliveries) {
        if matches!(component.tier, Some("governing" | "adopted" | "experience"))
            || component.scope == "invocation:persona"
        {
            chosen.components.push(component.clone());
            held.push(delivery);
        }
    }
    let rendered = compose::render(&chosen, &held)?;
    let levels = chosen
        .components
        .iter()
        .zip(&held)
        .map(|(component, delivery)| {
            dict([
                ("id", Py::opt_str(component.source_id.as_deref())),
                ("kind", Py::str(&component.source_kind)),
                ("scope", Py::str(&component.scope)),
                ("level", Py::str(delivery.level.name())),
                ("condition", Py::opt_str(delivery.condition.as_deref())),
                ("why", Py::str(&delivery.why)),
            ])
        })
        .collect();
    Ok(Delivered {
        delivered: rendered,
        levels,
        withheld: composition.withheld.clone(),
    })
}

/// A detailed brief's record parts (`compose_brief`): the orientation, the standing governance,
/// the guidance and knowledge a described work reaches, and what the named Persona and Workflow
/// deliver -- the answer's keys before `prepared`, after `for` and `for_alias`.
pub fn detailed(
    scope: &mut dyn ReadScope,
    conversation: &str,
    participant: &str,
    composition: &Composition,
    work: Option<&str>,
    carried: Carried<'_>,
) -> Result<Vec<(&'static str, Py)>, OpError> {
    let mut out = compose::oriented_whole(scope, conversation, participant)?;
    let applicable = governance(scope, conversation)?.applicable;
    out.push(("standing_governance", Py::List(applicable)));
    if let Some(work) = work {
        out.push(("work", Py::str(work)));
        out.push(("guidance", Py::List(crate::recall::guidance(scope, work)?)));
        let tier = |wanted: &str| -> Py {
            Py::List(
                composition
                    .components
                    .iter()
                    .filter(|c| c.tier == Some(wanted))
                    .map(|c| {
                        dict([
                            ("id", Py::opt_str(c.source_id.as_deref())),
                            ("kind", Py::str(&c.source_kind)),
                            ("scope", Py::str(&c.scope)),
                            ("title", Py::str(&c.title)),
                            ("why", Py::str(&c.why)),
                            ("text", Py::str(&c.text)),
                            (
                                "trailer",
                                c.trailer
                                    .clone()
                                    .filter(Py::truthy)
                                    .unwrap_or_else(|| dict([])),
                            ),
                        ])
                    })
                    .collect(),
            )
        };
        let withheld = composition
            .withheld
            .iter()
            .filter(|row| {
                matches!(
                    row.get("tier").and_then(Py::as_str),
                    Some("adopted" | "experience")
                )
            })
            .cloned()
            .collect();
        out.push((
            "knowledge",
            dict([
                ("adopted", tier("adopted")),
                ("experience", tier("experience")),
                (
                    "bounds",
                    dict([
                        ("adopted", Py::int(crate::recall::ADOPTED_BOUND as i64)),
                        ("experience", Py::int(crate::recall::EXPERIENCE_BOUND as i64)),
                    ]),
                ),
                ("withheld", Py::List(withheld)),
                ("means", Py::str(crate::recall::EXPERIENCE_SAYS)),
            ]),
        ));
    }
    if carried.persona.is_none() && carried.workflow.is_none() {
        return Ok(out);
    }
    let named = |scope: &str| {
        matches!(scope, "invocation:persona" | "invocation:named") || scope.starts_with("persona:")
    };
    let delivered = Composition {
        components: composition
            .components
            .iter()
            .filter(|c| named(&c.scope))
            .cloned()
            .collect(),
        conflicts: Vec::new(),
        withheld: Vec::new(),
        knowledge_unread: None,
        orientation_lines_cut: 0,
    };
    out.push((
        "governing",
        Py::List(
            delivered
                .components
                .iter()
                .map(|c| {
                    dict([
                        ("id", Py::opt_str(c.source_id.as_deref())),
                        ("kind", Py::str(&c.source_kind)),
                        ("scope", Py::str(&c.scope)),
                        ("title", Py::str(&c.title)),
                        ("why", Py::str(&c.why)),
                        ("text", Py::str(&c.text)),
                    ])
                })
                .collect(),
        ),
    ));
    out.push(("delivered", Py::Str(delivered.payload()?)));
    // `source_id in (the entry, what was named, …)`, where an id not said is Python's `None`
    let asked: Vec<Option<&str>> = [carried.persona, carried.workflow]
        .into_iter()
        .flat_map(|held| {
            ["entry", "named"]
                .map(|field| held.and_then(|held| held.get(field)).and_then(Py::as_str))
        })
        .collect();
    out.push((
        "withheld",
        Py::List(
            composition
                .withheld
                .iter()
                .filter(|row| {
                    asked.contains(&row.get("source_id").and_then(Py::as_str))
                        || row
                            .get("scope")
                            .and_then(Py::as_str)
                            .is_some_and(|scope| scope.starts_with("persona:"))
                })
                .cloned()
                .collect(),
        ),
    ));
    if let Some(persona) = carried.persona {
        out.push(("persona", persona.clone()));
        out.push(("persona_note", Py::str(PERSONA_NOTE)));
    }
    if let Some(workflow) = carried.workflow {
        out.push(("workflow", workflow.clone()));
    }
    Ok(out)
}

/// The public detailed form: [`detailed`]'s parts with the prepared orientation beside them.
pub fn whole(
    parts: Vec<(&'static str, Py)>,
    shared: &Py,
    mine: &Py,
    participant: &str,
    alias: &str,
) -> Result<Py, OpError> {
    let blocks = blocks(shared, mine)?;
    let text = rendered(&blocks)?;
    let mut out = dict([("for", Py::str(participant)), ("for_alias", Py::str(alias))]);
    for (key, value) in parts {
        out.set(key, value);
    }
    let ids = identifiers(shared, mine)?;
    out.set(
        "prepared",
        dict([
            ("foundation", shared.clone()),
            ("agent", mine.clone()),
            ("blocks", Py::List(blocks)),
            ("rendered", Py::Str(text)),
            ("ids", ids),
        ]),
    );
    out.set("cache", uncached());
    Ok(out)
}

fn rows<'a>(value: &'a Py, field: &str) -> Result<&'a [Py], OpError> {
    match value.get(field) {
        None | Some(Py::None) => Ok(&[]),
        Some(Py::List(rows)) => Ok(rows),
        _ => Err(OpError::NotOwned {
            why: format!("brief {field} is not a list"),
        }),
    }
}

fn required<'a>(value: &'a Py, field: &str) -> Result<&'a str, OpError> {
    value
        .get(field)
        .and_then(Py::as_str)
        .ok_or_else(|| OpError::NotOwned {
            why: format!("brief {field} is not text"),
        })
}

fn brain_wide(row: &Py) -> Result<bool, OpError> {
    let placed = rows(row, "scope")?;
    Ok(!placed.is_empty()
        && placed
            .iter()
            .all(|scope| scope.as_str().is_some_and(|scope| scope.contains("whole"))))
}

fn digest(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Render the three stable-prefix blocks from a durable foundation plus its caller-specific part.
/// The caller-specific composer is still moving; keeping this pure makes its parity independently
/// testable and prevents the eventual live CurrentWork attachment from changing rendering rules.
pub fn blocks(shared: &Py, mine: &Py) -> Result<Vec<Py>, OpError> {
    let mut governance: Vec<&Py> = rows(shared, "standing_governance")?.iter().collect();
    governance.sort_by_key(|row| row.get("id").and_then(Py::as_str).unwrap_or(""));
    let line = |row: &Py| -> Result<String, OpError> {
        Ok(format!(
            "- {} [{}] {}",
            required(row, "id")?,
            row.get("delivery")
                .and_then(Py::as_str)
                .filter(|value| !value.is_empty())
                .unwrap_or("full"),
            required(row, "title")?
        ))
    };
    let mut brain = vec!["# Standing on the whole Brain".to_owned()];
    for row in &governance {
        if brain_wide(row)? {
            brain.push(line(row)?);
        }
    }

    let mut conversation = vec![format!("# Conversation: {}", required(shared, "name")?)];
    if let Some(about) = shared
        .get("about")
        .and_then(Py::as_str)
        .filter(|value| !value.is_empty())
    {
        conversation.push(about.to_owned());
    }
    let mut here = Vec::new();
    for row in &governance {
        if !brain_wide(row)? {
            here.push(line(row)?);
        }
    }
    if !here.is_empty() {
        conversation.push("\n## Standing governance here".to_owned());
        conversation.extend(here);
    }
    for (label, field) in [
        (
            "Workflows that apply (by reference)",
            "applicable_workflows",
        ),
        (
            "Disciplines that apply (by reference)",
            "applicable_disciplines",
        ),
    ] {
        let mut applicable: Vec<&Py> = rows(shared, field)?.iter().collect();
        applicable.sort_by_key(|row| row.get("id").and_then(Py::as_str).unwrap_or(""));
        if !applicable.is_empty() {
            conversation.push(format!("\n## {label}"));
            for row in applicable {
                conversation.push(format!(
                    "- {} {}",
                    required(row, "id")?,
                    required(row, "title")?
                ));
            }
        }
    }
    conversation.push("\n## Participants".to_owned());
    let mut participants: Vec<&Py> = rows(shared, "participants")?.iter().collect();
    participants.sort_by_key(|row| row.get("id").and_then(Py::as_str).unwrap_or(""));
    for row in participants {
        let id = required(row, "id")?;
        let alias = row
            .get("alias")
            .and_then(Py::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or(id);
        let persona = row
            .get("persona")
            .and_then(Py::as_str)
            .filter(|value| !value.is_empty());
        conversation.push(match persona {
            Some(persona) => format!("- {alias} (as Persona {persona})"),
            None => format!("- {alias}"),
        });
    }
    if let Some(why) = shared
        .get("outstanding_work_why_not")
        .and_then(Py::as_str)
        .filter(|value| !value.is_empty())
    {
        conversation.push("\n## Outstanding work".to_owned());
        conversation.push(format!("- not available yet: {why}"));
    } else {
        let outstanding = rows(shared, "outstanding_work")?;
        if !outstanding.is_empty() {
            conversation.push("\n## Outstanding work".to_owned());
            let mut shown = 0usize;
            let mut used = 0usize;
            for row in outstanding.iter().take(20) {
                let mut item = format!("- {} {}", required(row, "id")?, required(row, "title")?);
                if row.get("recorded_since").is_some_and(Py::truthy) {
                    item.push_str(" (recorded just now; its state is not read yet)");
                }
                if let Some(replied) = row.get("owner_replied").and_then(Py::as_str) {
                    item.push_str(&format!(
                        " [{replied}: the owner has since replied to a later round of this work]"
                    ));
                }
                if shown > 0 && used + item.chars().count() > 4000 {
                    break;
                }
                used += item.chars().count() + 1;
                shown += 1;
                conversation.push(item);
            }
            if outstanding.len() > shown {
                conversation.push(format!(
                    "- and {} more not shown; work_overview conversation={} lists them",
                    outstanding.len() - shown,
                    required(shared, "conversation")?
                ));
            }
        }
    }
    if let Some(Py::Dict(_)) = shared.get("outstanding_work_standing") {
        let standing = shared.get("outstanding_work_standing").unwrap();
        let mut line = format!(
            "- (as of {}; the record is at {}",
            required(standing, "as_of")?,
            required(standing, "record_at")?
        );
        if let Some(failed) = standing.get("failed").and_then(Py::as_str) {
            line.push_str(&format!("; the last update failed: {failed}"));
        }
        line.push(')');
        conversation.push(line);
    }
    let decisions = rows(shared, "open_owner_decisions")?;
    if !decisions.is_empty() {
        conversation.push("\n## Open owner decisions".to_owned());
        for row in decisions {
            conversation.push(format!(
                "- {} {}",
                required(row, "id")?,
                required(row, "title")?
            ));
        }
    }
    let recent = rows(shared, "recent_context")?;
    if !recent.is_empty() {
        conversation.push("\n## Recent posts".to_owned());
        for row in recent {
            conversation.push(format!(
                "- {} {}",
                required(row, "id")?,
                required(row, "summary")?
            ));
        }
    }

    let gravity = mine.get("task_gravity").unwrap_or(&Py::None);
    let label = gravity.get("label").and_then(Py::as_str).unwrap_or("None");
    let generation = gravity
        .get("generation")
        .map(Py::dumps)
        .unwrap_or_else(|| "0".to_owned());
    let mut agent = vec![
        "# For you".to_owned(),
        format!("Task Gravity for this run: {label} (this work is generation {generation})."),
    ];
    if let Some(reply) = mine
        .get("in_reply_to")
        .and_then(Py::as_str)
        .filter(|value| !value.is_empty())
    {
        agent.extend([String::new(), reply.to_owned()]);
    }
    if let Some(above) = mine
        .get("above")
        .and_then(Py::as_str)
        .filter(|value| !value.is_empty())
    {
        agent.extend([String::new(), above.to_owned()]);
    }
    if let Some(delivered) = mine
        .get("delivered")
        .and_then(Py::as_str)
        .filter(|value| !value.is_empty())
    {
        agent.extend([String::new(), delivered.to_owned()]);
    }

    Ok([
        ("brain", brain.join("\n")),
        ("conversation", conversation.join("\n")),
        ("agent", agent.join("\n")),
    ]
    .into_iter()
    .map(|(tier, text)| {
        dict([
            ("tier", Py::str(tier)),
            ("text", Py::str(&text)),
            ("digest", Py::str(digest(&text))),
        ])
    })
    .collect())
}

fn ids_of(rows: &[Py], field: &str) -> Result<Vec<Py>, OpError> {
    rows.iter()
        .map(|row| Ok(Py::str(required(row, field)?)))
        .collect()
}

/// References named by the prepared blocks, in the roles on which a caller can act.
pub fn identifiers(shared: &Py, mine: &Py) -> Result<Py, OpError> {
    let governing = rows(mine, "levels")?
        .iter()
        .map(|row| {
            Ok(dict([
                ("id", row.get("id").cloned().unwrap_or(Py::None)),
                ("kind", Py::str(required(row, "kind")?)),
                ("level", Py::str(required(row, "level")?)),
            ]))
        })
        .collect::<Result<Vec<_>, OpError>>()?;
    Ok(dict([
        ("governing", Py::List(governing)),
        (
            "outstanding_work",
            Py::List(ids_of(rows(shared, "outstanding_work")?, "id")?),
        ),
        (
            "open_owner_decisions",
            Py::List(ids_of(rows(shared, "open_owner_decisions")?, "id")?),
        ),
        (
            "recent_posts",
            Py::List(ids_of(rows(shared, "recent_context")?, "id")?),
        ),
        (
            "workflows",
            Py::List(ids_of(rows(shared, "applicable_workflows")?, "id")?),
        ),
        (
            "disciplines",
            Py::List(ids_of(rows(shared, "applicable_disciplines")?, "id")?),
        ),
    ]))
}

/// What `brief` was asked to carry, resolved to standing entries (`standing_material`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Carried<'a> {
    /// The Persona worn, as the answer names it.
    pub persona: Option<&'a Py>,
    /// The Workflow named, as the answer names it.
    pub workflow: Option<&'a Py>,
    /// The authority in force of the request named (`authority_in_force`), where one was.
    pub authority: Option<&'a Py>,
}

/// `PERSONA_NOTE`: said wherever a Persona is worn through the bridge.
pub const PERSONA_NOTE: &str = "This is the Persona this session acts AS: how to behave, and what \
     it carries. It grants nothing -- no tool, permission, isolation or authority. What you may \
     do is your grant's (`orient` says it), and a tool a Persona or Discipline names is not \
     thereby installed or permitted.";

/// The prepared half every brief carries: the blocks, their text once, and the ids.
fn rendered(blocks: &[Py]) -> Result<String, OpError> {
    Ok(blocks
        .iter()
        .map(|block| required(block, "text"))
        .collect::<Result<Vec<_>, _>>()?
        .join("\n\n---\n\n"))
}

/// What a client is told of the context cache: this composes every brief from the record.
fn uncached() -> Py {
    dict([("hit", Py::Bool(false)), ("coalesced", Py::Bool(false))])
}

/// Python's compact public brief, the default form.
///
/// The caller supplies the checked Participant's alias. `blocks` remains the sole renderer, so
/// the compact answer and the independently tested prepared form cannot drift.
pub fn compact(
    shared: &Py,
    mine: &Py,
    participant: &str,
    alias: &str,
    carried: Carried<'_>,
) -> Result<Py, OpError> {
    let blocks = blocks(shared, mine)?;
    let text = rendered(&blocks)?;
    let summaries = blocks
        .iter()
        .map(|block| {
            let text = required(block, "text")?;
            Ok(dict([
                ("tier", Py::str(required(block, "tier")?)),
                ("digest", Py::str(required(block, "digest")?)),
                ("chars", Py::int(text.chars().count() as i64)),
            ]))
        })
        .collect::<Result<Vec<_>, OpError>>()?;
    let mut out = dict([
        ("for", Py::str(participant)),
        ("for_alias", Py::str(alias)),
        ("conversation", Py::str(required(shared, "conversation")?)),
        ("name", Py::str(required(shared, "name")?)),
    ]);
    if let Some(persona) = carried.persona {
        out.set("persona", persona.clone());
        out.set("persona_note", Py::str(PERSONA_NOTE));
    }
    if let Some(workflow) = carried.workflow {
        out.set("workflow", workflow.clone());
    }
    if let Some(authority) = carried.authority {
        out.set("authority", authority.clone());
    }
    out.set(
        "task_gravity",
        mine.get("task_gravity").cloned().unwrap_or(Py::None),
    );
    out.set(
        "prepared",
        dict([
            ("blocks", Py::List(summaries)),
            ("rendered", Py::str(&text)),
            ("ids", identifiers(shared, mine)?),
        ]),
    );
    out.set(
        "detail",
        Py::str("compact; pass detail=true for the structured brief and orientation"),
    );
    out.set("cache", uncached());
    Ok(out)
}
